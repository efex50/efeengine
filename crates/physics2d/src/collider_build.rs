//! Rapier colliders from [`Collider2D`] descriptions, without any access to the physics world.

use efeengine_core::math::Vec2;
use rapier2d::geometry::{ActiveCollisionTypes, ColliderBuilder, Group, InteractionGroups, InteractionTestMode};
use rapier2d::math::Pose;
use rapier2d::pipeline::{ActiveEvents, ActiveHooks};

use crate::components::{Collider2D, CollisionGroups2D, MassProps2D};
use crate::convert::validate_non_negative;
use crate::error::Physics2DError;
use crate::shapes::build_shape;

fn to_rapier_groups(groups: CollisionGroups2D) -> InteractionGroups {
    InteractionGroups::new(
        Group::from_bits_truncate(groups.memberships),
        Group::from_bits_truncate(groups.filter),
        InteractionTestMode::And,
    )
}

fn collider_active_types(sensor: bool) -> ActiveCollisionTypes {
    if sensor {
        ActiveCollisionTypes::default() | ActiveCollisionTypes::KINEMATIC_FIXED | ActiveCollisionTypes::KINEMATIC_KINEMATIC
    } else {
        ActiveCollisionTypes::default()
    }
}

fn collider_active_hooks(one_way: bool) -> ActiveHooks {
    if one_way { ActiveHooks::MODIFY_SOLVER_CONTACTS } else { ActiveHooks::empty() }
}

pub(crate) fn validate_collider(spec: &Collider2D) -> Result<(), Physics2DError> {
    validate_non_negative(spec.friction, "Collider2D.friction")?;
    validate_non_negative(spec.restitution, "Collider2D.restitution")?;
    match spec.mass_props {
        MassProps2D::Density(d) => {
            validate_non_negative(d, "Collider2D.density")?;
        }
        MassProps2D::Mass(m) => {
            validate_non_negative(m, "Collider2D.mass")?;
        }
    }
    Ok(())
}

/// Scale density by `1 / length_unit^2` so `density = 1.0` gives a `length_unit x length_unit`
/// box a mass of `1 kg`.
#[inline]
fn scaled_density(density: f32, length_unit: f32) -> f32 {
    density / (length_unit * length_unit)
}

pub(crate) fn build_collider(
    spec: &Collider2D,
    scale: Vec2,
    pose: Pose,
    length_unit: f32,
) -> Result<rapier2d::geometry::Collider, Physics2DError> {
    validate_collider(spec)?;
    let shape = build_shape(&spec.shape, scale)?;
    let mut builder = ColliderBuilder::new(shape)
        .position(pose)
        .friction(spec.friction)
        .restitution(spec.restitution)
        .sensor(spec.sensor)
        .collision_groups(to_rapier_groups(spec.collision_groups))
        .active_collision_types(collider_active_types(spec.sensor))
        .active_hooks(collider_active_hooks(spec.one_way))
        .active_events(if spec.events { ActiveEvents::COLLISION_EVENTS } else { ActiveEvents::empty() });
    builder = match spec.mass_props {
        MassProps2D::Density(d) => builder.density(scaled_density(d, length_unit)),
        MassProps2D::Mass(m) => builder.mass(m),
    };
    Ok(builder.build())
}

pub(crate) fn apply_collider_props(co: &mut rapier2d::geometry::Collider, spec: &Collider2D, length_unit: f32) {
    co.set_friction(spec.friction);
    co.set_restitution(spec.restitution);
    co.set_sensor(spec.sensor);
    co.set_collision_groups(to_rapier_groups(spec.collision_groups));
    co.set_active_collision_types(collider_active_types(spec.sensor));
    co.set_active_hooks(collider_active_hooks(spec.one_way));
    co.set_active_events(if spec.events { ActiveEvents::COLLISION_EVENTS } else { ActiveEvents::empty() });
    match spec.mass_props {
        MassProps2D::Density(d) => co.set_density(scaled_density(d, length_unit)),
        MassProps2D::Mass(m) => co.set_mass(m),
    }
}
