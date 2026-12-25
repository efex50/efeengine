//! Standalone runner for `.buke` programs (design §7).
//!
//! Compiles in standalone mode (`$main: () -> i32`), installs validated [`RuntimeMeta`], enforces
//! capability-denied-by-default limits, executes through `buke_rt::drive_gc`, and shares one
//! output cap across Buke `print` and `std.*`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use buke::abi::{RootMaps, T_STR};
use buke::metadata::RuntimeMeta;
use buke::CompiledBuke;
use buke_rt::{drive_gc, BukeHeap, BukeHost, BukeQuota, BukeStats};
use efevm::api::{ApiIndex, ApiType, HostFn, HostRegistry, RegistryError};
use efevm::{Exit, FiberId, HostOk, Instance, Limits, Trap, ValType};

use crate::host_std::{register_math, register_std, StdEnv, StdHostEnv, StdOptions, MAX_FS_OP_BYTES, MAX_FS_TOTAL_BYTES, MAX_OUTPUT_BYTES};
use crate::num::{low_i32, to_usize};
use crate::prelude::{Host, StdHost};
use crate::run_v2::Outcome;

/// Default instruction budget for standalone Buke programs (design §7.2).
pub const DEFAULT_BUDGET: u64 = 10_000_000;
/// Default linear memory page cap (design §7.2).
pub const DEFAULT_MEMORY_PAGES: u32 = 64;
/// Default heap byte cap (design §7.2).
pub const DEFAULT_HEAP_BYTES: usize = 16 << 20;
/// Default live object cap (design §7.2).
pub const DEFAULT_MAX_OBJECTS: u32 = 262_144;
/// Default string/bytes length cap (design §7.2).
pub const DEFAULT_MAX_STRING_BYTES: usize = 1 << 20;
/// Default list/dict element cap (design §7.2).
pub const DEFAULT_MAX_COLLECTION_LEN: usize = 65_536;
/// Default call depth cap (design §7.2).
pub const DEFAULT_CALL_DEPTH: u32 = 512;
/// Default per-fiber register cap (design §7.2).
pub const DEFAULT_MAX_REGISTERS: u32 = 65_536;

/// Resource limits for standalone Buke execution (design §7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BukeLimits {
    pub budget: u64,
    pub memory_pages: u32,
    pub max_heap_bytes: usize,
    pub max_objects: u32,
    pub max_string_bytes: usize,
    pub max_collection_len: usize,
    pub max_call_depth: u32,
    pub max_registers: u32,
    pub max_output_bytes: usize,
    pub fs_max_op_bytes: usize,
    pub fs_max_total_bytes: u64,
}

impl Default for BukeLimits {
    fn default() -> Self {
        Self {
            budget: DEFAULT_BUDGET,
            memory_pages: DEFAULT_MEMORY_PAGES,
            max_heap_bytes: DEFAULT_HEAP_BYTES,
            max_objects: DEFAULT_MAX_OBJECTS,
            max_string_bytes: DEFAULT_MAX_STRING_BYTES,
            max_collection_len: DEFAULT_MAX_COLLECTION_LEN,
            max_call_depth: DEFAULT_CALL_DEPTH,
            max_registers: DEFAULT_MAX_REGISTERS,
            max_output_bytes: MAX_OUTPUT_BYTES,
            fs_max_op_bytes: MAX_FS_OP_BYTES,
            fs_max_total_bytes: MAX_FS_TOTAL_BYTES,
        }
    }
}

impl BukeLimits {
    pub fn to_vm_limits(&self) -> Limits {
        Limits {
            max_memory_pages: self.memory_pages,
            max_call_depth: self.max_call_depth,
            max_registers: self.max_registers,
            max_fibers: 256,
        }
    }

    pub fn to_heap_quota(&self) -> BukeQuota {
        BukeQuota {
            max_heap_bytes: self.max_heap_bytes,
            max_objects: self.max_objects,
            max_string_bytes: self.max_string_bytes,
            max_collection_len: self.max_collection_len,
        }
    }

    pub fn to_fs_limits(&self) -> crate::host_std::FsLimits {
        crate::host_std::FsLimits { max_op_bytes: self.fs_max_op_bytes, max_total_bytes: self.fs_max_total_bytes }
    }
}

/// CLI/host options shared by `efescript run program.buke` and future `efescript debug` (P14 seam).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BukeRunOptions {
    pub limits: BukeLimits,
    /// Directory capability for `std.fs`. `None` denies all file access.
    pub fs_root: Option<PathBuf>,
    /// Allows `std.read_line` to read process stdin. Always `false` by default and in debug mode.
    pub allow_stdin: bool,
    /// Declaration-only `.efapi`/`.efmod` inputs passed via `--api`.
    pub api_paths: Vec<PathBuf>,
}

/// Host state for standalone Buke runs: combines [`StdEnv`] with a per-module [`BukeHeap`] and
/// validated [`RuntimeMeta`].
pub struct BukeEnv<H: Host> {
    pub std_env: StdEnv<H>,
    heap: Option<BukeHeap>,
    quota: BukeQuota,
    meta: Option<Arc<RuntimeMeta>>,
    roots: Option<Arc<RootMaps>>,
}

impl<H: Host> BukeEnv<H> {
    /// No stdin (EOF), denied `std.fs`, default limits.
    pub fn new(host: H, limits: &BukeLimits) -> Self {
        let std_env = StdEnv::new(host).with_output_cap(limits.max_output_bytes).with_fs_limits(limits.to_fs_limits());
        Self::from_std(std_env, limits)
    }

    /// Reads `std.read_line` from process stdin (only when `--allow-stdin` was requested).
    pub fn with_stdin(host: H, limits: &BukeLimits) -> Self {
        let std_env = StdEnv::with_stdin(host).with_output_cap(limits.max_output_bytes).with_fs_limits(limits.to_fs_limits());
        Self::from_std(std_env, limits)
    }

    /// Reads `std.read_line` from `input` (for tests).
    pub fn with_input(host: H, input: impl Into<Vec<u8>>, limits: &BukeLimits) -> Self {
        let std_env = StdEnv::with_input(host, input).with_output_cap(limits.max_output_bytes).with_fs_limits(limits.to_fs_limits());
        Self::from_std(std_env, limits)
    }

    fn from_std(std_env: StdEnv<H>, limits: &BukeLimits) -> Self {
        Self { std_env, heap: None, quota: limits.to_heap_quota(), meta: None, roots: None }
    }

    /// Installs validated runtime metadata and GC root maps prior to execution.
    pub fn install_metadata(&mut self, meta: Arc<RuntimeMeta>) {
        self.roots = Some(Arc::new(meta.roots.clone()));
        self.meta = Some(meta);
    }

    /// Drains any buffered Buke `print` output into `std_env` under the shared output cap.
    pub fn flush_output(&mut self) {
        let pending = self.heap.as_mut().map(BukeHeap::take_output);
        if let Some(text) = pending {
            if !text.is_empty() {
                self.std_env.write_out(text.as_bytes());
            }
        }
    }

    /// Exit code requested by `std.exit`, if called.
    pub fn exit_code(&self) -> Option<i32> {
        self.std_env.exit_code()
    }

    /// Heap statistics if a heap was created during execution.
    pub fn stats(&self) -> Option<BukeStats> {
        self.heap.as_ref().map(BukeHeap::stats)
    }

    /// Whether combined output was truncated by `max_output_bytes`.
    pub fn is_output_truncated(&self) -> bool {
        self.std_env.is_output_truncated()
    }
}

impl<H: Host> StdHostEnv<H> for BukeEnv<H> {
    fn std_env(&mut self) -> &mut StdEnv<H> {
        &mut self.std_env
    }

    fn flush_buke_output(&mut self) {
        self.flush_output();
    }
}

impl<H: Host> BukeHost for BukeEnv<H> {
    fn buke_heap(&mut self) -> Result<&mut BukeHeap, Trap> {
        Ok(self.heap.get_or_insert_with(|| BukeHeap::new(self.quota)))
    }

    fn buke_heap_ref(&self) -> Option<&BukeHeap> {
        self.heap.as_ref()
    }

    fn buke_roots(&self) -> Option<Arc<RootMaps>> {
        self.roots.clone()
    }

    fn buke_meta(&self) -> Option<Arc<RuntimeMeta>> {
        self.meta.clone()
    }

    fn allow_gc_collect(&self) -> bool {
        true
    }
}

/// Builds the standalone Buke host registry: `buke.*` (with `buke.print` routed directly through
/// `StdEnv`'s shared output cap so output is neither truncated at `buke_rt::OUTPUT_CAP` nor
/// reordered relative to `std.*`), `std`, `std.time`, `std.fs` and `std.math`.
///
/// # Panics
/// Never: all registered names and signatures are fixed and valid.
#[expect(clippy::expect_used, reason = "fixed host registrations for the standalone Buke runner")]
pub fn buke_registry<H: Host + 'static>(opts: &StdOptions) -> HostRegistry<BukeEnv<H>> {
    register_standalone_registry(opts).expect("the standalone Buke registry is statically valid")
}

fn register_standalone_registry<H: Host + 'static>(opts: &StdOptions) -> Result<HostRegistry<BukeEnv<H>>, RegistryError> {
    let mut reg: HostRegistry<BukeEnv<H>> = HostRegistry::new();
    reg.set_game("buke-standalone");
    buke_rt::register(&mut reg)?;
    // Replace `buke.print` so standalone runs enforce the shared 1 MiB cap directly instead of
    // hitting `BukeHeap`'s 64 KiB internal buffer limit before yielding.
    reg.replace(
        HostFn::new(buke_rt::NS, "print")
            .doc("Append `str(a)` and a newline to the program output under the shared output cap.")
            .param("a", ApiType::I64),
        |caller, args, _| {
            let a = args.i64(0)?.cast_unsigned();
            caller.host().flush_output();
            let rem = caller.host().std_env.output_remaining();
            let meta = caller.host().buke_meta();
            if rem == Some(0) {
                let (charge, ok) = {
                    let h = caller.host().buke_heap()?;
                    let _ = h.type_of(a)?;
                    let charge = h.take_charge();
                    let ok = if h.gc_pending() { HostOk::Yield } else { HostOk::Continue };
                    (charge, ok)
                };
                caller.host().std_env.truncate_output();
                caller.charge(charge.saturating_add(1));
                return Ok(ok);
            }
            let (out, charge, ok) = {
                let h = caller.host().buke_heap()?;
                let max_str = h.quota().max_string_bytes;
                let limit = rem.map_or(max_str, |r| max_str.min(r));
                let res = match h.type_of(a) {
                    Ok(T_STR) => {
                        let cap_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
                        match h.str_export_bytes(a, cap_i64) {
                            Ok((bytes, full)) => {
                                let fits = u64::try_from(bytes.len()).unwrap_or(u64::MAX) == full.max(0).cast_unsigned() && full >= 0;
                                if fits {
                                    Ok(Some(bytes))
                                } else {
                                    Ok(None)
                                }
                            }
                            Err(t) => Err(t),
                        }
                    }
                    Ok(_) => match h.repr_limited_with_meta(a, limit, meta.as_deref()) {
                        Ok(s) => Ok(Some(s.into_bytes())),
                        Err(Trap::Host(m)) if m == "buke: string too long" && rem.is_some_and(|r| r < max_str) => Ok(None),
                        Err(t) => Err(t),
                    },
                    Err(t) => Err(t),
                };
                let extra = match &res {
                    Ok(Some(b)) => u64::try_from(b.len()).unwrap_or(u64::MAX) / 64,
                    _ => 0,
                };
                let charge = h.take_charge().saturating_add(extra);
                let ok = if h.gc_pending() { HostOk::Yield } else { HostOk::Continue };
                (res, charge, ok)
            };
            caller.charge(charge);
            match out? {
                Some(bytes) => caller.host().std_env.write_line_out(&bytes),
                None => caller.host().std_env.truncate_output(),
            }
            Ok(ok)
        },
    )?;
    register_std(&mut reg, opts)?;
    register_math(&mut reg)?;
    Ok(reg)
}

/// The standalone Buke API index, optionally merged with declaration-only `--api` indices.
pub fn standalone_api(extra: Option<&ApiIndex>) -> Result<ApiIndex, String> {
    let base = buke_registry::<StdHost>(&StdOptions::default()).index();
    match extra {
        None => Ok(base),
        Some(ext) => ApiIndex::merge(&[&base, ext]).map_err(|e| format!("error: {e}")),
    }
}

/// A compiled standalone Buke program with its source text (shared loader seam for P14 `debug`).
pub struct LoadedBuke {
    pub compiled: CompiledBuke,
    pub source_name: String,
    pub source_text: String,
    pub api: ApiIndex,
}

/// Reads and compiles a `.buke` file from disk in standalone mode (bounded by [`crate::read::MAX_TEXT`]).
pub fn load_buke_path(path: &str, extra_api: Option<&ApiIndex>) -> Result<LoadedBuke, String> {
    let src = crate::read::text(path).map_err(|e| format!("error: {path}: {e}"))?;
    load_buke_source(&src, path, extra_api)
}

/// Compiles Buke source text in standalone mode against the standalone registry index (plus
/// declaration-only `extra_api`, if supplied).
pub fn load_buke_source(src: &str, file_name: &str, extra_api: Option<&ApiIndex>) -> Result<LoadedBuke, String> {
    let api = standalone_api(extra_api)?;
    let compiled = buke::compile_standalone(src, file_name, &api).map_err(|e| format!("{file_name}:\n{e}"))?;
    Ok(LoadedBuke { compiled, source_name: file_name.to_string(), source_text: src.to_string(), api })
}

fn fail(code: i32, msg: String) -> Outcome {
    Outcome { exit_code: code, error: Some(msg) }
}

fn link_report(problems: &[efevm::LinkError]) -> String {
    let mut out = String::from("error: cannot link the module:");
    for p in problems {
        let _ = write!(out, "\n  {p}");
    }
    out
}

/// Runs a loaded standalone Buke program through `$main: () -> i32` with validated metadata and
/// `buke_rt::drive_gc`.
pub fn run_buke<H: Host + 'static>(prog: &LoadedBuke, env: &mut BukeEnv<H>, opts: &BukeRunOptions) -> Outcome {
    let module = &prog.compiled.module;
    let Some(main_idx) = module.export_func("$main") else {
        return fail(2, "error: the module has no exported function `$main`".into());
    };
    let ok_sig = module.func_type(main_idx).is_some_and(|t| t.params.is_empty() && t.results == [ValType::I32]);
    if !ok_sig {
        return fail(2, "error: `$main` must have signature () -> i32".into());
    }
    if module.data().memory.min_pages > opts.limits.memory_pages {
        return fail(
            2,
            format!(
                "error: module requires {} memory pages, exceeding configured limit {}",
                module.data().memory.min_pages,
                opts.limits.memory_pages
            ),
        );
    }
    if let Err(e) = prog.compiled.metadata.validate_for_module(module) {
        return fail(2, format!("error: invalid runtime metadata: {e}"));
    }
    let std_opts = StdOptions { fs_root: opts.fs_root.clone() };
    let imports = buke_registry::<H>(&std_opts).imports();
    let problems = imports.check_module(module);
    if !problems.is_empty() {
        return fail(2, link_report(&problems));
    }
    let mut inst = match Instance::new(module, &imports, opts.limits.to_vm_limits()) {
        Ok(i) => i,
        Err(e) => return fail(2, format!("error: {e}")),
    };
    env.install_metadata(Arc::clone(&prog.compiled.metadata));
    let fiber = match inst.spawn("$main", &[]) {
        Ok(f) => f,
        Err(e) => return fail(2, format!("error: cannot start `$main`: {e}")),
    };
    drive_standalone(prog, &mut inst, fiber, env, opts.limits.budget)
}

/// Execution loop over [`drive_gc`].
///
/// P12 seam: cooperative `await` / task scheduling plugs into the `Exit::Yield` arm (rooting all
/// waiting fibers during GC and cancelling pending tasks when `env.exit_code()` is set).
pub fn drive_standalone<H: Host>(
    prog: &LoadedBuke,
    inst: &mut Instance<BukeEnv<H>>,
    fiber: FiberId,
    env: &mut BukeEnv<H>,
    budget: u64,
) -> Outcome {
    let (exit, _used) = drive_gc(inst, fiber, env, budget, |_| Vec::new());
    env.flush_output();
    match exit {
        Exit::Yield => {
            if let Some(code) = env.exit_code() {
                return Outcome { exit_code: code, error: None };
            }
            fail(3, "error: unexpected yield in standalone mode".into())
        }
        Exit::Done => {
            let code = env.exit_code().unwrap_or_else(|| inst.results(fiber).and_then(|r| r.first()).map_or(0, |v| low_i32(*v)));
            Outcome { exit_code: code, error: None }
        }
        Exit::OutOfBudget => {
            if let Some(code) = env.exit_code() {
                return Outcome { exit_code: code, error: None };
            }
            fail(3, format!("error: instruction budget exhausted ({budget})"))
        }
        Exit::Trap(t) => {
            let bt = inst.backtrace(fiber).map(<[(u32, u32)]>::to_vec).unwrap_or_default();
            fail(3, trap_report(prog, &t, &bt))
        }
    }
}

const HEAD_FRAMES: usize = 16;
const TAIL_FRAMES: usize = 4;

fn func_name(prog: &LoadedBuke, func: u32) -> String {
    prog.compiled.module.data().names.funcs.iter().find(|(i, _)| *i == func).map_or_else(|| format!("f{func}"), |(_, n)| n.clone())
}

fn lookup_line(prog: &LoadedBuke, func: u32, inst: u32) -> Option<(String, u32, u32)> {
    let lines = &prog.compiled.module.data().lines;
    let fl = lines.funcs.iter().find(|f| f.func == func)?;
    let e = fl.entries.iter().filter(|e| e.inst <= inst).max_by_key(|e| e.inst)?;
    let file = lines.files.get(to_usize(e.file))?.clone();
    Some((file, e.line, e.column))
}

fn frame_text(prog: &LoadedBuke, cache: &mut HashMap<String, Option<String>>, func: u32, inst: u32) -> String {
    let name = func_name(prog, func);
    let Some((file, line, col)) = lookup_line(prog, func, inst) else {
        return format!("\n  at {name} (inst {inst})");
    };
    let mut out = format!("\n  at {name} ({file}:{line}:{col})");
    let text = cache.entry(file.clone()).or_insert_with(|| {
        if file == prog.source_name {
            Some(prog.source_text.clone())
        } else {
            std::fs::metadata(&file).ok().filter(std::fs::Metadata::is_file)?;
            crate::read::text(&file).ok()
        }
    });
    let src = text.as_deref().and_then(|t| t.lines().nth(to_usize(line).checked_sub(1)?)).map(str::trim_end);
    if let Some(src) = src {
        let _ = write!(out, "\n{line:>7} | {src}");
    }
    out
}

/// Formats a Buke trap and its traceback with `file:line:column` and source lines.
pub fn trap_report(prog: &LoadedBuke, trap: &Trap, backtrace: &[(u32, u32)]) -> String {
    let mut out = format!("error: trap: {trap}");
    let mut cache = HashMap::new();
    let n = backtrace.len();
    for (i, &(func, inst)) in backtrace.iter().enumerate() {
        let omitted = n.saturating_sub(HEAD_FRAMES.saturating_add(TAIL_FRAMES));
        if omitted > 0 && i >= HEAD_FRAMES && i < n.saturating_sub(TAIL_FRAMES) {
            if i == HEAD_FRAMES {
                let _ = write!(out, "\n  ... {omitted} more frames");
            }
            continue;
        }
        out.push_str(&frame_text(prog, &mut cache, func, inst));
    }
    out
}
