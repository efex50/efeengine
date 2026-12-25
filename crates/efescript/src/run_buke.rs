//! Standalone runner for `.buke` programs (design §7).
//!
//! Compiles in standalone mode (`$main: () -> i32`), installs validated [`RuntimeMeta`], enforces
//! capability-denied-by-default limits, executes through `buke_rt::resume_buke` with a monotonic
//! cooperative-task scheduler (60 Hz logical pacing when timers and frame waiters coexist), and
//! shares one output cap across Buke `print` and `std.*`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use buke::abi::{RootMaps, T_STR};
use buke::metadata::RuntimeMeta;
use buke::CompiledBuke;
use buke_rt::{
    resume_buke, ActiveTask, BukeHeap, BukeHost, BukeQuota, BukeStats, DriveOutcome, ExecutionContext, ReadyItem, Suspend, TaskLimits,
    TaskOwner, TaskState,
};
use efevm::api::{ApiIndex, ApiType, HostFn, HostRegistry, RegistryError};
use efevm::{FiberId, HostOk, Instance, Limits, Trap, ValType};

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
/// Logical 60 Hz frame step used when pacing frame waiters alongside active timers (§8.3).
pub(crate) const FRAME_STEP: Duration = Duration::from_nanos(16_666_667);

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
    tasks: TaskState,
    clock_start: Instant,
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
        Self {
            std_env,
            heap: None,
            quota: limits.to_heap_quota(),
            meta: None,
            roots: None,
            tasks: TaskState::new(TaskLimits::default()),
            clock_start: Instant::now(),
        }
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

    /// Read-only access to the Buke heap (if created).
    pub fn heap(&self) -> Option<&BukeHeap> {
        self.heap.as_ref()
    }

    /// Read-only access to installed runtime metadata (if any).
    pub fn meta(&self) -> Option<&RuntimeMeta> {
        self.meta.as_deref()
    }

    /// Read-only access to cooperative task scheduler state.
    pub fn tasks(&self) -> &TaskState {
        &self.tasks
    }

    /// Mutable access to cooperative task scheduler state.
    pub fn tasks_mut(&mut self) -> &mut TaskState {
        &mut self.tasks
    }

    /// Monotonic clock origin installed when preparing the instance.
    pub fn clock_start(&self) -> Instant {
        self.clock_start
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

    fn buke_tasks(&mut self) -> Option<&mut TaskState> {
        Some(&mut self.tasks)
    }

    fn buke_tasks_ref(&self) -> Option<&TaskState> {
        Some(&self.tasks)
    }

    fn buke_now(&self) -> f64 {
        self.clock_start.elapsed().as_secs_f64()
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
    // Wire `std.exit` into `Suspend::Exit` so `resume_buke` handles GC-then-exit atomically and
    // cancels every remaining cooperative task immediately.
    reg.replace(
        HostFn::new("std", "exit").doc("Stop the program with exit code `code`.").param("code", ApiType::I32),
        |caller, args, _| {
            let code = args.i32(0)?;
            caller.host().std_env().set_exit_code(code);
            if let Some(tasks) = caller.host().buke_tasks() {
                tasks.set_suspend(Suspend::Exit(code))?;
            }
            Ok(HostOk::Yield)
        },
    )?;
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

pub(crate) fn fail(code: i32, msg: String) -> Outcome {
    Outcome { exit_code: code, error: Some(msg) }
}

fn link_report(problems: &[efevm::LinkError]) -> String {
    let mut out = String::from("error: cannot link the module:");
    for p in problems {
        let _ = write!(out, "\n  {p}");
    }
    out
}

/// Validates, links, installs metadata and spawns `$main: () -> i32` without executing it.
/// Shared by [`run_buke`] and the Buke debugger so both observe identical setup and limits.
pub fn buke_prepare_instance<H: Host + 'static>(
    prog: &LoadedBuke,
    env: &mut BukeEnv<H>,
    opts: &BukeRunOptions,
) -> Result<(Instance<BukeEnv<H>>, FiberId), Outcome> {
    let module = &prog.compiled.module;
    let Some(main_idx) = module.export_func("$main") else {
        return Err(fail(2, "error: the module has no exported function `$main`".into()));
    };
    let ok_sig = module.func_type(main_idx).is_some_and(|t| t.params.is_empty() && t.results == [ValType::I32]);
    if !ok_sig {
        return Err(fail(2, "error: `$main` must have signature () -> i32".into()));
    }
    if module.data().memory.min_pages > opts.limits.memory_pages {
        return Err(fail(
            2,
            format!(
                "error: module requires {} memory pages, exceeding configured limit {}",
                module.data().memory.min_pages,
                opts.limits.memory_pages
            ),
        ));
    }
    if let Err(e) = prog.compiled.metadata.validate_for_module(module) {
        return Err(fail(2, format!("error: invalid runtime metadata: {e}")));
    }
    let std_opts = StdOptions { fs_root: opts.fs_root.clone() };
    let imports = buke_registry::<H>(&std_opts).imports();
    let problems = imports.check_module(module);
    if !problems.is_empty() {
        return Err(fail(2, link_report(&problems)));
    }
    let mut inst = Instance::new(module, &imports, opts.limits.to_vm_limits()).map_err(|e| fail(2, format!("error: {e}")))?;
    env.tasks.clear();
    env.clock_start = Instant::now();
    env.install_metadata(Arc::clone(&prog.compiled.metadata));
    let fiber = inst.spawn("$main", &[]).map_err(|e| fail(2, format!("error: cannot start `$main`: {e}")))?;
    Ok((inst, fiber))
}

/// Runs a loaded standalone Buke program through `$main: () -> i32` with validated metadata and
/// `buke_rt::drive_gc`.
pub fn run_buke<H: Host + 'static>(prog: &LoadedBuke, env: &mut BukeEnv<H>, opts: &BukeRunOptions) -> Outcome {
    run_buke_metered(prog, env, opts).0
}

/// Like [`run_buke`], also returning the total instruction/host/GC budget units consumed.
pub fn run_buke_metered<H: Host + 'static>(prog: &LoadedBuke, env: &mut BukeEnv<H>, opts: &BukeRunOptions) -> (Outcome, u64) {
    let (mut inst, fiber) = match buke_prepare_instance(prog, env, opts) {
        Ok(pair) => pair,
        Err(outcome) => return (outcome, 0),
    };
    drive_standalone_metered(prog, &mut inst, fiber, env, opts.limits.budget)
}

pub(crate) fn sleep_until(start: Instant, deadline_secs: f64) {
    let Ok(target) = Duration::try_from_secs_f64(deadline_secs) else {
        return;
    };
    while let Some(rem) = target.checked_sub(start.elapsed()) {
        if rem.is_zero() {
            break;
        }
        std::thread::sleep(rem);
    }
}

fn handle_outcome<H: Host>(
    prog: &LoadedBuke,
    inst: &mut Instance<BukeEnv<H>>,
    env: &mut BukeEnv<H>,
    is_main: bool,
    outcome: DriveOutcome,
    budget: u64,
    main_exit: &mut Option<i32>,
) -> Option<Outcome> {
    match outcome {
        DriveOutcome::Done(vals) => {
            if is_main {
                *main_exit = Some(vals.first().map_or(0, |v| low_i32(*v)));
            }
            None
        }
        DriveOutcome::Waiting(w) => {
            env.tasks.push_waiter(w);
            None
        }
        DriveOutcome::Exit(code) => {
            env.tasks.cancel_all(inst);
            Some(Outcome { exit_code: code, error: None })
        }
        DriveOutcome::UnrecognizedYield => {
            env.tasks.cancel_all(inst);
            if let Some(code) = env.exit_code() {
                return Some(Outcome { exit_code: code, error: None });
            }
            Some(fail(3, "error: unexpected yield in standalone mode".into()))
        }
        DriveOutcome::OutOfBudget => {
            env.tasks.cancel_all(inst);
            if let Some(code) = env.exit_code() {
                return Some(Outcome { exit_code: code, error: None });
            }
            Some(fail(3, format!("error: instruction budget exhausted ({budget})")))
        }
        DriveOutcome::Trap(t, bt) => {
            env.tasks.cancel_all(inst);
            Some(fail(3, trap_report(prog, &t, &bt)))
        }
        DriveOutcome::TaskLimit(msg) => {
            env.tasks.cancel_all(inst);
            Some(fail(3, format!("error: task limit: {msg}")))
        }
    }
}

/// Execution loop over [`resume_buke`]: treats `$main` as a cooperative task, drives all waiting
/// fibers and queued spawns with a real monotonic clock under one shared instruction budget, and
/// stops immediately when `std.exit`, a trap, or budget exhaustion occurs.
pub fn drive_standalone<H: Host>(
    prog: &LoadedBuke,
    inst: &mut Instance<BukeEnv<H>>,
    fiber: FiberId,
    env: &mut BukeEnv<H>,
    budget: u64,
) -> Outcome {
    drive_standalone_metered(prog, inst, fiber, env, budget).0
}

/// Like [`drive_standalone`], also returning the total instruction/host/GC budget units consumed.
pub fn drive_standalone_metered<H: Host>(
    prog: &LoadedBuke,
    inst: &mut Instance<BukeEnv<H>>,
    fiber: FiberId,
    env: &mut BukeEnv<H>,
    budget: u64,
) -> (Outcome, u64) {
    let uses_tasks = env.meta.as_ref().is_some_and(|m| m.task_dispatcher.is_some());
    let mut remaining = budget;
    let mut main_exit: Option<i32> = None;

    let main_seq = env.tasks.reserve_sequence().unwrap_or(0);
    let main_ctx = if uses_tasks { ExecutionContext::task(TaskOwner::Module) } else { ExecutionContext::sync_none() };
    let prev_ctx = env.tasks.replace_context(main_ctx);
    let prev_active = env.tasks.replace_active(Some(ActiveTask { owner: TaskOwner::Module, sequence: main_seq, is_task: uses_tasks }));
    let (outcome, spent) = resume_buke(inst, fiber, env, remaining, |_| Vec::new());
    env.flush_output();
    env.tasks.replace_active(prev_active);
    env.tasks.restore_context(prev_ctx);
    remaining = remaining.saturating_sub(spent);
    if let Some(done) = handle_outcome(prog, inst, env, true, outcome, budget, &mut main_exit) {
        return (done, budget.saturating_sub(remaining));
    }

    while env.tasks.has_work() {
        if remaining == 0 {
            env.tasks.cancel_all(inst);
            return (fail(3, format!("error: instruction budget exhausted ({budget})")), budget);
        }
        env.tasks.advance_tick();
        let now = env.clock_start.elapsed().as_secs_f64();
        env.tasks.prepare_ready_batch(now);
        if env.tasks.ready_count() == 0 {
            let Some(deadline) = env.tasks.next_deadline() else {
                env.tasks.cancel_all(inst);
                return (fail(3, "error: task scheduler stalled with no wake deadline".into()), budget.saturating_sub(remaining));
            };
            sleep_until(env.clock_start, deadline);
            let now = env.clock_start.elapsed().as_secs_f64();
            env.tasks.prepare_ready_batch(now);
        }

        let max_resumes = env.tasks.limits.max_resumes_per_frame;
        let mut resumed = 0usize;
        while resumed < max_resumes {
            if remaining == 0 {
                env.tasks.cancel_all(inst);
                return (fail(3, format!("error: instruction budget exhausted ({budget})")), budget);
            }
            let Some(item) = env.tasks.pop_ready() else { break };
            let dispatcher = env.meta.as_ref().and_then(|m| m.task_dispatcher);
            let (task_fiber, owner, seq) = match item {
                ReadyItem::Fiber(w) => (w.fiber, w.owner, w.sequence),
                ReadyItem::Spawn(s) => {
                    let Some(disp) = dispatcher else {
                        env.tasks.cancel_all(inst);
                        return (fail(3, "error: missing `$task` dispatcher in runtime metadata".into()), budget.saturating_sub(remaining));
                    };
                    match inst.spawn_func(disp, &[s.callable, s.argv]) {
                        Ok(f) => (f, s.owner, s.sequence),
                        Err(e) => {
                            env.tasks.cancel_all(inst);
                            return (fail(3, format!("error: cannot start task: {e}")), budget.saturating_sub(remaining));
                        }
                    }
                }
            };
            let prev_ctx = env.tasks.replace_context(ExecutionContext::task(owner.clone()));
            let prev_active = env.tasks.replace_active(Some(ActiveTask { owner, sequence: seq, is_task: true }));
            let (outcome, spent) = resume_buke(inst, task_fiber, env, remaining, |_| Vec::new());
            env.flush_output();
            env.tasks.replace_active(prev_active);
            env.tasks.restore_context(prev_ctx);
            remaining = remaining.saturating_sub(spent);
            resumed = resumed.saturating_add(1);
            if let Some(done) = handle_outcome(prog, inst, env, task_fiber == fiber, outcome, budget, &mut main_exit) {
                return (done, budget.saturating_sub(remaining));
            }
        }
        env.tasks.defer_remaining_ready();
        // Pace logical ticks at 60 Hz only when frame/spawn work runs alongside an active timer.
        if env.tasks.has_non_time_work() {
            if let Some(deadline) = env.tasks.next_deadline() {
                if let Ok(target) = Duration::try_from_secs_f64(deadline) {
                    let elapsed = env.clock_start.elapsed();
                    if target > elapsed {
                        sleep_until(env.clock_start, elapsed.saturating_add(FRAME_STEP).min(target).as_secs_f64());
                    }
                }
            }
        }
    }

    (Outcome { exit_code: env.exit_code().or(main_exit).unwrap_or(0), error: None }, budget.saturating_sub(remaining))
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
