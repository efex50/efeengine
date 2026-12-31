//! Engine adapter for Buke cooperative tasks (§8.3-§8.7).
//!
//! Owns per-slot scheduler state ([`SlotTasks`]), detects task-using modules so modules without
//! tasks pay zero overhead, cancels invalid script-owned tasks before each module's ready batch,
//! drives ready tasks and queued spawns in creation-sequence order under the shared frame budget,
//! and stages spawns emitted during `@script` entry calls.

use buke_rt::{
    ActiveTask, BukeHeap, BukeHost, ExecutionContext, ORIGIN_SIDE_CLIENT, ORIGIN_SIDE_HYBRID, ORIGIN_SIDE_SERVER, Suspend, TaskLimits,
    TaskOrigin, TaskOwner, TaskState, WaitingFiber, Wake, gc_at_yield,
};
use efemod::{Role, Side};
use efevm::{Exit, FiberId, Instance, Module, Trap};
use hecs::{Entity, World};

use super::buke_rt::{NS, script_state_roots};
use super::host::{CallResults, RunError, ScriptHost, format_trap};
use super::types::{LogLevel, ModuleId, Script};
use crate::engine::types::{entity_from_bits, entity_to_bits};

/// Encodes [`Side`] into the engine-independent byte stored in [`TaskOrigin`].
pub(crate) const fn side_to_u8(side: Side) -> u8 {
    match side {
        Side::Hybrid => ORIGIN_SIDE_HYBRID,
        Side::Server => ORIGIN_SIDE_SERVER,
        Side::Client => ORIGIN_SIDE_CLIENT,
    }
}

const fn side_from_u8(v: u8) -> Side {
    match v {
        ORIGIN_SIDE_SERVER => Side::Server,
        ORIGIN_SIDE_CLIENT => Side::Client,
        _ => Side::Hybrid,
    }
}

const fn origin_is_eligible(origin: TaskOrigin, generation: u64, role: Option<Role>) -> bool {
    origin.module_generation == generation && side_from_u8(origin.side).runs_on(role)
}

/// Outcome of driving one fiber through [`drive_host_buke`], using inline [`CallResults`] so
/// steady-state calls returning up to 8 values never allocate.
pub(crate) enum DriveOutcomeBuf {
    Done(CallResults),
    Waiting(WaitingFiber),
    Exit(i32),
    UnrecognizedYield,
    Trap(Trap, Vec<(u32, u32)>),
    OutOfBudget,
    TaskLimit(String),
}

fn check_retained_stack<H>(inst: &Instance<H>, fiber: FiberId, tasks: Option<&TaskState>) -> Result<usize, String> {
    let Some(frames) = inst.fiber_frames(fiber) else {
        return Err("cannot inspect suspended task frames".into());
    };
    let limits = tasks.map_or_else(TaskLimits::default, |t| t.limits);
    if frames.len() > limits.max_task_frames {
        return Err(format!("task call depth {} exceeds limit {}", frames.len(), limits.max_task_frames));
    }
    let mut regs = 0usize;
    for f in &frames {
        regs = regs.saturating_add(f.regs.len());
    }
    if regs > limits.max_task_regs {
        return Err(format!("task register count {regs} exceeds limit {}", limits.max_task_regs));
    }
    let other_regs = tasks.map_or(0, TaskState::retained_regs);
    if other_regs.saturating_add(regs) > limits.max_module_task_regs {
        return Err(format!(
            "module retained task registers {} exceed limit {}",
            other_regs.saturating_add(regs),
            limits.max_module_task_regs
        ));
    }
    Ok(regs)
}

fn build_waiter<H>(inst: &Instance<H>, fiber: FiberId, wake: Wake, tasks: Option<&TaskState>) -> Result<WaitingFiber, String> {
    let retained_regs = check_retained_stack(inst, fiber, tasks)?;
    let (owner, sequence) = match tasks.and_then(TaskState::active) {
        Some(active) => (active.owner.clone(), active.sequence),
        None => (tasks.map_or(TaskOwner::Module, |t| t.context().owner.clone()), 0),
    };
    Ok(WaitingFiber { fiber, wake, owner, sequence, retained_regs, deferred: false })
}

/// Per-module cooperative task state stored on `ModuleSlot`.
#[derive(Default)]
pub(crate) struct SlotTasks {
    pub tasks: TaskState,
    /// True when the module imports `buke.task_spawn`, `buke.sleep`, or `buke.next_frame`.
    pub enabled: bool,
}

impl SlotTasks {
    pub fn for_module(module: &Module) -> Self {
        SlotTasks { tasks: TaskState::default(), enabled: module_uses_tasks(module) }
    }

    pub fn clear(&mut self) {
        self.tasks.clear();
        self.enabled = false;
    }

    pub fn reset_for_module(&mut self, module: &Module) {
        self.tasks.clear();
        self.enabled = module_uses_tasks(module);
    }
}

/// Whether `module` calls any cooperative task host function (ignoring unused eager imports such as REPL).
pub(crate) fn module_uses_tasks(module: &Module) -> bool {
    let data = module.data();
    let targets: Vec<u32> = data
        .imports
        .iter()
        .enumerate()
        .filter(|(_, i)| i.namespace == NS && matches!(i.name.as_str(), "task_spawn" | "sleep" | "next_frame"))
        .filter_map(|(idx, _)| u32::try_from(idx).ok())
        .collect();
    if targets.is_empty() {
        return false;
    }
    data.functions.iter().any(|f| f.code.iter().any(|inst| inst.op == efevm::Op::Call && targets.contains(&inst.a)))
}

/// Drives `fiber` through the unified GC + task resume loop with `Script.state` roots,
/// storing up to 8 results inline without allocating. Matches `buke_rt::resume_buke` semantics.
pub(crate) fn drive_host_buke(
    inst: &mut Instance<ScriptHost>,
    fiber: FiberId,
    host: &mut ScriptHost,
    budget: u64,
) -> (DriveOutcomeBuf, u64) {
    let extra_roots = |h: &ScriptHost| h.current.map_or_else(Vec::new, |id| script_state_roots(h, id));
    // Clear any stale suspend flag before entering the VM.
    if let Some(t) = host.buke_tasks() {
        let _ = t.take_suspend();
    }
    let (mut exit, mut units) = inst.resume_units(fiber, host, budget);
    while matches!(exit, Exit::Yield) {
        let suspend = host.buke_tasks().and_then(TaskState::take_suspend);
        let gc_pending = host.buke_heap_ref().is_some_and(BukeHeap::gc_pending);
        if gc_pending && let Some(cost) = gc_at_yield(inst, fiber, host, extra_roots) {
            units = units.saturating_add(cost);
        }
        let remaining = budget.saturating_sub(units);
        match suspend {
            Some(Suspend::Wait(wake)) => {
                return match build_waiter(inst, fiber, wake, host.buke_tasks_ref()) {
                    Ok(waiter) => (DriveOutcomeBuf::Waiting(waiter), units),
                    Err(msg) => {
                        inst.remove_fiber(fiber);
                        (DriveOutcomeBuf::TaskLimit(msg), units)
                    }
                };
            }
            Some(Suspend::Exit(code)) => {
                inst.remove_fiber(fiber);
                return (DriveOutcomeBuf::Exit(code), units);
            }
            Some(Suspend::Gc) | None => {
                if !gc_pending {
                    inst.remove_fiber(fiber);
                    return (DriveOutcomeBuf::UnrecognizedYield, units);
                }
            }
        }
        // Do not resume mid-block when GC consumed the remaining budget.
        if remaining == 0 {
            inst.remove_fiber(fiber);
            return (DriveOutcomeBuf::OutOfBudget, units);
        }
        let (e, u) = inst.resume_units(fiber, host, remaining);
        exit = e;
        units = units.saturating_add(u);
    }
    match exit {
        Exit::Done => {
            let results = inst.results(fiber).map_or_else(CallResults::empty, CallResults::from_slice);
            inst.remove_fiber(fiber);
            (DriveOutcomeBuf::Done(results), units)
        }
        Exit::Trap(trap) => {
            let trace = inst.backtrace(fiber).map(<[(u32, u32)]>::to_vec).unwrap_or_default();
            inst.remove_fiber(fiber);
            (DriveOutcomeBuf::Trap(trap, trace), units)
        }
        Exit::OutOfBudget => {
            inst.remove_fiber(fiber);
            (DriveOutcomeBuf::OutOfBudget, units)
        }
        Exit::Yield => {
            inst.remove_fiber(fiber);
            (DriveOutcomeBuf::UnrecognizedYield, units)
        }
    }
}

fn owner_is_valid(owner: &buke_rt::TaskOwner, module_id: ModuleId, tasks: &TaskState, world: &World) -> bool {
    let buke_rt::TaskOwner::Script { entity, entry, state } = owner else {
        return true;
    };
    let Some(e) = entity_from_bits(*entity) else {
        return false;
    };
    let Ok(script) = world.get::<&Script>(e) else {
        return false;
    };
    if script.module != module_id || (script.state as u64) != *state {
        return false;
    }
    tasks.entry_name(*entry).is_some_and(|name| script.entry == name)
}

impl ScriptHost {
    fn report_task(&mut self, id: ModuleId, e: RunError) {
        let name = self.module_name(id).unwrap_or("?").to_string();
        match e {
            RunError::OutOfBudget => {
                let budget = self.slot(id).map_or(0, |m| m.budget);
                self.log(
                    LogLevel::Warn,
                    format!("[{name}] `task` ran out of its budget of {budget} units; the rest of this module is skipped this frame"),
                );
            }
            other => self.log(LogLevel::Error, format!("[{name}] `task` failed: {other}")),
        }
    }

    /// Runs steps 1-3 of §8.5 for module `id`: cancel invalid, old-generation or disabled-side
    /// tasks, snapshot ready tasks and eligible queued spawns (kept rooted inside `TaskState`),
    /// and resume them in creation-sequence order using the module's shared `remaining` budget.
    ///
    /// Returns `true` when the module's budget was exhausted (or a task triggered `std.exit`), so
    /// frame systems and entity script jobs are skipped for the rest of this frame.
    pub(crate) fn run_module_tasks(&mut self, id: ModuleId, role: Option<Role>) -> bool {
        let Some(local) = self.local_index(id) else {
            return false;
        };
        let Some(slot) = self.slots.get_mut(local).and_then(Option::as_mut) else {
            return false;
        };
        if !slot.loaded || !slot.buke_tasks.enabled {
            return false;
        }
        slot.buke_tasks.tasks.advance_tick();
        if !slot.buke_tasks.tasks.has_work() {
            return false;
        }
        let Some(mut inst) = slot.instance.take() else {
            return false;
        };
        let generation = slot.generation;
        let frame = self.frame.clone();
        let now = frame.time.elapsed();
        slot.buke_tasks.tasks.retain_owners_with_origin(&mut inst, |owner, origin, tasks| {
            origin_is_eligible(origin, generation, role) && owner_is_valid(owner, id, tasks, &frame.world)
        });
        if !slot.buke_tasks.tasks.has_work() {
            slot.instance = Some(inst);
            return false;
        }
        slot.buke_tasks.tasks.prepare_ready_batch(now);
        let max_resumes = slot.buke_tasks.tasks.limits.max_resumes_per_frame;
        let mut resumed = 0usize;
        let mut exhausted = false;

        while resumed < max_resumes {
            let (budget, item, origin, dispatcher) = {
                let slot = self.slots[local].as_mut().expect("slot stays in the lane");
                if slot.remaining == 0 {
                    exhausted = true;
                    break;
                }
                let Some(item) = slot.buke_tasks.tasks.pop_ready() else {
                    break;
                };
                let seq = match &item {
                    buke_rt::ReadyItem::Fiber(w) => w.sequence,
                    buke_rt::ReadyItem::Spawn(s) => s.sequence,
                };
                let origin = slot.buke_tasks.tasks.origin_for(seq);
                let dispatcher = slot.buke_meta.as_ref().and_then(|m| m.task_dispatcher);
                (slot.remaining, item, origin, dispatcher)
            };

            let (fiber, owner, seq) = match item {
                buke_rt::ReadyItem::Fiber(w) => (w.fiber, w.owner, w.sequence),
                buke_rt::ReadyItem::Spawn(s) => {
                    let Some(disp) = dispatcher else {
                        self.slots[local].as_mut().expect("slot stays in the lane").buke_tasks.tasks.finish_origin(s.sequence);
                        resumed = resumed.saturating_add(1);
                        self.report_task(id, RunError::Trap("buke: missing $task dispatcher in runtime metadata".into()));
                        continue;
                    };
                    match inst.spawn_func(disp, &[s.callable, s.argv]) {
                        Ok(f) => (f, s.owner, s.sequence),
                        Err(e) => {
                            self.slots[local].as_mut().expect("slot stays in the lane").buke_tasks.tasks.finish_origin(s.sequence);
                            resumed = resumed.saturating_add(1);
                            self.report_task(id, RunError::Spawn(e));
                            continue;
                        }
                    }
                }
            };
            let (prev_ctx, prev_origin, prev_active, prev_active_origin) = {
                let slot = self.slots[local].as_mut().expect("slot stays in the lane");
                let prev_ctx = slot.buke_tasks.tasks.replace_context(ExecutionContext::task(owner.clone()));
                let prev_origin = slot.buke_tasks.tasks.replace_origin(origin);
                let prev_active = slot.buke_tasks.tasks.replace_active(Some(ActiveTask { owner, sequence: seq, is_task: true }));
                let prev_active_origin = slot.buke_tasks.tasks.replace_active_origin(Some(origin));
                (prev_ctx, prev_origin, prev_active, prev_active_origin)
            };
            let prev_cur = self.current.replace(id);
            let (outcome, spent) = drive_host_buke(&mut inst, fiber, self, budget);
            self.buke_flush_output();
            self.current = prev_cur;
            {
                let slot = self.slots[local].as_mut().expect("slot stays in the lane");
                slot.buke_tasks.tasks.replace_active_origin(prev_active_origin);
                slot.buke_tasks.tasks.replace_active(prev_active);
                slot.buke_tasks.tasks.replace_origin(prev_origin);
                slot.buke_tasks.tasks.restore_context(prev_ctx);
                slot.remaining = slot.remaining.saturating_sub(spent);
            }
            resumed = resumed.saturating_add(1);
            match outcome {
                DriveOutcomeBuf::Done(_) => {
                    self.slots[local].as_mut().expect("slot stays in the lane").buke_tasks.tasks.finish_origin(seq);
                }
                DriveOutcomeBuf::Waiting(w) => {
                    self.slots[local].as_mut().expect("slot stays in the lane").buke_tasks.tasks.push_waiter(w);
                }
                DriveOutcomeBuf::Exit(code) => {
                    let slot = self.slots[local].as_mut().expect("slot stays in the lane");
                    slot.buke_tasks.tasks.cancel_all(&mut inst);
                    slot.remaining = 0;
                    exhausted = true;
                    let name = slot.name.clone();
                    self.log(LogLevel::Warn, format!("[{name}] task requested exit with code {code}; remaining tasks cancelled"));
                    break;
                }
                DriveOutcomeBuf::OutOfBudget => {
                    let slot = self.slots[local].as_mut().expect("slot stays in the lane");
                    slot.buke_tasks.tasks.finish_origin(seq);
                    slot.remaining = 0;
                    exhausted = true;
                    self.report_task(id, RunError::OutOfBudget);
                    break;
                }
                DriveOutcomeBuf::UnrecognizedYield => {
                    self.slots[local].as_mut().expect("slot stays in the lane").buke_tasks.tasks.finish_origin(seq);
                    self.report_task(id, RunError::Yielded);
                }
                DriveOutcomeBuf::Trap(t, trace) => {
                    self.slots[local].as_mut().expect("slot stays in the lane").buke_tasks.tasks.finish_origin(seq);
                    self.report_task(id, RunError::Trap(format_trap(inst.module(), &t, &trace)));
                }
                DriveOutcomeBuf::TaskLimit(msg) => {
                    self.slots[local].as_mut().expect("slot stays in the lane").buke_tasks.tasks.finish_origin(seq);
                    self.report_task(id, RunError::Trap(format!("buke: {msg}")));
                }
            }
            if self.slots[local].as_ref().expect("slot stays in the lane").remaining == 0 {
                exhausted = true;
                break;
            }
        }

        let slot = self.slots[local].as_mut().expect("slot stays in the lane");
        slot.buke_tasks.tasks.defer_remaining_ready();
        slot.instance = Some(inst);
        exhausted
    }

    /// Runs a pre-resolved `@script` entry function, staging any tasks it spawns so they bind to
    /// the returned `Script.state` on success and are discarded on failure (§8.7), carrying the
    /// entry's system origin so spawned tasks inherit its side.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_script_entry(
        &mut self,
        id: ModuleId,
        entity: Entity,
        entry: &str,
        func: u32,
        dt: f32,
        state: i64,
        generation: u64,
        system_id: u16,
        side: Side,
    ) -> Result<CallResults, RunError> {
        let args = [entity_to_bits(entity), dt.to_bits() as u64, state as u64];
        let local = self.local_index(id);
        let enabled = local.and_then(|l| self.slots.get(l)).and_then(Option::as_ref).is_some_and(|s| s.buke_tasks.enabled);
        if !enabled {
            return self.run_func(id, func, &args);
        }
        let local = local.expect("enabled implies local");
        let sym = {
            let slot = self.slots[local].as_mut().expect("checked above");
            slot.buke_tasks.tasks.intern_entry(entry).map_err(|t| RunError::Trap(t.to_string()))?
        };
        let ctx = ExecutionContext::script_entry(entity_to_bits(entity), sym, state as u64);
        let origin = TaskOrigin { module_generation: generation, system_id, side: side_to_u8(side) };
        let result = self.run_func_with_ctx(id, func, &args, Some((ctx, origin)));
        let slot = self.slots[local].as_mut().expect("slot stays in the lane");
        match &result {
            // an entry without a result leaves `Script.state` as it was
            Ok(vals) => slot.buke_tasks.tasks.commit_staged(vals.first().copied().unwrap_or(state as u64)),
            Err(_) => slot.buke_tasks.tasks.discard_staged(),
        }
        result
    }
}
