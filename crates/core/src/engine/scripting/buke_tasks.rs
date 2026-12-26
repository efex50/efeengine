//! Engine adapter for Buke cooperative tasks (§8.3-§8.7).
//!
//! Owns per-slot scheduler state ([`SlotTasks`]), detects task-using modules so modules without
//! tasks pay zero overhead, cancels invalid script-owned tasks before each module's ready batch,
//! drives ready tasks and queued spawns in creation-sequence order under the shared frame budget,
//! and stages spawns emitted during `@script` entry calls.

use buke_rt::{ActiveTask, DriveOutcome, ExecutionContext, TaskState, resume_buke};
use efevm::{FiberId, Instance, Module};
use hecs::{Entity, World};

use super::buke_rt::{NS, script_state_roots};
use super::host::{RunError, ScriptHost, format_trap};
use super::{LogLevel, ModuleId, Script};
use crate::engine::types::{entity_from_bits, entity_to_bits};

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

/// Drives `fiber` through `buke-rt`'s unified GC + task resume loop with `Script.state` roots.
pub(crate) fn drive_host_buke(inst: &mut Instance<ScriptHost>, fiber: FiberId, host: &mut ScriptHost, budget: u64) -> (DriveOutcome, u64) {
    resume_buke(inst, fiber, host, budget, |h| h.current.map_or_else(Vec::new, |id| script_state_roots(h, id)))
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

    /// Runs steps 1-3 of §8.5 for module `id`: cancel invalid script-owned tasks, snapshot ready
    /// tasks and eligible queued spawns (kept rooted inside `TaskState`), and resume them in
    /// creation-sequence order using the module's shared `remaining` budget.
    ///
    /// Returns `true` when the module's budget was exhausted (or a task triggered `std.exit`), so
    /// `frame(dt)` and entity script jobs are skipped for the rest of this frame.
    pub(crate) fn run_module_tasks(&mut self, id: ModuleId) -> bool {
        let idx = id.0 as usize;
        let Some(slot) = self.modules.get_mut(idx).and_then(Option::as_mut) else {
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
        let frame = self.frame.clone();
        let now = frame.time.elapsed();
        slot.buke_tasks.tasks.retain_owners(&mut inst, |owner, tasks| owner_is_valid(owner, id, tasks, &frame.world));
        if !slot.buke_tasks.tasks.has_work() {
            slot.instance = Some(inst);
            return false;
        }
        slot.buke_tasks.tasks.prepare_ready_batch(now);
        let max_resumes = slot.buke_tasks.tasks.limits.max_resumes_per_frame;
        let mut resumed = 0usize;
        let mut exhausted = false;

        while resumed < max_resumes {
            let (budget, item, dispatcher) = {
                let slot = self.modules[idx].as_mut().expect("slot stays in the lane");
                if slot.remaining == 0 {
                    exhausted = true;
                    break;
                }
                let Some(item) = slot.buke_tasks.tasks.pop_ready() else {
                    break;
                };
                let dispatcher = slot.buke_meta.as_ref().and_then(|m| m.task_dispatcher);
                (slot.remaining, item, dispatcher)
            };

            let (fiber, owner, seq) = match item {
                buke_rt::ReadyItem::Fiber(w) => (w.fiber, w.owner, w.sequence),
                buke_rt::ReadyItem::Spawn(s) => {
                    let Some(disp) = dispatcher else {
                        resumed = resumed.saturating_add(1);
                        self.report_task(id, RunError::Trap("buke: missing $task dispatcher in runtime metadata".into()));
                        continue;
                    };
                    match inst.spawn_func(disp, &[s.callable, s.argv]) {
                        Ok(f) => (f, s.owner, s.sequence),
                        Err(e) => {
                            resumed = resumed.saturating_add(1);
                            self.report_task(id, RunError::Spawn(e));
                            continue;
                        }
                    }
                }
            };
            let (prev_ctx, prev_active) = {
                let slot = self.modules[idx].as_mut().expect("slot stays in the lane");
                let prev_ctx = slot.buke_tasks.tasks.replace_context(ExecutionContext::task(owner.clone()));
                let prev_active = slot.buke_tasks.tasks.replace_active(Some(ActiveTask { owner, sequence: seq, is_task: true }));
                (prev_ctx, prev_active)
            };
            let prev_cur = self.current.replace(id);
            let (outcome, spent) = drive_host_buke(&mut inst, fiber, self, budget);
            self.buke_flush_output();
            self.current = prev_cur;
            {
                let slot = self.modules[idx].as_mut().expect("slot stays in the lane");
                slot.buke_tasks.tasks.replace_active(prev_active);
                slot.buke_tasks.tasks.restore_context(prev_ctx);
                slot.remaining = slot.remaining.saturating_sub(spent);
            }
            resumed = resumed.saturating_add(1);
            match outcome {
                DriveOutcome::Done(_) => {}
                DriveOutcome::Waiting(w) => {
                    self.modules[idx].as_mut().expect("slot stays in the lane").buke_tasks.tasks.push_waiter(w);
                }
                DriveOutcome::Exit(code) => {
                    let slot = self.modules[idx].as_mut().expect("slot stays in the lane");
                    slot.buke_tasks.tasks.cancel_all(&mut inst);
                    slot.remaining = 0;
                    exhausted = true;
                    let name = slot.name.clone();
                    self.log(LogLevel::Warn, format!("[{name}] task requested exit with code {code}; remaining tasks cancelled"));
                    break;
                }
                DriveOutcome::OutOfBudget => {
                    self.modules[idx].as_mut().expect("slot stays in the lane").remaining = 0;
                    exhausted = true;
                    self.report_task(id, RunError::OutOfBudget);
                    break;
                }
                DriveOutcome::UnrecognizedYield => {
                    self.report_task(id, RunError::Yielded);
                }
                DriveOutcome::Trap(t, trace) => {
                    self.report_task(id, RunError::Trap(format_trap(inst.module(), &t, &trace)));
                }
                DriveOutcome::TaskLimit(msg) => {
                    self.report_task(id, RunError::Trap(format!("buke: {msg}")));
                }
            }
            if self.modules[idx].as_ref().expect("slot stays in the lane").remaining == 0 {
                exhausted = true;
                break;
            }
        }

        let slot = self.modules[idx].as_mut().expect("slot stays in the lane");
        slot.buke_tasks.tasks.defer_remaining_ready();
        slot.instance = Some(inst);
        exhausted
    }

    /// Runs a `@script` entry function, staging any tasks it spawns so they bind to the returned
    /// `Script.state` on success and are discarded on failure (§8.7).
    pub(crate) fn run_script_entry(
        &mut self,
        id: ModuleId,
        entity: Entity,
        entry: &str,
        dt: f32,
        state: i64,
    ) -> Result<Vec<u64>, RunError> {
        let args = [entity_to_bits(entity), dt.to_bits() as u64, state as u64];
        let idx = id.0 as usize;
        let enabled = self.modules.get(idx).and_then(Option::as_ref).is_some_and(|s| s.buke_tasks.enabled);
        if !enabled {
            return self.run_export(id, entry, &args);
        }
        let sym = {
            let slot = self.modules[idx].as_mut().expect("checked above");
            slot.buke_tasks.tasks.intern_entry(entry).map_err(|t| RunError::Trap(t.to_string()))?
        };
        let ctx = ExecutionContext::script_entry(entity_to_bits(entity), sym, state as u64);
        let result = self.run_export_with_ctx(id, entry, &args, Some(ctx));
        let slot = self.modules[idx].as_mut().expect("slot stays in the lane");
        match &result {
            // an entry without a result leaves `Script.state` as it was
            Ok(vals) => slot.buke_tasks.tasks.commit_staged(vals.first().copied().unwrap_or(state as u64)),
            Err(_) => slot.buke_tasks.tasks.discard_staged(),
        }
        result
    }
}
