//! Shared state, status codes, limits, validation helpers, and resource wrapper for `physics2d`
//! scripting.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use efeengine_core::ecs::entity_from_bits;
use efeengine_core::efevm::{Caller, GuestSlice, Trap};
use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec2;
use efeengine_core::scripting::{LogLevel, ScriptHost};

use crate::character::CharacterController2D;
use crate::components::{ColliderShape2D, CollisionGroups2D, RigidBodyType2D};
use crate::world::Physics2D;

/// Host namespace name.
pub const NS: &str = "physics2d";
/// Owner recorded in the API index.
pub const OWNER: &str = "efeengine-physics2d";
/// Canonical wire struct name for `Vec2` parameters and results (`f64` x, y).
pub const BUKE_VEC2_STRUCT: &str = "BukeVec2";
/// Result struct returned by `cast_ray`, `cast_ray_groups`, and `cast_ball`.
pub const RAY_HIT_STRUCT: &str = "RayHit2D";
/// Trailing parameter name recognized by Büke's copy ABI as a hidden struct return value.
pub(crate) const OUT_STRUCT_PARAM: &str = "__buke_out_struct";

/// Status code: call succeeded.
pub const STATUS_OK: i32 = 0;
/// Status code: null, malformed, or despawned entity handle.
pub const STATUS_BAD_ENTITY: i32 = 1;
/// Status code: mod per-frame op/query cap or global queued-op cap reached.
pub const STATUS_LIMIT: i32 = 3;
/// Status code: denied by policy (for example a mod trying to change gravity).
pub const STATUS_DENIED: i32 = 4;
/// Status code: invalid argument (NaN, infinite, non-positive size, zero direction, unknown body kind, out-of-range mask).
pub const STATUS_BAD_ARG: i32 = 5;
/// Status code: `Physics2D` is not currently lent to scripts (for example during `init` at load, or after the game removed it).
pub const STATUS_UNAVAILABLE: i32 = 6;
/// Status code: `physics2d.jump` was refused because the character is not grounded (or already has a jump queued).
pub const STATUS_NOT_GROUNDED: i32 = 7;

/// Maximum queued mutating operations a mod may issue per frame.
pub const MAX_MOD_OPS_PER_FRAME: usize = 1024;
/// Maximum immediate queries (ray, sweep, overlap, reads) a mod may issue per frame.
pub const MAX_MOD_QUERIES_PER_FRAME: usize = 1024;
pub(crate) const MAX_QUEUED_OPS: usize = 65_536;
/// Maximum entities retained per `overlap_ball` / `overlap_box` result buffer.
pub const MAX_OVERLAP_RESULTS: usize = 1024;
const MAX_VIOLATIONS: usize = 64;
pub(crate) const MIN_DIR_LEN_SQ: f32 = 1e-12;
pub(crate) const BUKE_VEC2_SIZE: u64 = 16;

/// A violation a module caused, recorded for diagnostics and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// Module name that triggered the refusal.
    pub module: String,
    /// Function name inside the `physics2d` namespace.
    pub function: &'static str,
    /// Status code returned.
    pub status: i32,
}

#[derive(Clone, Debug)]
pub(crate) struct CharacterState {
    pub(crate) controller: CharacterController2D,
    pub(crate) desired_vx: f32,
    pub(crate) vel_y: f32,
    pub(crate) grounded: bool,
    pub(crate) pending_jump: Option<f32>,
    pub(crate) jump_queued: bool,
}

impl CharacterState {
    pub(crate) fn new(half_height: f32, radius: f32) -> Self {
        Self {
            controller: CharacterController2D::new(half_height, radius),
            desired_vx: 0.0,
            vel_y: 0.0,
            grounded: false,
            pending_jump: None,
            jump_queued: false,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Op {
    AddBody { entity: Entity, body_type: RigidBodyType2D },
    RemoveBody { entity: Entity },
    AddCollider { entity: Entity, shape: ColliderShape2D },
    RemoveCollider { entity: Entity },
    SetMaterial { entity: Entity, friction: f32, restitution: f32 },
    SetMass { entity: Entity, mass: f32 },
    SetSensor { entity: Entity, on: bool },
    SetOneWay { entity: Entity, on: bool },
    SetGroups { entity: Entity, groups: CollisionGroups2D },
    SetGravityScale { entity: Entity, scale: f32 },
    SetDamping { entity: Entity, linear: f32, angular: f32 },
    SetCcd { entity: Entity, on: bool },
    LockRotation { entity: Entity, locked: bool },
    SetVelocity { entity: Entity, velocity: Vec2 },
    SetAngularVelocity { entity: Entity, velocity: f32 },
    Impulse { entity: Entity, impulse: Vec2 },
    TorqueImpulse { entity: Entity, impulse: f32 },
    Teleport { entity: Entity, position: Vec2 },
    Wake { entity: Entity },
    SetGravity { gravity: Vec2 },
    AddCharacter { entity: Entity, half_height: f32, radius: f32 },
    SetCharacterVelocity { entity: Entity, vx: f32 },
    Jump { entity: Entity, speed: f32 },
    SetCharacterStep { entity: Entity, step_height: f32, max_slope_radians: f32 },
    RemoveCharacter { entity: Entity },
}

pub(crate) struct ModState {
    pub(crate) generation: u64,
    pub(crate) logged: Vec<(&'static str, i32)>,
}

impl ModState {
    fn new(generation: u64) -> Self {
        Self { generation, logged: Vec::new() }
    }
}

pub(crate) struct Inner {
    pub(crate) mods: HashMap<u32, ModState>,
    pub(crate) ops: Vec<(u32, u64, u64, Op)>,
    pub(crate) seq: u64,
    pub(crate) ops_this_frame: HashMap<u32, usize>,
    pub(crate) queries_this_frame: HashMap<u32, usize>,
    pub(crate) mod_ops_total: usize,
    pub(crate) gravity_allowed: HashSet<String>,
    pub(crate) overlaps: HashMap<u32, Vec<Entity>>,
    pub(crate) characters: HashMap<Entity, CharacterState>,
    pub(crate) violations: Vec<Violation>,
    pub(crate) pending_logs: Vec<String>,
}

impl Inner {
    pub(crate) fn new() -> Self {
        Self {
            mods: HashMap::new(),
            ops: Vec::new(),
            seq: 0,
            ops_this_frame: HashMap::new(),
            queries_this_frame: HashMap::new(),
            mod_ops_total: 0,
            gravity_allowed: HashSet::new(),
            overlaps: HashMap::new(),
            characters: HashMap::new(),
            violations: Vec::new(),
            pending_logs: Vec::new(),
        }
    }

    pub(crate) fn ensure_mod(&mut self, w: &Who) -> &mut ModState {
        let entry = self.mods.entry(w.id).or_insert_with(|| ModState::new(w.generation));
        if entry.generation != w.generation {
            entry.generation = w.generation;
            entry.logged.clear();
            self.ops_this_frame.remove(&w.id);
            self.queries_this_frame.remove(&w.id);
            self.overlaps.remove(&w.id);
        }
        entry
    }

    pub(crate) fn begin_frame(&mut self) {
        self.ops_this_frame.clear();
        self.queries_this_frame.clear();
        self.mod_ops_total = 0;
    }

    pub(crate) fn drop_module(&mut self, module_id: u32) {
        self.mods.remove(&module_id);
        self.ops_this_frame.remove(&module_id);
        self.queries_this_frame.remove(&module_id);
        self.overlaps.remove(&module_id);
        self.ops.retain(|(m, _, _, _)| *m != module_id);
    }

    pub(crate) fn reset_module_for_generation(&mut self, module_id: u32, generation: u64) {
        if let Some(st) = self.mods.get_mut(&module_id) {
            st.generation = generation;
            st.logged.clear();
        }
        self.ops_this_frame.remove(&module_id);
        self.queries_this_frame.remove(&module_id);
        self.overlaps.remove(&module_id);
        self.ops.retain(|(m, g, _, _)| *m != module_id || *g == generation);
    }

    pub(crate) fn deny(&mut self, w: &Who, function: &'static str, status: i32) -> i32 {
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

    pub(crate) fn reserve_op(&mut self, w: &Who, function: &'static str) -> Result<(), i32> {
        self.ensure_mod(w);
        if !w.trusted {
            if self.mod_ops_total >= MAX_QUEUED_OPS {
                return Err(self.deny(w, function, STATUS_LIMIT));
            }
            let n = self.ops_this_frame.entry(w.id).or_insert(0);
            if *n >= MAX_MOD_OPS_PER_FRAME {
                return Err(self.deny(w, function, STATUS_LIMIT));
            }
            *n += 1;
            self.mod_ops_total += 1;
        }
        Ok(())
    }

    pub(crate) fn reserve_query(&mut self, w: &Who, function: &'static str) -> Result<(), i32> {
        self.ensure_mod(w);
        if !w.trusted {
            let n = self.queries_this_frame.entry(w.id).or_insert(0);
            if *n >= MAX_MOD_QUERIES_PER_FRAME {
                return Err(self.deny(w, function, STATUS_LIMIT));
            }
            *n += 1;
        }
        Ok(())
    }

    pub(crate) fn queue(&mut self, w: &Who, op: Op) {
        self.seq += 1;
        self.ops.push((w.id, w.generation, self.seq, op));
    }

    pub(crate) fn enqueue_checked(&mut self, w: &Who, function: &'static str, op: Op) -> i32 {
        if let Err(st) = self.reserve_op(w, function) {
            return st;
        }
        self.queue(w, op);
        STATUS_OK
    }
}

pub(crate) struct Who {
    pub(crate) id: u32,
    pub(crate) generation: u64,
    pub(crate) name: String,
    pub(crate) trusted: bool,
}

/// Resource configuring and tracking script and mod access to 2D physics.
#[derive(Clone)]
pub struct Physics2DScripts {
    pub(crate) shared: Arc<Mutex<Inner>>,
    pub(crate) lent: Arc<RwLock<Option<Physics2D>>>,
}

const _: fn() = || {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Physics2DScripts>();
};

impl Default for Physics2DScripts {
    fn default() -> Self {
        Self::new()
    }
}

impl Physics2DScripts {
    /// Creates a fresh script bridge state with no lent physics world.
    pub fn new() -> Self {
        Self { shared: Arc::new(Mutex::new(Inner::new())), lent: Arc::new(RwLock::new(None)) }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn lent_read(&self) -> RwLockReadGuard<'_, Option<Physics2D>> {
        self.lent.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn lent_write(&self) -> RwLockWriteGuard<'_, Option<Physics2D>> {
        self.lent.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Lets (or stops letting) the mod `module` call `physics2d.set_gravity`. Off by default.
    pub fn allow_mod_gravity(&self, module: &str, allowed: bool) {
        let mut g = self.lock();
        if allowed {
            g.gravity_allowed.insert(module.to_string());
        } else {
            g.gravity_allowed.remove(module);
        }
    }

    /// Recent violations recorded for diagnostics and tests (up to 64, oldest first).
    pub fn violations(&self) -> Vec<Violation> {
        self.lock().violations.clone()
    }

    /// Clears recorded violations.
    pub fn clear_violations(&self) {
        self.lock().violations.clear();
    }

    /// Number of currently tracked script-driven character controllers.
    pub fn character_count(&self) -> usize {
        self.lock().characters.len()
    }
}

pub(crate) fn who(c: &mut Caller<'_, ScriptHost>) -> Result<Who, Trap> {
    let h = c.host();
    let id = h.current_module().ok_or_else(|| Trap::Host("physics2d: called outside a module".into()))?;
    let name = h.module_name(id).unwrap_or("?").to_string();
    let generation = h.module_generation(id).unwrap_or(0);
    Ok(Who { id: id.0, generation, name, trusted: !h.is_mod(id) })
}

pub(crate) fn run<R>(c: &mut Caller<'_, ScriptHost>, shared: &Arc<Mutex<Inner>>, f: impl FnOnce(&mut Inner, &Who) -> R) -> Result<R, Trap> {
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

pub(crate) fn alive_entity(c: &mut Caller<'_, ScriptHost>, bits: u64) -> Option<Entity> {
    entity_from_bits(bits).filter(|e| c.host().world().contains(*e))
}

/// Reads a canonical `BukeVec2` (`f64 x, y`) from guest memory.
pub(crate) fn read_buke_vec2(c: &Caller<'_, ScriptHost>, ptr: u64) -> Result<Option<Vec2>, Trap> {
    let bytes = c.read_bytes(GuestSlice::new(ptr, BUKE_VEC2_SIZE))?;
    if bytes.len() != BUKE_VEC2_SIZE as usize {
        return Err(Trap::OutOfBounds);
    }
    let read_f64 = |off: usize| -> f64 {
        let mut arr = [0u8; 8];
        arr.copy_from_slice(&bytes[off..off + 8]);
        f64::from_le_bytes(arr)
    };
    let (x, y) = (read_f64(0), read_f64(8));
    if !x.is_finite() || !y.is_finite() {
        return Ok(None);
    }
    let v = Vec2::new(x as f32, y as f32);
    Ok(v.is_finite().then_some(v))
}

/// Writes a `Vec2` as a canonical `BukeVec2` (`f64 x, y`) to guest memory.
pub(crate) fn write_buke_vec2(c: &mut Caller<'_, ScriptHost>, ptr: u64, v: Vec2) -> Result<(), Trap> {
    let mut buf = [0u8; BUKE_VEC2_SIZE as usize];
    buf[0..8].copy_from_slice(&f64::from(v.x).to_le_bytes());
    buf[8..16].copy_from_slice(&f64::from(v.y).to_le_bytes());
    c.write_bytes(ptr, &buf)
}

pub(crate) fn valid_dir(v: Vec2) -> Option<Vec2> {
    if !v.is_finite() {
        return None;
    }
    let len_sq = v.length_squared();
    if !len_sq.is_finite() || len_sq <= MIN_DIR_LEN_SQ {
        return None;
    }
    let n = v * len_sq.sqrt().recip();
    n.is_finite().then_some(n)
}

pub(crate) fn valid_group_mask(raw: i64) -> Option<u32> {
    u32::try_from(raw).ok()
}

pub(crate) fn with_lent_physics<R>(lent: &Arc<RwLock<Option<Physics2D>>>, f: impl FnOnce(&Physics2D) -> R) -> Result<R, i32> {
    let guard = lent.read().unwrap_or_else(|e| e.into_inner());
    let Some(physics) = guard.as_ref() else {
        return Err(STATUS_UNAVAILABLE);
    };
    Ok(f(physics))
}

#[cfg(test)]
pub(crate) fn test_who(id: u32, name: &str, trusted: bool) -> Who {
    Who { id, generation: 0, name: name.to_string(), trusted }
}
