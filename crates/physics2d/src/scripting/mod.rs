//! Script and mod access to 2D physics: the `physics2d` host namespace, queued body/collider/motion
//! operations, immediate spatial queries over the lent [`Physics2D`] resource, script-driven
//! character controllers, and host-only collision/sensor events.

mod character;
mod events;
mod ops;
mod queries;
mod state;

#[cfg(test)]
mod tests;

use efeengine_core::efevm::{FieldDesc, Prim, StructDesc};
use efeengine_core::prelude::*;

use crate::world::Physics2D;

pub(crate) use character::step_characters;
pub(crate) use events::emit_step_events;
pub use events::{
    COLLISION_STARTED_STRUCT, COLLISION_STOPPED_STRUCT, EV_COLLISION_STARTED, EV_COLLISION_STOPPED, EV_SENSOR_ENTERED, EV_SENSOR_EXITED,
    SENSOR_ENTERED_STRUCT, SENSOR_EXITED_STRUCT,
};
pub(crate) use ops::pump;
pub use state::{
    BUKE_VEC2_STRUCT, MAX_MOD_OPS_PER_FRAME, MAX_MOD_QUERIES_PER_FRAME, MAX_OVERLAP_RESULTS, NS, OWNER, Physics2DScripts, RAY_HIT_STRUCT,
    STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_DENIED, STATUS_LIMIT, STATUS_NOT_GROUNDED, STATUS_OK, STATUS_UNAVAILABLE, Violation,
};

/// Moves [`Physics2D`] out of `Resources` into [`Physics2DScripts::lent`] so parallel script lanes
/// can execute immediate queries without copying the physics world.
pub(crate) fn begin_script_stage(scripts: &Physics2DScripts, cx: &mut Ctx<'_>) {
    if let Some(physics) = cx.resources.remove::<Physics2D>() {
        *scripts.lent_write() = Some(physics);
    }
}

/// Returns the lent [`Physics2D`] resource back to `Resources`, unless the game inserted a
/// replacement during the script window.
pub(crate) fn end_script_stage(scripts: &Physics2DScripts, cx: &mut Ctx<'_>) {
    let lent = scripts.lent_write().take();
    if let Some(physics) = lent
        && cx.resources.get::<Physics2D>().is_none()
    {
        cx.resources.insert(physics);
    }
}

fn register_buke_vec2(engine: &mut Engine) -> Result<(), String> {
    if engine.api_index().struct_type(BUKE_VEC2_STRUCT).is_some() {
        return Ok(());
    }
    let mut desc = StructDesc::new(BUKE_VEC2_STRUCT, 16, 8)
        .doc("Wire representation of `Vec2` (`f64` coordinates).")
        .field(FieldDesc::new("x", 0, Prim::F64, 1))
        .field(FieldDesc::new("y", 8, Prim::F64, 1));
    desc.owner = OWNER.to_string();
    engine.register_struct(desc).map_err(|e| e.to_string())?;
    Ok(())
}

/// Registers the `physics2d` namespace, structs, events, and host functions, marks events
/// host-only, and inserts [`Physics2DScripts`] as an engine resource.
pub(crate) fn register(engine: &mut Engine) -> Option<Physics2DScripts> {
    if !engine.api_open() {
        global_warn(
            "[physics2d] scripting API not registered: API registration is closed (add Physics2DPlugin before the game loop starts)",
        );
        return None;
    }
    match register_all(engine) {
        Ok(scripts) => {
            events::mark_host_only(engine);
            engine.insert_resource(scripts.clone());
            Some(scripts)
        }
        Err(e) => {
            global_warn(&format!("[physics2d] scripting API not registered: {e}"));
            None
        }
    }
}

fn register_all(engine: &mut Engine) -> Result<Physics2DScripts, String> {
    let scripts = Physics2DScripts::new();
    engine
        .define_namespace(
            NS,
            1,
            OWNER,
            "2D physics for scripts and mods. Body, collider, material, motion, gravity, and character mutations validate synchronously and apply deterministically before the next physics sync. Queries answer immediately against the last synced/stepped world (outside the Update script stage they return status 6 / STATUS_UNAVAILABLE). Status codes: 0 ok, 1 bad entity, 3 limit (1024 ops or 1024 queries per frame for mods), 4 denied (mods cannot change gravity unless allowed), 5 bad argument, 6 unavailable, 7 not grounded (jump refused). Events CollisionStarted2D, CollisionStopped2D, SensorEntered2D, and SensorExited2D are host-only broadcasts carrying collider entities.",
        )
        .map_err(|e| e.to_string())?;
    register_buke_vec2(engine)?;
    queries::register_structs(engine)?;
    events::register(engine, NS, OWNER)?;
    ops::register(engine, &scripts)?;
    queries::register(engine, &scripts)?;
    character::register(engine, &scripts)?;
    Ok(scripts)
}
