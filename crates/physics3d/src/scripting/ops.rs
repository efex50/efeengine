//! Queued mutating operations for bodies, colliders, material properties, motion, and gravity.
//!
//! All calls validate arguments synchronously and append to [`Inner::ops`]. [`pump`] runs in
//! `Stage::PreUpdate` just before `physics3d_sync` (so entities spawned via `world.spawn()` in
//! the previous frame's `Update` already exist), drops ops from unloaded or reloaded modules,
//! sorts remaining ops by `(module_id, seq)`, and applies them in exact order.

use std::collections::{HashMap, HashSet};

use efeengine_core::efevm::{ApiType as T, HostFn, HostOk};
use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::{Quat, Vec3};
use efeengine_core::prelude::*;
use efeengine_core::scripting::ModuleId;

use crate::components::{Collider3D, ColliderShape3D, CollisionGroups3D, LockedAxes3D, MassProps3D, RigidBody3D, RigidBodyType3D};
use crate::world::Physics3D;

use super::state::{
    BUKE_VEC3_STRUCT, CharacterState, Inner, NS, Op, Physics3DScripts, STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_DENIED, Who, alive_entity,
    read_buke_vec3, run, valid_group_mask,
};

fn parse_body_kind(kind: &str) -> Option<RigidBodyType3D> {
    match kind {
        "dynamic" => Some(RigidBodyType3D::Dynamic),
        "fixed" => Some(RigidBodyType3D::Fixed),
        "kinematic" => Some(RigidBodyType3D::KinematicPositionBased),
        "kinematic_velocity" => Some(RigidBodyType3D::KinematicVelocityBased),
        _ => None,
    }
}

fn body_of_type(body_type: RigidBodyType3D) -> RigidBody3D {
    match body_type {
        RigidBodyType3D::Dynamic => RigidBody3D::dynamic(),
        RigidBodyType3D::Fixed => RigidBody3D::fixed(),
        RigidBodyType3D::KinematicPositionBased => RigidBody3D::kinematic_position(),
        RigidBodyType3D::KinematicVelocityBased => RigidBody3D::kinematic_velocity(),
    }
}

fn queue_body_op(g: &mut Inner, w: &Who, func: &'static str, entity: Option<Entity>, op: Op) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, func, STATUS_BAD_ENTITY);
    };
    let op = match op {
        Op::AddBody { body_type, .. } => Op::AddBody { entity: e, body_type },
        Op::RemoveBody { .. } => Op::RemoveBody { entity: e },
        Op::AddCollider { shape, .. } => Op::AddCollider { entity: e, shape },
        Op::RemoveCollider { .. } => Op::RemoveCollider { entity: e },
        Op::SetMaterial { friction, restitution, .. } => Op::SetMaterial { entity: e, friction, restitution },
        Op::SetMass { mass, .. } => Op::SetMass { entity: e, mass },
        Op::SetSensor { on, .. } => Op::SetSensor { entity: e, on },
        Op::SetGroups { groups, .. } => Op::SetGroups { entity: e, groups },
        Op::SetGravityScale { scale, .. } => Op::SetGravityScale { entity: e, scale },
        Op::SetDamping { linear, angular, .. } => Op::SetDamping { entity: e, linear, angular },
        Op::SetCcd { on, .. } => Op::SetCcd { entity: e, on },
        Op::LockRotation { x, y, z, .. } => Op::LockRotation { entity: e, x, y, z },
        Op::SetVelocity { velocity, .. } => Op::SetVelocity { entity: e, velocity },
        Op::SetAngularVelocity { velocity, .. } => Op::SetAngularVelocity { entity: e, velocity },
        Op::Impulse { impulse, .. } => Op::Impulse { entity: e, impulse },
        Op::TorqueImpulse { impulse, .. } => Op::TorqueImpulse { entity: e, impulse },
        Op::Teleport { position, .. } => Op::Teleport { entity: e, position },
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

pub(crate) fn queue_add_box(g: &mut Inner, w: &Who, entity: Option<Entity>, half_extents: Option<Vec3>) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "add_box", STATUS_BAD_ENTITY);
    };
    let Some(h) = half_extents.filter(|v| v.is_finite() && v.x > 0.0 && v.y > 0.0 && v.z > 0.0) else {
        return g.deny(w, "add_box", STATUS_BAD_ARG);
    };
    g.enqueue_checked(w, "add_box", Op::AddCollider { entity: e, shape: ColliderShape3D::Box { half_extents: h } })
}

pub(crate) fn queue_add_ball(g: &mut Inner, w: &Who, entity: Option<Entity>, radius: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "add_ball", STATUS_BAD_ENTITY);
    };
    if !radius.is_finite() || radius <= 0.0 {
        return g.deny(w, "add_ball", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "add_ball", Op::AddCollider { entity: e, shape: ColliderShape3D::Ball { radius } })
}

pub(crate) fn queue_add_capsule(g: &mut Inner, w: &Who, entity: Option<Entity>, half_height: f32, radius: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "add_capsule", STATUS_BAD_ENTITY);
    };
    if !half_height.is_finite() || half_height < 0.0 || !radius.is_finite() || radius <= 0.0 {
        return g.deny(w, "add_capsule", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "add_capsule", Op::AddCollider { entity: e, shape: ColliderShape3D::Capsule { half_height, radius } })
}

pub(crate) fn queue_add_cylinder(g: &mut Inner, w: &Who, entity: Option<Entity>, half_height: f32, radius: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "add_cylinder", STATUS_BAD_ENTITY);
    };
    if !half_height.is_finite() || half_height <= 0.0 || !radius.is_finite() || radius <= 0.0 {
        return g.deny(w, "add_cylinder", STATUS_BAD_ARG);
    }
    g.enqueue_checked(w, "add_cylinder", Op::AddCollider { entity: e, shape: ColliderShape3D::Cylinder { half_height, radius } })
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
    g.enqueue_checked(w, "set_groups", Op::SetGroups { entity: e, groups: CollisionGroups3D::new(m, f) })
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

pub(crate) fn queue_set_gravity(g: &mut Inner, w: &Who, gravity: Option<Vec3>) -> i32 {
    if !w.trusted && !g.gravity_allowed.contains(&w.name) {
        return g.deny(w, "set_gravity", STATUS_DENIED);
    }
    let Some(gravity) = gravity else {
        return g.deny(w, "set_gravity", STATUS_BAD_ARG);
    };
    g.enqueue_checked(w, "set_gravity", Op::SetGravity { gravity })
}

fn queue_entity_vec_op(g: &mut Inner, w: &Who, func: &'static str, entity: Option<Entity>, vec: Option<Vec3>, op: Op) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, func, STATUS_BAD_ENTITY);
    };
    let Some(v) = vec else {
        return g.deny(w, func, STATUS_BAD_ARG);
    };
    let op = match op {
        Op::SetVelocity { .. } => Op::SetVelocity { entity: e, velocity: v },
        Op::SetAngularVelocity { .. } => Op::SetAngularVelocity { entity: e, velocity: v },
        Op::Impulse { .. } => Op::Impulse { entity: e, impulse: v },
        Op::TorqueImpulse { .. } => Op::TorqueImpulse { entity: e, impulse: v },
        Op::Teleport { .. } => Op::Teleport { entity: e, position: v },
        other => other,
    };
    g.enqueue_checked(w, func, op)
}

/// Applies queued script physics operations onto `cx.world`, `characters`, and `Physics3D` in
/// deterministic `(module_id, seq)` order.
pub(crate) fn pump(scripts: &Physics3DScripts, cx: &mut Ctx<'_>) {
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
    let mut physics = cx.resources.get_mut::<Physics3D>();

    for (_, _, _, op) in ops {
        apply_one(cx.world, physics.as_deref_mut(), &mut characters, &mut dirty_sync, &mut mid_synced, op);
    }

    let mut g = scripts.lock();
    g.characters = characters;
}

pub(super) fn mark_structural_pub(world: &mut World, dirty_sync: &mut bool, mid_synced: &mut bool) {
    mark_structural(world, dirty_sync, mid_synced);
}

fn mark_structural(world: &mut World, dirty_sync: &mut bool, mid_synced: &mut bool) {
    if *mid_synced {
        // Bump the change tick after a mid-pump sync so a remove+add of the same component keeps
        // a strictly newer `added` tick and forces Rapier recreation.
        let _ = world.increment_change_tick();
        *mid_synced = false;
    }
    *dirty_sync = true;
}

fn flush_sync(physics: &mut Option<&mut Physics3D>, world: &World, dirty_sync: &mut bool, mid_synced: &mut bool) {
    if *dirty_sync && let Some(p) = physics.as_deref_mut() {
        p.sync(world);
        *dirty_sync = false;
        *mid_synced = true;
    }
}

fn apply_one(
    world: &mut World,
    mut physics: Option<&mut Physics3D>,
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
                let _ = world.remove_one::<RigidBody3D>(entity);
            }
        }
        Op::AddCollider { entity, shape } => {
            if world.contains(entity) {
                mark_structural(world, dirty_sync, mid_synced);
                let _ = world.insert_one(entity, Collider3D::new(shape));
            }
        }
        Op::RemoveCollider { entity } => {
            if world.contains(entity) {
                mark_structural(world, dirty_sync, mid_synced);
                let _ = world.remove_one::<Collider3D>(entity);
            }
        }
        Op::SetMaterial { entity, friction, restitution } => {
            if let Ok(mut col) = world.get::<&mut Collider3D>(entity) {
                col.friction = friction;
                col.restitution = restitution;
                *dirty_sync = true;
            }
        }
        Op::SetMass { entity, mass } => {
            if let Ok(mut col) = world.get::<&mut Collider3D>(entity) {
                col.mass_props = MassProps3D::Mass(mass);
                *dirty_sync = true;
            }
        }
        Op::SetSensor { entity, on } => {
            if let Ok(mut col) = world.get::<&mut Collider3D>(entity) {
                col.sensor = on;
                *dirty_sync = true;
            }
        }
        Op::SetGroups { entity, groups } => {
            if let Ok(mut col) = world.get::<&mut Collider3D>(entity) {
                col.collision_groups = groups;
                *dirty_sync = true;
            }
        }
        Op::SetGravityScale { entity, scale } => {
            if let Ok(mut body) = world.get::<&mut RigidBody3D>(entity) {
                body.gravity_scale = scale;
                *dirty_sync = true;
            }
        }
        Op::SetDamping { entity, linear, angular } => {
            if let Ok(mut body) = world.get::<&mut RigidBody3D>(entity) {
                body.linear_damping = linear;
                body.angular_damping = angular;
                *dirty_sync = true;
            }
        }
        Op::SetCcd { entity, on } => {
            if let Ok(mut body) = world.get::<&mut RigidBody3D>(entity) {
                body.ccd_enabled = on;
                *dirty_sync = true;
            }
        }
        Op::LockRotation { entity, x, y, z } => {
            if let Ok(mut body) = world.get::<&mut RigidBody3D>(entity) {
                let mut axes = body.locked_axes.without(LockedAxes3D::ROTATION);
                if x {
                    axes |= LockedAxes3D::ROTATION_X;
                }
                if y {
                    axes |= LockedAxes3D::ROTATION_Y;
                }
                if z {
                    axes |= LockedAxes3D::ROTATION_Z;
                }
                body.locked_axes = axes;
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
            let rot = if let Ok(mut t) = world.get::<&mut Transform3D>(entity) {
                t.position = position.to_array();
                Quat::from_array(t.rotation)
            } else {
                Quat::IDENTITY
            };
            if let Ok(mut prev) = world.get::<&mut PreviousTransform3D>(entity) {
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
                let _ = world.insert(entity, (RigidBody3D::kinematic_position(), Collider3D::capsule_y(half_height, radius)));
                characters.insert(entity, CharacterState::new(half_height, radius));
            }
        }
        Op::SetCharacterVelocity { entity, velocity } => {
            if let Some(st) = characters.get_mut(&entity) {
                st.desired_velocity = Vec3::new(velocity.x, 0.0, velocity.z);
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
                let _ = world.remove_one::<RigidBody3D>(entity);
                let _ = world.remove_one::<Collider3D>(entity);
            }
        }
        Op::Force(op) => {
            super::forces::apply_force_op(world, &mut physics, dirty_sync, mid_synced, op);
        }
        Op::Joint(jop) => {
            super::joints::apply_joint_op(world, dirty_sync, mid_synced, *jop);
        }
    }
}

/// Registers body, collider, material, motion, and gravity mutating host functions.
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
        HostFn::new(NS, "add_body")
            .doc("Attach or replace a RigidBody3D on `entity`. `kind` is `dynamic`, `fixed`, `kinematic`, or `kinematic_velocity`. Queued and applied before the next sync. Returns a status code.")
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
            .doc("Remove RigidBody3D from `entity`. Queued and applied before the next sync. Returns a status code.")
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
            .doc("Attach or replace a box Collider3D on `entity` with positive `half_extents` (Vec3). Returns a status code.")
            .param("entity", T::Entity)
            .param("half_extents", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let h = read_buke_vec3(c, a.ptr(1)?)?;
            let st = run(c, &s, |g, w| queue_add_box(g, w, e, h))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_ball")
            .doc("Attach or replace a sphere Collider3D on `entity` with positive `radius`. Returns a status code.")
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
            .doc("Attach or replace a +Y capsule Collider3D on `entity` (`half_height >= 0`, `radius > 0`). Returns a status code.")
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
        HostFn::new(NS, "add_cylinder")
            .doc("Attach or replace a +Y cylinder Collider3D on `entity` (`half_height > 0`, `radius > 0`). Returns a status code.")
            .param("entity", T::Entity)
            .param("half_height", T::F32)
            .param("radius", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let (hh, radius) = (a.f32(1)?, a.f32(2)?);
            let st = run(c, &s, |g, w| queue_add_cylinder(g, w, e, hh, radius))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "remove_collider")
            .doc("Remove Collider3D from `entity`. Returns a status code.")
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
            .doc("Lock or unlock rotation axes `(x, y, z)` on `entity`'s rigid body. Returns a status code.")
            .param("entity", T::Entity)
            .param("x", T::Bool)
            .param("y", T::Bool)
            .param("z", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let (x, y, z) = (a.bool(1)?, a.bool(2)?, a.bool(3)?);
            let st = run(c, &s, |g, w| queue_body_op(g, w, "lock_rotation", e, Op::LockRotation { entity: Entity::DANGLING, x, y, z }))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    macro_rules! entity_vec_fn {
        ($name:literal, $doc:literal, $param:literal, $op:expr) => {{
            let s = scripts.shared.clone();
            reg!(
                HostFn::new(NS, $name).doc($doc).param("entity", T::Entity).param($param, vec3()).result("status", T::I32),
                move |c, a, r| {
                    let e = alive_entity(c, a.entity(0)?);
                    let v = read_buke_vec3(c, a.ptr(1)?)?;
                    let st = run(c, &s, |g, w| queue_entity_vec_op(g, w, $name, e, v, $op))?;
                    r.set_i32(0, st)?;
                    Ok(HostOk::Continue)
                }
            );
        }};
    }
    entity_vec_fn!(
        "set_velocity",
        "Set the linear velocity (Vec3, m/s) of `entity`'s rigid body. Returns a status code.",
        "velocity",
        Op::SetVelocity { entity: Entity::DANGLING, velocity: Vec3::ZERO }
    );
    entity_vec_fn!(
        "set_angular_velocity",
        "Set the angular velocity (Vec3, rad/s) of `entity`'s rigid body. Returns a status code.",
        "velocity",
        Op::SetAngularVelocity { entity: Entity::DANGLING, velocity: Vec3::ZERO }
    );
    entity_vec_fn!(
        "impulse",
        "Apply an instantaneous linear impulse (Vec3, N*s) to `entity`'s rigid body. Returns a status code.",
        "impulse",
        Op::Impulse { entity: Entity::DANGLING, impulse: Vec3::ZERO }
    );
    entity_vec_fn!(
        "torque_impulse",
        "Apply an instantaneous angular impulse (Vec3, N*m*s) to `entity`'s rigid body. Returns a status code.",
        "impulse",
        Op::TorqueImpulse { entity: Entity::DANGLING, impulse: Vec3::ZERO }
    );
    entity_vec_fn!(
        "teleport",
        "Move `entity` directly to world position (Vec3), updating both `Transform3D` and its rigid body immediately. Returns a status code.",
        "position",
        Op::Teleport { entity: Entity::DANGLING, position: Vec3::ZERO }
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
            .doc("Set world gravity (Vec3, m/s^2). Mods are refused (status 4) unless allowed by `Physics3DScripts::allow_mod_gravity`. Returns a status code.")
            .param("gravity", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let g_vec = read_buke_vec3(c, a.ptr(0)?)?;
            let st = run(c, &s, |g, w| queue_set_gravity(g, w, g_vec))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
