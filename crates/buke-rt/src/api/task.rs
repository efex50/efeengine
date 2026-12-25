//! Cooperative task host functions (`task_spawn`, `sleep`, `next_frame`, §8.2-§8.3).
//!
//! No OS clock, thread parking or `Instance::spawn_func` occurs inside these host calls:
//! `task_spawn` validates and queues the request for the driver, while `sleep` and `next_frame`
//! record a [`Suspend::Wait`] reason and return `HostOk::Yield`.

use efevm::{ApiType as T, HostOk, HostRegistry, RegistryError, Trap};

use crate::host::{BukeHost, bits, call, reg};
use crate::task::{Suspend, Wake, compute_sleep_wake};

pub(super) fn register<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
    reg(
        r,
        "task_spawn",
        "Queue spawning a cooperative task invoking `callable` with argument list `argv` on the next scheduling tick.",
        &[("callable", T::I64), ("argv", T::I64)],
        &[],
        |c, a, _res| {
            let callable = bits(a, 0)?;
            let argv = bits(a, 1)?;
            let meta = c.host().buke_meta();
            let can_spawn = match c.host().buke_tasks_ref() {
                Some(t) => t.context().perm.can_spawn(),
                None => return Err(Trap::Host("buke: tasks are not available in this host".into())),
            };
            if !can_spawn {
                return Err(Trap::Host("buke: spawn_task is not allowed in this context".into()));
            }
            let Some(meta) = meta else {
                return Err(Trap::Host("buke: task_spawn requires BKRM v2 runtime metadata".into()));
            };
            if meta.task_dispatcher.is_none() {
                return Err(Trap::Host("buke: task_spawn requires a $task dispatcher in runtime metadata".into()));
            }
            let ((), ok) = call(c, |h| h.validate_task_args(callable, argv, &meta))?;
            let Some(tasks) = c.host().buke_tasks() else {
                return Err(Trap::Host("buke: tasks are not available in this host".into()));
            };
            tasks.enqueue_spawn(callable, argv)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "sleep",
        "Suspend the running task for `seconds` of logical time (0 wakes on the next tick).",
        &[("seconds", T::F64)],
        &[],
        |c, a, _res| {
            let seconds = a.f64(0)?;
            let now = c.host().buke_now();
            let Some(tasks) = c.host().buke_tasks() else {
                return Err(Trap::Host("buke: tasks are not available in this host".into()));
            };
            if !tasks.context().perm.can_await() {
                return Err(Trap::Host("buke: await is not allowed in this context".into()));
            }
            let wake = compute_sleep_wake(seconds, now, tasks.tick())?;
            tasks.set_suspend(Suspend::Wait(wake))?;
            Ok(HostOk::Yield)
        },
    )?;
    reg(r, "next_frame", "Suspend the running task until the next scheduling tick.", &[], &[], |c, _a, _res| {
        let Some(tasks) = c.host().buke_tasks() else {
            return Err(Trap::Host("buke: tasks are not available in this host".into()));
        };
        if !tasks.context().perm.can_await() {
            return Err(Trap::Host("buke: await is not allowed in this context".into()));
        }
        let next = tasks.tick().saturating_add(1);
        tasks.set_suspend(Suspend::Wait(Wake::Frame(next)))?;
        Ok(HostOk::Yield)
    })
}
