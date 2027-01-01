//! Executing module exports, functions, and copy-ABI provides through a re-entrancy guard.

#[cfg(not(feature = "buke"))]
use efevm::Exit;
use efevm::Instance;

use super::ScriptHost;
use super::slot::{CallResults, RunError, format_trap};
use crate::engine::scripting::types::ModuleId;

impl ScriptHost {
    /// Call export `export` of module `id` with raw argument bits, from the module's
    /// remaining budget. The instance is taken out of its slot while it runs, so calling a
    /// module that is already running (directly or through another module) is a clean error.
    pub(crate) fn run_export(&mut self, id: ModuleId, export: &str, args: &[u64]) -> Result<CallResults, RunError> {
        #[cfg(feature = "buke")]
        let ctx: RunCtx = Some((
            crate::engine::scripting::buke_rt::ExecutionContext::sync_spawn(),
            crate::engine::scripting::buke_rt::TaskOrigin::default(),
        ));
        #[cfg(not(feature = "buke"))]
        let ctx: RunCtx = ();
        self.run_inner(id, Target::Export(export), args, 0, &[], None, ctx)
    }

    #[cfg(feature = "buke")]
    pub(crate) fn run_export_with_ctx(&mut self, id: ModuleId, export: &str, args: &[u64], ctx: RunCtx) -> Result<CallResults, RunError> {
        self.run_inner(id, Target::Export(export), args, 0, &[], None, ctx)
    }

    /// Call function `func` (module index space) of module `id`: the same as
    /// [`run_export`](Self::run_export) but by index, for precomputed call targets.
    pub(crate) fn run_func(&mut self, id: ModuleId, func: u32, args: &[u64]) -> Result<CallResults, RunError> {
        #[cfg(feature = "buke")]
        let ctx: RunCtx = Some((
            crate::engine::scripting::buke_rt::ExecutionContext::sync_spawn(),
            crate::engine::scripting::buke_rt::TaskOrigin::default(),
        ));
        #[cfg(not(feature = "buke"))]
        let ctx: RunCtx = ();
        self.run_inner(id, Target::Func(func), args, 0, &[], None, ctx)
    }

    #[cfg(feature = "buke")]
    pub(crate) fn run_func_with_ctx(&mut self, id: ModuleId, func: u32, args: &[u64], ctx: RunCtx) -> Result<CallResults, RunError> {
        self.run_inner(id, Target::Func(func), args, 0, &[], None, ctx)
    }

    /// Run a scalar-only provide for a call from another module (zero allocations).
    pub(crate) fn run_provide_scalar(&mut self, id: ModuleId, func: u32, args: &[u64], units: u64) -> Result<CallResults, RunError> {
        #[cfg(feature = "buke")]
        let ctx: RunCtx = Some((
            crate::engine::scripting::buke_rt::ExecutionContext::sync_none(),
            crate::engine::scripting::buke_rt::TaskOrigin::default(),
        ));
        #[cfg(not(feature = "buke"))]
        let ctx: RunCtx = ();
        self.run_inner(id, Target::Func(func), args, units, &[], None, ctx)
    }

    /// Run a provide for a call from another module (the copy ABI, e8-design section 7):
    /// charge `call.units` from the module's remaining budget, write the copied arguments into
    /// the module's memory, run `call.func` and, only after a normal return, read the ranges
    /// marked `back` out into `back_out` (in order).
    pub(crate) fn run_provide_into(
        &mut self,
        id: ModuleId,
        call: &ProvideCall<'_>,
        back_out: &mut Vec<Vec<u8>>,
    ) -> Result<CallResults, RunError> {
        #[cfg(feature = "buke")]
        let ctx: RunCtx = Some((
            crate::engine::scripting::buke_rt::ExecutionContext::sync_none(),
            crate::engine::scripting::buke_rt::TaskOrigin::default(),
        ));
        #[cfg(not(feature = "buke"))]
        let ctx: RunCtx = ();
        self.run_inner(id, Target::Func(call.func), call.args, call.units, call.copies, Some(back_out), ctx)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_inner(
        &mut self,
        id: ModuleId,
        target: Target<'_>,
        args: &[u64],
        units: u64,
        copies: &[CopyIn],
        back_out: Option<&mut Vec<Vec<u8>>>,
        #[cfg_attr(not(feature = "buke"), allow(unused_variables))] ctx: RunCtx,
    ) -> Result<CallResults, RunError> {
        let local = self.slot_index(id)?;
        let slot = self.slots[local].as_mut().expect("checked above");
        if !slot.loaded {
            return Err(RunError::Unloaded(slot.name.clone()));
        }
        if slot.instance.is_none() {
            return Err(RunError::Busy(slot.name.clone()));
        }
        if slot.remaining < units {
            return Err(RunError::OutOfBudget);
        }
        slot.remaining -= units;
        let mut inst = slot.instance.take().expect("checked above");
        let budget = slot.remaining;
        let mut written = Ok(());
        for c in copies {
            if let Err(t) = inst.memory_mut().write(c.dst, &c.data) {
                written = Err(RunError::Trap(format!("{t} (copying an argument into the scratch region of module {})", slot.name)));
                break;
            }
        }
        let (result, spent) = match written {
            Ok(()) => {
                #[cfg(feature = "buke")]
                let saved_ctx = {
                    let slot = self.slots[local].as_mut().expect("slot stays in the lane");
                    let (exec_ctx, origin) = match ctx {
                        // The code that runs is always the slot's current generation: tasks with another
                        // one are cancelled as leftovers of a reload.
                        Some((c, o)) => (c, crate::engine::scripting::buke_rt::TaskOrigin { module_generation: slot.generation, ..o }),
                        None => (
                            crate::engine::scripting::buke_rt::ExecutionContext::sync_none(),
                            crate::engine::scripting::buke_rt::TaskOrigin::default(),
                        ),
                    };
                    let prev_ctx = slot.buke_tasks.tasks.replace_context(exec_ctx);
                    let prev_origin = slot.buke_tasks.tasks.replace_origin(origin);
                    let prev_active = slot.buke_tasks.tasks.replace_active(None);
                    let prev_active_origin = slot.buke_tasks.tasks.replace_active_origin(None);
                    (prev_ctx, prev_origin, prev_active, prev_active_origin)
                };
                let prev = self.current.replace(id);
                let r = drive(&mut inst, target, args, self, budget);
                self.current = prev;
                #[cfg(feature = "buke")]
                {
                    let slot = self.slots[local].as_mut().expect("slot stays in the lane");
                    slot.buke_tasks.tasks.replace_active_origin(saved_ctx.3);
                    slot.buke_tasks.tasks.replace_active(saved_ctx.2);
                    slot.buke_tasks.tasks.replace_origin(saved_ctx.1);
                    slot.buke_tasks.tasks.restore_context(saved_ctx.0);
                }
                r
            }
            Err(e) => (Err(e), 0),
        };
        let mut result = result;
        if result.is_ok()
            && let Some(back) = back_out
        {
            back.clear();
            for c in copies.iter().filter(|c| c.back) {
                let mut buf = vec![0u8; c.data.len()];
                match inst.memory().read(c.dst, &mut buf) {
                    Ok(()) => back.push(buf),
                    Err(t) => {
                        result = Err(RunError::Trap(t.to_string()));
                        break;
                    }
                }
            }
        }
        let slot = self.slots[local].as_mut().expect("slot stays in the lane");
        slot.remaining = slot.remaining.saturating_sub(spent);
        if matches!(result, Err(RunError::OutOfBudget)) {
            slot.remaining = 0;
        }
        slot.instance = Some(inst);
        result
    }
}

/// What to start in a module.
#[derive(Clone, Copy)]
enum Target<'a> {
    Export(&'a str),
    Func(u32),
}

#[cfg(feature = "buke")]
type RunCtx = Option<(crate::engine::scripting::buke_rt::ExecutionContext, crate::engine::scripting::buke_rt::TaskOrigin)>;
#[cfg(not(feature = "buke"))]
type RunCtx = ();

/// One argument range copied into a provider's scratch region.
pub(crate) struct CopyIn {
    /// Address in the provider's memory.
    pub dst: u64,
    pub data: Vec<u8>,
    /// Copy the range back to the caller after a normal return.
    pub back: bool,
}

/// Everything [`ScriptHost::run_provide_into`] needs for one copy-ABI call.
pub(crate) struct ProvideCall<'a> {
    pub func: u32,
    /// Raw argument slots as the provider's function takes them (pointers already rewritten).
    pub args: &'a [u64],
    pub copies: &'a [CopyIn],
    /// Budget units to charge before the run.
    pub units: u64,
}

fn drive(
    inst: &mut Instance<ScriptHost>,
    target: Target<'_>,
    args: &[u64],
    host: &mut ScriptHost,
    budget: u64,
) -> (Result<CallResults, RunError>, u64) {
    let spawned = match target {
        Target::Export(name) => inst.spawn(name, args),
        Target::Func(f) => inst.spawn_func(f, args),
    };
    let fiber = match spawned {
        Ok(f) => f,
        Err(e) => return (Err(RunError::Spawn(e)), 0),
    };
    #[cfg(feature = "buke")]
    let (result, units) = {
        let (outcome, units) = crate::engine::scripting::buke_tasks::drive_host_buke(inst, fiber, host, budget);
        let result = match outcome {
            crate::engine::scripting::buke_tasks::DriveOutcomeBuf::Done(r) => Ok(r),
            crate::engine::scripting::buke_tasks::DriveOutcomeBuf::Trap(trap, trace) => {
                Err(RunError::Trap(format_trap(inst.module(), &trap, &trace)))
            }
            crate::engine::scripting::buke_tasks::DriveOutcomeBuf::OutOfBudget => Err(RunError::OutOfBudget),
            crate::engine::scripting::buke_tasks::DriveOutcomeBuf::UnrecognizedYield => Err(RunError::Yielded),
            crate::engine::scripting::buke_tasks::DriveOutcomeBuf::Waiting(w) => {
                inst.remove_fiber(w.fiber);
                Err(RunError::Yielded)
            }
            crate::engine::scripting::buke_tasks::DriveOutcomeBuf::Exit(code) => {
                if let Some(id) = host.current
                    && let Some(slot) = host.slot_mut(id)
                {
                    slot.buke_tasks.tasks.cancel_all(inst);
                }
                Err(RunError::Trap(format!("buke: exited with code {code}")))
            }
            crate::engine::scripting::buke_tasks::DriveOutcomeBuf::TaskLimit(msg) => Err(RunError::Trap(format!("buke: {msg}"))),
        };
        (result, units)
    };
    #[cfg(not(feature = "buke"))]
    let (result, units) = {
        let (exit, units) = inst.resume_units(fiber, host, budget);
        let result = match exit {
            Exit::Done => Ok(inst.results(fiber).map_or_else(CallResults::empty, CallResults::from_slice)),
            Exit::Trap(trap) => {
                let trace = inst.backtrace(fiber).map(<[(u32, u32)]>::to_vec).unwrap_or_default();
                Err(RunError::Trap(format_trap(inst.module(), &trap, &trace)))
            }
            Exit::OutOfBudget => Err(RunError::OutOfBudget),
            Exit::Yield => Err(RunError::Yielded),
        };
        inst.remove_fiber(fiber);
        (result, units)
    };
    #[cfg(feature = "buke")]
    host.buke_flush_output();
    (result, units)
}
