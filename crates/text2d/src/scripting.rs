//! Script and mod access to world-space 2D text via the `engine.text2d` namespace.
//!
//! Matches `efeengine-physics2d` and `efeengine-particles`: status codes, deterministic queued
//! mutation pumping ordered by `(module_id, seq)`, per-module call limits (`256` calls/frame for
//! mods), generation checks after reload/unload, and refusing registration once
//! `Engine::api_open()` is `false`. Mods still need the `"engine.text2d"` (or `"engine"`)
//! namespace permission to import it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use efeengine_core::ecs::entity_from_bits;
use efeengine_core::efevm::{ApiType as T, Caller, HostFn, HostOk, Trap};
use efeengine_core::engine::wire_vec::{WIRE_VEC4, ensure_wire_vec, read_wire_vec4};
use efeengine_core::hecs::Entity;
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId, ScriptHost};

use crate::component::{WorldText, sanitize_text};

/// Host namespace name (`from engine import text2d`).
pub const NS: &str = "engine.text2d";
/// Owner recorded in the API index.
pub const OWNER: &str = "efeengine-text2d";

/// Status code: call succeeded.
pub const STATUS_OK: i32 = 0;
/// Status code: null, malformed, or despawned entity handle.
pub const STATUS_BAD_ENTITY: i32 = 1;
/// Status code: mod per-frame call cap or global queued-op cap reached.
pub const STATUS_LIMIT: i32 = 3;
/// Status code: denied by policy.
pub const STATUS_DENIED: i32 = 4;
/// Status code: invalid argument (non-finite or non-positive size, non-finite color).
pub const STATUS_BAD_ARG: i32 = 5;
/// Status code: `text2d` is unavailable.
pub const STATUS_UNAVAILABLE: i32 = 6;

/// Maximum `engine.text2d` calls (`set`, `remove`) an untrusted mod may make per frame.
pub const MAX_MOD_CALLS_PER_FRAME: usize = 256;
pub(crate) const MAX_QUEUED_OPS: usize = 65_536;
const MAX_VIOLATIONS: usize = 64;

/// A violation a module caused, recorded for diagnostics and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// Module name that triggered the refusal.
    pub module: String,
    /// Function name inside the `engine.text2d` namespace.
    pub function: &'static str,
    /// Status code returned.
    pub status: i32,
}

#[derive(Clone, Debug)]
enum Op {
    Set { entity: Entity, text: String, size: f32, layer: i32, color: [f32; 4] },
    Remove { entity: Entity },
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

    fn reserve_op(&mut self, w: &Who, function: &'static str) -> Result<(), i32> {
        self.ensure_mod(w);
        if !w.trusted {
            let n = self.calls_this_frame.entry(w.id).or_insert(0);
            if *n >= MAX_MOD_CALLS_PER_FRAME {
                return Err(self.deny(w, function, STATUS_LIMIT));
            }
            if self.mod_ops_total >= MAX_QUEUED_OPS {
                return Err(self.deny(w, function, STATUS_LIMIT));
            }
            *n += 1;
            self.mod_ops_total += 1;
        }
        Ok(())
    }

    fn queue_set(&mut self, w: &Who, entity: Option<Entity>, text: &str, size: f32, layer: i32, color: Option<[f32; 4]>) -> i32 {
        let Some(entity) = entity else {
            return self.deny(w, "set", STATUS_BAD_ENTITY);
        };
        if !size.is_finite() || size <= 0.0 {
            return self.deny(w, "set", STATUS_BAD_ARG);
        }
        let Some(color) = color else {
            return self.deny(w, "set", STATUS_BAD_ARG);
        };
        if let Err(st) = self.reserve_op(w, "set") {
            return st;
        }
        let clean = sanitize_text(text);
        self.seq += 1;
        self.ops.push((w.id, w.generation, self.seq, Op::Set { entity, text: clean, size, layer, color }));
        STATUS_OK
    }

    fn queue_remove(&mut self, w: &Who, entity: Option<Entity>) -> i32 {
        let Some(entity) = entity else {
            return self.deny(w, "remove", STATUS_BAD_ENTITY);
        };
        if let Err(st) = self.reserve_op(w, "remove") {
            return st;
        }
        self.seq += 1;
        self.ops.push((w.id, w.generation, self.seq, Op::Remove { entity }));
        STATUS_OK
    }
}

struct Who {
    id: u32,
    generation: u64,
    name: String,
    trusted: bool,
}

/// Resource tracking script and mod queues and per-frame limits for `engine.text2d`.
#[derive(Clone)]
pub struct Text2DScripts {
    shared: Arc<Mutex<Inner>>,
}

const _: fn() = || {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Text2DScripts>();
};

impl Default for Text2DScripts {
    fn default() -> Self {
        Self::new()
    }
}

impl Text2DScripts {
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
}

fn who(c: &mut Caller<'_, ScriptHost>) -> Result<Who, Trap> {
    let h = c.host();
    let id = h.current_module().ok_or_else(|| Trap::Host("engine.text2d: called outside a module".into()))?;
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

/// Applies queued `set` and `remove` operations in deterministic `(module_id, seq)` order after
/// dropping operations from unloaded or reloaded modules.
pub(crate) fn pump(scripts: &Text2DScripts, cx: &mut Ctx<'_>) {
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
        if g.ops.is_empty() {
            return;
        }
        std::mem::take(&mut g.ops)
    };

    ops.sort_by_key(|(m, _, seq, _)| (*m, *seq));
    for (_, _, _, op) in ops {
        match op {
            Op::Set { entity, text, size, layer, color } => {
                if !cx.world.contains(entity) {
                    continue;
                }
                if let Ok(mut existing) = cx.world.get::<&mut WorldText>(entity) {
                    existing.text = text;
                    existing.size = size;
                    existing.layer = layer;
                    existing.color = color;
                } else {
                    let _ = cx.world.insert_one(entity, WorldText { text, size, color, layer, ..WorldText::default() });
                }
            }
            Op::Remove { entity } => {
                if cx.world.contains(entity) {
                    let _ = cx.world.remove_one::<WorldText>(entity);
                }
            }
        }
    }
}

/// Registers the `engine.text2d` namespace and host functions and inserts [`Text2DScripts`] when
/// API registration is still open.
pub(crate) fn register(engine: &mut Engine) -> Option<Text2DScripts> {
    if !engine.api_open() {
        global_warn("[text2d] scripting API not registered: API registration is closed (add Text2DPlugin before the game loop starts)");
        return None;
    }
    match register_all(engine) {
        Ok(scripts) => {
            engine.insert_resource(scripts.clone());
            Some(scripts)
        }
        Err(e) => {
            global_warn(&format!("[text2d] scripting API not registered: {e}"));
            None
        }
    }
}

fn register_all(engine: &mut Engine) -> Result<Text2DScripts, String> {
    ensure_wire_vec(engine, 4, OWNER)?;
    let scripts = Text2DScripts::new();
    engine
        .define_namespace(
            NS,
            1,
            OWNER,
            "World-space 2D text for scripts and mods. `set` and `remove` validate synchronously and apply deterministically before the next frame. Strings are capped at 1,024 characters with control characters (except `\\n`) stripped; `color` is linear straight-alpha RGBA (`Vec4`). Mods need the `engine.text2d` namespace permission and may make at most 256 calls per frame. Status codes: 0 ok, 1 bad entity, 3 limit, 4 denied, 5 bad argument, 6 unavailable.",
        )
        .map_err(|e| e.to_string())?;

    let s = scripts.shared.clone();
    engine
        .register_host_fn(
            HostFn::new(NS, "set")
                .doc("Set or attach a `WorldText` on `entity` with `text` (at most 1,024 chars), `size` (world units per em, finite and > 0), `layer`, and linear RGBA `color` (`Vec4`). Updates existing `WorldText` in place without resetting bold, align, wrap width, or anchor. Returns a status code.")
                .param("entity", T::Entity)
                .param("text", T::Str)
                .param("size", T::F32)
                .param("layer", T::I32)
                .param("color", T::Struct(WIRE_VEC4.into()))
                .result("status", T::I32),
            move |c, a, r| {
                let e = alive_entity(c, a.entity(0)?);
                let text = c.read_str(a.str(1)?)?;
                let size = a.f32(2)?;
                let layer = a.i32(3)?;
                let color = read_wire_vec4(c, a.ptr(4)?)?;
                let st = run(c, &s, |g, w| g.queue_set(w, e, &text, size, layer, color))?;
                r.set_i32(0, st)?;
                Ok(HostOk::Continue)
            },
        )
        .map_err(|e| e.to_string())?;

    let s = scripts.shared.clone();
    engine
        .register_host_fn(
            HostFn::new(NS, "remove")
                .doc("Remove `WorldText` from `entity` on the next frame. Returns a status code.")
                .param("entity", T::Entity)
                .result("status", T::I32),
            move |c, a, r| {
                let e = alive_entity(c, a.entity(0)?);
                let st = run(c, &s, |g, w| g.queue_remove(w, e))?;
                r.set_i32(0, st)?;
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
    fn status_codes_sanitise_and_mod_call_limit() {
        let mut inner = Inner::new();
        let m = mod_who(1, 0, "label_mod", false);
        let e = Entity::DANGLING;
        let white = Some([1.0, 1.0, 1.0, 1.0]);
        assert_eq!(inner.queue_set(&m, None, "hi", 12.0, 0, white), STATUS_BAD_ENTITY);
        assert_eq!(inner.queue_remove(&m, None), STATUS_BAD_ENTITY);
        assert_eq!(inner.queue_set(&m, Some(e), "hi", f32::NAN, 0, white), STATUS_BAD_ARG);
        assert_eq!(inner.queue_set(&m, Some(e), "hi", -5.0, 0, white), STATUS_BAD_ARG);
        assert_eq!(inner.queue_set(&m, Some(e), "hi", 12.0, 0, None), STATUS_BAD_ARG);

        for _ in 0..MAX_MOD_CALLS_PER_FRAME {
            assert_eq!(inner.queue_set(&m, Some(e), "ok\0!", 12.0, 2, white), STATUS_OK);
        }
        assert_eq!(inner.queue_set(&m, Some(e), "over", 12.0, 2, white), STATUS_LIMIT);
        assert_eq!(inner.queue_remove(&m, Some(e)), STATUS_LIMIT);

        inner.begin_frame();
        assert_eq!(inner.queue_remove(&m, Some(e)), STATUS_OK);

        // Trusted scripts bypass MAX_MOD_CALLS_PER_FRAME.
        let t = mod_who(2, 0, "main", true);
        for _ in 0..(MAX_MOD_CALLS_PER_FRAME + 10) {
            assert_eq!(inner.queue_set(&t, Some(e), "hi", 10.0, 0, white), STATUS_OK);
        }
    }

    #[test]
    fn reload_generation_and_drop_remove_stale_ops() {
        let mut inner = Inner::new();
        let m1 = mod_who(1, 0, "a", false);
        let m2 = mod_who(2, 0, "b", false);
        let e = Entity::DANGLING;
        let white = Some([1.0; 4]);
        assert_eq!(inner.queue_set(&m1, Some(e), "one", 10.0, 0, white), STATUS_OK);
        assert_eq!(inner.queue_set(&m2, Some(e), "two", 10.0, 0, white), STATUS_OK);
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
