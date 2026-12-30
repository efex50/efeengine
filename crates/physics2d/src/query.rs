//! Spatial query types, filters, and helpers over Rapier's `QueryPipeline`.

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec2;
use rapier2d::geometry::{
    BroadPhaseBvh, Collider, ColliderHandle, ColliderSet, Group, InteractionGroups, InteractionTestMode, NarrowPhase, Ray,
};
use rapier2d::parry::query::ShapeCastOptions;
use rapier2d::pipeline::{QueryFilter, QueryFilterFlags, QueryPipeline};

use crate::components::{ColliderShape2D, CollisionGroups2D};
use crate::convert::{
    pose_to_rapier, validate_angle, validate_non_negative, validate_unit_dir, validate_vec2, vec2_from_rapier, vec2_to_rapier,
};
use crate::error::Physics2DError;
use crate::events::ColliderEntityMap;
use crate::shapes::build_shape;

/// Filter controlling which colliders participate in spatial queries and character movement.
///
/// By default, sensors are **excluded** so hitscan rays and character movement ignore trigger
/// volumes; call [`with_sensors`](Self::with_sensors) to include them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryFilter2D {
    /// Optional collision-group filter tested against each collider's groups.
    pub groups: Option<CollisionGroups2D>,
    /// Entities to skip (matches both collider entities and owning rigid-body entities).
    pub exclude_entities: Vec<Entity>,
    /// Whether sensor (trigger) colliders can match. Defaults to `false`.
    pub include_sensors: bool,
    /// Whether solid (non-sensor) colliders can match. Defaults to `true`.
    pub include_solids: bool,
    /// Whether fixed bodies and standalone colliders can match. Defaults to `true`.
    pub include_fixed: bool,
    /// Whether kinematic bodies can match. Defaults to `true`.
    pub include_kinematic: bool,
    /// Whether dynamic bodies can match. Defaults to `true`.
    pub include_dynamic: bool,
}

impl Default for QueryFilter2D {
    fn default() -> Self {
        Self {
            groups: None,
            exclude_entities: Vec::new(),
            include_sensors: false,
            include_solids: true,
            include_fixed: true,
            include_kinematic: true,
            include_dynamic: true,
        }
    }
}

impl QueryFilter2D {
    /// Default filter: all solid bodies (fixed, kinematic, dynamic), sensors excluded.
    pub fn new() -> Self {
        Self::default()
    }

    /// Filter by collision groups.
    pub fn with_groups(mut self, groups: CollisionGroups2D) -> Self {
        self.groups = Some(groups);
        self
    }

    /// Include or exclude sensors (trigger volumes).
    pub fn with_sensors(mut self, include: bool) -> Self {
        self.include_sensors = include;
        self
    }

    /// Include or exclude solid (non-sensor) colliders.
    pub fn with_solids(mut self, include: bool) -> Self {
        self.include_solids = include;
        self
    }

    /// Exclude a specific entity (collider entity or owning rigid-body entity).
    pub fn exclude(mut self, entity: Entity) -> Self {
        self.exclude_entities.push(entity);
        self
    }

    /// Exclude multiple entities.
    pub fn exclude_many(mut self, entities: impl IntoIterator<Item = Entity>) -> Self {
        self.exclude_entities.extend(entities);
        self
    }

    /// Only match fixed bodies and standalone colliders.
    pub fn only_fixed(mut self) -> Self {
        self.include_fixed = true;
        self.include_kinematic = false;
        self.include_dynamic = false;
        self
    }

    /// Only match kinematic bodies.
    pub fn only_kinematic(mut self) -> Self {
        self.include_fixed = false;
        self.include_kinematic = true;
        self.include_dynamic = false;
        self
    }

    /// Only match dynamic bodies.
    pub fn only_dynamic(mut self) -> Self {
        self.include_fixed = false;
        self.include_kinematic = false;
        self.include_dynamic = true;
        self
    }

    /// Convert to a Rapier [`QueryFilter`] using the given predicate closure.
    pub(crate) fn to_rapier<'a>(&self, predicate: &'a impl Fn(ColliderHandle, &Collider) -> bool) -> QueryFilter<'a> {
        let mut flags = QueryFilterFlags::empty();
        if !self.include_sensors {
            flags |= QueryFilterFlags::EXCLUDE_SENSORS;
        }
        if !self.include_solids {
            flags |= QueryFilterFlags::EXCLUDE_SOLIDS;
        }
        if !self.include_fixed {
            flags |= QueryFilterFlags::EXCLUDE_FIXED;
        }
        if !self.include_kinematic {
            flags |= QueryFilterFlags::EXCLUDE_KINEMATIC;
        }
        if !self.include_dynamic {
            flags |= QueryFilterFlags::EXCLUDE_DYNAMIC;
        }
        let groups = self.groups.map(|g| {
            InteractionGroups::new(Group::from_bits_truncate(g.memberships), Group::from_bits_truncate(g.filter), InteractionTestMode::And)
        });
        QueryFilter { flags, groups, exclude_collider: None, exclude_rigid_body: None, predicate: Some(predicate) }
    }

    /// Predicate matching non-excluded entities (checking both collider entity and owning body entity).
    pub(crate) fn matches_entity(&self, handle: ColliderHandle, entities: &ColliderEntityMap) -> bool {
        let Some(&(col_entity, body_entity, _)) = entities.get(&handle) else {
            return false;
        };
        if self.exclude_entities.is_empty() {
            return true;
        }
        !self.exclude_entities.contains(&col_entity) && body_entity.is_none_or(|b| !self.exclude_entities.contains(&b))
    }
}

/// Nearest or enumerated 2D raycast intersection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit2D {
    /// Entity owning the hit collider.
    pub entity: Entity,
    /// Entity owning the hit rigid body, if attached to one.
    pub body: Option<Entity>,
    /// Distance from the ray origin along the normalized ray direction (world units).
    pub distance: f32,
    /// World-space hit point.
    pub point: Vec2,
    /// World-space outward surface normal at the hit point.
    pub normal: Vec2,
    /// Whether the hit collider is a sensor.
    pub sensor: bool,
}

/// Result of sweeping a 2D shape or capsule along a ray segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeCastHit2D {
    /// Entity owning the hit collider.
    pub entity: Entity,
    /// Entity owning the hit rigid body, if attached to one.
    pub body: Option<Entity>,
    /// Distance traveled along the normalized sweep direction (world units).
    pub distance: f32,
    /// World-space contact point on the hit collider.
    pub point: Vec2,
    /// World-space outward surface normal on the hit collider.
    pub normal: Vec2,
    /// Whether the hit collider is a sensor.
    pub sensor: bool,
}

/// Closest point projection onto a 2D collider surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointProjection2D {
    /// Entity owning the closest collider.
    pub entity: Entity,
    /// Entity owning the closest rigid body, if attached to one.
    pub body: Option<Entity>,
    /// Closest point on the collider surface.
    pub point: Vec2,
    /// Whether the query point lies inside the collider.
    pub is_inside: bool,
    /// Euclidean distance between the query point and `point`.
    pub distance: f32,
}

pub(crate) fn with_query_pipeline<R>(
    broad_phase: &BroadPhaseBvh,
    narrow_phase: &NarrowPhase,
    bodies: &rapier2d::dynamics::RigidBodySet,
    colliders: &ColliderSet,
    entities: &ColliderEntityMap,
    filter: &QueryFilter2D,
    f: impl FnOnce(&QueryPipeline<'_>) -> R,
) -> R {
    let pred = |handle: ColliderHandle, _col: &Collider| filter.matches_entity(handle, entities);
    let qfilter = filter.to_rapier(&pred);
    let qp = broad_phase.as_query_pipeline(narrow_phase.query_dispatcher(), bodies, colliders, qfilter);
    f(&qp)
}

pub(crate) fn cast_ray(
    qp: &QueryPipeline<'_>,
    colliders: &ColliderSet,
    entities: &ColliderEntityMap,
    origin: Vec2,
    direction: Vec2,
    max_distance: f32,
    solid: bool,
) -> Result<Option<RayHit2D>, Physics2DError> {
    let origin = validate_vec2(origin, "ray.origin")?;
    let dir = validate_unit_dir(direction, "ray.direction")?;
    let max_dist = validate_non_negative(max_distance, "ray.max_distance")?;
    let ray = Ray::new(vec2_to_rapier(origin), vec2_to_rapier(dir));
    Ok(qp.cast_ray_and_get_normal(&ray, max_dist, solid).and_then(|(handle, hit)| {
        let &(entity, body, _) = entities.get(&handle)?;
        let sensor = colliders.get(handle).is_some_and(|c| c.is_sensor());
        let distance = hit.time_of_impact;
        Some(RayHit2D { entity, body, distance, point: origin + dir * distance, normal: vec2_from_rapier(hit.normal), sensor })
    }))
}

pub(crate) fn cast_ray_all(
    qp: &QueryPipeline<'_>,
    entities: &ColliderEntityMap,
    origin: Vec2,
    direction: Vec2,
    max_distance: f32,
    solid: bool,
) -> Result<Vec<RayHit2D>, Physics2DError> {
    let origin = validate_vec2(origin, "ray.origin")?;
    let dir = validate_unit_dir(direction, "ray.direction")?;
    let max_dist = validate_non_negative(max_distance, "ray.max_distance")?;
    let ray = Ray::new(vec2_to_rapier(origin), vec2_to_rapier(dir));
    let mut hits = Vec::new();
    for (handle, col, hit) in qp.intersect_ray(ray, max_dist, solid) {
        if let Some(&(entity, body, _)) = entities.get(&handle) {
            let distance = hit.time_of_impact;
            hits.push(RayHit2D {
                entity,
                body,
                distance,
                point: origin + dir * distance,
                normal: vec2_from_rapier(hit.normal),
                sensor: col.is_sensor(),
            });
        }
    }
    hits.sort_by(|a, b| a.distance.total_cmp(&b.distance).then_with(|| entity_to_bits(a.entity).cmp(&entity_to_bits(b.entity))));
    Ok(hits)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn cast_shape(
    qp: &QueryPipeline<'_>,
    colliders: &ColliderSet,
    entities: &ColliderEntityMap,
    shape: &ColliderShape2D,
    position: Vec2,
    rotation: f32,
    direction: Vec2,
    max_distance: f32,
    target_distance: f32,
    stop_at_penetration: bool,
) -> Result<Option<ShapeCastHit2D>, Physics2DError> {
    let position = validate_vec2(position, "shape_cast.position")?;
    let rotation = validate_angle(rotation)?;
    let dir = validate_unit_dir(direction, "shape_cast.direction")?;
    let max_dist = validate_non_negative(max_distance, "shape_cast.max_distance")?;
    let target_dist = validate_non_negative(target_distance, "shape_cast.target_distance")?;
    let built = build_shape(shape, Vec2::ONE)?;
    let pose = pose_to_rapier(position, rotation);
    let options = ShapeCastOptions {
        max_time_of_impact: max_dist,
        target_distance: target_dist,
        stop_at_penetration,
        compute_impact_geometry_on_penetration: true,
    };
    Ok(qp.cast_shape(&pose, vec2_to_rapier(dir), built.as_ref(), options).and_then(|(handle, hit)| {
        let &(entity, body, _) = entities.get(&handle)?;
        let sensor = colliders.get(handle).is_some_and(|c| c.is_sensor());
        Some(ShapeCastHit2D {
            entity,
            body,
            distance: hit.time_of_impact,
            point: vec2_from_rapier(hit.witness1),
            normal: vec2_from_rapier(hit.normal1),
            sensor,
        })
    }))
}

pub(crate) fn intersect_shape(
    qp: &QueryPipeline<'_>,
    entities: &ColliderEntityMap,
    shape: &ColliderShape2D,
    position: Vec2,
    rotation: f32,
) -> Result<Vec<Entity>, Physics2DError> {
    let position = validate_vec2(position, "intersect_shape.position")?;
    let rotation = validate_angle(rotation)?;
    let built = build_shape(shape, Vec2::ONE)?;
    let pose = pose_to_rapier(position, rotation);
    let mut out = Vec::new();
    for (handle, _) in qp.intersect_shape(pose, built.as_ref()) {
        if let Some(&(entity, _, _)) = entities.get(&handle) {
            out.push(entity);
        }
    }
    out.sort_by_key(|e| entity_to_bits(*e));
    Ok(out)
}

pub(crate) fn intersect_point(qp: &QueryPipeline<'_>, entities: &ColliderEntityMap, point: Vec2) -> Result<Vec<Entity>, Physics2DError> {
    let point = validate_vec2(point, "intersect_point.point")?;
    let mut out = Vec::new();
    for (handle, _) in qp.intersect_point(vec2_to_rapier(point)) {
        if let Some(&(entity, _, _)) = entities.get(&handle) {
            out.push(entity);
        }
    }
    out.sort_by_key(|e| entity_to_bits(*e));
    Ok(out)
}

pub(crate) fn project_point(
    qp: &QueryPipeline<'_>,
    entities: &ColliderEntityMap,
    point: Vec2,
    max_distance: f32,
    solid: bool,
) -> Result<Option<PointProjection2D>, Physics2DError> {
    let point = validate_vec2(point, "project_point.point")?;
    let max_dist = validate_non_negative(max_distance, "project_point.max_distance")?;
    Ok(qp.project_point(vec2_to_rapier(point), max_dist, solid).and_then(|(handle, proj)| {
        let &(entity, body, _) = entities.get(&handle)?;
        let projected = vec2_from_rapier(proj.point);
        Some(PointProjection2D { entity, body, point: projected, is_inside: proj.is_inside, distance: point.distance(projected) })
    }))
}
