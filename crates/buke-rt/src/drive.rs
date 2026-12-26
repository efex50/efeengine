//! Resume loops: run a fiber across the yields of the collector ([`drive_gc`]) and of the task
//! scheduler ([`resume_buke`]). The top of the module graph: `heap`, `task`, `host` and `gc` do
//! not know about it.

use efevm::{Exit, FiberId, Instance, Trap};

use crate::gc::gc_at_yield;
use crate::heap::BukeHeap;
use crate::host::BukeHost;
use crate::task::{Suspend, TaskLimits, TaskOwner, TaskState, WaitingFiber, Wake};

/// Resumes `fiber` until it exits for a reason other than a pending GC yield on `BukeHost`'s
/// heap, collecting (or skipping when root maps are incomplete) at each GC yield and charging the
/// collection cost to `budget`.
///
/// Any other `Exit::Yield` stops the loop and is returned unchanged. If a collection consumes the
/// remaining budget, the fiber is not resumed again (resuming with budget 0 after a host call
/// leaves `pc` off a block leader, so the interpreter would run the rest of the block for free)
/// and `Exit::OutOfBudget` is returned.
pub fn drive_gc<H: BukeHost>(
    inst: &mut Instance<H>,
    fiber: FiberId,
    host: &mut H,
    budget: u64,
    mut extra_roots: impl FnMut(&H) -> Vec<u64>,
) -> (Exit, u64) {
    let (mut exit, mut units) = inst.resume_units(fiber, host, budget);
    while matches!(exit, Exit::Yield) {
        let Some(cost) = gc_at_yield(inst, fiber, host, &mut extra_roots) else { break };
        units = units.saturating_add(cost);
        let remaining = budget.saturating_sub(units);
        if remaining == 0 {
            exit = Exit::OutOfBudget;
            break;
        }
        let (e, u) = inst.resume_units(fiber, host, remaining);
        exit = e;
        units = units.saturating_add(u);
    }
    (exit, units)
}

/// Outcome of driving one fiber through [`resume_buke`] (§8.4).
///
/// Every variant except [`DriveOutcome::Waiting`] has already removed the fiber from `Instance`.
#[derive(Debug)]
pub enum DriveOutcome {
    Done(Vec<u64>),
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

/// Resumes `fiber`, transparently handling GC yields and returning an explicit [`DriveOutcome`]
/// for completion, wait suspension, `std.exit`, trap, budget exhaustion or task stack-limit failure.
///
/// If GC is pending at the same safepoint as a wait or exit yield, GC runs first and its cost is
/// charged before honoring the suspension reason. Every pending suspend reason is consumed once.
/// Every outcome except [`DriveOutcome::Waiting`] removes `fiber` before returning.
pub fn resume_buke<H: BukeHost>(
    inst: &mut Instance<H>,
    fiber: FiberId,
    host: &mut H,
    budget: u64,
    mut extra_roots: impl FnMut(&H) -> Vec<u64>,
) -> (DriveOutcome, u64) {
    // Clear any stale suspend flag before entering the VM.
    if let Some(t) = host.buke_tasks() {
        let _ = t.take_suspend();
    }
    let (mut exit, mut units) = inst.resume_units(fiber, host, budget);
    while matches!(exit, Exit::Yield) {
        let suspend = host.buke_tasks().and_then(TaskState::take_suspend);
        let gc_pending = host.buke_heap_ref().is_some_and(BukeHeap::gc_pending);
        if gc_pending && let Some(cost) = gc_at_yield(inst, fiber, host, &mut extra_roots) {
            units = units.saturating_add(cost);
        }
        let remaining = budget.saturating_sub(units);
        match suspend {
            Some(Suspend::Wait(wake)) => {
                return match build_waiter(inst, fiber, wake, host.buke_tasks_ref()) {
                    Ok(waiter) => (DriveOutcome::Waiting(waiter), units),
                    Err(msg) => {
                        inst.remove_fiber(fiber);
                        (DriveOutcome::TaskLimit(msg), units)
                    }
                };
            }
            Some(Suspend::Exit(code)) => {
                inst.remove_fiber(fiber);
                return (DriveOutcome::Exit(code), units);
            }
            Some(Suspend::Gc) => {
                if !gc_pending {
                    inst.remove_fiber(fiber);
                    return (DriveOutcome::UnrecognizedYield, units);
                }
            }
            None => {
                if !gc_pending {
                    inst.remove_fiber(fiber);
                    return (DriveOutcome::UnrecognizedYield, units);
                }
            }
        }
        // Do not resume mid-block when GC consumed the remaining budget.
        if remaining == 0 {
            inst.remove_fiber(fiber);
            return (DriveOutcome::OutOfBudget, units);
        }
        let (e, u) = inst.resume_units(fiber, host, remaining);
        exit = e;
        units = units.saturating_add(u);
    }
    match exit {
        Exit::Done => {
            let results = inst.results(fiber).map(<[u64]>::to_vec).unwrap_or_default();
            inst.remove_fiber(fiber);
            (DriveOutcome::Done(results), units)
        }
        Exit::Trap(trap) => {
            let trace = inst.backtrace(fiber).map(<[(u32, u32)]>::to_vec).unwrap_or_default();
            inst.remove_fiber(fiber);
            (DriveOutcome::Trap(trap, trace), units)
        }
        Exit::OutOfBudget => {
            inst.remove_fiber(fiber);
            (DriveOutcome::OutOfBudget, units)
        }
        Exit::Yield => {
            inst.remove_fiber(fiber);
            (DriveOutcome::UnrecognizedYield, units)
        }
    }
}
