//! Kinematic 2D capsule character controller built on [`move_shape_2d`].
//!
//! [`CharacterController2D::move_pure`] takes `&Physics2D` (immutable) so both a server and a
//! predicting client can run the exact same movement math for the same inputs and get the same
//! result without mutating the physics world.

use std::collections::HashSet;

use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec2;
use rapier2d::control::{CharacterCollision, CharacterLength, KinematicCharacterController};
use rapier2d::geometry::ColliderHandle;
use rapier2d::parry::query::QueryDispatcher;
use rapier2d::prelude::SharedShape;

use crate::character_move::{MoveParams2D, move_shape_2d};
use crate::components::ColliderShape2D;
use crate::convert::{
    pose_from_rapier, pose_to_rapier, validate_non_negative, validate_positive, validate_unit_dir, validate_vec2, vec2_from_rapier,
    vec2_to_rapier,
};
use crate::error::Physics2DError;
use crate::events::ColliderEntityMap;
use crate::query::{QueryFilter2D, intersect_shape};

/// Configuration for a 2D capsule character controller (+Y up by default).
///
/// All lengths are in world units. [`CharacterController2D::new`] and
/// [`CharacterController2D::from_total_height`] scale default `offset`, `step_height`,
/// `step_min_width`, and `snap_to_ground` proportionally to `total_height`, so they work out of
/// the box in both pixel-scale worlds (default `length_unit = 32.0`) and metre-scale worlds
/// (`length_unit = 1.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterController2D {
    /// Half-height of the capsule's straight section (world units).
    /// Total height is `2.0 * half_height + 2.0 * radius`.
    pub half_height: f32,
    /// Capsule radius (world units).
    pub radius: f32,
    /// Maximum slope angle (radians) the character can walk up (symmetric left and right).
    pub max_slope_climb_angle: f32,
    /// Minimum slope angle (radians) at which the character begins sliding down (symmetric).
    pub min_slope_slide_angle: f32,
    /// Maximum automatic stair step-up height (`None` disables autostep).
    pub step_height: Option<f32>,
    /// Minimum horizontal step width required for autostep.
    pub step_min_width: f32,
    /// Whether autostep may step onto dynamic rigid bodies.
    pub step_include_dynamic: bool,
    /// Maximum distance to snap downward onto ground when walking off ledges/slopes (`None` disables).
    pub snap_to_ground: Option<f32>,
    /// Skin offset kept between the capsule and nearby geometry.
    pub offset: f32,
    /// World-space up direction (normalized before use).
    pub up: Vec2,
    /// Whether to slide along walls and slopes on contact.
    pub slide: bool,
    /// Whether `Physics2D::move_character` applies pushing impulses to dynamic bodies it hits.
    pub push_dynamic_bodies: bool,
    /// Effective mass (kg) used when pushing dynamic rigid bodies.
    pub mass: f32,
    /// Normalized nudge factor (multiplied by `length_unit`) keeping sliding capsules clear of seams.
    pub normal_nudge_factor: f32,
}

impl Default for CharacterController2D {
    /// Default pixel-scale character matching `DEFAULT_LENGTH_UNIT = 32.0` (~57.6 px tall).
    fn default() -> Self {
        Self::new(0.55 * 32.0, 0.35 * 32.0)
    }
}

/// Surface collision recorded while resolving a 2D character move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterCollision2D {
    /// Entity owning the collider that was hit.
    pub entity: Entity,
    /// Entity owning the rigid body that was hit, if attached to one.
    pub body: Option<Entity>,
    /// Character capsule center at the moment of this collision.
    pub character_position: Vec2,
    /// Translation already applied before this collision.
    pub translation_applied: Vec2,
    /// Translation still remaining when this collision occurred.
    pub translation_remaining: Vec2,
    /// World-space contact point on the obstacle.
    pub point: Vec2,
    /// World-space outward normal on the obstacle.
    pub normal: Vec2,
    /// Distance traveled along the sub-move to hit the obstacle.
    pub distance: f32,
}

/// Output of moving a [`CharacterController2D`] from a position with a desired displacement.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterMoveResult2D {
    /// Resulting capsule center position (`initial_position + translation`).
    pub position: Vec2,
    /// Effective displacement applied by the controller.
    pub translation: Vec2,
    /// Whether the character is touching walkable ground after moving.
    pub grounded: bool,
    /// Whether the character is sliding down a slope steeper than `min_slope_slide_angle`.
    pub is_sliding_down_slope: bool,
    /// Obstacles contacted during the move (in resolution order).
    pub collisions: Vec<CharacterCollision2D>,
}

impl CharacterController2D {
    /// Create a controller with the given capsule dimensions (total height = `2 * half_height + 2 * radius`).
    ///
    /// Scales `step_height`, `step_min_width`, `snap_to_ground`, and `offset` proportionally to
    /// `total_height` so both pixel worlds and metre worlds behave sensibly without manual tuning.
    pub fn new(half_height: f32, radius: f32) -> Self {
        let total = (2.0 * half_height + 2.0 * radius).max(0.01);
        Self {
            half_height,
            radius,
            max_slope_climb_angle: std::f32::consts::FRAC_PI_4,
            min_slope_slide_angle: std::f32::consts::FRAC_PI_4,
            step_height: Some(total * 0.2),
            step_min_width: total * 0.085,
            step_include_dynamic: false,
            snap_to_ground: Some(total * 0.14),
            offset: (total * 0.0056).max(0.002),
            up: Vec2::Y,
            slide: true,
            push_dynamic_bodies: false,
            mass: 80.0,
            normal_nudge_factor: 1.0e-4,
        }
    }

    /// Create a controller from total standing height and capsule radius.
    pub fn from_total_height(total_height: f32, radius: f32) -> Result<Self, Physics2DError> {
        let half_height = Self::half_height_for_total_height(total_height, radius)?;
        Ok(Self::new(half_height, radius))
    }

    /// Total capsule height from feet to head (`2 * half_height + 2 * radius`).
    #[inline]
    pub fn total_height(&self) -> f32 {
        2.0 * self.half_height + 2.0 * self.radius
    }

    /// Compute the cylindrical half-height for a given total height and capsule radius.
    pub fn half_height_for_total_height(total_height: f32, radius: f32) -> Result<f32, Physics2DError> {
        let r = validate_positive(radius, "CharacterController2D.radius")?;
        let h = validate_positive(total_height, "CharacterController2D.total_height")?;
        if h < 2.0 * r {
            return Err(Physics2DError::InvalidValue { name: "CharacterController2D.total_height", reason: "must be >= 2 * radius" });
        }
        Ok((h - 2.0 * r) * 0.5)
    }

    /// Validate settings and return `(MoveParams2D, up_angle_rad)`.
    pub(crate) fn validate(self, length_unit: f32) -> Result<(MoveParams2D, Vec2), Physics2DError> {
        let half_height = validate_non_negative(self.half_height, "CharacterController2D.half_height")?;
        let radius = validate_positive(self.radius, "CharacterController2D.radius")?;
        let up = validate_unit_dir(self.up, "CharacterController2D.up")?;
        let offset = validate_non_negative(self.offset, "CharacterController2D.offset")?;
        let max_climb = validate_non_negative(self.max_slope_climb_angle, "CharacterController2D.max_slope_climb_angle")?;
        let min_slide = validate_non_negative(self.min_slope_slide_angle, "CharacterController2D.min_slope_slide_angle")?;
        let nudge = validate_non_negative(self.normal_nudge_factor, "CharacterController2D.normal_nudge_factor")?;
        let _mass = validate_positive(self.mass, "CharacterController2D.mass")?;
        if max_climb > std::f32::consts::FRAC_PI_2 {
            return Err(Physics2DError::InvalidValue { name: "CharacterController2D.max_slope_climb_angle", reason: "must be <= PI/2" });
        }
        if min_slide > std::f32::consts::FRAC_PI_2 {
            return Err(Physics2DError::InvalidValue { name: "CharacterController2D.min_slope_slide_angle", reason: "must be <= PI/2" });
        }
        let step_height = match self.step_height {
            Some(h) => {
                let h = validate_non_negative(h, "CharacterController2D.step_height")?;
                let _w = validate_non_negative(self.step_min_width, "CharacterController2D.step_min_width")?;
                (h > 0.0).then_some(h)
            }
            None => None,
        };
        let snap_to_ground = match self.snap_to_ground {
            Some(d) => {
                let d = validate_non_negative(d, "CharacterController2D.snap_to_ground")?;
                (d > 0.0).then_some(d)
            }
            None => None,
        };
        Ok((
            MoveParams2D {
                up: vec2_to_rapier(up),
                half_height,
                radius,
                offset,
                max_slope_climb_angle: max_climb,
                min_slope_slide_angle: min_slide,
                step_height,
                step_min_width: self.step_min_width,
                step_include_dynamic: self.step_include_dynamic,
                snap_to_ground,
                slide: self.slide,
                normal_nudge_factor: nudge,
                length_unit,
            },
            up,
        ))
    }

    /// Angle (radians) rotating local `+Y` to align with unit `up`.
    #[inline]
    pub(crate) fn capsule_angle(up: Vec2) -> f32 {
        Vec2::Y.angle_to(up)
    }

    /// Build a Rapier [`KinematicCharacterController`] solely for `solve_character_collision_impulses`.
    pub(crate) fn impulse_controller(params: &MoveParams2D) -> KinematicCharacterController {
        KinematicCharacterController {
            up: params.up,
            offset: CharacterLength::Absolute(params.offset),
            slide: params.slide,
            autostep: None,
            max_slope_climb_angle: params.max_slope_climb_angle,
            min_slope_slide_angle: params.min_slope_slide_angle,
            snap_to_ground: None,
            normal_nudge_factor: params.normal_nudge_factor * params.length_unit,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn move_internal(
        &self,
        broad_phase: &rapier2d::geometry::BroadPhaseBvh,
        narrow_phase: &rapier2d::geometry::NarrowPhase,
        bodies: &rapier2d::dynamics::RigidBodySet,
        colliders: &rapier2d::geometry::ColliderSet,
        entities: &ColliderEntityMap,
        one_way: &HashSet<ColliderHandle>,
        length_unit: f32,
        position: Vec2,
        desired_translation: Vec2,
        dt: f32,
        filter: &QueryFilter2D,
    ) -> Result<(CharacterMoveResult2D, Vec<CharacterCollision>, KinematicCharacterController, SharedShape), Physics2DError> {
        let pos = validate_vec2(position, "character.position")?;
        let desired = validate_vec2(desired_translation, "character.desired_translation")?;
        let _dt = validate_non_negative(dt, "character.dt")?;
        let (params, up) = self.validate(length_unit)?;
        let shape = SharedShape::capsule_y(params.half_height, params.radius);
        let pose = pose_to_rapier(pos, Self::capsule_angle(up));
        let solid_filter = QueryFilter2D { include_sensors: false, ..filter.clone() };
        let pred = |h: ColliderHandle, _col: &rapier2d::geometry::Collider| solid_filter.matches_entity(h, entities);
        let qfilter = solid_filter.to_rapier(&pred);

        let mut raw_collisions = Vec::new();
        let eff = move_shape_2d(
            broad_phase,
            narrow_phase,
            bodies,
            colliders,
            &qfilter,
            one_way,
            &params,
            shape.as_ref(),
            &pose,
            vec2_to_rapier(desired),
            &mut raw_collisions,
        );

        let translation = vec2_from_rapier(eff.translation);
        let collisions = raw_collisions
            .iter()
            .filter_map(|c| {
                let &(entity, body, _) = entities.get(&c.handle)?;
                let (character_position, _) = pose_from_rapier(&c.character_pos);
                Some(CharacterCollision2D {
                    entity,
                    body,
                    character_position,
                    translation_applied: vec2_from_rapier(c.translation_applied),
                    translation_remaining: vec2_from_rapier(c.translation_remaining),
                    point: vec2_from_rapier(c.hit.witness1),
                    normal: vec2_from_rapier(c.hit.normal1),
                    distance: c.hit.time_of_impact,
                })
            })
            .collect();

        let result = CharacterMoveResult2D {
            position: pos + translation,
            translation,
            grounded: eff.grounded,
            is_sliding_down_slope: eff.is_sliding_down_slope,
            collisions,
        };
        Ok((result, raw_collisions, Self::impulse_controller(&params), shape))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn can_stand_internal(
        &self,
        broad_phase: &rapier2d::geometry::BroadPhaseBvh,
        narrow_phase: &rapier2d::geometry::NarrowPhase,
        bodies: &rapier2d::dynamics::RigidBodySet,
        colliders: &rapier2d::geometry::ColliderSet,
        entities: &ColliderEntityMap,
        one_way: &HashSet<ColliderHandle>,
        length_unit: f32,
        position: Vec2,
        standing_total_height: f32,
        filter: &QueryFilter2D,
    ) -> Result<bool, Physics2DError> {
        let pos = validate_vec2(position, "character.position")?;
        let (params, up) = self.validate(length_unit)?;
        let standing_hh = Self::half_height_for_total_height(standing_total_height, params.radius)?;
        let current_total = self.total_height();
        let feet = pos - up * (current_total * 0.5);
        let clearance = params.offset.max(0.002 * length_unit).min(params.radius * 0.25);
        let angle = Self::capsule_angle(up);
        let solid_filter = QueryFilter2D { include_sensors: false, ..filter.clone() };

        // One-way platforms overhead do not block standing up.
        let pred =
            |h: ColliderHandle, _col: &rapier2d::geometry::Collider| !one_way.contains(&h) && solid_filter.matches_entity(h, entities);
        let qfilter = solid_filter.to_rapier(&pred);

        if standing_total_height - clearance >= 2.0 * params.radius {
            let test_span = standing_total_height - clearance;
            let test_half_height = (test_span - 2.0 * params.radius) * 0.5;
            let test_center = feet + up * (standing_total_height - test_span * 0.5);
            let test_shape = ColliderShape2D::Capsule { half_height: test_half_height, radius: params.radius };
            let qp = broad_phase.as_query_pipeline(narrow_phase.query_dispatcher(), bodies, colliders, qfilter);
            let hits = intersect_shape(&qp, entities, &test_shape, test_center, angle)?;
            return Ok(hits.is_empty());
        }

        let test_center = feet + up * (standing_total_height * 0.5);
        let test_pose = pose_to_rapier(test_center, angle);
        let test_shape = SharedShape::capsule_y(standing_hh, params.radius);
        let rapier_up = vec2_to_rapier(up);
        let qp = broad_phase.as_query_pipeline(narrow_phase.query_dispatcher(), bodies, colliders, qfilter);
        let dispatcher = rapier2d::parry::query::DefaultQueryDispatcher;
        for (handle, col) in qp.intersect_shape(test_pose, test_shape.as_ref()) {
            if !entities.contains_key(&handle) {
                continue;
            }
            let pos12 = test_pose.inv_mul(col.position());
            match dispatcher.contact(&pos12, test_shape.as_ref(), col.shape(), 0.0) {
                Ok(Some(c)) => {
                    let world_n_on_obstacle = -(test_pose.rotation * c.normal1);
                    let p1_rel = test_pose.rotation * c.point1;
                    let is_shallow_floor = c.dist >= -clearance
                        && (world_n_on_obstacle.dot(rapier_up) >= 0.5
                            || (c.dist >= -1.0e-4 * length_unit && p1_rel.dot(rapier_up) <= -params.radius * 0.5));
                    if !is_shallow_floor {
                        return Ok(false);
                    }
                }
                Ok(None) => {}
                Err(_) => return Ok(false),
            }
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_resize_internal(
        &mut self,
        broad_phase: &rapier2d::geometry::BroadPhaseBvh,
        narrow_phase: &rapier2d::geometry::NarrowPhase,
        bodies: &rapier2d::dynamics::RigidBodySet,
        colliders: &rapier2d::geometry::ColliderSet,
        entities: &ColliderEntityMap,
        one_way: &HashSet<ColliderHandle>,
        length_unit: f32,
        position: Vec2,
        new_total_height: f32,
        filter: &QueryFilter2D,
    ) -> Result<Option<Vec2>, Physics2DError> {
        let pos = validate_vec2(position, "character.position")?;
        let (_, up) = self.validate(length_unit)?;
        let new_hh = Self::half_height_for_total_height(new_total_height, self.radius)?;
        let current_total = self.total_height();
        if new_total_height > current_total
            && !self.can_stand_internal(
                broad_phase,
                narrow_phase,
                bodies,
                colliders,
                entities,
                one_way,
                length_unit,
                pos,
                new_total_height,
                filter,
            )?
        {
            return Ok(None);
        }
        let feet = pos - up * (current_total * 0.5);
        self.half_height = new_hh;
        Ok(Some(feet + up * (new_total_height * 0.5)))
    }
}
