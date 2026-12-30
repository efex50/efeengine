//! Script events emitted by `physics3d`: host-only broadcast collision and sensor transitions.
//!
//! For compound colliders attached under an ancestor `RigidBody3D` via `Parent`, these events
//! carry the **collider entity**, not the ancestor body entity (matching `CollisionEvent3D::a/b`
//! and `SensorEvent3D::sensor/other`). For a normal single-entity body with its own collider, the
//! collider entity is the body entity.

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::efevm::{EventDesc, FieldDesc, Prim, StructDesc};
use efeengine_core::hecs::Entity;
use efeengine_core::prelude::*;
use efeengine_core::scripting::ScriptEvent;

use crate::events::{CollisionEvent3D, SensorEvent3D};

/// Struct name for `physics3d.collision_started`.
pub const COLLISION_STARTED_STRUCT: &str = "CollisionStarted";
/// Struct name for `physics3d.collision_stopped`.
pub const COLLISION_STOPPED_STRUCT: &str = "CollisionStopped";
/// Struct name for `physics3d.sensor_entered`.
pub const SENSOR_ENTERED_STRUCT: &str = "SensorEntered";
/// Struct name for `physics3d.sensor_exited`.
pub const SENSOR_EXITED_STRUCT: &str = "SensorExited";

/// Qualified event name for collision start.
pub const EV_COLLISION_STARTED: &str = "physics3d.collision_started";
/// Qualified event name for collision stop.
pub const EV_COLLISION_STOPPED: &str = "physics3d.collision_stopped";
/// Qualified event name for sensor entry.
pub const EV_SENSOR_ENTERED: &str = "physics3d.sensor_entered";
/// Qualified event name for sensor exit.
pub const EV_SENSOR_EXITED: &str = "physics3d.sensor_exited";

const PAIR_SIZE: u32 = 16;

fn register_pair_event(
    engine: &mut Engine,
    ns: &str,
    owner: &str,
    ev_name: &str,
    struct_name: &str,
    first_field: &str,
    second_field: &str,
    struct_doc: &str,
    event_doc: &str,
) -> Result<(), String> {
    let mut desc = StructDesc::new(struct_name, PAIR_SIZE, 8)
        .doc(struct_doc)
        .field(FieldDesc::new(first_field, 0, Prim::Entity, 1))
        .field(FieldDesc::new(second_field, 8, Prim::Entity, 1));
    desc.owner = owner.to_string();
    engine.register_struct(desc).map_err(|e| e.to_string())?;
    engine.register_event(EventDesc::new(ns, ev_name).payload(struct_name).doc(event_doc)).map_err(|e| e.to_string())?;
    Ok(())
}

/// Registers the four `physics3d` event payload structs and events.
pub(crate) fn register(engine: &mut Engine, ns: &str, owner: &str) -> Result<(), String> {
    register_pair_event(
        engine,
        ns,
        owner,
        "collision_started",
        COLLISION_STARTED_STRUCT,
        "a",
        "b",
        "Two solid colliders started touching. For compound colliders this carries the collider entity, not the ancestor body entity.",
        "Broadcast when two solid colliders start touching (host-only). Entities are ordered canonically by handle bits.",
    )?;
    register_pair_event(
        engine,
        ns,
        owner,
        "collision_stopped",
        COLLISION_STOPPED_STRUCT,
        "a",
        "b",
        "Two solid colliders stopped touching. For compound colliders this carries the collider entity, not the ancestor body entity.",
        "Broadcast when two solid colliders stop touching, including removal (host-only). Entities are ordered canonically by handle bits.",
    )?;
    register_pair_event(
        engine,
        ns,
        owner,
        "sensor_entered",
        SENSOR_ENTERED_STRUCT,
        "sensor",
        "other",
        "A collider entered a sensor volume. For compound colliders this carries the collider entity, not the ancestor body entity.",
        "Broadcast when a collider enters a sensor (host-only). If only one is a sensor it is always `sensor`.",
    )?;
    register_pair_event(
        engine,
        ns,
        owner,
        "sensor_exited",
        SENSOR_EXITED_STRUCT,
        "sensor",
        "other",
        "A collider left a sensor volume. For compound colliders this carries the collider entity, not the ancestor body entity.",
        "Broadcast when a collider leaves a sensor, including removal (host-only). Pre-step sensor role is preserved.",
    )?;
    Ok(())
}

/// Marks all `physics3d` events as host-only so scripts that send them trap.
pub(crate) fn mark_host_only(engine: &mut Engine) {
    let s = engine.scripting_mut();
    for ev in [EV_COLLISION_STARTED, EV_COLLISION_STOPPED, EV_SENSOR_ENTERED, EV_SENSOR_EXITED] {
        s.set_host_only_event(ev);
    }
}

fn encode_pair(first: Entity, second: Entity) -> Vec<u8> {
    let mut buf = Vec::with_capacity(PAIR_SIZE as usize);
    buf.extend_from_slice(&entity_to_bits(first).to_le_bytes());
    buf.extend_from_slice(&entity_to_bits(second).to_le_bytes());
    buf
}

/// Forwards the physics events of one fixed step into `Events<ScriptEvent>` immediately via
/// `send_batch_now`, so they are readable by scripts in this frame's `Update` and dropped before
/// the next frame (never lost or doubled on 0-step or multi-step frames).
pub(crate) fn emit_step_events(cx: &mut Ctx<'_>, collisions: &[CollisionEvent3D], sensors: &[SensorEvent3D]) {
    if collisions.is_empty() && sensors.is_empty() {
        return;
    }
    let mut out = Vec::with_capacity(collisions.len().saturating_add(sensors.len()));
    for ev in collisions {
        match *ev {
            CollisionEvent3D::Started { a, b, .. } => {
                out.push(ScriptEvent { event: EV_COLLISION_STARTED.to_string(), payload: encode_pair(a, b) });
            }
            CollisionEvent3D::Stopped { a, b, .. } => {
                out.push(ScriptEvent { event: EV_COLLISION_STOPPED.to_string(), payload: encode_pair(a, b) });
            }
        }
    }
    for ev in sensors {
        match *ev {
            SensorEvent3D::Entered { sensor, other, .. } => {
                out.push(ScriptEvent { event: EV_SENSOR_ENTERED.to_string(), payload: encode_pair(sensor, other) });
            }
            SensorEvent3D::Exited { sensor, other, .. } => {
                out.push(ScriptEvent { event: EV_SENSOR_EXITED.to_string(), payload: encode_pair(sensor, other) });
            }
        }
    }
    cx.send_batch_now(out);
}
