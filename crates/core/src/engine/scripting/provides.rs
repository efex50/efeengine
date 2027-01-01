//! The trampoline of a declared provide and the copy ABI across mods (e8-design sections 6
//! and 7).
//!
//! Memories are separate, so a pointer cannot cross: `str`, `bytes` and `&Struct` arguments are
//! copied into the provider's scratch region before it runs, and `bytes` and struct arguments
//! are copied back after a normal return. The borrow structure forces three phases: read from
//! the caller's memory (`Caller`), run in the provider (`ScriptHost::run_provide_*`, which owns
//! the provider's instance while it runs), write back into the caller's memory.

use std::sync::Arc;

use efevm::{ApiType, Args, Caller, GuestSlice, HostOk, Module, Results, Trap};

use super::host::{CopyIn, ProvideCall, RunError, ScriptHost};
use super::types::ModuleId;

/// How one parameter is passed.
pub(crate) enum ProvideParamKind {
    Scalar(usize),
    Str,
    Bytes,
    /// `&S` with `S.size`.
    Struct(u32),
}

/// Precomputed metadata of one declared provide, built once when the provider module loads or
/// reloads and shared via `Arc` so steady-state cross-mod calls allocate nothing.
pub(crate) struct ProvideMeta {
    pub name: String,
    pub func: u32,
    pub slots: usize,
    pub params: Vec<(String, ProvideParamKind)>,
    pub scratch: (u64, u64),
    pub has_copies: bool,
    /// Error message when a struct parameter has no layout in the module's interface.
    pub bad_struct: Option<String>,
    /// Index into the slot's approved `NativeDescriptor::functions` when backed by an external provider.
    pub external_fn: Option<u32>,
    /// Readable explanation when this provide belongs to an unavailable optional native stub.
    pub unavailable_msg: Option<Arc<str>>,
}

/// Reusable temporary buffers for cross-mod calls that copy `str`, `bytes` or `&Struct` arguments.
/// Pooled on [`ScriptHost`] so nested calls (`A -> B -> C`) each borrow their own instance.
#[derive(Default)]
pub(crate) struct ProvideScratch {
    pub out_args: Vec<u64>,
    pub copies: Vec<CopyIn>,
    pub back_to: Vec<u64>,
    pub back: Vec<Vec<u8>>,
    /// Lazily allocated 1 MiB output buffer reused across external provider calls (empty for VM-only games).
    pub ext_output: Vec<u8>,
}

impl ProvideScratch {
    fn clear(&mut self) {
        self.out_args.clear();
        self.copies.clear();
        self.back_to.clear();
        self.back.clear();
    }
}

/// Builds the sorted list of precomputed provide descriptors for `module`.
///
/// When `external_fns` is provided (sorted `(name, descriptor_functions_index)` pairs from an
/// approved external provider), matching provides route through `external_provider::call_provide`.
/// When `unavailable_msg` is provided, every provide traps with a readable unavailable-provider message.
pub(crate) fn build_provides(
    module: &Module,
    external_fns: Option<&[(String, u32)]>,
    unavailable_msg: Option<&str>,
) -> Vec<Arc<ProvideMeta>> {
    let Some(iface) = module.data().interface.as_ref() else {
        return Vec::new();
    };
    let scratch = iface.scratch.map_or((0, 0), |(o, n)| (o, n as u64));
    let unavail: Option<Arc<str>> = unavailable_msg.map(Arc::from);
    let mut out = Vec::with_capacity(iface.provides.len());
    for p in &iface.provides {
        let mut params = Vec::with_capacity(p.params.len());
        let mut slots = 0usize;
        let mut has_copies = false;
        let mut bad_struct = None;
        for param in &p.params {
            let kind = match &param.ty {
                ApiType::Str => {
                    has_copies = true;
                    slots += 2;
                    ProvideParamKind::Str
                }
                ApiType::Bytes => {
                    has_copies = true;
                    slots += 2;
                    ProvideParamKind::Bytes
                }
                ApiType::Struct(s) => {
                    has_copies = true;
                    slots += 1;
                    match iface.struct_desc(s) {
                        Some(d) => ProvideParamKind::Struct(d.size),
                        None => {
                            if bad_struct.is_none() {
                                bad_struct = Some(s.clone());
                            }
                            ProvideParamKind::Struct(0)
                        }
                    }
                }
                t => {
                    let n = t.lower().len();
                    slots += n;
                    ProvideParamKind::Scalar(n)
                }
            };
            params.push((param.name.clone(), kind));
        }
        let external_fn = external_fns.and_then(|fns| {
            let pos = fns.binary_search_by(|(n, _)| n.as_str().cmp(p.name.as_str())).ok()?;
            Some(fns[pos].1)
        });
        out.push(Arc::new(ProvideMeta {
            name: p.name.clone(),
            func: p.func,
            slots,
            params,
            scratch,
            has_copies,
            bad_struct,
            external_fn,
            unavailable_msg: unavail.clone(),
        }));
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn align8(v: u64) -> u64 {
    (v + 7) & !7
}

fn meta(host: &ScriptHost, id: ModuleId, namespace: &str, name: &str) -> Result<Arc<ProvideMeta>, Trap> {
    let slot = host.slot_checked(id).map_err(|e| Trap::Host(format!("module {namespace}: {e}")))?;
    if !slot.loaded {
        return Err(Trap::Host(format!("module {} unloaded", slot.name)));
    }
    let idx = slot
        .provides
        .binary_search_by(|p| p.name.as_str().cmp(name))
        .map_err(|_| Trap::Host(format!("`{namespace}.{name}` is no longer provided by module {}", slot.name)))?;
    let m = Arc::clone(&slot.provides[idx]);
    if let Some(s) = &m.bad_struct {
        return Err(Trap::Host(format!("`{namespace}.{name}`: struct `{s}` has no layout in module {}", slot.name)));
    }
    Ok(m)
}

/// A guest `i64` pointer or length: negative values are out of bounds.
fn nonneg(v: u64) -> Option<u64> {
    i64::try_from(v).is_ok().then_some(v)
}

fn map_run_error(q: &str, e: RunError) -> Trap {
    match e {
        RunError::OutOfBudget => Trap::Host(format!("out of budget in `{q}`")),
        RunError::Yielded => Trap::Host(format!("`{q}` yielded")),
        other => Trap::Host(other.to_string()),
    }
}

/// The host function behind provide `name` of the mod `id` (namespace `namespace`).
/// `qualified` is the precomputed `"{namespace}.{name}"` string.
pub(crate) fn call(
    c: &mut Caller<'_, ScriptHost>,
    id: ModuleId,
    namespace: &str,
    name: &str,
    qualified: &str,
    a: &Args<'_>,
    r: &mut Results<'_>,
) -> Result<HostOk, Trap> {
    let started = super::provider_stats::start(c.host(), id);
    let info = meta(c.host(), id, namespace, name);
    let mut bytes = (0, 0);
    let result = info.and_then(|info| {
        let result = dispatch(c, id, namespace, qualified, &info, a.raw(), r);
        if started.is_some() && result.is_ok() {
            bytes = measured_bytes(&info, a.raw(), r.raw().len());
        }
        result
    });
    if let Some(started) = started {
        super::provider_stats::finish(c.host(), id, started, &result, bytes);
    }
    result
}

fn measured_bytes(info: &ProvideMeta, args: &[u64], result_slots: usize) -> (u64, u64) {
    let mut input = 0u64;
    let mut output = (result_slots as u64).saturating_mul(8);
    let mut slot = 0;
    for (_, kind) in &info.params {
        match kind {
            ProvideParamKind::Scalar(count) => {
                input = input.saturating_add(*count as u64 * 8);
                slot += count;
            }
            ProvideParamKind::Str | ProvideParamKind::Bytes => {
                let len = args[slot + 1];
                input = input.saturating_add(len);
                if matches!(kind, ProvideParamKind::Bytes) {
                    output = output.saturating_add(len);
                }
                slot += 2;
            }
            ProvideParamKind::Struct(len) => {
                input = input.saturating_add(*len as u64);
                output = output.saturating_add(*len as u64);
                slot += 1;
            }
        }
    }
    (input, output)
}

fn dispatch(
    c: &mut Caller<'_, ScriptHost>,
    id: ModuleId,
    namespace: &str,
    qualified: &str,
    info: &ProvideMeta,
    raw: &[u64],
    r: &mut Results<'_>,
) -> Result<HostOk, Trap> {
    if let Some(msg) = info.unavailable_msg.as_deref() {
        return Err(Trap::Host(format!("native provider `{qualified}` is unavailable: {msg}")));
    }
    if raw.len() != info.slots {
        return Err(Trap::Host(format!("`{qualified}` was called with {} argument slots, it takes {}", raw.len(), info.slots)));
    }

    if let Some(fn_idx) = info.external_fn {
        let mut scratch = c.host().take_provide_scratch();
        scratch.clear();
        let res = super::external_provider::call_provide(c, id, namespace, qualified, fn_idx, info, raw, r, &mut scratch);
        scratch.clear();
        c.host().return_provide_scratch(scratch);
        return res;
    }

    // Fast path for scalar-only provides: no argument copying, no scratch buffers, zero allocations.
    if !info.has_copies {
        let results = c.host().run_provide_scalar(id, info.func, raw, 1).map_err(|e| map_run_error(qualified, e))?;
        for (slot, &v) in r.raw().iter_mut().zip(results.as_slice()) {
            *slot = v;
        }
        return Ok(HostOk::Continue);
    }

    // Copy path: borrow reusable scratch buffers so nested cross-mod calls never alias.
    let mut scratch = c.host().take_provide_scratch();
    scratch.clear();
    let res = call_with_copies(c, id, qualified, info, raw, r, &mut scratch);
    scratch.clear();
    c.host().return_provide_scratch(scratch);
    res
}

fn call_with_copies(
    c: &mut Caller<'_, ScriptHost>,
    id: ModuleId,
    q: &str,
    info: &ProvideMeta,
    raw: &[u64],
    r: &mut Results<'_>,
    scratch: &mut ProvideScratch,
) -> Result<HostOk, Trap> {
    // Phase 1: copy in, left to right, from the scratch start.
    let (start, size) = info.scratch;
    let end = start + size;
    let mut cursor = start;
    let (mut bytes_in, mut bytes_out) = (0u64, 0u64);
    let mut s = 0usize;
    for (pname, kind) in &info.params {
        let (ptr, len, utf8, back) = match kind {
            ProvideParamKind::Scalar(n) => {
                scratch.out_args.extend_from_slice(&raw[s..s + n]);
                s += n;
                continue;
            }
            ProvideParamKind::Str => (raw[s], raw[s + 1], true, false),
            ProvideParamKind::Bytes => (raw[s], raw[s + 1], false, true),
            ProvideParamKind::Struct(n) => (raw[s], *n as u64, false, true),
        };
        let (Some(ptr), Some(len)) = (nonneg(ptr), nonneg(len)) else {
            return Err(Trap::Host(format!("argument `{pname}` of `{q}`: negative pointer or length")));
        };
        let slots = if matches!(kind, ProvideParamKind::Struct(_)) { 1 } else { 2 };
        s += slots;
        if len == 0 {
            // An empty range still has to start inside the caller's memory (the same check as
            // below; `read_bytes` accepts `ptr == memory size` with length 0).
            c.read_bytes(GuestSlice::new(ptr, 0))
                .map_err(|_| Trap::Host(format!("argument `{pname}` of `{q}`: {len} bytes at address {ptr} are out of bounds")))?;
            scratch.out_args.push(cursor);
            if slots == 2 {
                scratch.out_args.push(0);
            }
            continue;
        }
        let at = align8(cursor);
        let needs = at.saturating_add(len).saturating_sub(start);
        if at.saturating_add(len) > end {
            return Err(Trap::Host(format!("argument `{pname}` of `{q}` needs {needs} bytes of scratch, the mod has {size}")));
        }
        let data = c
            .read_bytes(GuestSlice::new(ptr, len))
            .map_err(|_| Trap::Host(format!("argument `{pname}` of `{q}`: {len} bytes at address {ptr} are out of bounds")))?;
        if utf8 && std::str::from_utf8(&data).is_err() {
            return Err(Trap::Host(format!("argument `{pname}` of `{q}` is not valid UTF-8")));
        }
        scratch.out_args.push(at);
        if slots == 2 {
            scratch.out_args.push(len);
        }
        bytes_in += len;
        if back {
            bytes_out += len;
            scratch.back_to.push(ptr);
        }
        scratch.copies.push(CopyIn { dst: at, data, back });
        cursor = at + len;
    }

    // Phase 2: run in the provider.
    let units = 1 + (bytes_in + bytes_out) / 256;
    let pc = ProvideCall { func: info.func, args: &scratch.out_args, copies: &scratch.copies, units };
    let results = c.host().run_provide_into(id, &pc, &mut scratch.back).map_err(|e| map_run_error(q, e))?;

    // Phase 3: copy back into the caller (nothing is copied after a trap).
    for (ptr, data) in scratch.back_to.iter().zip(&scratch.back) {
        c.write_bytes(*ptr, data).map_err(|e| Trap::Host(format!("copying the result of `{q}` back: {e}")))?;
    }
    for (slot, &v) in r.raw().iter_mut().zip(results.as_slice()) {
        *slot = v;
    }
    Ok(HostOk::Continue)
}
