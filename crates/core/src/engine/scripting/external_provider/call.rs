//! External provider call marshalling, full output validation, accounting, and `engine.native.*` glue.

use std::sync::Arc;

use efeengine_platform::time::Instant;
use efemod::native::efe_native_abi::MAX_CALL_OUTPUT_BYTES;
use efemod::native::efe_native_abi::types::{ApiType as NativeApiType, FunctionDesc, LayoutDesc, Prim as NativePrim};
use efemod::native::efe_native_abi::wire::{CallOutput, CallValue, Writeback, decode_call_input, decode_call_output, encode_call_input};
use efevm::{Args, Caller, GuestSlice, HostOk, Results, Trap};

use super::{ApprovedNativeSpec, ProviderError, reprepare_from_spec};
use crate::engine::scripting::host::ScriptHost;
use crate::engine::scripting::provides::{ProvideMeta, ProvideScratch};
use crate::engine::scripting::types::ModuleId;

fn nonneg(v: u64) -> Option<u64> {
    i64::try_from(v).is_ok().then_some(v)
}

fn ensure_output_buf(buf: &mut Vec<u8>) {
    let want = MAX_CALL_OUTPUT_BYTES as usize;
    if buf.len() < want {
        buf.resize(want, 0);
    }
}

fn find_layout<'a>(layouts: &'a [LayoutDesc], name: &str) -> Option<&'a LayoutDesc> {
    layouts.iter().find(|l| l.name == name)
}

/// Rejects any struct buffer containing a `bool` field byte other than `0` or `1`.
fn validate_struct_bools(layout: &LayoutDesc, bytes: &[u8]) -> Result<(), ProviderError> {
    if bytes.len() != layout.size as usize {
        return Err(ProviderError::BadOutput(format!(
            "struct `{}` byte length mismatch: expected {}, got {}",
            layout.name,
            layout.size,
            bytes.len()
        )));
    }
    for f in &layout.fields {
        if f.ty != NativePrim::Bool {
            continue;
        }
        let start = f.offset as usize;
        let end = start.checked_add(f.count as usize).ok_or_else(|| ProviderError::BadInput("field offset overflow".into()))?;
        let slice = bytes.get(start..end).ok_or_else(|| ProviderError::BadInput("struct bool field out of bounds".into()))?;
        if let Some(&b) = slice.iter().find(|&&b| b > 1) {
            return Err(ProviderError::BadOutput(format!(
                "struct `{}` field `{}` contains invalid bool byte {b} (expected 0 or 1)",
                layout.name, f.name
            )));
        }
    }
    Ok(())
}

fn value_matches_type(val: &CallValue, ty: &NativeApiType) -> bool {
    matches!(
        (val, ty),
        (CallValue::I32(_), NativeApiType::I32)
            | (CallValue::I64(_), NativeApiType::I64)
            | (CallValue::F32(_), NativeApiType::F32)
            | (CallValue::F64(_), NativeApiType::F64)
            | (CallValue::Bool(_), NativeApiType::Bool)
            | (CallValue::Entity(_), NativeApiType::Entity)
            | (CallValue::Str(_), NativeApiType::Str)
            | (CallValue::Bytes(_), NativeApiType::Bytes)
            | (CallValue::Struct { .. }, NativeApiType::Struct(_))
    )
}

fn scalar_to_raw(val: &CallValue) -> Option<u64> {
    match *val {
        CallValue::I32(v) => Some(u64::from(v.cast_unsigned())),
        CallValue::I64(v) => Some(v.cast_unsigned()),
        CallValue::F32(v) => Some(u64::from(v.to_bits())),
        CallValue::F64(v) => Some(v.to_bits()),
        CallValue::Bool(v) => Some(u64::from(v)),
        CallValue::Entity(v) => Some(v),
        CallValue::Str(_) | CallValue::Bytes(_) | CallValue::Struct { .. } => None,
    }
}

/// Validates a decoded [`CallOutput`] completely against `fn_desc`, `layouts`, and the caller's
/// per-parameter buffer sizes (`expected_lens[param_index]`).
fn validate_call_output(
    fn_desc: &FunctionDesc,
    layouts: &[LayoutDesc],
    out: &CallOutput,
    expected_lens: &[usize],
) -> Result<u64, ProviderError> {
    match (fn_desc.results.as_slice(), &out.result) {
        ([], None) => {}
        ([r], Some(val)) if value_matches_type(val, &r.ty) => {}
        ([], Some(_)) => {
            return Err(ProviderError::BadOutput(format!("function `{}` returns no value, provider returned one", fn_desc.name)));
        }
        ([r], None) => {
            return Err(ProviderError::BadOutput(format!("function `{}` expects result `{}`, provider returned none", fn_desc.name, r.ty)));
        }
        ([r], Some(val)) => {
            return Err(ProviderError::BadOutput(format!(
                "function `{}` expects result `{}`, provider returned tag {}",
                fn_desc.name,
                r.ty,
                val.tag()
            )));
        }
        _ => {
            return Err(ProviderError::BadOutput(format!("function `{}` declares more than one result", fn_desc.name)));
        }
    }
    let mut wb_bytes = 0u64;
    for wb in &out.writebacks {
        let idx = wb.param_index() as usize;
        let Some(param) = fn_desc.params.get(idx) else {
            return Err(ProviderError::BadOutput(format!("writeback references unknown parameter index {idx}")));
        };
        let want_len = expected_lens.get(idx).copied().unwrap_or(0);
        match (wb, &param.ty) {
            (Writeback::Bytes { bytes, .. }, NativeApiType::Bytes) => {
                if bytes.len() != want_len {
                    return Err(ProviderError::BadOutput(format!(
                        "writeback for parameter `{}` has {} bytes, expected {want_len}",
                        param.name,
                        bytes.len()
                    )));
                }
                wb_bytes = wb_bytes.saturating_add(bytes.len() as u64);
            }
            (Writeback::Struct { layout_hash, bytes, .. }, NativeApiType::Struct(sname)) => {
                let lay = find_layout(layouts, sname)
                    .ok_or_else(|| ProviderError::BadOutput(format!("struct `{sname}` has no layout descriptor")))?;
                if *layout_hash != lay.layout_hash {
                    return Err(ProviderError::BadOutput(format!(
                        "writeback struct `{sname}` layout hash mismatch: expected {:016x}, got {:016x}",
                        lay.layout_hash, layout_hash
                    )));
                }
                if bytes.len() != want_len {
                    return Err(ProviderError::BadOutput(format!(
                        "writeback struct `{sname}` has {} bytes, expected {want_len}",
                        bytes.len()
                    )));
                }
                validate_struct_bools(lay, bytes)?;
                wb_bytes = wb_bytes.saturating_add(bytes.len() as u64);
            }
            (_, NativeApiType::Str) => {
                return Err(ProviderError::BadOutput(format!("writeback attempted for input-only `str` parameter `{}`", param.name)));
            }
            _ => {
                return Err(ProviderError::BadOutput(format!("writeback type does not match parameter `{}` (`{}`)", param.name, param.ty)));
            }
        }
    }
    Ok(wb_bytes)
}

/// Validates a decoded ABI v1 input frame against `fn_desc.params` and `layouts`.
/// Returns `(arg_bytes_in, arg_bytes_out, expected_lens)`.
fn validate_call_input(
    fn_desc: &FunctionDesc,
    layouts: &[LayoutDesc],
    args: &[CallValue],
) -> Result<(u64, u64, Vec<usize>), ProviderError> {
    if args.len() != fn_desc.params.len() {
        return Err(ProviderError::BadInput(format!(
            "function `{}` takes {} arguments, got {}",
            fn_desc.name,
            fn_desc.params.len(),
            args.len()
        )));
    }
    let (mut bytes_in, mut bytes_out) = (0u64, 0u64);
    let mut lens = Vec::with_capacity(args.len());
    for (param, val) in fn_desc.params.iter().zip(args) {
        if !value_matches_type(val, &param.ty) {
            return Err(ProviderError::BadInput(format!(
                "argument `{}` of `{}` expects `{}`, got tag {}",
                param.name,
                fn_desc.name,
                param.ty,
                val.tag()
            )));
        }
        match (val, &param.ty) {
            (CallValue::Str(s), NativeApiType::Str) => {
                bytes_in = bytes_in.saturating_add(s.len() as u64);
                lens.push(s.len());
            }
            (CallValue::Bytes(b), NativeApiType::Bytes) => {
                bytes_in = bytes_in.saturating_add(b.len() as u64);
                bytes_out = bytes_out.saturating_add(b.len() as u64);
                lens.push(b.len());
            }
            (CallValue::Struct { layout_hash, bytes }, NativeApiType::Struct(sname)) => {
                let lay = find_layout(layouts, sname)
                    .ok_or_else(|| ProviderError::BadInput(format!("struct `{sname}` has no layout descriptor")))?;
                if *layout_hash != lay.layout_hash {
                    return Err(ProviderError::BadInput(format!(
                        "argument `{}` struct `{sname}` layout hash mismatch: expected {:016x}, got {:016x}",
                        param.name, lay.layout_hash, layout_hash
                    )));
                }
                validate_struct_bools(lay, bytes).map_err(|e| ProviderError::BadInput(e.to_string()))?;
                bytes_in = bytes_in.saturating_add(bytes.len() as u64);
                bytes_out = bytes_out.saturating_add(bytes.len() as u64);
                lens.push(bytes.len());
            }
            _ => lens.push(0),
        }
    }
    Ok((bytes_in, bytes_out, lens))
}

fn bump_refused(host: &mut ScriptHost, id: ModuleId) {
    if let Some(slot) = host.slot_mut(id)
        && let Some(ext) = slot.external.as_mut()
    {
        ext.stats.refused = ext.stats.refused.saturating_add(1);
    }
}

/// Runs one provider call with budget check, re-entrance guard, timing, output size check, and
/// complete output validation. Returns the encoded output byte count and decoded [`CallOutput`].
#[allow(clippy::too_many_arguments)]
fn invoke_provider(
    host: &mut ScriptHost,
    id: ModuleId,
    q: &str,
    fn_desc: &FunctionDesc,
    layouts: &[LayoutDesc],
    input_bytes: &[u8],
    arg_bytes_in: u64,
    arg_bytes_out: u64,
    expected_lens: &[usize],
    output_buf: &mut Vec<u8>,
) -> Result<(usize, CallOutput, u64), Trap> {
    let units = 1 + (arg_bytes_in.saturating_add(arg_bytes_out)) / 256;
    let local = host.slot_index(id).map_err(|e| Trap::Host(format!("`{q}`: {e}")))?;
    let slot = host.slots[local].as_mut().expect("checked above");
    if !slot.loaded {
        return Err(Trap::Host(format!("module {} unloaded", slot.name)));
    }
    let Some(ext) = slot.external.as_mut() else {
        return Err(Trap::Host(format!("`{q}` has no external provider")));
    };
    let Some(mut provider) = ext.provider.take() else {
        ext.stats.refused = ext.stats.refused.saturating_add(1);
        return Err(Trap::Host(format!("native provider of `{q}` is unloaded or already running")));
    };
    if slot.remaining < units {
        slot.remaining = 0;
        ext.provider = Some(provider);
        ext.stats.refused = ext.stats.refused.saturating_add(1);
        return Err(Trap::Host(format!("out of budget in `{q}`")));
    }
    slot.remaining -= units;
    ensure_output_buf(output_buf);
    let started = slot.provider_measurement.as_ref().map(|_| Instant::now());
    let call_res = provider.call(fn_desc.id, input_bytes, output_buf);
    let elapsed_ns = started.map_or(0, |time| u64::try_from(time.elapsed().as_nanos()).unwrap_or(u64::MAX));

    let slot = host.slots[local].as_mut().expect("slot stays in lane");
    let ext = slot.external.as_mut().expect("external stays in slot");
    ext.provider = Some(provider);
    ext.stats.calls = ext.stats.calls.saturating_add(1);
    ext.stats.calls_this_frame = ext.stats.calls_this_frame.saturating_add(1);
    ext.stats.bytes_in = ext.stats.bytes_in.saturating_add(input_bytes.len() as u64);
    ext.stats.arg_bytes_in = ext.stats.arg_bytes_in.saturating_add(arg_bytes_in);
    ext.stats.budget_units = ext.stats.budget_units.saturating_add(units);
    ext.stats.elapsed_ns = ext.stats.elapsed_ns.saturating_add(elapsed_ns);

    let written = match call_res {
        Ok(n) => n,
        Err(e) => {
            ext.stats.refused = ext.stats.refused.saturating_add(1);
            return Err(Trap::Host(format!("`{q}`: {e}")));
        }
    };
    if written > output_buf.len() || written > MAX_CALL_OUTPUT_BYTES as usize {
        ext.stats.refused = ext.stats.refused.saturating_add(1);
        return Err(Trap::Host(format!("`{q}`: provider reported output length {written} exceeding buffer limit")));
    }
    ext.stats.bytes_out = ext.stats.bytes_out.saturating_add(written as u64);
    let decoded = match decode_call_output(&output_buf[..written]) {
        Ok(d) => d,
        Err(e) => {
            ext.stats.refused = ext.stats.refused.saturating_add(1);
            return Err(Trap::Host(format!("`{q}`: invalid output frame: {e}")));
        }
    };
    let wb_bytes = match validate_call_output(fn_desc, layouts, &decoded, expected_lens) {
        Ok(n) => n,
        Err(e) => {
            ext.stats.refused = ext.stats.refused.saturating_add(1);
            return Err(Trap::Host(format!("`{q}`: {e}")));
        }
    };
    Ok((written, decoded, wb_bytes))
}

/// Dispatches a typed section-13 `provide` call to module `id`'s live [`ExternalProvider`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn call_provide(
    c: &mut Caller<'_, ScriptHost>,
    id: ModuleId,
    namespace: &str,
    qualified: &str,
    fn_idx: u32,
    _info: &ProvideMeta,
    raw: &[u64],
    r: &mut Results<'_>,
    scratch: &mut ProvideScratch,
) -> Result<HostOk, Trap> {
    let descriptor = {
        let slot = c.host().slot_checked(id).map_err(|e| Trap::Host(format!("module {namespace}: {e}")))?;
        if !slot.loaded {
            return Err(Trap::Host(format!("module {} unloaded", slot.name)));
        }
        let Some(ext) = slot.external.as_ref() else {
            return Err(Trap::Host(format!("module `{namespace}` has no external provider")));
        };
        if ext.provider.is_none() {
            bump_refused(c.host(), id);
            return Err(Trap::Host(format!("native provider of `{qualified}` is unloaded")));
        }
        Arc::clone(&ext.spec.descriptor)
    };
    let Some(fn_desc) = descriptor.functions.get(fn_idx as usize) else {
        bump_refused(c.host(), id);
        return Err(Trap::Host(format!("`{qualified}`: function index {fn_idx} missing from descriptor")));
    };

    // Phase 1: read and validate all arguments left-to-right from caller memory.
    let mut call_args = Vec::with_capacity(fn_desc.params.len());
    let mut targets: Vec<Option<u64>> = Vec::with_capacity(fn_desc.params.len());
    let mut expected_lens: Vec<usize> = Vec::with_capacity(fn_desc.params.len());
    let (mut arg_bytes_in, mut arg_bytes_out) = (0u64, 0u64);
    let mut s = 0usize;
    for param in &fn_desc.params {
        match &param.ty {
            NativeApiType::I32 => {
                call_args.push(CallValue::I32((raw[s] as u32).cast_signed()));
                targets.push(None);
                expected_lens.push(0);
                s += 1;
            }
            NativeApiType::I64 => {
                call_args.push(CallValue::I64(raw[s].cast_signed()));
                targets.push(None);
                expected_lens.push(0);
                s += 1;
            }
            NativeApiType::F32 => {
                call_args.push(CallValue::F32(f32::from_bits(raw[s] as u32)));
                targets.push(None);
                expected_lens.push(0);
                s += 1;
            }
            NativeApiType::F64 => {
                call_args.push(CallValue::F64(f64::from_bits(raw[s])));
                targets.push(None);
                expected_lens.push(0);
                s += 1;
            }
            NativeApiType::Bool => {
                let b = raw[s] as u32;
                if b > 1 {
                    bump_refused(c.host(), id);
                    return Err(Trap::Host(format!("argument `{}` of `{qualified}`: invalid bool value {b}", param.name)));
                }
                call_args.push(CallValue::Bool(b != 0));
                targets.push(None);
                expected_lens.push(0);
                s += 1;
            }
            NativeApiType::Entity => {
                call_args.push(CallValue::Entity(raw[s]));
                targets.push(None);
                expected_lens.push(0);
                s += 1;
            }
            NativeApiType::Str | NativeApiType::Bytes => {
                let (Some(ptr), Some(len)) = (nonneg(raw[s]), nonneg(raw[s + 1])) else {
                    bump_refused(c.host(), id);
                    return Err(Trap::Host(format!("argument `{}` of `{qualified}`: negative pointer or length", param.name)));
                };
                s += 2;
                let data = c.read_bytes(GuestSlice::new(ptr, len)).map_err(|_| {
                    bump_refused(c.host(), id);
                    Trap::Host(format!("argument `{}` of `{qualified}`: {len} bytes at address {ptr} are out of bounds", param.name))
                })?;
                arg_bytes_in = arg_bytes_in.saturating_add(len);
                if matches!(param.ty, NativeApiType::Str) {
                    let text = String::from_utf8(data).map_err(|_| {
                        bump_refused(c.host(), id);
                        Trap::Host(format!("argument `{}` of `{qualified}` is not valid UTF-8", param.name))
                    })?;
                    call_args.push(CallValue::Str(text));
                    targets.push(None);
                } else {
                    arg_bytes_out = arg_bytes_out.saturating_add(len);
                    call_args.push(CallValue::Bytes(data));
                    targets.push(Some(ptr));
                }
                expected_lens.push(len as usize);
            }
            NativeApiType::Struct(sname) => {
                let Some(ptr) = nonneg(raw[s]) else {
                    bump_refused(c.host(), id);
                    return Err(Trap::Host(format!("argument `{}` of `{qualified}`: negative pointer", param.name)));
                };
                s += 1;
                let Some(lay) = find_layout(&descriptor.layouts, sname) else {
                    bump_refused(c.host(), id);
                    return Err(Trap::Host(format!("`{qualified}`: struct `{sname}` has no layout descriptor")));
                };
                let len = u64::from(lay.size);
                let data = c.read_bytes(GuestSlice::new(ptr, len)).map_err(|_| {
                    bump_refused(c.host(), id);
                    Trap::Host(format!("argument `{}` of `{qualified}`: {len} bytes at address {ptr} are out of bounds", param.name))
                })?;
                if let Err(e) = validate_struct_bools(lay, &data) {
                    bump_refused(c.host(), id);
                    return Err(Trap::Host(format!("argument `{}` of `{qualified}`: {e}", param.name)));
                }
                arg_bytes_in = arg_bytes_in.saturating_add(len);
                arg_bytes_out = arg_bytes_out.saturating_add(len);
                call_args.push(CallValue::Struct { layout_hash: lay.layout_hash, bytes: data });
                targets.push(Some(ptr));
                expected_lens.push(lay.size as usize);
            }
        }
    }
    let input_bytes = encode_call_input(&call_args).map_err(|e| {
        bump_refused(c.host(), id);
        Trap::Host(format!("`{qualified}`: {e}"))
    })?;

    // Phase 2: invoke provider and completely validate output before writing anything back.
    let (_written, decoded, wb_bytes) = invoke_provider(
        c.host(),
        id,
        qualified,
        fn_desc,
        &descriptor.layouts,
        &input_bytes,
        arg_bytes_in,
        arg_bytes_out,
        &expected_lens,
        &mut scratch.ext_output,
    )?;

    // Phase 3: write back in ascending parameter index order (left-to-right), then write result.
    for wb in &decoded.writebacks {
        let Some(ptr) = targets.get(wb.param_index() as usize).copied().flatten() else {
            bump_refused(c.host(), id);
            return Err(Trap::Host(format!("`{qualified}`: internal writeback target mismatch")));
        };
        let bytes = match wb {
            Writeback::Bytes { bytes, .. } | Writeback::Struct { bytes, .. } => bytes.as_slice(),
        };
        c.write_bytes(ptr, bytes).map_err(|e| Trap::Host(format!("copying the result of `{qualified}` back: {e}")))?;
    }
    if let Some(slot) = c.host().slot_mut(id)
        && let Some(ext) = slot.external.as_mut()
    {
        ext.stats.arg_bytes_out = ext.stats.arg_bytes_out.saturating_add(wb_bytes);
    }
    if let Some(val) = &decoded.result
        && let Some(raw_res) = scalar_to_raw(val)
        && let Some(out) = r.raw().first_mut()
    {
        *out = raw_res;
    }
    Ok(HostOk::Continue)
}

/// Host function `engine.native.load() -> bool`: loads the calling mod's own approved native part.
pub(crate) fn native_load(c: &mut Caller<'_, ScriptHost>, _a: &Args<'_>, r: &mut Results<'_>) -> Result<HostOk, Trap> {
    let host = c.host();
    let Some(id) = host.current else {
        return Err(Trap::Host("engine.native.load: no calling module".into()));
    };
    let (spec, retained_native) = {
        let Some(slot) = host.slot(id) else {
            return Err(Trap::Host("engine.native.load: calling module is not available".into()));
        };
        let Some(ext) = slot.external.as_ref() else {
            return Err(Trap::Host(format!("module `{}` has no approved native part", slot.name)));
        };
        if ext.provider.is_some() {
            r.set_bool(0, false)?;
            return Ok(HostOk::Continue);
        }
        let retained = slot.package.as_ref().and_then(|p| p.retained.native.clone());
        let spec = ApprovedNativeSpec {
            factory: Arc::clone(&ext.spec.factory),
            mod_id: ext.spec.mod_id.clone(),
            mod_version: ext.spec.mod_version.clone(),
            package_hash: ext.spec.package_hash,
            target: ext.spec.target.clone(),
            approved_library_hash: ext.spec.approved_library_hash,
            platform: ext.spec.platform.clone(),
            descriptor: Arc::clone(&ext.spec.descriptor),
            source_dir: ext.spec.source_dir.clone(),
        };
        (spec, retained)
    };
    let provider = match reprepare_from_spec(&spec, retained_native.as_ref()) {
        Ok(p) => p,
        Err(e) => {
            bump_refused(c.host(), id);
            return Err(Trap::Host(format!("engine.native.load: {e}")));
        }
    };
    let slot = c.host().slot_mut(id).expect("calling module stays in lane");
    let ext = slot.external.as_mut().expect("external spec stays in slot");
    ext.provider = Some(provider);
    r.set_bool(0, true)?;
    Ok(HostOk::Continue)
}

/// Host function `engine.native.unload() -> bool`: drops the calling mod's live native provider.
pub(crate) fn native_unload(c: &mut Caller<'_, ScriptHost>, _a: &Args<'_>, r: &mut Results<'_>) -> Result<HostOk, Trap> {
    let host = c.host();
    let Some(id) = host.current else {
        return Err(Trap::Host("engine.native.unload: no calling module".into()));
    };
    let dropped = host.slot_mut(id).and_then(|s| s.external.as_mut()).and_then(|e| e.provider.take());
    let had = dropped.is_some();
    drop(dropped);
    r.set_bool(0, had)?;
    Ok(HostOk::Continue)
}

/// Host function `engine.native.loaded() -> bool`: reports whether the calling mod's native part is loaded.
pub(crate) fn native_loaded(c: &mut Caller<'_, ScriptHost>, _a: &Args<'_>, r: &mut Results<'_>) -> Result<HostOk, Trap> {
    let loaded = c.host().current.and_then(|id| c.host().slot(id)).and_then(|s| s.external.as_ref()).is_some_and(|e| e.provider.is_some());
    r.set_bool(0, loaded)?;
    Ok(HostOk::Continue)
}

/// Host function `engine.native.call(name: str, input: bytes, output: bytes) -> i64`: calls a
/// symbol on the calling mod's own live native provider using ABI v1 wire frames.
pub(crate) fn native_call(c: &mut Caller<'_, ScriptHost>, a: &Args<'_>, r: &mut Results<'_>) -> Result<HostOk, Trap> {
    let Some(id) = c.host().current else {
        return Err(Trap::Host("engine.native.call: no calling module".into()));
    };
    let started = super::super::provider_stats::start(c.host(), id);
    let result = native_call_inner(c, id, a, r);
    if let Some(started) = started {
        let bytes = if result.is_ok() { (a.bytes(1).map_or(0, |arg| arg.len), r.raw()[0]) } else { (0, 0) };
        super::super::provider_stats::finish(c.host(), id, started, &result, bytes);
    }
    result
}

fn native_call_inner(c: &mut Caller<'_, ScriptHost>, id: ModuleId, a: &Args<'_>, r: &mut Results<'_>) -> Result<HostOk, Trap> {
    let name = c.read_str(a.str(0)?)?;
    let in_slice = a.bytes(1)?;
    let out_slice = a.bytes(2)?;
    let (Some(in_ptr), Some(in_len)) = (nonneg(in_slice.ptr), nonneg(in_slice.len)) else {
        return Err(Trap::Host("engine.native.call: negative input pointer or length".into()));
    };
    let (Some(out_ptr), Some(out_len)) = (nonneg(out_slice.ptr), nonneg(out_slice.len)) else {
        return Err(Trap::Host("engine.native.call: negative output pointer or length".into()));
    };
    let (mod_name, descriptor, fn_idx) = {
        let Some(slot) = c.host().slot(id) else {
            return Err(Trap::Host("engine.native.call: calling module is not available".into()));
        };
        let Some(ext) = slot.external.as_ref() else {
            return Err(Trap::Host(format!("module `{}` has no approved native part", slot.name)));
        };
        let name_owned = slot.name.clone();
        if ext.provider.is_none() {
            bump_refused(c.host(), id);
            return Err(Trap::Host(format!("native provider of module `{name_owned}` is unloaded")));
        }
        let Ok(pos) = ext.fn_map.binary_search_by(|(n, _)| n.as_str().cmp(name.as_str())) else {
            bump_refused(c.host(), id);
            return Err(Trap::Host(format!("module `{name_owned}` has no native symbol `{name}`")));
        };
        (name_owned, Arc::clone(&ext.spec.descriptor), ext.fn_map[pos].1)
    };
    let q = format!("{mod_name}.{name}");
    let fn_desc = &descriptor.functions[fn_idx as usize];
    let input_bytes = c.read_bytes(GuestSlice::new(in_ptr, in_len)).map_err(|_| {
        bump_refused(c.host(), id);
        Trap::Host(format!("`{q}`: input slice ({in_len} bytes at {in_ptr}) is out of bounds"))
    })?;
    // Verify the caller's output slice is valid before invoking the provider.
    c.read_bytes(GuestSlice::new(out_ptr, out_len)).map_err(|_| {
        bump_refused(c.host(), id);
        Trap::Host(format!("`{q}`: output slice ({out_len} bytes at {out_ptr}) is out of bounds"))
    })?;
    let decoded_in = decode_call_input(&input_bytes).map_err(|e| {
        bump_refused(c.host(), id);
        Trap::Host(format!("`{q}`: invalid input frame: {e}"))
    })?;
    let (arg_bytes_in, arg_bytes_out, expected_lens) =
        validate_call_input(fn_desc, &descriptor.layouts, &decoded_in.args).map_err(|e| {
            bump_refused(c.host(), id);
            Trap::Host(format!("`{q}`: {e}"))
        })?;

    let mut scratch = c.host().take_provide_scratch();
    let res = invoke_provider(
        c.host(),
        id,
        &q,
        fn_desc,
        &descriptor.layouts,
        &input_bytes,
        arg_bytes_in,
        arg_bytes_out,
        &expected_lens,
        &mut scratch.ext_output,
    );
    let out_res = match res {
        Ok((written, _decoded, wb_bytes)) => {
            if written as u64 > out_len {
                bump_refused(c.host(), id);
                Err(Trap::Host(format!("`{q}`: output frame ({written} bytes) exceeds caller buffer ({out_len} bytes)")))
            } else {
                c.write_bytes(out_ptr, &scratch.ext_output[..written])
                    .map_err(|e| Trap::Host(format!("copying the output of `{q}` back: {e}")))?;
                if let Some(slot) = c.host().slot_mut(id)
                    && let Some(ext) = slot.external.as_mut()
                {
                    ext.stats.arg_bytes_out = ext.stats.arg_bytes_out.saturating_add(wb_bytes);
                }
                r.set_i64(0, written as i64)?;
                Ok(HostOk::Continue)
            }
        }
        Err(e) => Err(e),
    };
    c.host().return_provide_scratch(scratch);
    out_res
}
