//! System schedule: stages and the per-system context.

mod ctx;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use hecs::{Tick, World};

pub use self::ctx::{Ctx, ParSystem, PendingSystem, RunCtx, RunIf, ScheduleCommands, ScheduleError, Stage, System};
pub(crate) use self::ctx::{NewKind, ScheduleOp};
pub use crate::engine::commands::{Commands, EngineCommand, EngineCommands, ParCommands};
use crate::engine::order;
pub use crate::engine::parallel::{Access, ParCtx};
use crate::engine::parallel::{Executor, ParOutput};
use crate::engine::{events::EventRegistry, resources::Resources};

enum Entry {
    Exclusive(System),
    Par { access: Access, f: ParSystem },
}

/// One registered system: its function plus ordering metadata.
struct Sys {
    kind: Entry,
    order: i32,
    /// Global registration index (monotonic over all stages); the tie-breaker for equal orders.
    seq: u64,
    name: &'static str,
    /// Plugin that was being built when the system was added.
    owner: Option<Arc<str>>,
    /// Change tick of this system's previous run (`Tick::new(0)` before the first).
    last_run: Tick,
    /// Disabled systems are skipped (and keep their `last_run`).
    enabled: bool,
    run_if: Option<RunIf>,
}

impl Sys {
    fn is_exclusive(&self) -> bool {
        matches!(self.kind, Entry::Exclusive(_))
    }
}

/// One batch of a stage: the entries `start..end` (of the sorted list). An exclusive batch is a
/// single exclusive system; a parallel batch is a run of par systems whose accesses do not conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BatchInfo {
    pub start: usize,
    pub end: usize,
    pub exclusive: bool,
}

#[derive(Default)]
struct StageSystems {
    entries: Vec<Sys>,
    batches: Vec<BatchInfo>,
    /// Entries were added, removed or reordered since the last sort.
    dirty: bool,
    /// `batches` is valid for the `active` set it was built with.
    batches_valid: bool,
    /// The active set (enabled and run condition true) per sorted entry the batches were built for.
    built_for: Vec<bool>,
}

impl StageSystems {
    /// Sort by `(order, registration index)` if entries changed.
    fn ensure_sorted(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        self.batches_valid = false;
        self.entries.sort_by_key(|s| (s.order, s.seq));
        #[cfg(debug_assertions)]
        self.diagnose();
    }

    /// Active set from the `enabled` flags only (no run conditions).
    fn enabled_set(&self) -> Vec<bool> {
        self.entries.iter().map(|s| s.enabled).collect()
    }

    /// Rebuild the batches for `active` unless they are already built for it. Walking the sorted
    /// list, an active par system joins the current batch if it does not conflict with any active
    /// member; an active exclusive system always gets a batch of its own; inactive systems are
    /// skipped (they never split a batch). No look-ahead.
    fn ensure_batches(&mut self, active: &[bool]) {
        if self.batches_valid && self.built_for == active {
            return;
        }
        self.batches_valid = true;
        self.built_for.clear();
        self.built_for.extend_from_slice(active);
        self.batches.clear();
        for i in 0..self.entries.len() {
            if !active[i] {
                // Trailing inactive entries stay inside a parallel batch (run skips them).
                if let Some(b) = self.batches.last_mut()
                    && !b.exclusive
                    && b.end == i
                {
                    b.end = i + 1;
                }
                continue;
            }
            let joins = match (&self.entries[i].kind, self.batches.last()) {
                (Entry::Par { access, .. }, Some(b)) if !b.exclusive => {
                    (b.start..b.end).filter(|&j| active[j]).all(|j| match &self.entries[j].kind {
                        Entry::Par { access: other, .. } => !access.conflicts(other),
                        Entry::Exclusive(_) => false,
                    })
                }
                _ => false,
            };
            if joins {
                self.batches.last_mut().expect("joins implies a batch").end = i + 1;
            } else {
                self.batches.push(BatchInfo { start: i, end: i + 1, exclusive: self.entries[i].is_exclusive() });
            }
        }
    }

    /// Debug note for systems of different plugins that share an order number and conflict:
    /// their relative order then depends on plugin registration order.
    #[cfg(debug_assertions)]
    fn diagnose(&self) {
        let mut i = 0;
        while i < self.entries.len() {
            let mut j = i + 1;
            while j < self.entries.len() && self.entries[j].order == self.entries[i].order {
                j += 1;
            }
            for a in i..j {
                for b in a + 1..j {
                    let (x, y) = (&self.entries[a], &self.entries[b]);
                    if x.owner == y.owner {
                        continue;
                    }
                    let conflict = match (&x.kind, &y.kind) {
                        (Entry::Par { access: p, .. }, Entry::Par { access: q, .. }) => p.conflicts(q),
                        _ => true,
                    };
                    if conflict {
                        log::debug!(
                            "systems `{}` ({}) and `{}` ({}) share order {} and conflict; they run in registration order",
                            x.name,
                            x.owner.as_deref().unwrap_or("<game>"),
                            y.name,
                            y.owner.as_deref().unwrap_or("<game>"),
                            x.order
                        );
                    }
                }
            }
            i = j;
        }
    }
}

/// Handle to the system that was just added; sets its order and name. Dropping it is fine.
pub struct SystemEntry<'a> {
    stage: &'a mut StageSystems,
    index: usize,
}

impl SystemEntry<'_> {
    /// Run position inside the stage: lower numbers run first, ties keep registration order
    /// (see [`order`](crate::engine::order)). Default: [`order::USER`](crate::engine::order::USER).
    pub fn order(self, order: i32) -> Self {
        self.stage.entries[self.index].order = order;
        self.stage.dirty = true;
        self
    }

    /// Whether the system runs (default `true`). A disabled system is skipped, does not split
    /// batches and does not advance its change tick: when re-enabled it sees every change since
    /// it last ran. Toggle later with [`Engine::set_system_enabled`](crate::Engine::set_system_enabled).
    pub fn enabled(self, enabled: bool) -> Self {
        self.stage.entries[self.index].enabled = enabled;
        self.stage.batches_valid = false;
        self
    }

    /// Run only while `cond` returns true. Evaluated every frame (every fixed step for
    /// `FixedUpdate`) on the main thread, in sorted system order, before the stage's batches
    /// are formed; a system skipped by its condition behaves like a disabled one.
    pub fn run_if(self, cond: impl Fn(&RunCtx<'_>) -> bool + Send + Sync + 'static) -> Self {
        self.stage.entries[self.index].run_if = Some(Box::new(cond));
        self.stage.batches_valid = false;
        self
    }

    /// The name shown in debug messages and access-check panics.
    pub fn name(self, name: &'static str) -> Self {
        let e = &mut self.stage.entries[self.index];
        e.name = name;
        if let Entry::Par { access, .. } = &mut e.kind {
            access.set_name(name);
        }
        self
    }
}

/// Systems per stage, sorted by `(order, registration index)` and grouped into batches.
pub struct Schedule {
    stages: [StageSystems; Stage::COUNT],
    next_seq: u64,
    owner: Option<Arc<str>>,
}

impl Default for Schedule {
    fn default() -> Self {
        Self::new()
    }
}

impl Schedule {
    pub fn new() -> Self {
        Self { stages: std::array::from_fn(|_| StageSystems::default()), next_seq: 0, owner: None }
    }

    /// The plugin owner recorded on systems added now (`None` outside `Plugin::build`).
    pub(crate) fn current_owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// Set the plugin owner recorded on systems added from now on; returns the previous one.
    pub(crate) fn swap_owner(&mut self, owner: Option<Arc<str>>) -> Option<Arc<str>> {
        std::mem::replace(&mut self.owner, owner)
    }

    fn push(&mut self, stage: Stage, kind: Entry, name: &'static str) -> SystemEntry<'_> {
        let seq = self.next_seq;
        self.next_seq += 1;
        let st = &mut self.stages[stage.index()];
        st.entries.push(Sys {
            kind,
            order: order::USER,
            seq,
            name,
            owner: self.owner.clone(),
            last_run: Tick::new(0),
            enabled: true,
            run_if: None,
        });
        st.dirty = true;
        let index = st.entries.len() - 1;
        SystemEntry { stage: st, index }
    }

    /// Add an exclusive system (default name `name`, order [`order::USER`]).
    pub fn add(&mut self, stage: Stage, system: System, name: &'static str) -> SystemEntry<'_> {
        self.push(stage, Entry::Exclusive(system), name)
    }

    /// Add a parallel system with its declared access.
    ///
    /// If `access` already carries a name from [`Access::named`], it must match `name` (in debug
    /// builds a mismatch panics; in release builds it logs a warning and keeps the access name).
    pub fn add_par(&mut self, stage: Stage, mut access: Access, system: ParSystem, name: &'static str) -> SystemEntry<'_> {
        if let Some(existing) = access.name()
            && existing != name
        {
            debug_assert_eq!(existing, name, "Schedule::add_par: access name `{existing}` differs from registration name `{name}`");
            log::warn!("Schedule::add_par: access name `{existing}` differs from registration name `{name}`; keeping `{existing}`");
        }
        access.set_default_name(name);
        let name = access.name_or(name);
        self.push(stage, Entry::Par { access, f: system }, name)
    }

    /// Add a parallel system whose `default_name` is only a fallback (for example the closure's
    /// type name from `Engine::add_par_system`), so an [`Access::named`] value overrides it
    /// without warning.
    pub(crate) fn add_par_default(
        &mut self,
        stage: Stage,
        mut access: Access,
        system: ParSystem,
        default_name: &'static str,
    ) -> SystemEntry<'_> {
        access.set_default_name(default_name);
        let name = access.name_or(default_name);
        self.push(stage, Entry::Par { access, f: system }, name)
    }

    pub fn len(&self, stage: Stage) -> usize {
        self.stages[stage.index()].entries.len()
    }

    /// Indices of `stage`'s entries in execution order (without mutating).
    fn sorted_indices(&self, stage: Stage) -> Vec<usize> {
        let st = &self.stages[stage.index()];
        let mut idx: Vec<usize> = (0..st.entries.len()).collect();
        if st.dirty {
            idx.sort_by_key(|&i| (st.entries[i].order, st.entries[i].seq));
        }
        idx
    }

    /// System names of `stage` in execution order.
    pub fn system_names(&self, stage: Stage) -> Vec<&str> {
        let st = &self.stages[stage.index()];
        self.sorted_indices(stage).into_iter().map(|i| st.entries[i].name).collect()
    }

    /// Owning plugin (if any) of each system of `stage`, in execution order.
    pub fn system_owners(&self, stage: Stage) -> Vec<Option<&str>> {
        let st = &self.stages[stage.index()];
        self.sorted_indices(stage).into_iter().map(|i| st.entries[i].owner.as_deref()).collect()
    }

    /// `(name, enabled)` of each system of `stage` in execution order. Disabled systems are
    /// listed (`system_names` lists them too).
    pub fn system_states(&self, stage: Stage) -> Vec<(&str, bool)> {
        let st = &self.stages[stage.index()];
        self.sorted_indices(stage).into_iter().map(|i| (st.entries[i].name, st.entries[i].enabled)).collect()
    }

    /// The batches of `stage` over the enabled systems (run conditions are not evaluated here;
    /// sorts first if needed).
    pub(crate) fn batches(&mut self, stage: Stage) -> Vec<BatchInfo> {
        let st = &mut self.stages[stage.index()];
        st.ensure_sorted();
        let active = st.enabled_set();
        st.ensure_batches(&active);
        st.batches.clone()
    }

    /// Enable or disable every system named `name` in one stage; returns how many matched.
    pub(crate) fn set_enabled_in(&mut self, stage: Stage, name: &str, enabled: bool) -> usize {
        let st = &mut self.stages[stage.index()];
        let mut n = 0;
        for e in st.entries.iter_mut().filter(|e| e.name == name) {
            e.enabled = enabled;
            n += 1;
        }
        st.batches_valid = false;
        n
    }

    /// Enable or disable every system named `name` (in all stages); returns how many matched.
    pub fn set_enabled(&mut self, name: &str, enabled: bool) -> usize {
        let mut n = 0;
        for st in &mut self.stages {
            for e in st.entries.iter_mut().filter(|e| e.name == name) {
                e.enabled = enabled;
                n += 1;
            }
            st.batches_valid = false;
        }
        n
    }

    /// Whether any system named `name` is enabled; `None` if there is none.
    pub fn is_enabled(&self, name: &str) -> Option<bool> {
        let mut found = false;
        let mut any = false;
        for e in self.stages.iter().flat_map(|st| st.entries.iter()).filter(|e| e.name == name) {
            found = true;
            any |= e.enabled;
        }
        found.then_some(any)
    }

    /// Remove every system named `name` (in all stages); returns how many were removed.
    pub fn remove(&mut self, name: &str) -> usize {
        let mut n = 0;
        for st in &mut self.stages {
            let before = st.entries.len();
            st.entries.retain(|e| e.name != name);
            let removed = before - st.entries.len();
            if removed > 0 {
                n += removed;
                st.dirty = true;
            }
        }
        n
    }

    /// Apply queued edits in order. Unknown names are logged and skipped.
    pub(crate) fn apply_ops(&mut self, ops: Vec<ScheduleOp>) {
        for op in ops {
            match op {
                ScheduleOp::Add { stage, kind, name, order, enabled, run_if } => {
                    let kind = match kind {
                        NewKind::Exclusive(f) => Entry::Exclusive(f),
                        NewKind::Par { mut access, f } => {
                            access.set_name(name);
                            Entry::Par { access, f }
                        }
                    };
                    let entry = self.push(stage, kind, name);
                    let e = &mut entry.stage.entries[entry.index];
                    e.order = order;
                    e.enabled = enabled;
                    e.run_if = run_if;
                }
                ScheduleOp::SetEnabled(name, on) => {
                    if self.set_enabled(&name, on) == 0 {
                        log::warn!("schedule: set_enabled({name}): no such system");
                    }
                }
                ScheduleOp::Remove(name) => {
                    if self.remove(&name) == 0 {
                        log::warn!("schedule: remove({name}): no such system");
                    }
                }
            }
        }
    }

    /// Number of batches of `stage`.
    #[doc(hidden)]
    pub fn batch_count(&mut self, stage: Stage) -> usize {
        self.batches(stage).len()
    }

    pub(crate) fn run(&mut self, stage: Stage, cx: &mut Ctx<'_>, exec: &Executor) {
        let st = &mut self.stages[stage.index()];
        st.ensure_sorted();
        // Run conditions: main thread, sorted order, before any batch is formed.
        let active: Vec<bool> = {
            let rc = RunCtx {
                world: &*cx.world,
                types: cx.types,
                resources: &*cx.resources,
                time: cx.time,
                input: cx.input,
                gamepads: cx.gamepads,
                window: cx.window,
                windows: cx.windows,
            };
            st.entries.iter().map(|e| e.enabled && e.run_if.as_ref().is_none_or(|c| c(&rc))).collect()
        };
        st.ensure_batches(&active);
        let StageSystems { entries, batches, .. } = st;
        for b in batches.iter() {
            let members = &mut entries[b.start..b.end];
            let act = &active[b.start..b.end];
            if b.exclusive {
                let Entry::Exclusive(f) = &mut members[0].kind else { unreachable!("exclusive batch holds an exclusive system") };
                let this_run = cx.world.increment_change_tick();
                cx.last_run = members[0].last_run;
                cx.this_run = this_run;
                cx.resources.set_tick(this_run);
                f(cx);
                members[0].last_run = this_run;
                continue;
            }
            // Parallel batch: every active member gets its own ParCtx over the shared world.
            let mut members: Vec<&mut Sys> = members.iter_mut().zip(act).filter(|(_, a)| **a).map(|(m, _)| m).collect();
            let mut outs: Vec<ParOutput> = (0..members.len()).map(|_| ParOutput::default()).collect();
            // Ticks are assigned in sorted member order, before anything runs, so they never
            // depend on completion order (the 1 vs N thread determinism contract).
            let ticks: Vec<(Tick, Tick)> = members.iter().map(|m| (m.last_run, cx.world.increment_change_tick())).collect();
            {
                let world: &World = &*cx.world;
                let resources: &Resources = &*cx.resources;
                let events: &EventRegistry = &*cx.events;
                let (types, time, input, gamepads, window) = (cx.types, cx.time, cx.input, cx.gamepads, cx.windows);
                let mut tasks: Vec<_> = members
                    .iter_mut()
                    .zip(outs.iter_mut())
                    .zip(ticks.iter().copied())
                    .map(|((entry, out), (last_run, this_run))| {
                        let Entry::Par { access, f } = &mut entry.kind else { unreachable!("parallel batch holds par systems") };
                        let access: &Access = access;
                        move || {
                            let pcx = ParCtx::new(
                                world, types, time, input, gamepads, window, resources, events, access, exec, last_run, this_run,
                            );
                            f(&pcx);
                            *out = pcx.into_output();
                        }
                    })
                    .collect();
                let mut refs: Vec<&mut (dyn FnMut() + Send)> = tasks.iter_mut().map(|t| t as &mut (dyn FnMut() + Send)).collect();
                exec.run(&mut refs);
            }
            for (m, (_, this_run)) in members.iter_mut().zip(&ticks) {
                m.last_run = *this_run;
            }
            // Merge in sorted (execution) order, not completion order.
            for out in &mut outs {
                cx.commands.append(&mut out.commands);
                for send in out.sends.drain(..) {
                    send(&mut *cx.events);
                }
            }
        }
    }
}
