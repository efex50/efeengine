//! Queued mutating operations for 2D bodies, colliders, materials, motion, and gravity.

use std::collections::{HashMap, HashSet};

use efeengine_core::efevm::{ApiType as T, HostFn, HostOk};
use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_core::scripting::ModuleId;

use crate::components::{
    Collider2D, ColliderShape2D, CollisionGroups2D, LockedAxes2D, MassProps2D, PreviousTransform, RigidBody2D, RigidBodyType2D,
};
use crate::world::Physics2D;

use super::state::{
    BUKE_VEC2_STRUCT, CharacterState, Inner, NS, Op, Physics2DScripts, STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_DENIED, Who, alive_entity,
    read_buke_vec2, run, valid_group_mask,
};

fn parse_body_kind(kind: &str) -> Option<RigidBodyType2D> {
    match kind {
        "dynamic" => Some(RigidBodyType2D::Dynamic),
        "fixed" => Some(RigidBodyType2D::Fixed),
        "kinematic" => Some(RigidBodyType2D::KinematicPositionBased),
        "kinematic_velocity" => Some(RigidBodyType2D::KinematicVelocityBased),
        _ => None,
    }
}

fn body_of_type(body_type: RigidBodyType2D) -> RigidBody2D {
    match body_type {
        RigidBodyType2D::Dynamic => RigidBody2D::dynamic(),
        RigidBodyType2D::Fixed => RigidBody2D::fixed(),
        RigidBodyType2D::KinematicPositionBased => RigidBody2D::kinematic_position(),
        RigidBodyType2D::KinematicVelocityBased => RigidBody2D::kinematic_velocity(),
    }
}

fn queue_body_op(g: &mut Inner, w: &Who, func: &'static str, entity: Option<Entity>, op: Op) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, func, STATUS_BAD_ENTITY);
    };
    let op = match op {
        Op::RemoveBody { .. } => Op::RemoveBody { entity: e },
        Op::RemoveCollider { .. } => Op::RemoveCollider { entity: e },
        Op::SetSensor { on, .. } => Op::SetSensor { entity: e, on },
        Op::SetOneWay { on, .. } => Op::SetOneWay { entity: e, on },
        Op::SetCcd { on, .. } => Op::SetCcd { entity: e, on },
        Op::LockRotation { locked, .. } => Op::LockRotation { entity: e, locked },
        Op::Wake { .. } => Op::Wake { entity: e },
        other => other,
    };
    g.enqueue_checked(w, func, op)
}

pub(crate) fn queue_add_body(g: &mut Inner, w: &Who, entity: Option<Entity>, kind: &str) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "add_body", STATUS_BAD_ENTITY);
    };
    let Some(body_type) = parse_body_kind(kind) else {
        return g.deny(w, "add_body", STATUS_BAD_ARG);
    };
    g.enqueue_checked(w, "add_body", Op::AddBody { entity: e, body_type })
}

pub(crate) fn queue_add_box(g: &mut Inner, w: &Who, entity: Option<Entity>, half_extents: Option<Vec2>) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "add_box", STATUS_BAD_ENTITY);
    };
    let Some(h) = half_extents.filter(|v| v.is_finite() && v.x > 0.0 && v.y > 0.0) else {
        return g.deny(w, "add_box", STATUS_BAD_ARG);
    };
    g.enqueue_checked(w, "add_box", Op::AddCollider { entity: e, shape: ColliderShape2D::Box { half_extents: h } })
}

pub(crate) fn queue_add_ball(g: &mut Inner, w: &Who, entity: Option<Entity>, radius: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "add_ball", STATUS_BAD_ENTITY);
    };
    if !radius.is_finite() || radius <= 0.0 {
        return g.deny(w, "add_ball", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "add_ball", Op::AddCollider { entity: e, shape: ColliderShape2D::Ball { radius } })
}

pub(crate) fn queue_add_capsule(g: &mut Inner, w: &Who, entity: Option<Entity>, half_height: f32, radius: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "add_capsule", STATUS_BAD_ENTITY);
    };
    if !half_height.is_finite() || half_height < 0.0 || !radius.is_finite() || radius <= 0.0 {
        return g.deny(w, "add_capsule", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "add_capsule", Op::AddCollider { entity: e, shape: ColliderShape2D::Capsule { half_height, radius } })
}

pub(crate) fn queue_add_segment(g: &mut Inner, w: &Who, entity: Option<Entity>, a: Option<Vec2>, b: Option<Vec2>) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "add_segment", STATUS_BAD_ENTITY);
    };
    let (Some(a), Some(b)) = (a, b) else {
        return g.deny(w, "add_segment", STATUS_BAD_ARG);
    };
    if a.distance_squared(b) <= 1e-12 {
        return g.deny(w, "add_segment", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "add_segment", Op::AddCollider { entity: e, shape: ColliderShape2D::Segment { a, b } })
}

pub(crate) fn queue_set_material(g: &mut Inner, w: &Who, entity: Option<Entity>, friction: f32, restitution: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "set_material", STATUS_BAD_ENTITY);
    };
    if !friction.is_finite() || friction < 0.0 || !restitution.is_finite() || restitution < 0.0 {
        return g.deny(w, "set_material", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "set_material", Op::SetMaterial { entity: e, friction, restitution })
}

pub(crate) fn queue_set_mass(g: &mut Inner, w: &Who, entity: Option<Entity>, mass: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "set_mass", STATUS_BAD_ENTITY);
    };
    if !mass.is_finite() || mass <= 0.0 {
        return g.deny(w, "set_mass", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "set_mass", Op::SetMass { entity: e, mass })
}

pub(crate) fn queue_set_groups(g: &mut Inner, w: &Who, entity: Option<Entity>, memberships: i64, filter: i64) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "set_groups", STATUS_BAD_ENTITY);
    };
    let (Some(m), Some(f)) = (valid_group_mask(memberships), valid_group_mask(filter)) else {
        return g.deny(w, "set_groups", STATUS_BAD_ARG);
    };
    g.enqueue_checked(w, "set_groups", Op::SetGroups { entity: e, groups: CollisionGroups2D::new(m, f) })
}

pub(crate) fn queue_set_gravity_scale(g: &mut Inner, w: &Who, entity: Option<Entity>, scale: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "set_gravity_scale", STATUS_BAD_ENTITY);
    };
    if !scale.is_finite() {
        return g.deny(w, "set_gravity_scale", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "set_gravity_scale", Op::SetGravityScale { entity: e, scale })
}

pub(crate) fn queue_set_damping(g: &mut Inner, w: &Who, entity: Option<Entity>, linear: f32, angular: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "set_damping", STATUS_BAD_ENTITY);
    };
    if !linear.is_finite() || linear < 0.0 || !angular.is_finite() || angular < 0.0 {
        return g.deny(w, "set_damping", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "set_damping", Op::SetDamping { entity: e, linear, angular })
}

pub(crate) fn queue_set_gravity(g: &mut Inner, w: &Who, gravity: Option<Vec2>) -> i32 {
    if !w.trusted && !g.gravity_allowed.contains(&w.name) {
        return g.deny(w, "set_gravity", STATUS_DENIED);
    }
    let Some(gravity) = gravity else {
        return g.deny(w, "set_gravity", STATUS_BAD_ARG);
    };
    g.enqueue_checked(w, "set_gravity", Op::SetGravity { gravity })
}

fn queue_entity_vec_op(g: &mut Inner, w: &Who, func: &'static str, entity: Option<Entity>, vec: Option<Vec2>, kind: u8) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, func, STATUS_BAD_ENTITY);
    };
    let Some(v) = vec else {
        return g.deny(w, func, STATUS_BAD_ARG);
    };
    let op = match kind {
        0 => Op::SetVelocity { entity: e, velocity: v },
        1 => Op::Impulse { entity: e, impulse: v },
        _ => Op::Teleport { entity: e, position: v },
    };
    g.enqueue_checked(w, func, op)
}

fn queue_entity_scalar_op(g: &mut Inner, w: &Who, func: &'static str, entity: Option<Entity>, val: f32, is_torque: bool) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, func, STATUS_BAD_ENTITY);
    };
    if !val.is_finite() {
        return g.deny(w, func, STATUS_BAD_ARG);
    }
    let op = if is_torque { Op::TorqueImpulse { entity: e, impulse: val } } else { Op::SetAngularVelocity { entity: e, velocity: val } };
    g.enqueue_checked(w, func, op)
}

/// Applies queued script physics operations in deterministic `(module_id, seq)` order.
pub(crate) fn pump(scripts: &Physics2DScripts, cx: &mut Ctx<'_>) {
    let (mut ops, mut characters) = {
        let mut g = scripts.lock();
        g.begin_frame();

        let mut owners: HashSet<u32> = g.mods.keys().copied().collect();
        owners.extend(g.overlaps.keys().copied());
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
        g.characters.retain(|e, _| cx.world.contains(*e));
        for st in g.characters.values_mut() {
            st.jump_queued = false;
        }
        if g.ops.is_empty() {
            return;
        }
        let ops = std::mem::take(&mut g.ops);
        let characters = std::mem::take(&mut g.characters);
        (ops, characters)
    };

    ops.sort_by_key(|(m, _, seq, _)| (*m, *seq));
    let mut dirty_sync = false;
    let mut mid_synced = false;
    let mut physics = cx.resources.get_mut::<Physics2D>();

    for (_, _, _, op) in ops {
        apply_one(cx.world, physics.as_deref_mut(), &mut characters, &mut dirty_sync, &mut mid_synced, op);
    }

    let mut g = scripts.lock();
    g.characters = characters;
}

fn mark_structural(world: &mut World, dirty_sync: &mut bool, mid_synced: &mut bool) {
    if *mid_synced {
        let _ = world.increment_change_tick();
        *mid_synced = false;
    }
    *dirty_sync = true;
}

fn flush_sync(physics: &mut Option<&mut Physics2D>, world: &World, dirty_sync: &mut bool, mid_synced: &mut bool) {
    if *dirty_sync && let Some(p) = physics.as_deref_mut() {
        p.sync(world);
        *dirty_sync = false;
        *mid_synced = true;
    }
}

fn apply_one(
    world: &mut World,
    mut physics: Option<&mut Physics2D>,
    characters: &mut HashMap<Entity, CharacterState>,
    dirty_sync: &mut bool,
    mid_synced: &mut bool,
    op: Op,
) {
    match op {
        Op::AddBody { entity, body_type } => {
            if world.contains(entity) {
                mark_structural(world, dirty_sync, mid_synced);
                let _ = world.insert_one(entity, body_of_type(body_type));
            }
        }
        Op::RemoveBody { entity } => {
            if world.contains(entity) {
                mark_structural(world, dirty_sync, mid_synced);
                let _ = world.remove_one::<RigidBody2D>(entity);
            }
        }
        Op::AddCollider { entity, shape } => {
            if world.contains(entity) {
                mark_structural(world, dirty_sync, mid_synced);
                let _ = world.insert_one(entity, Collider2D::new(shape));
            }
        }
        Op::RemoveCollider { entity } => {
            if world.contains(entity) {
                mark_structural(world, dirty_sync, mid_synced);
                let _ = world.remove_one::<Collider2D>(entity);
            }
        }
        Op::SetMaterial { entity, friction, restitution } => {
            if let Ok(mut col) = world.get::<&mut Collider2D>(entity) {
                col.friction = friction;
                col.restitution = restitution;
                *dirty_sync = true;
            }
        }
        Op::SetMass { entity, mass } => {
            if let Ok(mut col) = world.get::<&mut Collider2D>(entity) {
                col.mass_props = MassProps2D::Mass(mass);
                *dirty_sync = true;
            }
        }
        Op::SetSensor { entity, on } => {
            if let Ok(mut col) = world.get::<&mut Collider2D>(entity) {
                col.sensor = on;
                *dirty_sync = true;
            }
        }
        Op::SetOneWay { entity, on } => {
            if let Ok(mut col) = world.get::<&mut Collider2D>(entity) {
                col.one_way = on;
                *dirty_sync = true;
            }
        }
        Op::SetGroups { entity, groups } => {
            if let Ok(mut col) = world.get::<&mut Collider2D>(entity) {
                col.collision_groups = groups;
                *dirty_sync = true;
            }
        }
        Op::SetGravityScale { entity, scale } => {
            if let Ok(mut body) = world.get::<&mut RigidBody2D>(entity) {
                body.gravity_scale = scale;
                *dirty_sync = true;
            }
        }
        Op::SetDamping { entity, linear, angular } => {
            if let Ok(mut body) = world.get::<&mut RigidBody2D>(entity) {
                body.linear_damping = linear;
                body.angular_damping = angular;
                *dirty_sync = true;
            }
        }
        Op::SetCcd { entity, on } => {
            if let Ok(mut body) = world.get::<&mut RigidBody2D>(entity) {
                body.ccd_enabled = on;
                *dirty_sync = true;
            }
        }
        Op::LockRotation { entity, locked } => {
            if let Ok(mut body) = world.get::<&mut RigidBody2D>(entity) {
                body.locked_axes =
                    if locked { body.locked_axes.with(LockedAxes2D::ROTATION) } else { body.locked_axes.without(LockedAxes2D::ROTATION) };
                *dirty_sync = true;
            }
        }
        Op::SetVelocity { entity, velocity } => {
            flush_sync(&mut physics, world, dirty_sync, mid_synced);
            if let Some(p) = physics.as_deref_mut() {
                let _ = p.set_linear_velocity(entity, velocity);
            }
        }
        Op::SetAngularVelocity { entity, velocity } => {
            flush_sync(&mut physics, world, dirty_sync, mid_synced);
            if let Some(p) = physics.as_deref_mut() {
                let _ = p.set_angular_velocity(entity, velocity);
            }
        }
        Op::Impulse { entity, impulse } => {
            flush_sync(&mut physics, world, dirty_sync, mid_synced);
            if let Some(p) = physics.as_deref_mut() {
                let _ = p.apply_impulse(entity, impulse);
            }
        }
        Op::TorqueImpulse { entity, impulse } => {
            flush_sync(&mut physics, world, dirty_sync, mid_synced);
            if let Some(p) = physics.as_deref_mut() {
                let _ = p.apply_torque_impulse(entity, impulse);
            }
        }
        Op::Teleport { entity, position } => {
            if !world.contains(entity) {
                return;
            }
            let rot = if let Ok(mut t) = world.get::<&mut Transform>(entity) {
                t.position = position;
                t.rotation
            } else {
                0.0
            };
            if let Ok(mut prev) = world.get::<&mut PreviousTransform>(entity) {
                prev.valid = false;
            }
            let has_parent = world.get::<&Parent>(entity).ok().and_then(|p| p.entity()).is_some();
            if has_parent {
                *dirty_sync = true;
            } else {
                flush_sync(&mut physics, world, dirty_sync, mid_synced);
                if let Some(p) = physics.as_deref_mut()
                    && p.body_handle(entity).is_some()
                {
                    let _ = p.set_body_position(entity, position, rot, true);
                }
            }
        }
        Op::Wake { entity } => {
            flush_sync(&mut physics, world, dirty_sync, mid_synced);
            if let Some(p) = physics.as_deref_mut() {
                p.wake_up(entity);
            }
        }
        Op::SetGravity { gravity } => {
            if let Some(p) = physics {
                let _ = p.set_gravity(gravity);
            }
        }
        Op::AddCharacter { entity, half_height, radius } => {
            if world.contains(entity) {
                mark_structural(world, dirty_sync, mid_synced);
                let _ = world.insert(entity, (RigidBody2D::kinematic_position(), Collider2D::capsule_y(half_height, radius)));
                characters.insert(entity, CharacterState::new(half_height, radius));
            }
        }
        Op::SetCharacterVelocity { entity, vx } => {
            if let Some(st) = characters.get_mut(&entity) {
                st.desired_vx = vx;
            }
        }
        Op::Jump { entity, speed } => {
            if let Some(st) = characters.get_mut(&entity) {
                st.pending_jump = Some(speed);
            }
        }
        Op::SetCharacterStep { entity, step_height, max_slope_radians } => {
            if let Some(st) = characters.get_mut(&entity) {
                st.controller.step_height = if step_height > 0.0 { Some(step_height) } else { None };
                st.controller.max_slope_climb_angle = max_slope_radians;
                st.controller.min_slope_slide_angle = max_slope_radians;
            }
        }
        Op::RemoveCharacter { entity } => {
            characters.remove(&entity);
            if world.contains(entity) {
                mark_structural(world, dirty_sync, mid_synced);
                let _ = world.remove_one::<RigidBody2D>(entity);
                let _ = world.remove_one::<Collider2D>(entity);
            }
        }
    }
}

/// Registers body, collider, material, motion, and gravity mutating host functions.
pub(crate) fn register(engine: &mut Engine, scripts: &Physics2DScripts) -> Result<(), String> {
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let vec2 = || T::Struct(BUKE_VEC2_STRUCT.to_string());

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_body")
            .doc("Attach or replace a RigidBody2D on `entity`. `kind` is `dynamic`, `fixed`, `kinematic`, or `kinematic_velocity`. Returns a status code.")
            .param("entity", T::Entity)
            .param("kind", T::Str)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let kind = c.read_str(a.str(1)?)?;
            let st = run(c, &s, |g, w| queue_add_body(g, w, e, &kind))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "remove_body")
            .doc("Remove RigidBody2D from `entity`. Returns a status code.")
            .param("entity", T::Entity)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let st = run(c, &s, |g, w| queue_body_op(g, w, "remove_body", e, Op::RemoveBody { entity: Entity::DANGLING }))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_box")
            .doc("Attach or replace a box Collider2D on `entity` with positive `half_extents` (Vec2). Returns a status code.")
            .param("entity", T::Entity)
            .param("half_extents", vec2())
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let h = read_buke_vec2(c, a.ptr(1)?)?;
            let st = run(c, &s, |g, w| queue_add_box(g, w, e, h))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_ball")
            .doc("Attach or replace a circle Collider2D on `entity` with positive `radius`. Returns a status code.")
            .param("entity", T::Entity)
            .param("radius", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let radius = a.f32(1)?;
            let st = run(c, &s, |g, w| queue_add_ball(g, w, e, radius))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_capsule")
            .doc("Attach or replace a +Y capsule Collider2D on `entity` (`half_height >= 0`, `radius > 0`). Returns a status code.")
            .param("entity", T::Entity)
            .param("half_height", T::F32)
            .param("radius", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let (hh, radius) = (a.f32(1)?, a.f32(2)?);
            let st = run(c, &s, |g, w| queue_add_capsule(g, w, e, hh, radius))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_segment")
            .doc("Attach or replace a line segment Collider2D connecting `a` and `b` (Vec2). Returns a status code.")
            .param("entity", T::Entity)
            .param("a", vec2())
            .param("b", vec2())
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let p0 = read_buke_vec2(c, a.ptr(1)?)?;
            let p1 = read_buke_vec2(c, a.ptr(2)?)?;
            let st = run(c, &s, |g, w| queue_add_segment(g, w, e, p0, p1))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "remove_collider")
            .doc("Remove Collider2D from `entity`. Returns a status code.")
            .param("entity", T::Entity)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let st = run(c, &s, |g, w| queue_body_op(g, w, "remove_collider", e, Op::RemoveCollider { entity: Entity::DANGLING }))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_material")
            .doc("Set `friction` and `restitution` (both finite and `>= 0`) on `entity`'s collider. Returns a status code.")
            .param("entity", T::Entity)
            .param("friction", T::F32)
            .param("restitution", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let (friction, restitution) = (a.f32(1)?, a.f32(2)?);
            let st = run(c, &s, |g, w| queue_set_material(g, w, e, friction, restitution))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_mass")
            .doc("Set explicit positive `mass` (kg) on `entity`'s collider. Returns a status code.")
            .param("entity", T::Entity)
            .param("mass", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let mass = a.f32(1)?;
            let st = run(c, &s, |g, w| queue_set_mass(g, w, e, mass))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_sensor")
            .doc("Turn `entity`'s collider into a sensor (trigger volume) or solid collider. Returns a status code.")
            .param("entity", T::Entity)
            .param("on", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let on = a.bool(1)?;
            let st = run(c, &s, |g, w| queue_body_op(g, w, "set_sensor", e, Op::SetSensor { entity: Entity::DANGLING, on }))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_one_way")
            .doc("Mark `entity`'s collider as a one-way platform (blocks only from local +Y). Returns a status code.")
            .param("entity", T::Entity)
            .param("on", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let on = a.bool(1)?;
            let st = run(c, &s, |g, w| queue_body_op(g, w, "set_one_way", e, Op::SetOneWay { entity: Entity::DANGLING, on }))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_groups")
            .doc("Set collision group bitmasks (`memberships`, `filter`, each `0..=4294967295`) on `entity`'s collider. Returns a status code.")
            .param("entity", T::Entity)
            .param("memberships", T::I64)
            .param("filter", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let (m, f) = (a.i64(1)?, a.i64(2)?);
            let st = run(c, &s, |g, w| queue_set_groups(g, w, e, m, f))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_gravity_scale")
            .doc("Set gravity multiplier `scale` (finite) on `entity`'s rigid body. Returns a status code.")
            .param("entity", T::Entity)
            .param("scale", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let scale = a.f32(1)?;
            let st = run(c, &s, |g, w| queue_set_gravity_scale(g, w, e, scale))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_damping")
            .doc("Set `linear` and `angular` damping (both finite and `>= 0`) on `entity`'s rigid body. Returns a status code.")
            .param("entity", T::Entity)
            .param("linear", T::F32)
            .param("angular", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let (linear, angular) = (a.f32(1)?, a.f32(2)?);
            let st = run(c, &s, |g, w| queue_set_damping(g, w, e, linear, angular))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_ccd")
            .doc("Enable or disable Continuous Collision Detection on `entity`'s rigid body. Returns a status code.")
            .param("entity", T::Entity)
            .param("on", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let on = a.bool(1)?;
            let st = run(c, &s, |g, w| queue_body_op(g, w, "set_ccd", e, Op::SetCcd { entity: Entity::DANGLING, on }))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "lock_rotation")
            .doc("Lock or unlock rotation on `entity`'s rigid body. Returns a status code.")
            .param("entity", T::Entity)
            .param("locked", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let locked = a.bool(1)?;
            let st = run(c, &s, |g, w| queue_body_op(g, w, "lock_rotation", e, Op::LockRotation { entity: Entity::DANGLING, locked }))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    macro_rules! entity_vec_fn {
        ($name:literal, $doc:literal, $param:literal, $kind:literal) => {{
            let s = scripts.shared.clone();
            reg!(
                HostFn::new(NS, $name).doc($doc).param("entity", T::Entity).param($param, vec2()).result("status", T::I32),
                move |c, a, r| {
                    let e = alive_entity(c, a.entity(0)?);
                    let v = read_buke_vec2(c, a.ptr(1)?)?;
                    let st = run(c, &s, |g, w| queue_entity_vec_op(g, w, $name, e, v, $kind))?;
                    r.set_i32(0, st)?;
                    Ok(HostOk::Continue)
                }
            );
        }};
    }
    entity_vec_fn!(
        "set_velocity",
        "Set the linear velocity (Vec2, world units/s) of `entity`'s rigid body. Returns a status code.",
        "velocity",
        0
    );
    entity_vec_fn!(
        "impulse",
        "Apply an instantaneous linear impulse (Vec2) to `entity`'s rigid body. Returns a status code.",
        "impulse",
        1
    );
    entity_vec_fn!(
        "teleport",
        "Move `entity` directly to world position (Vec2), updating `Transform` and its rigid body immediately. Returns a status code.",
        "position",
        2
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_angular_velocity")
            .doc("Set the angular velocity (rad/s, CCW) of `entity`'s rigid body. Returns a status code.")
            .param("entity", T::Entity)
            .param("velocity", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let v = a.f32(1)?;
            let st = run(c, &s, |g, w| queue_entity_scalar_op(g, w, "set_angular_velocity", e, v, false))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "torque_impulse")
            .doc("Apply an instantaneous angular impulse to `entity`'s rigid body. Returns a status code.")
            .param("entity", T::Entity)
            .param("impulse", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let j = a.f32(1)?;
            let st = run(c, &s, |g, w| queue_entity_scalar_op(g, w, "torque_impulse", e, j, true))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "wake")
            .doc("Wake `entity`'s sleeping rigid body. Returns a status code.")
            .param("entity", T::Entity)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let st = run(c, &s, |g, w| queue_body_op(g, w, "wake", e, Op::Wake { entity: Entity::DANGLING }))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_gravity")
            .doc("Set world gravity (Vec2, world units/s^2). Mods are refused (status 4) unless allowed by `Physics2DScripts::allow_mod_gravity`. Returns a status code.")
            .param("gravity", vec2())
            .result("status", T::I32),
        move |c, a, r| {
            let g_vec = read_buke_vec2(c, a.ptr(0)?)?;
            let st = run(c, &s, |g, w| queue_set_gravity(g, w, g_vec))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
