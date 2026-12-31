//! The script system: runs `init`, `frame(dt)` and per-entity `Script` entries across lanes.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;

use efemod::{Role, Side};
use hecs::Entity;

use super::Scripting;
use super::host::{self, CallResults, ModuleSlot, RunError, ScriptHost};
use super::system_plan::{CallTarget, ENTRY_PARAMS, ENTRY_RESULTS, resolve_target};
use super::types::{LogLevel, ModuleId, Script, ScriptEvent, ScriptReloadPolicy, ScriptStats, TargetedScriptEvent, monotonic_now};
use crate::engine::parallel::Executor;
use crate::engine::schedule::Ctx;
#[cfg(not(feature = "buke"))]
use crate::engine::types::entity_to_bits;

/// The reload check (native watched files, mod sources): a separate system of `Stage::PreUpdate`
/// so it keeps running while the game is frozen in the editor (the editor never freezes it; see
/// `docs/IN_GAME_EDITOR.md`). Throttled by wall-clock time (game time does not advance while
/// frozen) and by game time (a headless run covers seconds of game time in milliseconds).
pub(crate) fn script_reload(cx: &mut Ctx<'_>) {
    let scripting = &mut *cx.scripting;
    if !scripting.is_active() {
        return;
    }
    let reloaded = scripting.check_reload(monotonic_now(), cx.time.elapsed(), cx.resources);
    if !reloaded.is_empty() {
        for s in cx.world.query_mut::<&mut Script>() {
            if reloaded.contains(&s.module) {
                s.state = 0;
            }
        }
    }
}

/// The script system: first system of `Stage::Update`. Exclusive; the lanes run in parallel
/// inside it (through the engine's executor).
pub(crate) fn script_system(cx: &mut Ctx<'_>) {
    let scripting = &mut *cx.scripting;
    if !scripting.is_active() {
        return;
    }
    cx.scripting.defer_init = cx.resources.get::<ScriptReloadPolicy>().is_some_and(|p| p.defer_init);
    cx.scripting.set_role(cx.resources.get::<Role>().map(|r| *r));
    let mut events_in = cx.scripting.take_events_in_buf();
    events_in.clear();
    for ev in cx.events::<ScriptEvent>() {
        events_in.push(ev.clone());
    }
    let mut events_to = cx.scripting.take_events_to_buf();
    events_to.clear();
    for t in cx.events::<TargetedScriptEvent>() {
        if cx.scripting.module_generation(t.module) == Some(t.generation) {
            events_to.push((t.module.0, t.event.clone()));
        }
    }
    let scripting = &mut *cx.scripting;
    scripting.enter(cx.world, cx.types, cx.time, cx.input, events_in, events_to);
    scripting.run_frame(cx.exec);
    scripting.leave(cx.world, cx.commands);
    let out = scripting.take_events();
    for ev in out {
        cx.send(ev);
    }
}

/// The lanes of `modules`: connected components of the "imports a function of a namespace owned
/// by" relation between loaded modules (docs/PARALLEL_SPEC.md 7.2). Members ascend by id, lanes
/// ascend by their smallest id. Modules call each other only through provides, which run the
/// other module's instance inside the caller's call, so a lane is closed under calls.
fn compute_lanes(modules: &[ModuleSlot], registry: &efevm::HostRegistry<ScriptHost>) -> Vec<Vec<usize>> {
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let n = modules.len();
    let mut parent: Vec<usize> = (0..n).collect();
    let by_name: HashMap<&str, usize> = modules.iter().enumerate().filter(|(_, m)| m.loaded).map(|(i, m)| (m.name.as_str(), i)).collect();
    for (i, m) in modules.iter().enumerate().filter(|(_, m)| m.loaded) {
        for imp in &m.module.data().imports {
            let Some(owner) = registry.namespace(&imp.namespace).map(|ns| ns.owner.as_str()) else { continue };
            if let Some(&j) = by_name.get(owner) {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                if a != b {
                    // the smaller id stays the root, so a lane is found by its smallest member
                    parent[a.max(b)] = a.min(b);
                }
            }
        }
    }
    let mut lanes: Vec<Vec<usize>> = Vec::new();
    let mut lane_of: HashMap<usize, usize> = HashMap::new();
    for i in (0..n).filter(|&i| modules[i].loaded) {
        let r = find(&mut parent, i);
        let l = *lane_of.entry(r).or_insert_with(|| {
            lanes.push(Vec::new());
            lanes.len() - 1
        });
        lanes[l].push(i);
    }
    lanes
}

/// Resolves and caches an entity script entry target on `slot` without allocating on cache hits.
fn cached_entry_func(slot: &mut ModuleSlot, entry: &str) -> Result<u32, (bool, String)> {
    if let Some((_, target)) = slot.entry_targets.iter().find(|(n, _)| n == entry) {
        return match target {
            CallTarget::Func(f) => Ok(*f),
            CallTarget::Missing => Err((true, String::new())),
            CallTarget::Mismatch(m) => Err((false, m.clone())),
        };
    }
    let target = resolve_target(&slot.module, entry, ENTRY_PARAMS, ENTRY_RESULTS);
    let out = match &target {
        CallTarget::Func(f) => Ok(*f),
        CallTarget::Missing => Err((true, String::new())),
        CallTarget::Mismatch(m) => Err((false, m.clone())),
    };
    slot.entry_targets.push((entry.to_string(), target));
    out
}

impl ScriptHost {
    fn report(&mut self, id: ModuleId, what: &str, e: RunError) {
        let name = self.module_name(id).unwrap_or("?").to_string();
        match e {
            RunError::OutOfBudget => {
                let budget = self.slot(id).map_or(0, |m| m.budget);
                self.log(
                    LogLevel::Warn,
                    format!("[{name}] `{what}` ran out of its budget of {budget} units; the rest of this module is skipped this frame"),
                );
            }
            other => self.log(LogLevel::Error, format!("[{name}] `{what}` failed: {other}")),
        }
    }

    fn run_with_origin(
        &mut self,
        id: ModuleId,
        func: u32,
        args: &[u64],
        #[cfg_attr(not(feature = "buke"), allow(unused_variables))] generation: u64,
        #[cfg_attr(not(feature = "buke"), allow(unused_variables))] system_id: u16,
        #[cfg_attr(not(feature = "buke"), allow(unused_variables))] side: Side,
    ) -> Result<CallResults, RunError> {
        #[cfg(feature = "buke")]
        {
            let ctx = super::buke_rt::ExecutionContext::sync_spawn();
            let origin = super::buke_rt::TaskOrigin { module_generation: generation, system_id, side: super::buke_tasks::side_to_u8(side) };
            self.run_func_with_ctx(id, func, args, Some((ctx, origin)))
        }
        #[cfg(not(feature = "buke"))]
        {
            self.run_func(id, func, args)
        }
    }

    /// Run one lane: budgets reset, pending `init`s of its modules, then (with `frame`) per
    /// module, by id: cancel/resume tasks, untagged conventional `frame(dt)`, explicit frame
    /// systems in declaration order, and eligible attached `Script` entries.
    fn run_lane(&mut self, lane: &[usize], frame: bool) {
        for (local, _) in lane.iter().enumerate() {
            if let Some(s) = self.slots[local].as_mut() {
                s.remaining = s.budget;
            }
        }
        for (local, &idx) in lane.iter().enumerate() {
            let id = ModuleId(idx as u32);
            let slot = self.slots[local].as_mut().expect("lane member");
            if !slot.pending_init || self.defer_init {
                // Deferred (the editor is frozen): the init stays pending and runs on the first
                // frame after `defer_init` goes false.
                continue;
            }
            slot.pending_init = false;
            slot.remaining = slot.budget;
            let generation = slot.generation;
            let func = match &slot.init_target {
                CallTarget::Missing => continue,
                CallTarget::Mismatch(m) => {
                    let text = format!("[{}] init is not run: {m}", slot.name);
                    self.log(LogLevel::Warn, text);
                    continue;
                }
                CallTarget::Func(f) => *f,
            };
            if let Err(e) = self.run_with_origin(id, func, &[], generation, 0, Side::Hybrid) {
                self.report(id, "init", e);
            }
        }
        #[cfg(feature = "buke")]
        for (local, &idx) in lane.iter().enumerate() {
            let id = ModuleId(idx as u32);
            let slot = self.slots[local].as_mut().expect("lane member");
            let Some(export) = slot.repl_call.take() else { continue };
            slot.remaining = slot.budget;
            let ctx = Some((super::buke_rt::ExecutionContext::sync_none(), super::buke_rt::TaskOrigin::default()));
            let r = self.run_export_with_ctx(id, &export, &[], ctx).map(|vals| vals.as_slice().to_vec()).map_err(|e| e.to_string());
            self.slots[local].as_mut().expect("lane member").repl_result = Some(r);
        }
        if !frame {
            return;
        }
        for (local, _) in lane.iter().enumerate() {
            let slot = self.slots[local].as_mut().expect("lane member");
            slot.remaining = slot.budget;
        }
        let view = self.frame.clone();
        let dt = view.time.delta();
        let role = view.role;
        for (local, &idx) in lane.iter().enumerate() {
            let id = ModuleId(idx as u32);
            #[cfg(feature = "buke")]
            let mut exhausted = self.run_module_tasks(id, role);
            #[cfg(not(feature = "buke"))]
            let mut exhausted = false;

            if !exhausted {
                enum FrameStep {
                    Run(u32, u64),
                    Skip,
                    Warn(String),
                }
                let step = {
                    let slot = self.slots[local].as_ref().expect("lane member");
                    match &slot.system_plan.legacy_frame {
                        CallTarget::Func(f) => FrameStep::Run(*f, slot.generation),
                        CallTarget::Missing => FrameStep::Skip,
                        CallTarget::Mismatch(m) => FrameStep::Warn(format!("[{}] frame is not run: {m}", slot.name)),
                    }
                };
                match step {
                    FrameStep::Run(func, generation) => {
                        if let Err(e) = self.run_with_origin(id, func, &[dt.to_bits() as u64], generation, 0, Side::Hybrid) {
                            exhausted = matches!(e, RunError::OutOfBudget);
                            self.report(id, "frame", e);
                        }
                    }
                    FrameStep::Warn(msg) => self.warn_once(format!("frame:{idx}"), msg),
                    FrameStep::Skip => {}
                }
            }

            if !exhausted {
                let (frame_count, generation) = {
                    let slot = self.slots[local].as_ref().expect("lane member");
                    (slot.system_plan.frames.len(), slot.generation)
                };
                for fi in 0..frame_count {
                    if exhausted {
                        break;
                    }
                    let (func, side, system_id) = {
                        let slot = self.slots[local].as_ref().expect("lane member");
                        let fs = &slot.system_plan.frames[fi];
                        match fs.target {
                            CallTarget::Func(f) => (f, fs.side, fs.system_id),
                            CallTarget::Missing | CallTarget::Mismatch(_) => continue,
                        }
                    };
                    if !side.runs_on(role) {
                        continue;
                    }
                    if let Err(e) = self.run_with_origin(id, func, &[dt.to_bits() as u64], generation, system_id, side) {
                        exhausted = matches!(e, RunError::OutOfBudget);
                        let export = self.slots[local].as_ref().expect("lane member").system_plan.frames[fi].export.clone();
                        self.report(id, &export, e);
                    }
                }
            }

            if exhausted || view.jobs.is_empty() {
                continue;
            }
            let target_mod = idx as u32;
            let start = view.jobs.partition_point(|j| j.0 < target_mod);
            let end = start + view.jobs[start..].partition_point(|j| j.0 == target_mod);
            for &(_, e) in &view.jobs[start..end] {
                if exhausted {
                    break;
                }
                let Ok(script) = view.world.get::<&Script>(e) else {
                    continue;
                };
                let entry = script.entry.as_str();
                let state = script.state;
                let (func, side, system_id, generation) = {
                    let slot = self.slots[local].as_mut().expect("lane member");
                    let declared = if slot.system_plan.entities.is_empty() { None } else { slot.system_plan.entities.get(entry) };
                    if let Some(ent) = declared {
                        if !ent.side.runs_on(role) {
                            continue;
                        }
                        (ent.func, ent.side, ent.system_id, slot.generation)
                    } else {
                        match cached_entry_func(slot, entry) {
                            Ok(f) => (f, Side::Hybrid, 0, slot.generation),
                            Err((missing, msg)) => {
                                let warn_text = if missing {
                                    format!("[{}] has no exported function `{entry}`; scripts using it are skipped", slot.name)
                                } else {
                                    format!(
                                        "[{}] entry {msg} (entry functions take (entity, dt: f32, state: i64) -> i64); scripts using it are skipped",
                                        slot.name
                                    )
                                };
                                self.warn_once(format!("entry:{idx}:{entry}"), warn_text);
                                continue;
                            }
                        }
                    }
                };
                #[cfg(feature = "buke")]
                let run = self.run_script_entry(id, e, entry, func, dt, state, generation, system_id, side);
                #[cfg(not(feature = "buke"))]
                let run = self.run_func(id, func, &[entity_to_bits(e), dt.to_bits() as u64, state as u64]);
                match run {
                    Ok(r) => {
                        if let Some(&v) = r.first() {
                            self.script_state.push((e, v as i64));
                        }
                    }
                    Err(err) => {
                        exhausted = matches!(err, RunError::OutOfBudget);
                        self.report(id, entry, err);
                    }
                }
            }
        }
    }
}

impl Scripting {
    /// The lanes of the loaded modules (docs/PARALLEL_SPEC.md 7.2): modules joined by provides
    /// (one imports a namespace the other owns) share a lane; every other module is alone.
    /// Ascending by smallest module id; members ascending.
    pub fn lanes(&self) -> Vec<Vec<ModuleId>> {
        compute_lanes(&self.modules, &self.registry).into_iter().map(|l| l.into_iter().map(|i| ModuleId(i as u32)).collect()).collect()
    }

    /// Rebuilds cached `module_names`, `lanes`, `module_owner` and `lane_hosts` after a module
    /// load, unload or reload.
    pub(super) fn ensure_topology(&mut self) {
        if !self.topology_dirty {
            return;
        }
        self.topology_dirty = false;
        self.module_names = self.modules.iter().map(|m| m.name.clone()).collect::<Vec<_>>().into();
        self.lanes = compute_lanes(&self.modules, &self.registry);
        let mut owner = vec![(u32::MAX, u32::MAX); self.modules.len()];
        for (li, lane) in self.lanes.iter().enumerate() {
            for (local, &idx) in lane.iter().enumerate() {
                owner[idx] = (li as u32, local as u32);
            }
        }
        self.module_owner = owner.into();
        self.lane_hosts.truncate(self.lanes.len());
        while self.lane_hosts.len() < self.lanes.len() {
            let li = self.lane_hosts.len();
            self.lane_hosts.push(ScriptHost::lane(
                Arc::clone(&self.empty_frame),
                li,
                Arc::clone(&self.module_owner),
                self.lanes[li].len(),
                self.defer_init,
            ));
        }
    }

    /// Records the runtime [`Role`] read once at the start of the scripting phase.
    pub(crate) fn set_role(&mut self, role: Option<Role>) {
        self.role = role;
    }

    /// Run `init` of every module that has not had it yet (outside a frame; the lanes still run
    /// through the executor and merge the same way).
    pub(crate) fn run_inits(&mut self, exec: &Executor) {
        self.run_phase(exec, false);
    }

    /// One frame of scripting, with the world in the snapshot: budgets reset, pending `init`s,
    /// then per loaded module: tasks, untagged `frame(dt)`, explicit frame systems in declaration
    /// order, and eligible `Script` entries. Lanes run as tasks of `exec` and their buffers merge
    /// in lane order afterwards.
    pub(crate) fn run_frame(&mut self, exec: &Executor) {
        self.run_phase(exec, true);
    }

    fn run_phase(&mut self, exec: &Executor, frame: bool) {
        self.ensure_topology();
        let role = frame.then_some(self.role).flatten();
        let role_transition = if frame {
            let prev = self.last_role.filter(|&p| p != role);
            self.last_role = Some(role);
            prev
        } else {
            None
        };
        let mut frame_arc = self.frame_arc.take().expect("Scripting::enter before running scripts");
        {
            let view = Arc::get_mut(&mut frame_arc).expect("no lane holds the frame snapshot between phases");
            view.role = role;
            // Explicit reloads (`reload_buke`, `reload_module`) cannot mutate `World` directly;
            // clear matching `Script.state` before snapshotting so stale handles never reach new code.
            // On a role transition, also reset `Script.state` for entity entries leaving or
            // re-entering eligibility.
            let mut any_reset = false;
            for m in &self.modules {
                if m.loaded && m.state_reset_pending {
                    any_reset = true;
                    break;
                }
            }
            if any_reset || role_transition.is_some() {
                let reset_ids: Vec<ModuleId> = if any_reset {
                    self.modules
                        .iter_mut()
                        .enumerate()
                        .filter_map(|(i, m)| (m.loaded && std::mem::take(&mut m.state_reset_pending)).then_some(ModuleId(i as u32)))
                        .collect()
                } else {
                    Vec::new()
                };
                for s in view.world.query_mut::<&mut Script>() {
                    if reset_ids.contains(&s.module) {
                        s.state = 0;
                        continue;
                    }
                    if let Some(prev_role) = role_transition
                        && let Some(m) = self.modules.get(s.module.0 as usize)
                        && m.loaded
                    {
                        let side = m.system_plan.entity_side(&s.entry);
                        if side.runs_on(prev_role) != side.runs_on(role) {
                            s.state = 0;
                        }
                    }
                }
            }
            view.module_names = Arc::clone(&self.module_names);
            view.jobs.clear();
            if frame {
                for (e, s) in &mut view.world.query::<(Entity, &Script)>() {
                    view.jobs.push((s.module.0, e));
                }
                if !view.jobs.is_sorted_by_key(|j| j.0) {
                    view.jobs.sort_by_key(|j| j.0);
                }
            }
            // Spawn pools, reserved here in module-id order so the ids are the same for every
            // thread count (reservation is atomic, so reserving inside a lane would depend on timing).
            for m in &mut self.modules {
                if m.loaded && m.may_spawn {
                    let n = m.pool_size;
                    m.pool_initial = n;
                    m.spawn_pool.clear();
                    m.spawn_pool.reserve(n.saturating_sub(m.spawn_pool.capacity()));
                    for _ in 0..n {
                        m.spawn_pool.push_back(view.world.reserve_entity());
                    }
                } else {
                    m.pool_initial = 0;
                    m.spawn_pool.clear();
                }
            }
        }

        // Reset per-frame external-provider call counters only when at least one native provider is loaded.
        if self.external_count > 0 {
            for slot in &mut self.modules {
                if let Some(ext) = &mut slot.external {
                    ext.stats.calls_this_frame = 0;
                }
            }
        }

        // Move module slots into their dense lane hosts without reallocating.
        let n = self.modules.len();
        self.master_slots.clear();
        self.master_slots.reserve(n.saturating_sub(self.master_slots.capacity()));
        for slot in self.modules.drain(..) {
            self.master_slots.push(Some(slot));
        }
        let defer_init = self.defer_init;
        for (li, (host, lane)) in self.lane_hosts.iter_mut().zip(&self.lanes).enumerate() {
            host.prepare_for_frame(Arc::clone(&frame_arc), li, Arc::clone(&self.module_owner), defer_init);
            host.slots.reserve(lane.len().saturating_sub(host.slots.capacity()));
            for &i in lane {
                host.slots.push(self.master_slots[i].take());
            }
        }

        // Run inline without allocating closure/ref vectors when there is one lane or no parallel run.
        let parallel = self.lanes.len() > 1 && exec.threads() > 1 && efeengine_platform::thread::pool::global().is_some();
        if parallel {
            let mut tasks: Vec<_> = self.lane_hosts.iter_mut().zip(&self.lanes).map(|(h, lane)| move || h.run_lane(lane, frame)).collect();
            let mut refs: Vec<&mut (dyn FnMut() + Send)> = tasks.iter_mut().map(|t| t as &mut (dyn FnMut() + Send)).collect();
            exec.run(&mut refs);
        } else {
            let mut first_panic = None;
            for (host, lane) in self.lane_hosts.iter_mut().zip(&self.lanes) {
                if let Err(p) = catch_unwind(AssertUnwindSafe(|| host.run_lane(lane, frame)))
                    && first_panic.is_none()
                {
                    first_panic = Some(p);
                }
            }
            if let Some(p) = first_panic {
                resume_unwind(p);
            }
        }

        // Return module slots and release lane frame references so `Arc::get_mut` succeeds below.
        for (host, lane) in self.lane_hosts.iter_mut().zip(&self.lanes) {
            host.release_frame(Arc::clone(&self.empty_frame));
            for (local, &i) in lane.iter().enumerate() {
                self.master_slots[i] = host.slots[local].take();
            }
            host.slots.clear();
        }
        for slot in self.master_slots.drain(..) {
            self.modules.push(slot.expect("every module slot returns from its lane"));
        }

        // Merge, in lane order directly from the lane hosts.
        let view =
            Arc::get_mut(&mut frame_arc).expect("script lanes still hold the frame snapshot after the script phase (a lane host leaked)");
        let mut stats = ScriptStats { lanes: self.lanes.len(), ..Default::default() };
        self.written_buf.clear();
        for (li, host) in self.lane_hosts.iter().enumerate() {
            for (i, (e, c, bytes)) in host.writes.iter().enumerate() {
                if host.write_index.get(&(*e, *c)) != Some(&i) {
                    continue; // overwritten later in this lane: only the last write counts
                }
                match self.written_buf.insert((*e, *c), li) {
                    Some(prev) if prev != li => {
                        stats.write_conflicts += 1;
                        ::log::debug!("script write conflict on {e:?} component {c:#010x}: lane {li} overwrites lane {prev}");
                    }
                    _ => {}
                }
                if let Ok(entry) = view.types.component(*c)
                    && let Err(err) = entry.write(&mut view.world, *e, bytes)
                {
                    ::log::debug!("script write on {e:?} component {c:#010x} failed at the merge: {err}");
                }
            }
        }
        for host in &self.lane_hosts {
            for &(e, v) in &host.script_state {
                if let Ok(mut s) = view.world.get::<&mut Script>(e) {
                    s.state = v;
                }
            }
        }
        for host in &mut self.lane_hosts {
            self.pending.append(&mut host.commands);
        }
        self.overflow_buf.clear();
        for host in &mut self.lane_hosts {
            stats.dropped_events += host.dropped_events;
            for ev in host.events_out.drain(..) {
                if self.events_out.len() < host::MAX_EVENTS {
                    self.events_out.push(ev);
                } else {
                    stats.dropped_events += 1;
                }
            }
            for l in host.logs.drain(..) {
                if self.logs.len() < host::MAX_LOG_LINES {
                    self.logs.push(l);
                }
            }
            for (k, t) in host.warns.drain(..) {
                if self.warned.insert(k) && self.logs.len() < host::MAX_LOG_LINES {
                    self.logs.push(super::types::LogLine { level: LogLevel::Warn, text: t });
                }
            }
            for (&id, &c) in &host.overflow {
                *self.overflow_buf.entry(id).or_insert(0) += c;
                stats.spawn_overflows += c;
            }
        }
        if stats.write_conflicts > 0 {
            self.log(
                LogLevel::Warn,
                format!("{} script write conflicts this frame (several modules set the same component of the same entity; the later module won)", stats.write_conflicts),
            );
        }
        // Unused pool entities are despawned (after everything else); the pool follows demand.
        for (idx, slot) in self.modules.iter_mut().enumerate() {
            if !slot.loaded || !slot.may_spawn {
                continue;
            }
            let used = slot.pool_initial - slot.spawn_pool.len();
            let demand = used + self.overflow_buf.get(&ModuleId(idx as u32)).copied().unwrap_or(0) as usize;
            slot.pool_size = (2 * demand).clamp(host::MIN_POOL, host::MAX_POOL);
            for e in slot.spawn_pool.drain(..) {
                self.pending.despawn(e);
            }
        }
        self.stats = stats;
        // Scripts that point at a module that is not loaded.
        if !view.jobs.is_empty() {
            let mut prev: Option<u32> = None;
            for &(m, _) in &view.jobs {
                if prev == Some(m) {
                    continue;
                }
                prev = Some(m);
                if !self.modules.get(m as usize).is_some_and(|s| s.loaded) {
                    self.warn_once(format!("gone:{m}"), format!("scripts refer to module id {m}, which is not loaded; they are skipped"));
                }
            }
        }
        self.frame_arc = Some(frame_arc);
    }
}
