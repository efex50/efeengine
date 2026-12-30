//! Script and mod API for forces, off-center impulses, explosions, opt-in impact events, and the
//! host-only `Impact` broadcast event.

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::efevm::{ApiType as T, EventDesc, FieldDesc, HostFn, HostOk, Prim, StructDesc};
use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Vec3;
use efeengine_core::prelude::*;
use efeengine_core::scripting::ScriptEvent;

use crate::components::Collider3D;
use crate::contacts::Impact3D;
use crate::query::QueryFilter3D;
use crate::world::Physics3D;

use super::state::{
    BUKE_VEC3_STRUCT, Inner, NS, Physics3DScripts, STATUS_BAD_ARG, STATUS_BAD_ENTITY, Who, alive_entity, read_buke_vec3, run,
};

/// Struct name for `physics3d.impact`.
pub const IMPACT_STRUCT: &str = "Impact";
/// Qualified event name for solid collision impacts.
pub const EV_IMPACT: &str = "physics3d.impact";

const IMPACT_SIZE: u32 = 64;

/// Queued force, explosion, or impact-event configuration operation dispatched from `ops::pump`.
#[derive(Clone, Debug)]
pub(crate) enum ForceOp {
    Force { entity: Entity, force: Vec3 },
    Torque { entity: Entity, torque: Vec3 },
    ForceAt { entity: Entity, force: Vec3, point: Vec3 },
    ImpulseAt { entity: Entity, impulse: Vec3, point: Vec3 },
    Explosion { center: Vec3, radius: f32, strength: f32, blocked_by_walls: bool },
    SetImpactEvents { entity: Entity, on: bool, min_strength: f32 },
}

/// Registers the `Impact` payload struct (64 bytes, align 8, zero implicit padding) and event.
pub(crate) fn register_event(engine: &mut Engine, ns: &str, owner: &str) -> Result<(), String> {
    let mut desc = StructDesc::new(IMPACT_STRUCT, IMPACT_SIZE, 8)
        .doc("Solid collision impact emitted once per contact onset when at least one solid collider enables impact events.")
        .field(FieldDesc::new("a", 0, Prim::Entity, 1).with_doc("First collider entity (canonical handle-bit order)."))
        .field(FieldDesc::new("b", 8, Prim::Entity, 1).with_doc("Second collider entity."))
        .field(FieldDesc::new("body_a", 16, Prim::Entity, 1).with_doc("Owning rigid-body entity of `a`, or 0 for a standalone collider."))
        .field(FieldDesc::new("body_b", 24, Prim::Entity, 1).with_doc("Owning rigid-body entity of `b`, or 0 for a standalone collider."))
        .field(FieldDesc::new("point", 32, Prim::F32, 3).with_doc("World-space contact point."))
        .field(FieldDesc::new("normal", 44, Prim::F32, 3).with_doc("Unit world-space contact normal pointing from `a` toward `b`."))
        .field(FieldDesc::new("impulse", 56, Prim::F32, 1).with_doc("Total solver contact impulse magnitude (N*s)."))
        .field(FieldDesc::new("_pad", 60, Prim::U8, 4));
    desc.owner = owner.to_string();
    engine.register_struct(desc).map_err(|e| e.to_string())?;
    engine
        .register_event(EventDesc::new(ns, "impact").payload(IMPACT_STRUCT).doc(
            "Broadcast when an opted-in solid collision exceeds its impulse threshold (host-only). Normal points from `a` toward `b`.",
        ))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Marks `physics3d.impact` host-only so scripts that attempt to send it trap.
pub(crate) fn mark_host_only(engine: &mut Engine) {
    engine.scripting_mut().set_host_only_event(EV_IMPACT);
}

fn encode_impact(ev: &Impact3D) -> Vec<u8> {
    let mut buf = Vec::with_capacity(IMPACT_SIZE as usize);
    buf.extend_from_slice(&entity_to_bits(ev.a).to_le_bytes());
    buf.extend_from_slice(&entity_to_bits(ev.b).to_le_bytes());
    buf.extend_from_slice(&ev.body_a.map_or(0, entity_to_bits).to_le_bytes());
    buf.extend_from_slice(&ev.body_b.map_or(0, entity_to_bits).to_le_bytes());
    for c in [ev.point.x, ev.point.y, ev.point.z, ev.normal.x, ev.normal.y, ev.normal.z, ev.impulse] {
        buf.extend_from_slice(&c.to_le_bytes());
    }
    buf.extend_from_slice(&[0u8; 4]);
    debug_assert_eq!(buf.len(), IMPACT_SIZE as usize);
    buf
}

/// Forwards one fixed step's [`Impact3D`] events as host-only `ScriptEvent`s via `send_batch_now`.
pub(crate) fn emit_impact_events(cx: &mut Ctx<'_>, impacts: &[Impact3D]) {
    if impacts.is_empty() {
        return;
    }
    let out: Vec<ScriptEvent> = impacts.iter().map(|ev| ScriptEvent { event: EV_IMPACT.to_string(), payload: encode_impact(ev) }).collect();
    cx.send_batch_now(out);
}

pub(crate) fn queue_force(g: &mut Inner, w: &Who, func: &'static str, entity: Option<Entity>, v: Option<Vec3>, is_torque: bool) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, func, STATUS_BAD_ENTITY);
    };
    let Some(vec) = v.filter(|x| x.is_finite()) else {
        return g.deny(w, func, STATUS_BAD_ARG);
    };
    let op = if is_torque { ForceOp::Torque { entity: e, torque: vec } } else { ForceOp::Force { entity: e, force: vec } };
    g.enqueue_checked(w, func, super::state::Op::Force(op))
}

pub(crate) fn queue_at_point(
    g: &mut Inner,
    w: &Who,
    func: &'static str,
    entity: Option<Entity>,
    v: Option<Vec3>,
    point: Option<Vec3>,
    is_impulse: bool,
) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, func, STATUS_BAD_ENTITY);
    };
    let (Some(vec), Some(pt)) = (v.filter(|x| x.is_finite()), point.filter(|x| x.is_finite())) else {
        return g.deny(w, func, STATUS_BAD_ARG);
    };
    let op = if is_impulse {
        ForceOp::ImpulseAt { entity: e, impulse: vec, point: pt }
    } else {
        ForceOp::ForceAt { entity: e, force: vec, point: pt }
    };
    g.enqueue_checked(w, func, super::state::Op::Force(op))
}

pub(crate) fn queue_explosion(g: &mut Inner, w: &Who, center: Option<Vec3>, radius: f32, strength: f32, blocked_by_walls: bool) -> i32 {
    let Some(c) = center.filter(|x| x.is_finite()) else {
        return g.deny(w, "explosion", STATUS_BAD_ARG);
    };
    if !radius.is_finite() || radius <= 0.0 || !strength.is_finite() || strength < 0.0 {
        return g.deny(w, "explosion", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "explosion", super::state::Op::Force(ForceOp::Explosion { center: c, radius, strength, blocked_by_walls }))
}

pub(crate) fn queue_set_impact_events(g: &mut Inner, w: &Who, entity: Option<Entity>, on: bool, min_strength: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "set_impact_events", STATUS_BAD_ENTITY);
    };
    if !min_strength.is_finite() || min_strength < 0.0 {
        return g.deny(w, "set_impact_events", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "set_impact_events", super::state::Op::Force(ForceOp::SetImpactEvents { entity: e, on, min_strength }))
}

/// Apply one dequeued [`ForceOp`] during `ops::pump`.
pub(crate) fn apply_force_op(
    world: &mut World,
    physics: &mut Option<&mut Physics3D>,
    dirty_sync: &mut bool,
    mid_synced: &mut bool,
    op: ForceOp,
) {
    let flush = |physics: &mut Option<&mut Physics3D>, dirty_sync: &mut bool, mid_synced: &mut bool| {
        if *dirty_sync && let Some(p) = physics.as_deref_mut() {
            p.sync(world);
            *dirty_sync = false;
            *mid_synced = true;
        }
    };
    match op {
        ForceOp::Force { entity, force } => {
            flush(physics, dirty_sync, mid_synced);
            if let Some(p) = physics.as_deref_mut() {
                let _ = p.apply_force(entity, force);
            }
        }
        ForceOp::Torque { entity, torque } => {
            flush(physics, dirty_sync, mid_synced);
            if let Some(p) = physics.as_deref_mut() {
                let _ = p.apply_torque(entity, torque);
            }
        }
        ForceOp::ForceAt { entity, force, point } => {
            flush(physics, dirty_sync, mid_synced);
            if let Some(p) = physics.as_deref_mut() {
                let _ = p.apply_force_at_point(entity, force, point);
            }
        }
        ForceOp::ImpulseAt { entity, impulse, point } => {
            flush(physics, dirty_sync, mid_synced);
            if let Some(p) = physics.as_deref_mut() {
                let _ = p.apply_impulse_at_point(entity, impulse, point);
            }
        }
        ForceOp::Explosion { center, radius, strength, blocked_by_walls } => {
            flush(physics, dirty_sync, mid_synced);
            if let Some(p) = physics.as_deref_mut() {
                let filter = QueryFilter3D::new();
                if blocked_by_walls {
                    let walls = QueryFilter3D::new().only_fixed();
                    let _ = p.explosion_occluded(center, radius, strength, &filter, &walls);
                } else {
                    let _ = p.explosion(center, radius, strength, &filter);
                }
            }
        }
        ForceOp::SetImpactEvents { entity, on, min_strength } => {
            if let Ok(mut col) = world.get::<&mut Collider3D>(entity) {
                col.impact_events = on;
                col.impact_threshold = min_strength;
                *dirty_sync = true;
            }
        }
    }
}

/// Registers `force`, `torque`, `force_at`, `impulse_at`, `explosion`, and `set_impact_events`.
pub(crate) fn register(engine: &mut Engine, scripts: &Physics3DScripts) -> Result<(), String> {
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let vec3 = || T::Struct(BUKE_VEC3_STRUCT.to_string());

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "force")
            .doc("Apply a continuous force (Vec3, N) to `entity`'s rigid body for the next frame's fixed steps. Does not persist across frames or disturb raw Rapier forces. Returns a status code.")
            .param("entity", T::Entity)
            .param("force", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let f = read_buke_vec3(c, a.ptr(1)?)?;
            let st = run(c, &s, |g, w| queue_force(g, w, "force", e, f, false))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "torque")
            .doc("Apply a continuous torque (Vec3, N*m) to `entity`'s rigid body for the next frame's fixed steps. Returns a status code.")
            .param("entity", T::Entity)
            .param("torque", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let t = read_buke_vec3(c, a.ptr(1)?)?;
            let st = run(c, &s, |g, w| queue_force(g, w, "torque", e, t, true))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "force_at")
            .doc("Apply a continuous force (Vec3, N) at world-space `point` (Vec3) on `entity`'s rigid body for the next frame's fixed steps. Returns a status code.")
            .param("entity", T::Entity)
            .param("force", vec3())
            .param("point", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let f = read_buke_vec3(c, a.ptr(1)?)?;
            let pt = read_buke_vec3(c, a.ptr(2)?)?;
            let st = run(c, &s, |g, w| queue_at_point(g, w, "force_at", e, f, pt, false))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "impulse_at")
            .doc("Apply an instantaneous linear impulse (Vec3, N*s) at world-space `point` (Vec3) on `entity`'s rigid body. Returns a status code.")
            .param("entity", T::Entity)
            .param("impulse", vec3())
            .param("point", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let j = read_buke_vec3(c, a.ptr(1)?)?;
            let pt = read_buke_vec3(c, a.ptr(2)?)?;
            let st = run(c, &s, |g, w| queue_at_point(g, w, "impulse_at", e, j, pt, true))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "explosion")
            .doc("Apply a radial explosion impulse with linear falloff to dynamic bodies within `radius` (> 0) of `center`. When `blocked_by_walls` is true, fixed/static colliders block line of sight. Returns a status code.")
            .param("center", vec3())
            .param("radius", T::F32)
            .param("strength", T::F32)
            .param("blocked_by_walls", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let center = read_buke_vec3(c, a.ptr(0)?)?;
            let radius = a.f32(1)?;
            let strength = a.f32(2)?;
            let blocked_by_walls = a.bool(3)?;
            let st = run(c, &s, |g, w| queue_explosion(g, w, center, radius, strength, blocked_by_walls))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_impact_events")
            .doc("Enable or disable host-only `Impact` events for `entity`'s collider, with minimum impulse threshold `min_strength` (N*s, >= 0). Off by default. Returns a status code.")
            .param("entity", T::Entity)
            .param("on", T::Bool)
            .param("min_strength", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let on = a.bool(1)?;
            let min_strength = a.f32(2)?;
            let st = run(c, &s, |g, w| queue_set_impact_events(g, w, e, on, min_strength))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
