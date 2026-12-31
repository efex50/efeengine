//! Script and mod access to 2D particles via the `engine.particles2d` namespace.
//!
//! Matches `efeengine-physics2d`'s scripting contract: status codes, deterministic queued
//! mutation pumping ordered by `(module_id, seq)`, per-module call limits, generation checks
//! after reload/unload, and refusing registration once `Engine::api_open()` is `false`. Mods
//! still need the `"engine.particles2d"` (or `"engine"`) namespace permission to import it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use efeengine_core::ecs::entity_from_bits;
use efeengine_core::efevm::{ApiType as T, Caller, HostFn, HostOk, Trap};
use efeengine_core::hecs::Entity;
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId, ScriptHost};

use crate::component::{MAX_PARTICLES_PER_EMITTER, ParticleEmitter2D};
use crate::pool::Particles2D;

/// Host namespace name (`from engine import particles2d`).
pub const NS: &str = "engine.particles2d";
/// Owner recorded in the API index.
pub const OWNER: &str = "efeengine-particles";

/// Status code: call succeeded.
pub const STATUS_OK: i32 = 0;
/// Status code: null, malformed or despawned entity handle.
pub const STATUS_BAD_ENTITY: i32 = 1;
/// Status code: mod per-frame call cap or global queued-op cap reached.
pub const STATUS_LIMIT: i32 = 3;
/// Status code: denied by policy.
pub const STATUS_DENIED: i32 = 4;
/// Status code: invalid argument (for example negative burst count).
pub const STATUS_BAD_ARG: i32 = 5;
/// Status code: `Particles2D` is unavailable.
pub const STATUS_UNAVAILABLE: i32 = 6;

/// Maximum `engine.particles2d` calls (`burst`, `clear`, `count`) an untrusted mod may make per frame.
pub const MAX_MOD_CALLS_PER_FRAME: usize = 256;
pub(crate) const MAX_QUEUED_OPS: usize = 65_536;
const MAX_VIOLATIONS: usize = 64;

/// A violation a module caused, recorded for diagnostics and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// Module name that triggered the refusal.
    pub module: String,
    /// Function name inside the `engine.particles2d` namespace.
    pub function: &'static str,
    /// Status code returned.
    pub status: i32,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Burst { entity: Entity, count: u32 },
    Clear { entity: Entity },
}

struct ModState {
    generation: u64,
    logged: Vec<(&'static str, i32)>,
}

impl ModState {
    fn new(generation: u64) -> Self {
        Self { generation, logged: Vec::new() }
    }
}

struct Inner {
    mods: HashMap<u32, ModState>,
    ops: Vec<(u32, u64, u64, Op)>,
    seq: u64,
    calls_this_frame: HashMap<u32, usize>,
    mod_ops_total: usize,
    counts: HashMap<Entity, u32>,
    violations: Vec<Violation>,
    pending_logs: Vec<String>,
}

impl Inner {
    fn new() -> Self {
        Self {
            mods: HashMap::new(),
            ops: Vec::new(),
            seq: 0,
            calls_this_frame: HashMap::new(),
            mod_ops_total: 0,
            counts: HashMap::new(),
            violations: Vec::new(),
            pending_logs: Vec::new(),
        }
    }

    fn ensure_mod(&mut self, w: &Who) -> &mut ModState {
        let entry = self.mods.entry(w.id).or_insert_with(|| ModState::new(w.generation));
        if entry.generation != w.generation {
            entry.generation = w.generation;
            entry.logged.clear();
            self.calls_this_frame.remove(&w.id);
        }
        entry
    }

    fn begin_frame(&mut self) {
        self.calls_this_frame.clear();
        self.mod_ops_total = 0;
    }

    fn drop_module(&mut self, module_id: u32) {
        self.mods.remove(&module_id);
        self.calls_this_frame.remove(&module_id);
        self.ops.retain(|(m, _, _, _)| *m != module_id);
    }

    fn reset_module_for_generation(&mut self, module_id: u32, generation: u64) {
        if let Some(st) = self.mods.get_mut(&module_id) {
            st.generation = generation;
            st.logged.clear();
        }
        self.calls_this_frame.remove(&module_id);
        self.ops.retain(|(m, g, _, _)| *m != module_id || *g == generation);
    }

    fn deny(&mut self, w: &Who, function: &'static str, status: i32) -> i32 {
        if self.violations.len() >= MAX_VIOLATIONS {
            self.violations.remove(0);
        }
        self.violations.push(Violation { module: w.name.clone(), function, status });
        let st = self.ensure_mod(w);
        if !st.logged.contains(&(function, status)) {
            st.logged.push((function, status));
            self.pending_logs
                .push(format!("[{}] {NS}.{function} refused (status {status}); further identical refusals are not logged", w.name));
        }
        status
    }

    fn reserve_call(&mut self, w: &Who, function: &'static str) -> Result<(), i32> {
        self.ensure_mod(w);
        if !w.trusted {
            let n = self.calls_this_frame.entry(w.id).or_insert(0);
            if *n >= MAX_MOD_CALLS_PER_FRAME {
                return Err(self.deny(w, function, STATUS_LIMIT));
            }
            *n += 1;
        }
        Ok(())
    }

    fn reserve_op(&mut self, w: &Who, function: &'static str) -> Result<(), i32> {
        self.reserve_call(w, function)?;
        if !w.trusted {
            if self.mod_ops_total >= MAX_QUEUED_OPS {
                return Err(self.deny(w, function, STATUS_LIMIT));
            }
            self.mod_ops_total += 1;
        }
        Ok(())
    }

    fn queue_burst(&mut self, w: &Who, entity: Option<Entity>, count: i32) -> i32 {
        let Some(entity) = entity else {
            return self.deny(w, "burst", STATUS_BAD_ENTITY);
        };
        if count < 0 {
            return self.deny(w, "burst", STATUS_BAD_ARG);
        }
        if count == 0 {
            return match self.reserve_call(w, "burst") {
                Ok(()) => STATUS_OK,
                Err(st) => st,
            };
        }
        if let Err(st) = self.reserve_op(w, "burst") {
            return st;
        }
        let clamped = (count as u32).min(MAX_PARTICLES_PER_EMITTER as u32);
        self.seq += 1;
        self.ops.push((w.id, w.generation, self.seq, Op::Burst { entity, count: clamped }));
        STATUS_OK
    }

    fn queue_clear(&mut self, w: &Who, entity: Option<Entity>) -> i32 {
        let Some(entity) = entity else {
            return self.deny(w, "clear", STATUS_BAD_ENTITY);
        };
        if let Err(st) = self.reserve_op(w, "clear") {
            return st;
        }
        self.seq += 1;
        self.ops.push((w.id, w.generation, self.seq, Op::Clear { entity }));
        STATUS_OK
    }

    fn read_count(&mut self, w: &Who, entity: Option<Entity>) -> i32 {
        let Some(entity) = entity else {
            return -self.deny(w, "count", STATUS_BAD_ENTITY);
        };
        if let Err(st) = self.reserve_call(w, "count") {
            return -st;
        }
        self.counts.get(&entity).copied().unwrap_or(0) as i32
    }
}

struct Who {
    id: u32,
    generation: u64,
    name: String,
    trusted: bool,
}

/// Resource tracking script and mod queues, per-frame caps and live counts for `engine.particles2d`.
#[derive(Clone)]
pub struct Particles2DScripts {
    shared: Arc<Mutex<Inner>>,
}

const _: fn() = || {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Particles2DScripts>();
};

impl Default for Particles2DScripts {
    fn default() -> Self {
        Self::new()
    }
}

impl Particles2DScripts {
    /// Creates an empty script bridge state.
    pub fn new() -> Self {
        Self { shared: Arc::new(Mutex::new(Inner::new())) }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Recent violations recorded for diagnostics and tests (up to 64, oldest first).
    pub fn violations(&self) -> Vec<Violation> {
        self.lock().violations.clone()
    }

    /// Clears recorded violations.
    pub fn clear_violations(&self) {
        self.lock().violations.clear();
    }

    /// Copies the latest live particle counts from `particles` without allocating once warm.
    pub(crate) fn sync_counts(&self, particles: &Particles2D) {
        let mut g = self.lock();
        g.counts.clear();
        for (&entity, pool) in &particles.pools {
            g.counts.insert(entity, pool.len() as u32);
        }
    }
}

fn who(c: &mut Caller<'_, ScriptHost>) -> Result<Who, Trap> {
    let h = c.host();
    let id = h.current_module().ok_or_else(|| Trap::Host("engine.particles2d: called outside a module".into()))?;
    let name = h.module_name(id).unwrap_or("?").to_string();
    let generation = h.module_generation(id).unwrap_or(0);
    Ok(Who { id: id.0, generation, name, trusted: !h.is_mod(id) })
}

fn run<R>(c: &mut Caller<'_, ScriptHost>, shared: &Arc<Mutex<Inner>>, f: impl FnOnce(&mut Inner, &Who) -> R) -> Result<R, Trap> {
    let w = who(c)?;
    let (res, logs) = {
        let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
        let res = f(&mut g, &w);
        (res, std::mem::take(&mut g.pending_logs))
    };
    for line in logs {
        c.host().log(LogLevel::Warn, line);
    }
    Ok(res)
}

fn alive_entity(c: &mut Caller<'_, ScriptHost>, bits: u64) -> Option<Entity> {
    entity_from_bits(bits).filter(|e| c.host().world().contains(*e))
}

/// Applies queued `burst` and `clear` operations in deterministic `(module_id, seq)` order after
/// dropping operations from unloaded or reloaded modules.
pub(crate) fn pump(scripts: &Particles2DScripts, cx: &mut Ctx<'_>) {
    let mut ops = {
        let mut g = scripts.lock();
        g.begin_frame();
        let mut owners: HashSet<u32> = g.mods.keys().copied().collect();
        owners.extend(g.ops.iter().map(|(m, _, _, _)| *m));
        for m in owners {
            match cx.scripting.module_generation(ModuleId(m)) {
                None => g.drop_module(m),
                Some(generation) => {
                    let changed = g.mods.get(&m).is_some_and(|st| st.generation != generation);
                    if changed {
                        g.reset_module_for_generation(m, generation);
                    }
                }
            }
        }
        g.counts.retain(|e, _| cx.world.contains(*e));
        if g.ops.is_empty() {
            return;
        }
        std::mem::take(&mut g.ops)
    };

    ops.sort_by_key(|(m, _, seq, _)| (*m, *seq));
    let mut cleared = Vec::new();
    if let Some(particles) = cx.resources.get_mut::<Particles2D>() {
        for (_, _, _, op) in ops {
            match op {
                Op::Burst { entity, count } => {
                    if cx.world.contains(entity) && cx.world.get::<&ParticleEmitter2D>(entity).is_ok() {
                        particles.burst(entity, count);
                    }
                }
                Op::Clear { entity } => {
                    particles.clear(entity);
                    cleared.push(entity);
                }
            }
        }
    }
    if !cleared.is_empty() {
        let mut g = scripts.lock();
        for e in cleared {
            g.counts.remove(&e);
        }
    }
}

/// Registers the `engine.particles2d` namespace and host functions and inserts
/// [`Particles2DScripts`] when API registration is still open.
pub(crate) fn register(engine: &mut Engine) -> Option<Particles2DScripts> {
    if !engine.api_open() {
        global_warn(
            "[particles2d] scripting API not registered: API registration is closed (add Particles2DPlugin before the game loop starts)",
        );
        return None;
    }
    match register_all(engine) {
        Ok(scripts) => {
            engine.insert_resource(scripts.clone());
            Some(scripts)
        }
        Err(e) => {
            global_warn(&format!("[particles2d] scripting API not registered: {e}"));
            None
        }
    }
}

fn register_all(engine: &mut Engine) -> Result<Particles2DScripts, String> {
    let scripts = Particles2DScripts::new();
    engine
        .define_namespace(
            NS,
            1,
            OWNER,
            "2D CPU particles for scripts and mods. `burst` and `clear` validate synchronously and apply deterministically before the next step. `count` reads the last stepped live count. Mods need the `engine.particles2d` namespace permission and may make at most 256 calls per frame. Status codes: 0 ok, 1 bad entity, 3 limit, 4 denied, 5 bad argument, 6 unavailable.",
        )
        .map_err(|e| e.to_string())?;

    let s = scripts.shared.clone();
    engine
        .register_host_fn(
            HostFn::new(NS, "burst")
                .doc("Queue `count` particles (clamped to 8192; negative returns status 5) to spawn on `entity`'s `ParticleEmitter2D` on the next step. Returns a status code.")
                .param("entity", T::Entity)
                .param("count", T::I32)
                .result("status", T::I32),
            move |c, a, r| {
                let e = alive_entity(c, a.entity(0)?);
                let count = a.i32(1)?;
                let st = run(c, &s, |g, w| g.queue_burst(w, e, count))?;
                r.set_i32(0, st)?;
                Ok(HostOk::Continue)
            },
        )
        .map_err(|e| e.to_string())?;

    let s = scripts.shared.clone();
    engine
        .register_host_fn(
            HostFn::new(NS, "clear")
                .doc("Clear all live particles, pending bursts and accumulator for `entity`, resetting its RNG to `seed`. Returns a status code.")
                .param("entity", T::Entity)
                .result("status", T::I32),
            move |c, a, r| {
                let e = alive_entity(c, a.entity(0)?);
                let st = run(c, &s, |g, w| g.queue_clear(w, e))?;
                r.set_i32(0, st)?;
                Ok(HostOk::Continue)
            },
        )
        .map_err(|e| e.to_string())?;

    let s = scripts.shared.clone();
    engine
        .register_host_fn(
            HostFn::new(NS, "count")
                .doc("Return the last stepped live particle count for `entity` (`>= 0`), or a negated status code (`-1` bad entity, `-3` mod call limit).")
                .param("entity", T::Entity)
                .result("count", T::I32),
            move |c, a, r| {
                let e = alive_entity(c, a.entity(0)?);
                let count = run(c, &s, |g, w| g.read_count(w, e))?;
                r.set_i32(0, count)?;
                Ok(HostOk::Continue)
            },
        )
        .map_err(|e| e.to_string())?;

    Ok(scripts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mod_who(id: u32, generation: u64, name: &str, trusted: bool) -> Who {
        Who { id, generation, name: name.to_string(), trusted }
    }

    #[test]
    fn status_codes_and_mod_call_limit() {
        let mut inner = Inner::new();
        let m = mod_who(1, 0, "spark_mod", false);
        let e = Entity::DANGLING;
        assert_eq!(inner.queue_burst(&m, None, 4), STATUS_BAD_ENTITY);
        assert_eq!(inner.queue_clear(&m, None), STATUS_BAD_ENTITY);
        assert_eq!(inner.read_count(&m, None), -STATUS_BAD_ENTITY);
        assert_eq!(inner.queue_burst(&m, Some(e), -1), STATUS_BAD_ARG);

        for _ in 0..MAX_MOD_CALLS_PER_FRAME {
            assert_eq!(inner.queue_burst(&m, Some(e), 2), STATUS_OK);
        }
        assert_eq!(inner.queue_burst(&m, Some(e), 2), STATUS_LIMIT);
        assert_eq!(inner.queue_clear(&m, Some(e)), STATUS_LIMIT);
        assert_eq!(inner.read_count(&m, Some(e)), -STATUS_LIMIT);

        inner.begin_frame();
        assert_eq!(inner.read_count(&m, Some(e)), 0);
        assert_eq!(inner.queue_burst(&m, Some(e), 0), STATUS_OK);

        // Trusted scripts are not capped by MAX_MOD_CALLS_PER_FRAME.
        let t = mod_who(2, 0, "main", true);
        for _ in 0..(MAX_MOD_CALLS_PER_FRAME + 10) {
            assert_eq!(inner.queue_burst(&t, Some(e), 1), STATUS_OK);
        }
    }

    #[test]
    fn reload_generation_and_drop_remove_stale_ops() {
        let mut inner = Inner::new();
        let m1 = mod_who(1, 0, "a", false);
        let m2 = mod_who(2, 0, "b", false);
        let e = Entity::DANGLING;
        assert_eq!(inner.queue_burst(&m1, Some(e), 5), STATUS_OK);
        assert_eq!(inner.queue_burst(&m2, Some(e), 3), STATUS_OK);
        inner.reset_module_for_generation(1, 1);
        assert_eq!(inner.ops.len(), 1);
        assert_eq!(inner.ops[0].0, 2);
        inner.drop_module(2);
        assert!(inner.ops.is_empty());
    }

    #[test]
    fn register_refuses_when_api_is_closed() {
        let mut e = Engine::with_config(EngineConfig::headless()).unwrap();
        e.run_frames(1, 1.0 / 60.0);
        assert!(!e.api_open());
        assert!(register(&mut e).is_none());
        assert!(e.api_index().namespaces.iter().all(|n| n.name != NS));
    }
}
