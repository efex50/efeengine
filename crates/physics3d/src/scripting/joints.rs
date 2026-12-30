//! Script and mod access to 3D physics joints: queued `add_joint_*`, `remove_joint`,
//! `set_joint_motor`, `set_joint_limits`, `set_joint_contacts`, `set_joint_break_force`,
//! `set_joint_break_impulse`, and the host-only `physics3d.joint_broken` event.

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::efevm::{ApiType as T, EventDesc, FieldDesc, HostFn, HostOk, Prim, StructDesc};
use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Vec3;
use efeengine_core::prelude::*;
use efeengine_core::scripting::ScriptEvent;

use crate::joint_components::{Joint3D, JointBroken3D, JointKind3D, JointLimits3D, JointMotor3D};

use super::state::{
    BUKE_VEC3_STRUCT, Inner, NS, Op, Physics3DScripts, STATUS_BAD_ARG, STATUS_BAD_ENTITY, Who, alive_entity, read_buke_vec3, run, valid_dir,
};

/// Struct name for `physics3d.joint_broken`.
pub const JOINT_BROKEN_STRUCT: &str = "JointBroken";
/// Qualified event name for joint breaking.
pub const EV_JOINT_BROKEN: &str = "physics3d.joint_broken";

const JOINT_BROKEN_SIZE: u32 = 32;

/// Queued mutating joint operation applied in deterministic `(module_id, seq)` order.
#[derive(Clone, Debug)]
pub(crate) enum JointOp {
    Add { entity: Entity, joint: Joint3D },
    Remove { entity: Entity },
    SetLimits { entity: Entity, limits: JointLimits3D },
    SetMotor { entity: Entity, motor: Option<JointMotor3D> },
    SetContacts { entity: Entity, on: bool },
    SetBreakForce { entity: Entity, force: f32 },
    SetBreakImpulse { entity: Entity, impulse: f32 },
}

fn check_joint_entities(
    g: &mut Inner,
    w: &Who,
    func: &'static str,
    joint: Option<Entity>,
    body1: Option<Entity>,
    body2: Option<Entity>,
) -> Result<(Entity, Entity, Entity), i32> {
    let (Some(j), Some(b1), Some(b2)) = (joint, body1, body2) else {
        return Err(g.deny(w, func, STATUS_BAD_ENTITY));
    };
    if b1 == b2 {
        return Err(g.deny(w, func, STATUS_BAD_ARG));
    }
    Ok((j, b1, b2))
}

fn check_anchors(g: &mut Inner, w: &Who, func: &'static str, a1: Option<Vec3>, a2: Option<Vec3>) -> Result<(Vec3, Vec3), i32> {
    let (Some(a1), Some(a2)) = (a1.filter(|v| v.is_finite()), a2.filter(|v| v.is_finite())) else {
        return Err(g.deny(w, func, STATUS_BAD_ARG));
    };
    Ok((a1, a2))
}

pub(crate) fn queue_add_joint_fixed(
    g: &mut Inner,
    w: &Who,
    joint: Option<Entity>,
    body1: Option<Entity>,
    body2: Option<Entity>,
    a1: Option<Vec3>,
    a2: Option<Vec3>,
) -> i32 {
    let (j, b1, b2) = match check_joint_entities(g, w, "add_joint_fixed", joint, body1, body2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (a1, a2) = match check_anchors(g, w, "add_joint_fixed", a1, a2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let comp = Joint3D::fixed(b1, b2).with_local_anchors(a1, a2);
    g.enqueue_checked(w, "add_joint_fixed", Op::Joint(Box::new(JointOp::Add { entity: j, joint: comp })))
}

pub(crate) fn queue_add_joint_ball(
    g: &mut Inner,
    w: &Who,
    joint: Option<Entity>,
    body1: Option<Entity>,
    body2: Option<Entity>,
    a1: Option<Vec3>,
    a2: Option<Vec3>,
) -> i32 {
    let (j, b1, b2) = match check_joint_entities(g, w, "add_joint_ball", joint, body1, body2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (a1, a2) = match check_anchors(g, w, "add_joint_ball", a1, a2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let comp = Joint3D::spherical(b1, b2).with_local_anchors(a1, a2);
    g.enqueue_checked(w, "add_joint_ball", Op::Joint(Box::new(JointOp::Add { entity: j, joint: comp })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_add_joint_hinge(
    g: &mut Inner,
    w: &Who,
    joint: Option<Entity>,
    body1: Option<Entity>,
    body2: Option<Entity>,
    a1: Option<Vec3>,
    a2: Option<Vec3>,
    axis: Option<Vec3>,
) -> i32 {
    let (j, b1, b2) = match check_joint_entities(g, w, "add_joint_hinge", joint, body1, body2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (a1, a2) = match check_anchors(g, w, "add_joint_hinge", a1, a2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let Some(axis) = axis.and_then(valid_dir) else {
        return g.deny(w, "add_joint_hinge", STATUS_BAD_ARG);
    };
    let comp = Joint3D::revolute(b1, b2, axis).with_local_anchors(a1, a2);
    g.enqueue_checked(w, "add_joint_hinge", Op::Joint(Box::new(JointOp::Add { entity: j, joint: comp })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_add_joint_slider(
    g: &mut Inner,
    w: &Who,
    joint: Option<Entity>,
    body1: Option<Entity>,
    body2: Option<Entity>,
    a1: Option<Vec3>,
    a2: Option<Vec3>,
    axis: Option<Vec3>,
) -> i32 {
    let (j, b1, b2) = match check_joint_entities(g, w, "add_joint_slider", joint, body1, body2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (a1, a2) = match check_anchors(g, w, "add_joint_slider", a1, a2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let Some(axis) = axis.and_then(valid_dir) else {
        return g.deny(w, "add_joint_slider", STATUS_BAD_ARG);
    };
    let comp = Joint3D::prismatic(b1, b2, axis).with_local_anchors(a1, a2);
    g.enqueue_checked(w, "add_joint_slider", Op::Joint(Box::new(JointOp::Add { entity: j, joint: comp })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_add_joint_rope(
    g: &mut Inner,
    w: &Who,
    joint: Option<Entity>,
    body1: Option<Entity>,
    body2: Option<Entity>,
    a1: Option<Vec3>,
    a2: Option<Vec3>,
    max_length: f32,
) -> i32 {
    let (j, b1, b2) = match check_joint_entities(g, w, "add_joint_rope", joint, body1, body2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (a1, a2) = match check_anchors(g, w, "add_joint_rope", a1, a2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !max_length.is_finite() || max_length <= 0.0 {
        return g.deny(w, "add_joint_rope", STATUS_BAD_ARG);
    }
    let comp = Joint3D::rope(b1, b2, max_length).with_local_anchors(a1, a2);
    g.enqueue_checked(w, "add_joint_rope", Op::Joint(Box::new(JointOp::Add { entity: j, joint: comp })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_add_joint_spring(
    g: &mut Inner,
    w: &Who,
    joint: Option<Entity>,
    body1: Option<Entity>,
    body2: Option<Entity>,
    a1: Option<Vec3>,
    a2: Option<Vec3>,
    rest_length: f32,
    stiffness: f32,
    damping: f32,
) -> i32 {
    let (j, b1, b2) = match check_joint_entities(g, w, "add_joint_spring", joint, body1, body2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (a1, a2) = match check_anchors(g, w, "add_joint_spring", a1, a2) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !rest_length.is_finite() || rest_length < 0.0 || !stiffness.is_finite() || stiffness < 0.0 || !damping.is_finite() || damping < 0.0 {
        return g.deny(w, "add_joint_spring", STATUS_BAD_ARG);
    }
    let comp = Joint3D::spring(b1, b2, rest_length, stiffness, damping).with_local_anchors(a1, a2);
    g.enqueue_checked(w, "add_joint_spring", Op::Joint(Box::new(JointOp::Add { entity: j, joint: comp })))
}

pub(crate) fn queue_remove_joint(g: &mut Inner, w: &Who, joint: Option<Entity>) -> i32 {
    let Some(j) = joint else {
        return g.deny(w, "remove_joint", STATUS_BAD_ENTITY);
    };
    g.enqueue_checked(w, "remove_joint", Op::Joint(Box::new(JointOp::Remove { entity: j })))
}

pub(crate) fn queue_set_joint_limits(g: &mut Inner, w: &Who, joint: Option<Entity>, min: f32, max: f32) -> i32 {
    let Some(j) = joint else {
        return g.deny(w, "set_joint_limits", STATUS_BAD_ENTITY);
    };
    if !min.is_finite() || !max.is_finite() || min > max {
        return g.deny(w, "set_joint_limits", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "set_joint_limits", Op::Joint(Box::new(JointOp::SetLimits { entity: j, limits: JointLimits3D::new(min, max) })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_set_joint_motor(
    g: &mut Inner,
    w: &Who,
    joint: Option<Entity>,
    mode: &str,
    target: f32,
    stiffness: f32,
    damping: f32,
    max_force: f32,
) -> i32 {
    let Some(j) = joint else {
        return g.deny(w, "set_joint_motor", STATUS_BAD_ENTITY);
    };
    let motor = match mode {
        "off" => None,
        "velocity" => {
            if !target.is_finite()
                || !stiffness.is_finite()
                || stiffness < 0.0
                || !damping.is_finite()
                || damping < 0.0
                || !max_force.is_finite()
                || max_force < 0.0
            {
                return g.deny(w, "set_joint_motor", STATUS_BAD_ARG);
            }
            Some(JointMotor3D::velocity(target, damping).with_max_force(max_force))
        }
        "position" => {
            if !target.is_finite()
                || !stiffness.is_finite()
                || stiffness < 0.0
                || !damping.is_finite()
                || damping < 0.0
                || !max_force.is_finite()
                || max_force < 0.0
            {
                return g.deny(w, "set_joint_motor", STATUS_BAD_ARG);
            }
            Some(JointMotor3D::position(target, stiffness, damping).with_max_force(max_force))
        }
        _ => return g.deny(w, "set_joint_motor", STATUS_BAD_ARG),
    };
    g.enqueue_checked(w, "set_joint_motor", Op::Joint(Box::new(JointOp::SetMotor { entity: j, motor })))
}

pub(crate) fn queue_set_joint_contacts(g: &mut Inner, w: &Who, joint: Option<Entity>, on: bool) -> i32 {
    let Some(j) = joint else {
        return g.deny(w, "set_joint_contacts", STATUS_BAD_ENTITY);
    };
    g.enqueue_checked(w, "set_joint_contacts", Op::Joint(Box::new(JointOp::SetContacts { entity: j, on })))
}

pub(crate) fn queue_set_joint_break_force(g: &mut Inner, w: &Who, joint: Option<Entity>, force: f32) -> i32 {
    let Some(j) = joint else {
        return g.deny(w, "set_joint_break_force", STATUS_BAD_ENTITY);
    };
    if !force.is_finite() || force <= 0.0 {
        return g.deny(w, "set_joint_break_force", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "set_joint_break_force", Op::Joint(Box::new(JointOp::SetBreakForce { entity: j, force })))
}

pub(crate) fn queue_set_joint_break_impulse(g: &mut Inner, w: &Who, joint: Option<Entity>, impulse: f32) -> i32 {
    let Some(j) = joint else {
        return g.deny(w, "set_joint_break_impulse", STATUS_BAD_ENTITY);
    };
    if !impulse.is_finite() || impulse <= 0.0 {
        return g.deny(w, "set_joint_break_impulse", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "set_joint_break_impulse", Op::Joint(Box::new(JointOp::SetBreakImpulse { entity: j, impulse })))
}

/// Apply one queued joint operation inside `pump`.
pub(crate) fn apply_joint_op(world: &mut World, dirty_sync: &mut bool, mid_synced: &mut bool, op: JointOp) {
    match op {
        JointOp::Add { entity, joint } => {
            if world.contains(entity) {
                super::ops::mark_structural_pub(world, dirty_sync, mid_synced);
                let _ = world.insert_one(entity, joint);
            }
        }
        JointOp::Remove { entity } => {
            if world.contains(entity) {
                super::ops::mark_structural_pub(world, dirty_sync, mid_synced);
                let _ = world.remove_one::<Joint3D>(entity);
            }
        }
        JointOp::SetLimits { entity, limits } => {
            if let Ok(mut j) = world.get::<&mut Joint3D>(entity) {
                match &mut j.kind {
                    JointKind3D::Revolute { limits: l, .. } | JointKind3D::Prismatic { limits: l, .. } => {
                        *l = Some(limits);
                        *dirty_sync = true;
                    }
                    _ => {}
                }
            }
        }
        JointOp::SetMotor { entity, motor } => {
            if let Ok(mut j) = world.get::<&mut Joint3D>(entity) {
                match &mut j.kind {
                    JointKind3D::Revolute { motor: m, .. } | JointKind3D::Prismatic { motor: m, .. } => {
                        *m = motor;
                        *dirty_sync = true;
                    }
                    _ => {}
                }
            }
        }
        JointOp::SetContacts { entity, on } => {
            if let Ok(mut j) = world.get::<&mut Joint3D>(entity) {
                j.contacts_enabled = on;
                *dirty_sync = true;
            }
        }
        JointOp::SetBreakForce { entity, force } => {
            if let Ok(mut j) = world.get::<&mut Joint3D>(entity) {
                j.break_force = Some(force);
                *dirty_sync = true;
            }
        }
        JointOp::SetBreakImpulse { entity, impulse } => {
            if let Ok(mut j) = world.get::<&mut Joint3D>(entity) {
                j.break_impulse = Some(impulse);
                *dirty_sync = true;
            }
        }
    }
}

/// Register the `JointBroken` payload struct and `physics3d.joint_broken` event.
pub(crate) fn register_events(engine: &mut Engine, ns: &str, owner: &str) -> Result<(), String> {
    let mut desc = StructDesc::new(JOINT_BROKEN_STRUCT, JOINT_BROKEN_SIZE, 8)
        .doc("Payload for `physics3d.joint_broken`: emitted once when a joint exceeds its break force or impulse.")
        .field(FieldDesc::new("entity", 0, Prim::Entity, 1).with_doc("Entity carrying the Joint3D component."))
        .field(FieldDesc::new("body1", 8, Prim::Entity, 1).with_doc("Resolved first rigid-body entity."))
        .field(FieldDesc::new("body2", 16, Prim::Entity, 1).with_doc("Resolved second rigid-body entity."))
        .field(FieldDesc::new("impulse", 24, Prim::F32, 1).with_doc("Peak constraint impulse magnitude on the breaking step."))
        .field(FieldDesc::new("force", 28, Prim::F32, 1).with_doc("Equivalent force magnitude (`impulse / dt`) on the breaking step."));
    desc.owner = owner.to_string();
    engine.register_struct(desc).map_err(|e| e.to_string())?;
    engine
        .register_event(
            EventDesc::new(ns, "joint_broken")
                .payload(JOINT_BROKEN_STRUCT)
                .doc("Broadcast when a joint breaks from exceeding its break force or impulse (host-only)."),
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Mark `physics3d.joint_broken` as host-only so scripts trying to send it trap.
pub(crate) fn mark_host_only(engine: &mut Engine) {
    engine.scripting_mut().set_host_only_event(EV_JOINT_BROKEN);
}

fn encode_broken(ev: JointBroken3D) -> Vec<u8> {
    let mut buf = Vec::with_capacity(JOINT_BROKEN_SIZE as usize);
    buf.extend_from_slice(&entity_to_bits(ev.entity).to_le_bytes());
    buf.extend_from_slice(&entity_to_bits(ev.body1).to_le_bytes());
    buf.extend_from_slice(&entity_to_bits(ev.body2).to_le_bytes());
    buf.extend_from_slice(&ev.impulse.to_le_bytes());
    buf.extend_from_slice(&ev.force.to_le_bytes());
    buf
}

/// Forward broken-joint events of one fixed step as host-only `ScriptEvent`s immediately.
pub(crate) fn emit_joint_broken_events(cx: &mut Ctx<'_>, broken: &[JointBroken3D]) {
    if broken.is_empty() {
        return;
    }
    let out: Vec<ScriptEvent> =
        broken.iter().copied().map(|ev| ScriptEvent { event: EV_JOINT_BROKEN.to_string(), payload: encode_broken(ev) }).collect();
    cx.send_batch_now(out);
}

/// Register joint mutating host functions in the `physics3d` namespace.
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
        HostFn::new(NS, "add_joint_fixed")
            .doc("Attach or replace a fixed Joint3D on `joint` welding `body1` and `body2` at `anchor1`/`anchor2`. Returns a status code.")
            .param("joint", T::Entity)
            .param("body1", T::Entity)
            .param("body2", T::Entity)
            .param("anchor1", vec3())
            .param("anchor2", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let (j, b1, b2) = (alive_entity(c, a.entity(0)?), alive_entity(c, a.entity(1)?), alive_entity(c, a.entity(2)?));
            let (a1, a2) = (read_buke_vec3(c, a.ptr(3)?)?, read_buke_vec3(c, a.ptr(4)?)?);
            let st = run(c, &s, |g, w| queue_add_joint_fixed(g, w, j, b1, b2, a1, a2))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_joint_ball")
            .doc("Attach or replace a spherical (ball-and-socket) Joint3D on `joint` linking `body1` and `body2`. Returns a status code.")
            .param("joint", T::Entity)
            .param("body1", T::Entity)
            .param("body2", T::Entity)
            .param("anchor1", vec3())
            .param("anchor2", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let (j, b1, b2) = (alive_entity(c, a.entity(0)?), alive_entity(c, a.entity(1)?), alive_entity(c, a.entity(2)?));
            let (a1, a2) = (read_buke_vec3(c, a.ptr(3)?)?, read_buke_vec3(c, a.ptr(4)?)?);
            let st = run(c, &s, |g, w| queue_add_joint_ball(g, w, j, b1, b2, a1, a2))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_joint_hinge")
            .doc("Attach or replace a revolute (hinge) Joint3D on `joint` rotating around `axis` (non-zero Vec3). Returns a status code.")
            .param("joint", T::Entity)
            .param("body1", T::Entity)
            .param("body2", T::Entity)
            .param("anchor1", vec3())
            .param("anchor2", vec3())
            .param("axis", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let (j, b1, b2) = (alive_entity(c, a.entity(0)?), alive_entity(c, a.entity(1)?), alive_entity(c, a.entity(2)?));
            let (a1, a2, axis) = (read_buke_vec3(c, a.ptr(3)?)?, read_buke_vec3(c, a.ptr(4)?)?, read_buke_vec3(c, a.ptr(5)?)?);
            let st = run(c, &s, |g, w| queue_add_joint_hinge(g, w, j, b1, b2, a1, a2, axis))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_joint_slider")
            .doc("Attach or replace a prismatic (slider) Joint3D on `joint` sliding along `axis` (non-zero Vec3). Returns a status code.")
            .param("joint", T::Entity)
            .param("body1", T::Entity)
            .param("body2", T::Entity)
            .param("anchor1", vec3())
            .param("anchor2", vec3())
            .param("axis", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let (j, b1, b2) = (alive_entity(c, a.entity(0)?), alive_entity(c, a.entity(1)?), alive_entity(c, a.entity(2)?));
            let (a1, a2, axis) = (read_buke_vec3(c, a.ptr(3)?)?, read_buke_vec3(c, a.ptr(4)?)?, read_buke_vec3(c, a.ptr(5)?)?);
            let st = run(c, &s, |g, w| queue_add_joint_slider(g, w, j, b1, b2, a1, a2, axis))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_joint_rope")
            .doc("Attach or replace a rope Joint3D on `joint` keeping anchors within `max_length` (> 0). Returns a status code.")
            .param("joint", T::Entity)
            .param("body1", T::Entity)
            .param("body2", T::Entity)
            .param("anchor1", vec3())
            .param("anchor2", vec3())
            .param("max_length", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let (j, b1, b2) = (alive_entity(c, a.entity(0)?), alive_entity(c, a.entity(1)?), alive_entity(c, a.entity(2)?));
            let (a1, a2) = (read_buke_vec3(c, a.ptr(3)?)?, read_buke_vec3(c, a.ptr(4)?)?);
            let max_length = a.f32(5)?;
            let st = run(c, &s, |g, w| queue_add_joint_rope(g, w, j, b1, b2, a1, a2, max_length))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_joint_spring")
            .doc("Attach or replace a spring Joint3D on `joint` with `rest_length`, `stiffness`, and `damping` (>= 0). Returns a status code.")
            .param("joint", T::Entity)
            .param("body1", T::Entity)
            .param("body2", T::Entity)
            .param("anchor1", vec3())
            .param("anchor2", vec3())
            .param("rest_length", T::F32)
            .param("stiffness", T::F32)
            .param("damping", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let (j, b1, b2) = (alive_entity(c, a.entity(0)?), alive_entity(c, a.entity(1)?), alive_entity(c, a.entity(2)?));
            let (a1, a2) = (read_buke_vec3(c, a.ptr(3)?)?, read_buke_vec3(c, a.ptr(4)?)?);
            let (rest, k, d) = (a.f32(5)?, a.f32(6)?, a.f32(7)?);
            let st = run(c, &s, |g, w| queue_add_joint_spring(g, w, j, b1, b2, a1, a2, rest, k, d))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "remove_joint")
            .doc("Remove Joint3D from `joint`. Returns a status code.")
            .param("joint", T::Entity)
            .result("status", T::I32),
        move |c, a, r| {
            let j = alive_entity(c, a.entity(0)?);
            let st = run(c, &s, |g, w| queue_remove_joint(g, w, j))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_joint_limits")
            .doc("Set limits `[min, max]` (radians for hinge, metres for slider; `min <= max`) on `joint`. Returns a status code.")
            .param("joint", T::Entity)
            .param("min", T::F32)
            .param("max", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let j = alive_entity(c, a.entity(0)?);
            let (min, max) = (a.f32(1)?, a.f32(2)?);
            let st = run(c, &s, |g, w| queue_set_joint_limits(g, w, j, min, max))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_joint_motor")
            .doc("Configure motor on a hinge or slider `joint`. `mode` is `velocity`, `position`, or `off`. Returns a status code.")
            .param("joint", T::Entity)
            .param("mode", T::Str)
            .param("target", T::F32)
            .param("stiffness", T::F32)
            .param("damping", T::F32)
            .param("max_force", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let j = alive_entity(c, a.entity(0)?);
            let mode = c.read_str(a.str(1)?)?;
            let (target, stiffness, damping, max_force) = (a.f32(2)?, a.f32(3)?, a.f32(4)?, a.f32(5)?);
            let st = run(c, &s, |g, w| queue_set_joint_motor(g, w, j, &mode, target, stiffness, damping, max_force))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_joint_contacts")
            .doc("Enable or disable contacts between the two bodies connected by `joint`. Returns a status code.")
            .param("joint", T::Entity)
            .param("on", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let j = alive_entity(c, a.entity(0)?);
            let on = a.bool(1)?;
            let st = run(c, &s, |g, w| queue_set_joint_contacts(g, w, j, on))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_joint_break_force")
            .doc("Set positive break force threshold (N or N*m) on `joint`. Returns a status code.")
            .param("joint", T::Entity)
            .param("force", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let j = alive_entity(c, a.entity(0)?);
            let force = a.f32(1)?;
            let st = run(c, &s, |g, w| queue_set_joint_break_force(g, w, j, force))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_joint_break_impulse")
            .doc("Set positive break impulse threshold (N*s or N*m*s) on `joint`. Returns a status code.")
            .param("joint", T::Entity)
            .param("impulse", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let j = alive_entity(c, a.entity(0)?);
            let impulse = a.f32(1)?;
            let st = run(c, &s, |g, w| queue_set_joint_break_impulse(g, w, j, impulse))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
