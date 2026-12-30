//! Script and mod access to 3D physics: the `physics3d` host namespace, queued body/collider/motion
//! operations, immediate spatial queries over the lent [`Physics3D`] resource, script-driven
//! character controllers, and host-only collision/sensor events.
//!
//! # Architecture
//!
//! * **Mutations** validate synchronously against [`Physics3DScripts`] and queue into an ordered
//!   buffer. [`pump`] runs in `Stage::PreUpdate` at `order::PHYSICS - 1` (after `Update`'s
//!   `Commands` have applied so entities spawned with `world.spawn()` already exist, and before
//!   `physics3d_sync` and `FixedUpdate`). Operations are sorted by `(module_id, seq)` so the result
//!   never depends on lane scheduling.
//! * **Queries** must answer immediately inside script calls while lanes run in parallel without
//!   resource access. [`begin_script_stage`] (`Stage::Update`, `order::SCRIPTS - 1`) moves
//!   [`Physics3D`] out of `Resources` into an `Arc<RwLock<Option<Physics3D>>>` slot, and
//!   [`end_script_stage`] (`Stage::Update`, `order::SCRIPTS + 1`) moves it back. Scripts running
//!   outside that window (for example `init` during `Engine::load_buke`) receive
//!   [`STATUS_UNAVAILABLE`] and never panic.
//! * **Resource window**: avoid scheduling custom systems at `Stage::Update` orders `SCRIPTS - 1`
//!   through `SCRIPTS + 1` that access or remove `Physics3D`; normal `EARLY`, `USER` (default),
//!   `LATE`, `PreUpdate`, `FixedUpdate`, and `PostUpdate` systems see `Physics3D` as usual.
//! * **Events** (`CollisionStarted`, `CollisionStopped`, `SensorEntered`, `SensorExited`) are
//!   host-only broadcasts forwarded directly from `physics3d_step` via `send_batch_now`, so no
//!   event is lost or doubled on 0-step or multi-step frames.

mod character;
mod events;
mod forces;
mod joints;
mod ops;
mod queries;
mod state;

#[cfg(test)]
mod joints_tests;
#[cfg(test)]
mod tests;

use efeengine_core::efevm::{FieldDesc, Prim, StructDesc};
use efeengine_core::prelude::*;

use crate::world::Physics3D;

pub(crate) use character::step_characters;
pub(crate) use events::emit_step_events;
pub use events::{
    COLLISION_STARTED_STRUCT, COLLISION_STOPPED_STRUCT, EV_COLLISION_STARTED, EV_COLLISION_STOPPED, EV_SENSOR_ENTERED, EV_SENSOR_EXITED,
    SENSOR_ENTERED_STRUCT, SENSOR_EXITED_STRUCT,
};
pub(crate) use forces::emit_impact_events;
pub use forces::{EV_IMPACT, IMPACT_STRUCT};
pub(crate) use joints::emit_joint_broken_events;
pub use joints::{EV_JOINT_BROKEN, JOINT_BROKEN_STRUCT};
pub(crate) use ops::pump;
pub use state::{
    BUKE_VEC3_STRUCT, MAX_MOD_OPS_PER_FRAME, MAX_MOD_QUERIES_PER_FRAME, MAX_OVERLAP_RESULTS, NS, OWNER, Physics3DScripts, RAY_HIT_STRUCT,
    STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_DENIED, STATUS_LIMIT, STATUS_NOT_GROUNDED, STATUS_OK, STATUS_UNAVAILABLE, Violation,
};

/// Moves [`Physics3D`] out of `Resources` into [`Physics3DScripts::lent`] so parallel script lanes
/// can execute immediate queries without copying the physics world.
pub(crate) fn begin_script_stage(scripts: &Physics3DScripts, cx: &mut Ctx<'_>) {
    if let Some(physics) = cx.resources.remove::<Physics3D>() {
        *scripts.lent_write() = Some(physics);
    }
    // If `Physics3D` is absent from `Resources`, leave `scripts.lent` as-is: normally it is `None`
    // (returned at the end of the previous frame); keeping a leftover value only recovers from an
    // abnormal unwind between `begin_script_stage` and `end_script_stage`.
}

/// Returns the lent [`Physics3D`] resource back to `Resources`, unless the game inserted a
/// replacement during the script window.
pub(crate) fn end_script_stage(scripts: &Physics3DScripts, cx: &mut Ctx<'_>) {
    let lent = scripts.lent_write().take();
    if let Some(physics) = lent
        && cx.resources.get::<Physics3D>().is_none()
    {
        cx.resources.insert(physics);
    }
}

fn register_buke_vec3(engine: &mut Engine) -> Result<(), String> {
    if engine.api_index().struct_type(BUKE_VEC3_STRUCT).is_some() {
        return Ok(());
    }
    let mut desc = StructDesc::new(BUKE_VEC3_STRUCT, 24, 8)
        .doc("Wire representation of `Vec3` (`f64` coordinates).")
        .field(FieldDesc::new("x", 0, Prim::F64, 1))
        .field(FieldDesc::new("y", 8, Prim::F64, 1))
        .field(FieldDesc::new("z", 16, Prim::F64, 1));
    desc.owner = OWNER.to_string();
    engine.register_struct(desc).map_err(|e| e.to_string())?;
    Ok(())
}

/// Registers the `physics3d` namespace, structs, events, and host functions, marks events
/// host-only, and inserts [`Physics3DScripts`] as an engine resource. Returns `None` if API
/// registration is already closed.
pub(crate) fn register(engine: &mut Engine) -> Option<Physics3DScripts> {
    if !engine.api_open() {
        global_warn(
            "[physics3d] scripting API not registered: API registration is closed (add Physics3DPlugin before the game loop starts)",
        );
        return None;
    }
    match register_all(engine) {
        Ok(scripts) => {
            events::mark_host_only(engine);
            forces::mark_host_only(engine);
            joints::mark_host_only(engine);
            engine.insert_resource(scripts.clone());
            Some(scripts)
        }
        Err(e) => {
            global_warn(&format!("[physics3d] scripting API not registered: {e}"));
            None
        }
    }
}

fn register_all(engine: &mut Engine) -> Result<Physics3DScripts, String> {
    let scripts = Physics3DScripts::new();
    engine
        .define_namespace(
            NS,
            1,
            OWNER,
            "3D physics for scripts and mods. Body, collider, material, motion, force, explosion, gravity, and character mutations validate synchronously and apply deterministically before the next physics sync. Queries answer immediately against the last synced/stepped world (outside the Update script stage they return status 6 / STATUS_UNAVAILABLE). Status codes: 0 ok, 1 bad entity, 3 limit (1024 ops or 1024 queries per frame for mods), 4 denied (mods cannot change gravity unless allowed), 5 bad argument, 6 unavailable, 7 not grounded (jump refused). Events CollisionStarted, CollisionStopped, SensorEntered, SensorExited, and opt-in Impact are host-only broadcasts carrying collider entities.",
        )
        .map_err(|e| e.to_string())?;
    register_buke_vec3(engine)?;
    queries::register_structs(engine)?;
    events::register(engine, NS, OWNER)?;
    forces::register_event(engine, NS, OWNER)?;
    joints::register_events(engine, NS, OWNER)?;
    ops::register(engine, &scripts)?;
    forces::register(engine, &scripts)?;
    joints::register(engine, &scripts)?;
    queries::register(engine, &scripts)?;
    character::register(engine, &scripts)?;
    Ok(scripts)
}
