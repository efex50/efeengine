//! Source-level debugger adapter for standalone `.buke` programs (design §9).
//!
//! Executes strictly through [`Instance::step_units`] against the runner's remaining instruction
//! budget so program output, heap reachability, budget consumption and task scheduling order match
//! `efescript run program.buke`. GC yields run transparently without spurious pauses, inspection
//! pauses never collect, and suspended tasks stay frozen until the active task reaches a mapped
//! wait suspension or completion.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Result as IoResult, Write};
use std::time::Duration;

use buke::metadata::DebugInfo;
use buke_rt::{
    gc_at_yield, ActiveTask, BukeHeap, ExecutionContext, ReadyItem, Suspend, TaskLimits, TaskOwner, TaskState, WaitingFiber, Wake,
};
use efevm::{FiberId, FrameView, Instance};

use crate::debugger::inspect::frame_query_pc;
use crate::debugger::MAX_COMMAND;
use crate::host::Host;
use crate::num::{low_i32, to_usize};
use crate::run_buke::{buke_prepare_instance, fail, sleep_until, trap_report, BukeEnv, BukeRunOptions, LoadedBuke, FRAME_STEP};
use crate::run_v2::Outcome;

/// One line or function breakpoint (a single line may cover multiple executable functions).
#[derive(Clone, Debug)]
pub(super) struct BukeBreakpoint {
    pub id: u32,
    pub targets: Vec<(u32, u32)>,
}

/// Lifecycle state of one known task fiber (mirrors scheduler transitions without touching `TaskState`).
#[derive(Clone, Debug)]
pub(super) enum TaskPhase {
    Active,
    Ready { wake: Option<Wake>, deferred: bool },
    Waiting { wake: Wake, deferred: bool },
}

/// Metadata retained by the debugger for one live task fiber.
#[derive(Clone, Debug)]
pub(super) struct TaskRecord {
    pub seq: u64,
    pub fiber: FiberId,
    pub is_main: bool,
    pub status: TaskPhase,
}

/// Currently executing task fiber (paused between single instructions).
/// Holds the caller's saved scheduler context so `perm_stack` persists across steps,
/// inspection pauses and transparent GC yields until the task turn ends.
pub(super) struct ActiveRun {
    pub seq: u64,
    pub fiber: FiberId,
    pub prev_ctx: ExecutionContext,
    pub prev_active: Option<ActiveTask>,
}

/// Outcome of one interpreter instruction step.
pub(super) enum StepResult {
    Stepped { _gc_yield: bool },
    TaskChanged,
    Ended,
}

/// Outcome of executing a line-stepping or continue command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RunStop {
    Paused,
    Breakpoint,
    Ended,
}

/// One resolved activation entry for `bt` / `frame`.
#[derive(Clone, Debug)]
pub(super) struct DisplayFrame {
    /// Zero-based index from the outermost activation in `Instance::fiber_frames`.
    pub outer_index: usize,
    pub func: u32,
    pub query_pc: u32,
    pub synthetic: bool,
    pub name: String,
}

/// Source-level line debugger for standalone `.buke` programs.
pub struct BukeDebugger<H: Host + 'static> {
    pub(super) prog: LoadedBuke,
    pub(super) inst: Instance<BukeEnv<H>>,
    pub(super) main_fiber: FiberId,
    pub(super) main_exit: Option<i32>,
    pub(super) budget: u64,
    pub(super) remaining_budget: u64,
    pub(super) active: Option<ActiveRun>,
    pub(super) task_records: BTreeMap<u64, TaskRecord>,
    pub(super) selected_task: Option<u64>,
    pub(super) selected_frame: usize,
    pub(super) breakpoints: Vec<BukeBreakpoint>,
    pub(super) next_bp_id: u32,
    pub(super) in_batch: bool,
    pub(super) batch_resumed: usize,
    pub(super) ended: bool,
    pub(super) outcome: Option<Outcome>,
    pub(super) source_cache: HashMap<String, Option<String>>,
}

impl<H: Host + 'static> BukeDebugger<H> {
    /// Prepares a standalone `.buke` program identically to `run_buke` and pauses before executing
    /// the first instruction of `$main`.
    pub fn new(prog: LoadedBuke, env: &mut BukeEnv<H>, opts: &BukeRunOptions) -> Result<Self, Outcome> {
        let (mut inst, main_fiber) = buke_prepare_instance(&prog, env, opts)?;
        // `step_units` always runs the interpreter; dropping any backend makes that explicit.
        inst.set_backend(None);
        let uses_tasks = env.meta().is_some_and(|m| m.task_dispatcher.is_some());
        let main_seq = env.tasks_mut().reserve_sequence().unwrap_or(0);
        let main_ctx = if uses_tasks { ExecutionContext::task(TaskOwner::Module) } else { ExecutionContext::sync_none() };
        let prev_ctx = env.tasks_mut().replace_context(main_ctx);
        let prev_active =
            env.tasks_mut().replace_active(Some(ActiveTask { owner: TaskOwner::Module, sequence: main_seq, is_task: uses_tasks }));
        let mut task_records = BTreeMap::new();
        task_records.insert(main_seq, TaskRecord { seq: main_seq, fiber: main_fiber, is_main: true, status: TaskPhase::Active });
        let mut source_cache = HashMap::new();
        source_cache.insert(prog.source_name.clone(), Some(prog.source_text.clone()));
        Ok(Self {
            prog,
            inst,
            main_fiber,
            main_exit: None,
            budget: opts.limits.budget,
            remaining_budget: opts.limits.budget,
            active: Some(ActiveRun { seq: main_seq, fiber: main_fiber, prev_ctx, prev_active }),
            task_records,
            selected_task: Some(main_seq),
            selected_frame: 0,
            breakpoints: Vec::new(),
            next_bp_id: 1,
            in_batch: false,
            batch_resumed: 0,
            ended: false,
            outcome: None,
            source_cache,
        })
    }

    /// Configured total instruction budget for this debug session.
    pub fn budget(&self) -> u64 {
        self.budget
    }

    /// Remaining instruction budget.
    pub fn remaining_budget(&self) -> u64 {
        self.remaining_budget
    }

    /// Total budget units consumed so far (matches `run_buke_metered`).
    pub fn used_budget(&self) -> u64 {
        self.budget.saturating_sub(self.remaining_budget)
    }

    /// Whether the debugged program has finished, exited, trapped or exhausted its budget.
    pub fn is_ended(&self) -> bool {
        self.ended
    }

    /// Final execution outcome once the program has ended (or `None` if stopped via `quit`/EOF).
    pub fn outcome(&self) -> Option<&Outcome> {
        self.outcome.as_ref()
    }

    /// Read-only access to the underlying VM instance.
    pub fn instance(&self) -> &Instance<BukeEnv<H>> {
        &self.inst
    }

    /// Read-only access to the loaded program and metadata.
    pub fn loaded(&self) -> &LoadedBuke {
        &self.prog
    }

    /// Executes one debugger command line, writing output to `out`.
    /// Returns `false` after `quit` or when the program has ended.
    pub fn command(&mut self, line: &str, env: &mut BukeEnv<H>, out: &mut dyn Write) -> IoResult<bool> {
        self.dispatch_command(line, env, out)
    }

    /// Reads debugger commands from `input` until `quit`, EOF or program end, printing `(efdb) `
    /// before each prompt. Overlong or invalid UTF-8 lines are rejected cleanly without panicking.
    pub fn run_script(&mut self, env: &mut BukeEnv<H>, input: &mut dyn BufRead, out: &mut dyn Write) -> IoResult<()> {
        while !self.ended {
            write!(out, "(efdb) ")?;
            out.flush()?;
            let mut bytes = Vec::new();
            if std::io::Read::take(&mut *input, MAX_COMMAND).read_until(b'\n', &mut bytes)? == 0 {
                break;
            }
            if !bytes.ends_with(b"\n") && u64::try_from(bytes.len()) == Ok(MAX_COMMAND) {
                input.skip_until(b'\n')?;
                writeln!(out, "command line too long")?;
                continue;
            }
            let Ok(line) = String::from_utf8(bytes) else {
                writeln!(out, "invalid UTF-8 command")?;
                continue;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !self.command(trimmed, env, out)? {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn debug_info(&self) -> &DebugInfo {
        &self.prog.compiled.debug
    }

    pub(super) fn func_name(&self, func: u32) -> String {
        if let Some(f) = self.debug_info().function(func) {
            return f.name.clone();
        }
        let data = self.prog.compiled.module.data();
        data.names.funcs.iter().find(|(i, _)| *i == func).map_or_else(
            || data.imports.get(to_usize(func)).map_or_else(|| format!("f{func}"), |imp| format!("{}.{}", imp.namespace, imp.name)),
            |(_, n)| n.clone(),
        )
    }

    pub(super) fn is_synthetic(&self, func: u32) -> bool {
        self.debug_info().function(func).is_none_or(|f| f.synthetic)
    }

    pub(super) fn is_user_stmt(&self, func: u32, pc: u32) -> bool {
        self.debug_info().function(func).is_some_and(|f| !f.synthetic && f.stmts.iter().any(|s| s.pc == pc))
    }

    pub(super) fn is_breakpoint(&self, loc: (u32, u32)) -> bool {
        self.breakpoints.iter().any(|bp| bp.targets.contains(&loc))
    }

    pub(super) fn lookup_line(&self, func: u32, inst: u32) -> Option<(String, u32, u32)> {
        let lines = &self.prog.compiled.module.data().lines;
        let fl = lines.funcs.iter().find(|f| f.func == func)?;
        let e = fl.entries.iter().filter(|e| e.inst <= inst).max_by_key(|e| e.inst)?;
        let file = lines.files.get(to_usize(e.file))?.clone();
        Some((file, e.line, e.column))
    }

    pub(super) fn read_source_text(&mut self, file: &str) -> Option<&str> {
        if !self.source_cache.contains_key(file) {
            let loaded = std::fs::metadata(file).ok().filter(std::fs::Metadata::is_file).and_then(|_| crate::read::text(file).ok());
            self.source_cache.insert(file.to_string(), loaded);
        }
        self.source_cache.get(file).and_then(Option::as_deref)
    }

    pub(super) fn active_location(&self) -> Option<(u32, u32)> {
        self.active.as_ref().and_then(|a| self.inst.fiber_location(a.fiber))
    }

    pub(super) fn active_depth(&self) -> Option<usize> {
        self.active.as_ref().and_then(|a| self.inst.fiber_frames(a.fiber).map(|fs| fs.len()))
    }

    pub(super) fn selected_fiber(&self) -> Option<(u64, FiberId)> {
        let seq = self.selected_task.or_else(|| self.active.as_ref().map(|a| a.seq))?;
        let rec = self.task_records.get(&seq)?;
        Some((seq, rec.fiber))
    }

    /// A suspended fiber stands after the call it waits in, so its position is that call, as it is
    /// for the callers of a running one.
    fn is_running(&self, fiber: FiberId) -> bool {
        self.active.as_ref().is_some_and(|a| a.fiber == fiber)
    }

    pub(super) fn display_frames(&self, fiber: FiberId, include_synthetic: bool) -> Vec<DisplayFrame> {
        let Some(frames) = self.inst.fiber_frames(fiber) else {
            return Vec::new();
        };
        let total = frames.len();
        let running = self.is_running(fiber);
        let mut out = Vec::new();
        for (outer_index, fr) in frames.iter().enumerate().rev() {
            let is_innermost = outer_index.saturating_add(1) == total;
            let synthetic = self.is_synthetic(fr.func);
            if !include_synthetic && synthetic {
                continue;
            }
            out.push(DisplayFrame {
                outer_index,
                func: fr.func,
                query_pc: frame_query_pc(fr, is_innermost && running),
                synthetic,
                name: self.func_name(fr.func),
            });
        }
        out
    }

    /// Resolves the currently selected frame of `fiber`, falling back to synthetic frames only
    /// when the activation stack contains no user frames at all.
    pub(super) fn resolve_selected_frame<'a>(
        &self,
        fiber: FiberId,
        frames: &'a [FrameView<'a>],
    ) -> Option<(DisplayFrame, &'a FrameView<'a>)> {
        let total = frames.len();
        if total == 0 {
            return None;
        }
        let user_indices: Vec<usize> =
            frames.iter().enumerate().rev().filter(|(_, f)| !self.is_synthetic(f.func)).map(|(i, _)| i).collect();
        let all_indices: Vec<usize> = (0..total).rev().collect();
        let list = if user_indices.is_empty() { &all_indices } else { &user_indices };
        let outer_index = list.get(self.selected_frame).or_else(|| list.first()).copied()?;
        let fv = frames.get(outer_index)?;
        let is_innermost = outer_index.saturating_add(1) == total;
        let df = DisplayFrame {
            outer_index,
            func: fv.func,
            query_pc: frame_query_pc(fv, is_innermost && self.is_running(fiber)),
            synthetic: self.is_synthetic(fv.func),
            name: self.func_name(fv.func),
        };
        Some((df, fv))
    }

    pub(super) fn collect_globals(&self) -> Vec<u64> {
        let n = self.prog.compiled.module.data().globals.len();
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let val = u32::try_from(i).ok().and_then(|idx| self.inst.global(idx)).unwrap_or(0);
            out.push(val);
        }
        out
    }

    /// Executes exactly one interpreter instruction on the active task, handling GC yields
    /// transparently and mirroring scheduler state transitions on waits, exits and completions.
    pub(super) fn step_once(&mut self, env: &mut BukeEnv<H>) -> StepResult {
        if self.ended {
            return StepResult::Ended;
        }
        let Some(active) = self.active.take() else {
            return StepResult::TaskChanged;
        };
        if self.remaining_budget == 0 {
            self.active = Some(active);
            self.finish_budget_exhausted(env);
            return StepResult::Ended;
        }
        let prev_remaining = self.remaining_budget;
        let (exit, mut units) = self.inst.step_units(active.fiber, env);
        env.flush_output();

        match exit {
            efevm::Exit::Yield => {
                let suspend = env.tasks_mut().take_suspend();
                let gc_pending = env.heap().is_some_and(BukeHeap::gc_pending);
                if gc_pending {
                    if let Some(cost) = gc_at_yield(&self.inst, active.fiber, env, |_| Vec::new()) {
                        units = units.saturating_add(cost);
                    }
                }
                self.remaining_budget = self.remaining_budget.saturating_sub(units);
                match suspend {
                    Some(Suspend::Exit(code)) => {
                        self.end_active_turn(env, active);
                        self.cancel_all(env);
                        self.finish_outcome(Outcome { exit_code: code, error: None });
                        StepResult::Ended
                    }
                    Some(Suspend::Wait(wake)) => {
                        if units > prev_remaining {
                            self.end_active_turn(env, active);
                            self.finish_budget_exhausted(env);
                            return StepResult::Ended;
                        }
                        match build_waiter(&self.inst, active.fiber, wake, active.seq, env.tasks()) {
                            Ok(waiter) => {
                                env.tasks_mut().push_waiter(waiter);
                                if let Some(rec) = self.task_records.get_mut(&active.seq) {
                                    rec.status = TaskPhase::Waiting { wake, deferred: false };
                                }
                                env.tasks_mut().replace_active(active.prev_active);
                                env.tasks_mut().restore_context(active.prev_ctx);
                                StepResult::TaskChanged
                            }
                            Err(msg) => {
                                self.end_active_turn(env, active);
                                self.cancel_all(env);
                                self.finish_outcome(fail(3, format!("error: task limit: {msg}")));
                                StepResult::Ended
                            }
                        }
                    }
                    Some(Suspend::Gc) | None => {
                        if !gc_pending {
                            self.end_active_turn(env, active);
                            self.cancel_all(env);
                            let outcome = env.exit_code().map_or_else(
                                || fail(3, "error: unexpected yield in standalone mode".into()),
                                |code| Outcome { exit_code: code, error: None },
                            );
                            self.finish_outcome(outcome);
                            return StepResult::Ended;
                        }
                        if self.remaining_budget == 0 {
                            self.end_active_turn(env, active);
                            self.finish_budget_exhausted(env);
                            return StepResult::Ended;
                        }
                        self.active = Some(active);
                        StepResult::Stepped { _gc_yield: true }
                    }
                }
            }
            efevm::Exit::Done => {
                if units > prev_remaining {
                    self.end_active_turn(env, active);
                    self.finish_budget_exhausted(env);
                    return StepResult::Ended;
                }
                self.remaining_budget = self.remaining_budget.saturating_sub(units);
                if active.fiber == self.main_fiber {
                    self.main_exit = Some(self.inst.results(active.fiber).and_then(|v| v.first()).map_or(0, |v| low_i32(*v)));
                }
                self.end_active_turn(env, active);
                StepResult::TaskChanged
            }
            efevm::Exit::Trap(trap) => {
                self.remaining_budget = self.remaining_budget.saturating_sub(units);
                let bt: Vec<(u32, u32)> = self.inst.backtrace(active.fiber).map(<[(u32, u32)]>::to_vec).unwrap_or_default();
                self.end_active_turn(env, active);
                self.cancel_all(env);
                self.finish_outcome(fail(3, trap_report(&self.prog, &trap, &bt)));
                StepResult::Ended
            }
            efevm::Exit::OutOfBudget => {
                // `step_units` reports a completed single instruction as `Exit::OutOfBudget` (design §9.3).
                if units > prev_remaining {
                    self.end_active_turn(env, active);
                    self.finish_budget_exhausted(env);
                    return StepResult::Ended;
                }
                self.remaining_budget = self.remaining_budget.saturating_sub(units);
                self.active = Some(active);
                StepResult::Stepped { _gc_yield: false }
            }
        }
    }

    /// Advances the cooperative scheduler identically to `drive_standalone` when no task is active.
    /// Returns `true` when an active task is ready to step, or `false` when the program has ended.
    pub(super) fn ensure_active_task(&mut self, env: &mut BukeEnv<H>) -> bool {
        if self.ended {
            return false;
        }
        if self.active.is_some() {
            return true;
        }
        loop {
            if self.in_batch {
                let max_resumes = env.tasks().limits.max_resumes_per_frame;
                if self.batch_resumed < max_resumes {
                    if self.remaining_budget == 0 {
                        self.finish_budget_exhausted(env);
                        return false;
                    }
                    if let Some(item) = env.tasks_mut().pop_ready() {
                        self.batch_resumed = self.batch_resumed.saturating_add(1);
                        let dispatcher = env.meta().and_then(|m| m.task_dispatcher);
                        let (fiber, owner, seq) = match item {
                            ReadyItem::Fiber(w) => (w.fiber, w.owner, w.sequence),
                            ReadyItem::Spawn(s) => {
                                let Some(disp) = dispatcher else {
                                    self.cancel_all(env);
                                    self.finish_outcome(fail(3, "error: missing `$task` dispatcher in runtime metadata".into()));
                                    return false;
                                };
                                match self.inst.spawn_func(disp, &[s.callable, s.argv]) {
                                    Ok(f) => (f, s.owner, s.sequence),
                                    Err(e) => {
                                        self.cancel_all(env);
                                        self.finish_outcome(fail(3, format!("error: cannot start task: {e}")));
                                        return false;
                                    }
                                }
                            }
                        };
                        // Clear stale suspend flags and install context once per task turn (matches `resume_buke`).
                        let _ = env.tasks_mut().take_suspend();
                        let prev_ctx = env.tasks_mut().replace_context(ExecutionContext::task(owner.clone()));
                        let prev_active = env.tasks_mut().replace_active(Some(ActiveTask { owner, sequence: seq, is_task: true }));
                        self.task_records
                            .insert(seq, TaskRecord { seq, fiber, is_main: fiber == self.main_fiber, status: TaskPhase::Active });
                        self.active = Some(ActiveRun { seq, fiber, prev_ctx, prev_active });
                        self.selected_task = Some(seq);
                        self.selected_frame = 0;
                        return true;
                    }
                }
                env.tasks_mut().defer_remaining_ready();
                self.mark_deferred_tasks(env.tasks().tick());
                self.in_batch = false;
                self.batch_resumed = 0;
                if env.tasks().has_non_time_work() {
                    if let Some(deadline) = env.tasks().next_deadline() {
                        if let Ok(target) = Duration::try_from_secs_f64(deadline) {
                            let elapsed = env.clock_start().elapsed();
                            if target > elapsed {
                                sleep_until(env.clock_start(), elapsed.saturating_add(FRAME_STEP).min(target).as_secs_f64());
                            }
                        }
                    }
                }
            }

            if !env.tasks().has_work() {
                let code = env.exit_code().or(self.main_exit).unwrap_or(0);
                self.finish_outcome(Outcome { exit_code: code, error: None });
                return false;
            }
            if self.remaining_budget == 0 {
                self.finish_budget_exhausted(env);
                return false;
            }
            env.tasks_mut().advance_tick();
            let now = env.clock_start().elapsed().as_secs_f64();
            env.tasks_mut().prepare_ready_batch(now);
            self.mark_ready_tasks(env.tasks().tick(), now);
            if env.tasks().ready_count() == 0 {
                let Some(deadline) = env.tasks().next_deadline() else {
                    self.cancel_all(env);
                    self.finish_outcome(fail(3, "error: task scheduler stalled with no wake deadline".into()));
                    return false;
                };
                sleep_until(env.clock_start(), deadline);
                let now = env.clock_start().elapsed().as_secs_f64();
                env.tasks_mut().prepare_ready_batch(now);
                self.mark_ready_tasks(env.tasks().tick(), now);
            }
            self.in_batch = true;
            self.batch_resumed = 0;
        }
    }

    pub(super) fn cancel_all(&mut self, env: &mut BukeEnv<H>) {
        if let Some(active) = self.active.take() {
            self.end_active_turn(env, active);
        }
        env.tasks_mut().cancel_all(&mut self.inst);
        self.task_records.clear();
    }

    fn end_active_turn(&mut self, env: &mut BukeEnv<H>, active: ActiveRun) {
        self.inst.remove_fiber(active.fiber);
        self.task_records.remove(&active.seq);
        env.tasks_mut().replace_active(active.prev_active);
        env.tasks_mut().restore_context(active.prev_ctx);
    }

    fn finish_budget_exhausted(&mut self, env: &mut BukeEnv<H>) {
        self.remaining_budget = 0;
        self.cancel_all(env);
        if let Some(code) = env.exit_code() {
            self.finish_outcome(Outcome { exit_code: code, error: None });
        } else {
            self.finish_outcome(fail(3, format!("error: instruction budget exhausted ({})", self.budget)));
        }
    }

    fn finish_outcome(&mut self, outcome: Outcome) {
        self.ended = true;
        self.outcome = Some(outcome);
    }

    fn mark_ready_tasks(&mut self, tick: u64, now: f64) {
        for rec in self.task_records.values_mut() {
            if let TaskPhase::Waiting { wake, deferred } = rec.status {
                if wake.is_ready(tick, now) {
                    rec.status = TaskPhase::Ready { wake: Some(wake), deferred };
                }
            }
        }
    }

    fn mark_deferred_tasks(&mut self, tick: u64) {
        for rec in self.task_records.values_mut() {
            if let TaskPhase::Ready { wake, .. } = rec.status {
                rec.status = TaskPhase::Waiting { wake: wake.unwrap_or(Wake::Frame(tick.saturating_add(1))), deferred: true };
            }
        }
    }

    pub(super) fn reset_selection_to_active(&mut self) {
        if let Some(active) = &self.active {
            self.selected_task = Some(active.seq);
            self.selected_frame = 0;
        }
    }
}

fn build_waiter<H>(inst: &Instance<H>, fiber: FiberId, wake: Wake, sequence: u64, tasks: &TaskState) -> Result<WaitingFiber, String> {
    let Some(frames) = inst.fiber_frames(fiber) else {
        return Err("cannot inspect suspended task frames".into());
    };
    let limits: TaskLimits = tasks.limits;
    if frames.len() > limits.max_task_frames {
        return Err(format!("task call depth {} exceeds limit {}", frames.len(), limits.max_task_frames));
    }
    let mut retained_regs = 0usize;
    for f in &frames {
        retained_regs = retained_regs.saturating_add(f.regs.len());
    }
    if retained_regs > limits.max_task_regs {
        return Err(format!("task register count {retained_regs} exceeds limit {}", limits.max_task_regs));
    }
    let other_regs = tasks.retained_regs();
    if other_regs.saturating_add(retained_regs) > limits.max_module_task_regs {
        return Err(format!(
            "module retained task registers {} exceed limit {}",
            other_regs.saturating_add(retained_regs),
            limits.max_module_task_regs
        ));
    }
    let (owner, seq) = match tasks.active() {
        Some(active) => (active.owner.clone(), active.sequence),
        None => (tasks.context().owner.clone(), sequence),
    };
    Ok(WaitingFiber { fiber, wake, owner, sequence: seq, retained_regs, deferred: false })
}
