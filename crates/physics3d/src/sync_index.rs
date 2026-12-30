//! Rapier builders, validators, and hierarchy/removal bookkeeping helpers for `sync`.

use std::collections::HashSet;

use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Vec3;
use efeengine_core::prelude::{Parent, Transform3D};
use rapier3d::dynamics::{LockedAxes, RigidBodyType};
use rapier3d::geometry::{ActiveCollisionTypes, ColliderBuilder, Group, InteractionGroups, InteractionTestMode};
use rapier3d::math::Pose;
use rapier3d::pipeline::ActiveEvents;

use crate::components::{Collider3D, CollisionGroups3D, LockedAxes3D, MassProps3D, RigidBody3D, RigidBodyType3D};
use crate::convert::{affine_bits, transform_to_local_affine, validate_finite, validate_non_negative, validate_vec3};
use crate::error::Physics3DError;
use crate::hierarchy::LocalHierarchy;
use crate::records::WatchedAncestor;
use crate::shapes::build_shape;
use crate::warnings::WarnKind;
use crate::world::Physics3D;

pub(crate) fn to_rapier_body_type(ty: RigidBodyType3D) -> RigidBodyType {
    match ty {
        RigidBodyType3D::Dynamic => RigidBodyType::Dynamic,
        RigidBodyType3D::Fixed => RigidBodyType::Fixed,
        RigidBodyType3D::KinematicPositionBased => RigidBodyType::KinematicPositionBased,
        RigidBodyType3D::KinematicVelocityBased => RigidBodyType::KinematicVelocityBased,
    }
}

pub(crate) fn to_rapier_locked_axes(axes: LockedAxes3D) -> LockedAxes {
    let mut out = LockedAxes::empty();
    if axes.contains(LockedAxes3D::TRANSLATION_X) {
        out |= LockedAxes::TRANSLATION_LOCKED_X;
    }
    if axes.contains(LockedAxes3D::TRANSLATION_Y) {
        out |= LockedAxes::TRANSLATION_LOCKED_Y;
    }
    if axes.contains(LockedAxes3D::TRANSLATION_Z) {
        out |= LockedAxes::TRANSLATION_LOCKED_Z;
    }
    if axes.contains(LockedAxes3D::ROTATION_X) {
        out |= LockedAxes::ROTATION_LOCKED_X;
    }
    if axes.contains(LockedAxes3D::ROTATION_Y) {
        out |= LockedAxes::ROTATION_LOCKED_Y;
    }
    if axes.contains(LockedAxes3D::ROTATION_Z) {
        out |= LockedAxes::ROTATION_LOCKED_Z;
    }
    out
}

pub(crate) fn to_rapier_groups(groups: CollisionGroups3D) -> InteractionGroups {
    InteractionGroups::new(
        Group::from_bits_truncate(groups.memberships),
        Group::from_bits_truncate(groups.filter),
        InteractionTestMode::And,
    )
}

pub(crate) fn collider_active_types(sensor: bool) -> ActiveCollisionTypes {
    if sensor {
        ActiveCollisionTypes::default() | ActiveCollisionTypes::KINEMATIC_FIXED | ActiveCollisionTypes::KINEMATIC_KINEMATIC
    } else {
        ActiveCollisionTypes::default()
    }
}

pub(crate) fn validate_body(spec: &RigidBody3D) -> Result<(), Physics3DError> {
    validate_finite(spec.gravity_scale, "RigidBody3D.gravity_scale")?;
    validate_non_negative(spec.linear_damping, "RigidBody3D.linear_damping")?;
    validate_non_negative(spec.angular_damping, "RigidBody3D.angular_damping")?;
    validate_vec3(spec.initial_linear_velocity, "RigidBody3D.initial_linear_velocity")?;
    validate_vec3(spec.initial_angular_velocity, "RigidBody3D.initial_angular_velocity")?;
    Ok(())
}

pub(crate) fn validate_collider(spec: &Collider3D) -> Result<(), Physics3DError> {
    validate_non_negative(spec.friction, "Collider3D.friction")?;
    validate_non_negative(spec.restitution, "Collider3D.restitution")?;
    match spec.mass_props {
        MassProps3D::Density(d) => {
            validate_non_negative(d, "Collider3D.density")?;
        }
        MassProps3D::Mass(m) => {
            validate_non_negative(m, "Collider3D.mass")?;
        }
    }
    Ok(())
}

pub(crate) fn build_collider(spec: &Collider3D, scale: Vec3, pose: Pose) -> Result<rapier3d::geometry::Collider, Physics3DError> {
    validate_collider(spec)?;
    let shape = build_shape(&spec.shape, scale)?;
    let mut builder = ColliderBuilder::new(shape)
        .position(pose)
        .friction(spec.friction)
        .restitution(spec.restitution)
        .sensor(spec.sensor)
        .collision_groups(to_rapier_groups(spec.collision_groups))
        .active_collision_types(collider_active_types(spec.sensor))
        .active_events(if spec.events { ActiveEvents::COLLISION_EVENTS } else { ActiveEvents::empty() });
    builder = match spec.mass_props {
        MassProps3D::Density(d) => builder.density(d),
        MassProps3D::Mass(m) => builder.mass(m),
    };
    Ok(builder.build())
}

pub(crate) fn apply_collider_props(co: &mut rapier3d::geometry::Collider, spec: &Collider3D) {
    co.set_friction(spec.friction);
    co.set_restitution(spec.restitution);
    co.set_sensor(spec.sensor);
    co.set_collision_groups(to_rapier_groups(spec.collision_groups));
    co.set_active_collision_types(collider_active_types(spec.sensor));
    co.set_active_events(if spec.events { ActiveEvents::COLLISION_EVENTS } else { ActiveEvents::empty() });
    match spec.mass_props {
        MassProps3D::Density(d) => co.set_density(d),
        MassProps3D::Mass(m) => co.set_mass(m),
    }
}

pub(crate) fn collect_descendants(
    physics: &Physics3D,
    root: Entity,
    dirty_bodies: &mut HashSet<Entity>,
    dirty_colliders: &mut HashSet<Entity>,
) {
    if physics.physics_children.is_empty() {
        return;
    }
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        if let Some(children) = physics.physics_children.get(&cur) {
            for &ch in children {
                if physics.body_records.contains_key(&ch) || physics.skipped_bodies.contains_key(&ch) {
                    dirty_bodies.insert(ch);
                }
                if physics.collider_records.contains_key(&ch) || physics.skipped_colliders.contains_key(&ch) {
                    dirty_colliders.insert(ch);
                }
                stack.push(ch);
            }
        }
    }
}

pub(crate) fn update_body_transform_count(physics: &mut Physics3D, old_has_t: Option<bool>, new_has_t: Option<bool>) {
    if old_has_t == Some(true) {
        physics.body_with_transform_count = physics.body_with_transform_count.saturating_sub(1);
    }
    if new_has_t == Some(true) {
        physics.body_with_transform_count += 1;
    }
}

pub(crate) fn update_collider_transform_count(physics: &mut Physics3D, old_has_t: Option<bool>, new_has_t: Option<bool>) {
    if old_has_t == Some(true) {
        physics.collider_with_transform_count = physics.collider_with_transform_count.saturating_sub(1);
    }
    if new_has_t == Some(true) {
        physics.collider_with_transform_count += 1;
    }
}

pub(crate) fn set_parented_body(physics: &mut Physics3D, e: Entity, parent: Option<Entity>) {
    if parent.is_some() {
        physics.parented_bodies.insert(e);
    } else {
        physics.parented_bodies.remove(&e);
    }
}

pub(crate) fn set_parented_collider(physics: &mut Physics3D, e: Entity, parent: Option<Entity>) {
    if parent.is_some() {
        physics.parented_colliders.insert(e);
    } else {
        physics.parented_colliders.remove(&e);
    }
}

pub(crate) fn refresh_hierarchy_index(physics: &mut Physics3D, world: &World) {
    physics.physics_children.clear();
    physics.entity_parent.clear();
    physics.watched_ancestors.clear();

    if physics.parented_bodies.is_empty() && physics.parented_colliders.is_empty() {
        physics.warnings.set_parent_cycle(false);
        return;
    }

    let all_parented: Vec<Entity> = physics.parented_bodies.iter().chain(physics.parented_colliders.iter()).copied().collect();
    let mut visited = HashSet::new();
    let mut stack = Vec::new();
    for e in all_parented {
        if !visited.insert(e) {
            continue;
        }
        if let Ok(p) = world.get::<&Parent>(e)
            && let Some(pe) = p.entity()
        {
            physics.entity_parent.insert(e, pe);
            physics.physics_children.entry(pe).or_default().push(e);
            stack.push(pe);
        }
    }

    // Track ancestors that are not themselves synced physics bodies/colliders (or lack valid state).
    let mut seen_anc = HashSet::new();
    while let Some(anc) = stack.pop() {
        if !seen_anc.insert(anc) {
            continue;
        }
        let is_body = physics.body_records.contains_key(&anc) || physics.skipped_bodies.contains_key(&anc);
        let is_col = physics.collider_records.contains_key(&anc) || physics.skipped_colliders.contains_key(&anc);
        let cur_parent = world.get::<&Parent>(anc).ok().and_then(|p| p.entity());
        if let Some(pe) = cur_parent {
            physics.physics_children.entry(pe).or_default().push(anc);
            stack.push(pe);
        }
        if !is_body && !is_col {
            let (has_transform, last_local_bits) = match world.get::<&Transform3D>(anc) {
                Ok(t) => match transform_to_local_affine(&t) {
                    Ok((aff, _)) => {
                        physics.warnings.clear(anc, WarnKind::Transform);
                        (true, Some(affine_bits(aff)))
                    }
                    Err(err) => {
                        physics.warnings.warn_once(
                            anc,
                            WarnKind::Transform,
                            &format!("Physics3D ignored invalid Transform3D on entity {anc:?}: {err}"),
                        );
                        (true, None)
                    }
                },
                Err(_) => {
                    physics.warnings.clear(anc, WarnKind::Transform);
                    (false, None)
                }
            };
            physics.watched_ancestors.insert(anc, WatchedAncestor { parent: cur_parent, has_transform, last_local_bits });
        }
    }

    for list in physics.physics_children.values_mut() {
        list.sort_by_key(|e| e.id());
        list.dedup();
    }

    let check_hier = LocalHierarchy::resolve(world, physics.parented_bodies.iter().chain(physics.parented_colliders.iter()).copied());
    physics.warnings.set_parent_cycle(check_hier.parent_cycle);
}

pub(crate) fn remove_collider_entity(physics: &mut Physics3D, e: Entity) {
    if let Some(rec) = physics.collider_records.remove(&e) {
        update_collider_transform_count(physics, Some(rec.has_transform), None);
        physics.colliders.remove(rec.handle, &mut physics.islands, &mut physics.bodies, &mut physics.soft_bodies, true);
    } else if let Some(has_t) = physics.skipped_colliders.remove(&e) {
        update_collider_transform_count(physics, Some(has_t), None);
    }
    physics.parented_colliders.remove(&e);
    physics.pending_collider_updates.remove(&e);
    let keep_t =
        physics.body_records.contains_key(&e) || physics.skipped_bodies.contains_key(&e) || physics.watched_ancestors.contains_key(&e);
    physics.warnings.clear_collider(e, keep_t);
}

pub(crate) fn remove_body_entity(physics: &mut Physics3D, e: Entity) {
    if let Some(rec) = physics.body_records.remove(&e) {
        update_body_transform_count(physics, Some(rec.has_transform), None);
        physics.bodies.remove(
            rec.handle,
            &mut physics.islands,
            &mut physics.colliders,
            &mut physics.impulse_joints,
            &mut physics.multibody_joints,
            &mut physics.soft_bodies,
            false,
        );
    } else if let Some(has_t) = physics.skipped_bodies.remove(&e) {
        update_body_transform_count(physics, Some(has_t), None);
    }
    physics.parented_bodies.remove(&e);
    let keep_t = physics.collider_records.contains_key(&e)
        || physics.skipped_colliders.contains_key(&e)
        || physics.watched_ancestors.contains_key(&e);
    physics.warnings.clear_body(e, keep_t);
}
