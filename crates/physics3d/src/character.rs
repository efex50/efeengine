//! Kinematic capsule character controller built on Rapier's `KinematicCharacterController`.
//!
//! [`CharacterController3D::move_pure`] takes `&Physics3D` (immutable) so both a server and a
//! predicting client can run the exact same movement math for the same inputs and get the same
//! result without mutating the physics world.

use efeengine_core::hecs::Entity;
use efeengine_core::math::{Quat, Vec3};
use rapier3d::control::{CharacterAutostep, CharacterCollision, CharacterLength, KinematicCharacterController};
use rapier3d::parry::query::QueryDispatcher;
use rapier3d::prelude::SharedShape;

use crate::character_cast::CharacterCastDispatcher;
use crate::components::ColliderShape3D;
use crate::convert::{
    pose_from_rapier, pose_to_rapier, validate_non_negative, validate_positive, validate_unit_dir, validate_vec3, vec3_from_rapier,
    vec3_to_rapier,
};
use crate::error::Physics3DError;
use crate::events::ColliderEntityMap;
use crate::query::{QueryFilter3D, intersect_shape, with_query_pipeline};

/// Configuration for a capsule character controller (right-handed, +Y up by default).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterController3D {
    /// Half-height of the capsule's straight cylindrical section (meters).
    /// Total height is `2.0 * half_height + 2.0 * radius`.
    pub half_height: f32,
    /// Capsule radius (meters).
    pub radius: f32,
    /// Maximum slope angle (radians) the character can walk up.
    pub max_slope_climb_angle: f32,
    /// Minimum slope angle (radians) at which the character begins sliding down.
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
    pub up: Vec3,
    /// Whether to slide along walls and slopes on contact.
    pub slide: bool,
    /// Whether `Physics3D::move_character` applies pushing impulses to dynamic bodies it hits.
    pub push_dynamic_bodies: bool,
    /// Effective mass (kg) used when pushing dynamic rigid bodies.
    pub mass: f32,
    /// Normal nudge factor passed to Rapier's character controller.
    pub normal_nudge_factor: f32,
}

impl Default for CharacterController3D {
    fn default() -> Self {
        Self {
            half_height: 0.55,
            radius: 0.35,
            max_slope_climb_angle: std::f32::consts::FRAC_PI_4,
            min_slope_slide_angle: std::f32::consts::FRAC_PI_4,
            step_height: Some(0.35),
            step_min_width: 0.15,
            step_include_dynamic: false,
            snap_to_ground: Some(0.25),
            offset: 0.01,
            up: Vec3::Y,
            slide: true,
            push_dynamic_bodies: false,
            mass: 80.0,
            normal_nudge_factor: 1.0e-4,
        }
    }
}

/// Surface collision recorded while resolving a character move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterCollision3D {
    /// Entity owning the collider that was hit.
    pub entity: Entity,
    /// Entity owning the rigid body that was hit, if attached to one.
    pub body: Option<Entity>,
    /// Character capsule center at the moment of this collision.
    pub character_position: Vec3,
    /// Translation already applied before this collision.
    pub translation_applied: Vec3,
    /// Translation still remaining when this collision occurred.
    pub translation_remaining: Vec3,
    /// World-space contact point on the obstacle.
    pub point: Vec3,
    /// World-space outward normal on the obstacle.
    pub normal: Vec3,
    /// Distance traveled along the sub-move to hit the obstacle.
    pub distance: f32,
}

/// Output of moving a [`CharacterController3D`] from a position with a desired displacement.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterMoveResult {
    /// Resulting capsule center position (`initial_position + translation`).
    pub position: Vec3,
    /// Effective displacement applied by the controller.
    pub translation: Vec3,
    /// Whether the character is touching walkable ground after moving.
    pub grounded: bool,
    /// Whether the character is sliding down a slope steeper than `min_slope_slide_angle`.
    pub is_sliding_down_slope: bool,
    /// Obstacles contacted during the move (in resolution order).
    pub collisions: Vec<CharacterCollision3D>,
}

impl CharacterController3D {
    /// Create a controller with the given capsule dimensions (total height = `2 * half_height + 2 * radius`).
    pub fn new(half_height: f32, radius: f32) -> Self {
        Self { half_height, radius, ..Self::default() }
    }

    /// Create a controller from total standing height and capsule radius.
    pub fn from_total_height(total_height: f32, radius: f32) -> Result<Self, Physics3DError> {
        let half_height = Self::half_height_for_total_height(total_height, radius)?;
        Ok(Self::new(half_height, radius))
    }

    /// Total capsule height from feet to head (`2 * half_height + 2 * radius`).
    #[inline]
    pub fn total_height(&self) -> f32 {
        2.0 * self.half_height + 2.0 * self.radius
    }

    /// Compute the cylindrical half-height for a given total height and capsule radius.
    pub fn half_height_for_total_height(total_height: f32, radius: f32) -> Result<f32, Physics3DError> {
        let r = validate_positive(radius, "CharacterController3D.radius")?;
        let h = validate_positive(total_height, "CharacterController3D.total_height")?;
        if h < 2.0 * r {
            return Err(Physics3DError::InvalidValue { name: "CharacterController3D.total_height", reason: "must be >= 2 * radius" });
        }
        Ok((h - 2.0 * r) * 0.5)
    }

    /// Build a validated Rapier [`KinematicCharacterController`] plus `(half_height, radius, up)`.
    pub(crate) fn to_rapier(self) -> Result<(KinematicCharacterController, f32, f32, Vec3), Physics3DError> {
        let half_height = validate_non_negative(self.half_height, "CharacterController3D.half_height")?;
        let radius = validate_positive(self.radius, "CharacterController3D.radius")?;
        let up = validate_unit_dir(self.up, "CharacterController3D.up")?;
        let offset = validate_non_negative(self.offset, "CharacterController3D.offset")?;
        let max_climb = validate_non_negative(self.max_slope_climb_angle, "CharacterController3D.max_slope_climb_angle")?;
        let min_slide = validate_non_negative(self.min_slope_slide_angle, "CharacterController3D.min_slope_slide_angle")?;
        let nudge = validate_non_negative(self.normal_nudge_factor, "CharacterController3D.normal_nudge_factor")?;
        let _mass = validate_positive(self.mass, "CharacterController3D.mass")?;
        if max_climb > std::f32::consts::FRAC_PI_2 {
            return Err(Physics3DError::InvalidValue { name: "CharacterController3D.max_slope_climb_angle", reason: "must be <= PI/2" });
        }
        if min_slide > std::f32::consts::FRAC_PI_2 {
            return Err(Physics3DError::InvalidValue { name: "CharacterController3D.min_slope_slide_angle", reason: "must be <= PI/2" });
        }

        let autostep = match self.step_height {
            Some(h) => {
                let h = validate_non_negative(h, "CharacterController3D.step_height")?;
                let w = validate_non_negative(self.step_min_width, "CharacterController3D.step_min_width")?;
                if h > 0.0 {
                    Some(CharacterAutostep {
                        max_height: CharacterLength::Absolute(h),
                        min_width: CharacterLength::Absolute(w),
                        include_dynamic_bodies: self.step_include_dynamic,
                    })
                } else {
                    None
                }
            }
            None => None,
        };
        let snap_to_ground = match self.snap_to_ground {
            Some(d) => {
                let d = validate_non_negative(d, "CharacterController3D.snap_to_ground")?;
                if d > 0.0 { Some(CharacterLength::Absolute(d)) } else { None }
            }
            None => None,
        };

        let controller = KinematicCharacterController {
            up: vec3_to_rapier(up),
            offset: CharacterLength::Absolute(offset),
            slide: self.slide,
            autostep,
            max_slope_climb_angle: max_climb,
            min_slope_slide_angle: min_slide,
            snap_to_ground,
            normal_nudge_factor: nudge,
        };
        Ok((controller, half_height, radius, up))
    }

    /// Orientation aligning the local +Y capsule axis with `up`.
    #[inline]
    pub(crate) fn capsule_rotation(up: Vec3) -> Quat {
        Quat::from_rotation_arc(Vec3::Y, up)
    }

    /// Internal pure move helper returning both the engine result and raw Rapier collisions (for optional impulse pushing).
    ///
    /// Sensors are always excluded from character movement regardless of `filter.include_sensors`.
    pub(crate) fn move_internal(
        &self,
        broad_phase: &rapier3d::geometry::BroadPhaseBvh,
        narrow_phase: &rapier3d::geometry::NarrowPhase,
        bodies: &rapier3d::dynamics::RigidBodySet,
        colliders: &rapier3d::geometry::ColliderSet,
        entities: &ColliderEntityMap,
        position: Vec3,
        desired_translation: Vec3,
        dt: f32,
        filter: &QueryFilter3D,
    ) -> Result<(CharacterMoveResult, Vec<CharacterCollision>, KinematicCharacterController, SharedShape), Physics3DError> {
        let pos = validate_vec3(position, "character.position")?;
        let desired = validate_vec3(desired_translation, "character.desired_translation")?;
        let dt = validate_non_negative(dt, "character.dt")?;
        let (controller, half_height, radius, up) = self.to_rapier()?;
        let shape = SharedShape::capsule_y(half_height, radius);
        let pose = pose_to_rapier(pos, Self::capsule_rotation(up));
        let solid_filter = QueryFilter3D { include_sensors: false, ..filter.clone() };

        let mut raw_collisions = Vec::new();
        // Do not autostep or snap to ground while intentionally moving upward (jumping).
        let move_ctrl = if desired.dot(up) > 1e-4 {
            KinematicCharacterController { autostep: None, snap_to_ground: None, ..controller }
        } else {
            controller
        };
        let mut used_step_fallback = false;
        let eff = {
            let dispatcher = CharacterCastDispatcher { inner: narrow_phase.query_dispatcher() };
            let pred = |handle: rapier3d::geometry::ColliderHandle, _col: &rapier3d::geometry::Collider| {
                solid_filter.matches_entity(handle, entities)
            };
            let qfilter = solid_filter.to_rapier(&pred);
            let qp = broad_phase.as_query_pipeline(&dispatcher, bodies, colliders, qfilter);
            let base = move_ctrl.move_shape(dt, &qp, shape.as_ref(), &pose, vec3_to_rapier(desired), |c| {
                raw_collisions.push(c);
            });
            if let Some(max_h) = self.step_height.filter(|&h| h > 0.0)
                && let Some(better) = try_step_up_fallback(
                    &controller,
                    dt,
                    &qp,
                    shape.as_ref(),
                    &pose,
                    vec3_to_rapier(desired),
                    vec3_to_rapier(up),
                    max_h,
                    offset_from_ctrl(&controller),
                    self.step_min_width,
                    self.step_include_dynamic,
                    half_height,
                    radius,
                    &base,
                    &raw_collisions,
                )
            {
                used_step_fallback = true;
                better
            } else {
                base
            }
        };

        let translation = vec3_from_rapier(eff.translation);
        let collisions: Vec<CharacterCollision3D> = raw_collisions
            .iter()
            .filter_map(|c| {
                let &(entity, body, _) = entities.get(&c.handle)?;
                let (character_position, _) = pose_from_rapier(&c.character_pos);
                Some(CharacterCollision3D {
                    entity,
                    body,
                    character_position,
                    translation_applied: vec3_from_rapier(c.translation_applied),
                    translation_remaining: vec3_from_rapier(c.translation_remaining),
                    point: vec3_from_rapier(c.hit.witness1),
                    normal: vec3_from_rapier(c.hit.normal1),
                    distance: c.hit.time_of_impact,
                })
            })
            .collect();

        let rising = desired.dot(up) > 1e-4 && eff.translation.dot(vec3_to_rapier(up)) > 1e-4;
        // Rapier 0.36.1 sets `eff.is_sliding_down_slope = true` whenever it takes its
        // unconstrained slide branch, including when moving across flat walkable ground. Report
        // sliding only when contacting a non-vertical slope steeper than `min_slope_slide_angle`
        // without any walkable ground contact (and never after a successful stair step-up).
        let is_sliding_down_slope = if rising || used_step_fallback {
            false
        } else {
            let walkable_limit = self.max_slope_climb_angle.min(self.min_slope_slide_angle);
            let has_walkable = collisions.iter().any(|c| up.dot(c.normal) > 0.0 && up.angle_between(c.normal) <= walkable_limit);
            let has_steep = collisions.iter().any(|c| up.dot(c.normal) > 0.05 && up.angle_between(c.normal) > self.min_slope_slide_angle);
            !has_walkable && has_steep
        };
        let result = CharacterMoveResult {
            position: pos + translation,
            translation,
            grounded: if rising || is_sliding_down_slope { false } else { eff.grounded },
            is_sliding_down_slope,
            collisions,
        };
        Ok((result, raw_collisions, controller, shape))
    }

    /// Headroom check keeping the character's feet planted at `position - up * (total_height * 0.5)`.
    ///
    /// Sensors are always excluded regardless of `filter.include_sensors`.
    /// Returns `Ok(true)` if the capsule can expand to `standing_total_height` without overlapping
    /// matching solid geometry, or `Ok(false)` if blocked (for example by a low ceiling).
    pub(crate) fn can_stand_internal(
        &self,
        broad_phase: &rapier3d::geometry::BroadPhaseBvh,
        narrow_phase: &rapier3d::geometry::NarrowPhase,
        bodies: &rapier3d::dynamics::RigidBodySet,
        colliders: &rapier3d::geometry::ColliderSet,
        entities: &ColliderEntityMap,
        position: Vec3,
        standing_total_height: f32,
        filter: &QueryFilter3D,
    ) -> Result<bool, Physics3DError> {
        let pos = validate_vec3(position, "character.position")?;
        let (_, _, radius, up) = self.to_rapier()?;
        let standing_hh = Self::half_height_for_total_height(standing_total_height, radius)?;
        let current_total = self.total_height();
        let feet = pos - up * (current_total * 0.5);
        let clearance = self.offset.max(0.002).min(radius * 0.25);
        let rot = Self::capsule_rotation(up);
        let solid_filter = QueryFilter3D { include_sensors: false, ..filter.clone() };

        if standing_total_height - clearance >= 2.0 * radius {
            // Lift the bottom slightly above the floor so standing flush on the ground does not self-block,
            // while keeping the top of the test capsule at the exact standing head height.
            let test_span = standing_total_height - clearance;
            let test_half_height = (test_span - 2.0 * radius) * 0.5;
            let test_center = feet + up * (standing_total_height - test_span * 0.5);
            let test_shape = ColliderShape3D::Capsule { half_height: test_half_height, radius };
            let hits = with_query_pipeline(broad_phase, narrow_phase, bodies, colliders, entities, &solid_filter, |qp| {
                intersect_shape(qp, entities, &test_shape, test_center, rot)
            })?;
            return Ok(hits.is_empty());
        }

        // Near-spherical standing height (`standing_total_height - clearance < 2 * radius`):
        // test the exact standing shape and ignore only shallow upward-facing floor contacts.
        let test_center = feet + up * (standing_total_height * 0.5);
        let test_pose = pose_to_rapier(test_center, rot);
        let test_shape = SharedShape::capsule_y(standing_hh, radius);
        let rapier_up = vec3_to_rapier(up);
        let clear = with_query_pipeline(broad_phase, narrow_phase, bodies, colliders, entities, &solid_filter, |qp| {
            let dispatcher = rapier3d::parry::query::DefaultQueryDispatcher;
            for (handle, col) in qp.intersect_shape(test_pose, test_shape.as_ref()) {
                if !entities.contains_key(&handle) {
                    continue;
                }
                let pos12 = test_pose.inv_mul(col.position());
                match dispatcher.contact(&pos12, test_shape.as_ref(), col.shape(), 0.0) {
                    Ok(Some(c)) => {
                        let world_n_on_obstacle = -(test_pose.rotation * c.normal1);
                        let p1_rel = test_pose.rotation * c.point1;
                        // At exact grazing distance (`dist ~= 0`), Parry can report an arbitrary normal;
                        // accept bottom-pole contacts there as floor touches too.
                        let is_shallow_floor = c.dist >= -clearance
                            && (world_n_on_obstacle.dot(rapier_up) >= 0.5 || (c.dist >= -1e-4 && p1_rel.dot(rapier_up) <= -radius * 0.5));
                        if !is_shallow_floor {
                            return false;
                        }
                    }
                    Ok(None) => {}
                    Err(_) => return false,
                }
            }
            true
        });
        Ok(clear)
    }

    /// Resize this controller's height (for crouching or standing) while keeping the feet planted.
    ///
    /// When shrinking, always succeeds and returns `Ok(Some(new_center))`. When growing, checks
    /// headroom first; if blocked, leaves `self.half_height` unchanged and returns `Ok(None)`.
    pub(crate) fn try_resize_internal(
        &mut self,
        broad_phase: &rapier3d::geometry::BroadPhaseBvh,
        narrow_phase: &rapier3d::geometry::NarrowPhase,
        bodies: &rapier3d::dynamics::RigidBodySet,
        colliders: &rapier3d::geometry::ColliderSet,
        entities: &ColliderEntityMap,
        position: Vec3,
        new_total_height: f32,
        filter: &QueryFilter3D,
    ) -> Result<Option<Vec3>, Physics3DError> {
        let pos = validate_vec3(position, "character.position")?;
        let (_, _, radius, up) = self.to_rapier()?;
        let new_hh = Self::half_height_for_total_height(new_total_height, radius)?;
        let current_total = self.total_height();
        if new_total_height > current_total
            && !self.can_stand_internal(broad_phase, narrow_phase, bodies, colliders, entities, pos, new_total_height, filter)?
        {
            return Ok(None);
        }
        let feet = pos - up * (current_total * 0.5);
        self.half_height = new_hh;
        Ok(Some(feet + up * (new_total_height * 0.5)))
    }
}

fn offset_from_ctrl(controller: &KinematicCharacterController) -> f32 {
    match controller.offset {
        CharacterLength::Absolute(v) => v,
        CharacterLength::Relative(v) => v,
    }
}

/// Pure Source/Quake-style stair step-up fallback for when Rapier's built-in autostep stalls on a
/// capsule hemisphere corner or reverses vertical motion on slow per-tick displacements.
///
/// Only activates while grounded (or resting within skin distance of walkable ground) when moving
/// non-upward into a surface steeper than `max_slope_climb_angle`, verifies the landing surface is
/// walkable, allowed by `include_dynamic`, within `max_height`, and wide enough for `min_width`,
/// and never feeds probe `up_move` collisions back into dynamic-body impulse pushing.
#[allow(clippy::too_many_arguments)]
fn try_step_up_fallback(
    controller: &KinematicCharacterController,
    dt: f32,
    qp: &rapier3d::pipeline::QueryPipeline<'_>,
    shape: &dyn rapier3d::parry::shape::Shape,
    pose: &rapier3d::math::Pose,
    desired: rapier3d::math::Vector,
    up: rapier3d::math::Vector,
    max_height: f32,
    offset: f32,
    min_width: f32,
    include_dynamic: bool,
    half_height: f32,
    radius: f32,
    base: &rapier3d::control::EffectiveCharacterMovement,
    base_collisions: &[CharacterCollision],
) -> Option<rapier3d::control::EffectiveCharacterMovement> {
    use rapier3d::geometry::Ray;

    // Do not cancel jumps or trigger while rising.
    if desired.dot(up) > 1e-4 {
        return None;
    }

    let horiz_desired = desired - up * desired.dot(up);
    let horiz_len = horiz_desired.length();
    if horiz_len <= 1e-5 {
        return None;
    }
    let horiz_dir = horiz_desired / horiz_len;
    let base_horiz = base.translation.dot(horiz_dir);
    if base_horiz >= horiz_len - 1e-4 {
        return None;
    }

    let is_dynamic_handle = |handle: rapier3d::geometry::ColliderHandle| {
        qp.colliders.get(handle).and_then(|co| co.parent()).and_then(|bh| qp.bodies.get(bh)).is_some_and(|rb| rb.is_dynamic())
    };

    // Trigger when blocked by a non-ceiling surface steeper than `max_slope_climb_angle`, OR when
    // stalled (`base_horiz < horiz_len * 0.5`) on a sharp convex stair corner whose capsule contact
    // normal disagrees with the flatter surface directly ahead (continuous walkable slopes are never
    // overridden by the stair fallback).
    let mut blocked = false;
    let mut dynamic_blocker = false;
    for c in base_collisions {
        let is_ceiling = up.dot(c.hit.normal1) < 0.0;
        if is_ceiling || c.hit.normal1.dot(horiz_dir) >= -0.15 {
            continue;
        }
        let steep = up.angle_between(c.hit.normal1) > controller.max_slope_climb_angle;
        let sharp_corner = if !steep && base_horiz < horiz_len * 0.5 {
            let probe = c.hit.witness1 + up * 0.05 + horiz_dir * 0.02;
            qp.cast_ray_and_get_normal(&Ray::new(probe, -up), 0.15, true).is_some_and(|(_, hit)| {
                hit.time_of_impact > 1e-5
                    && hit.normal.dot(c.hit.normal1) < 0.98
                    && up.angle_between(hit.normal) <= controller.max_slope_climb_angle
            })
        } else {
            false
        };
        if steep || sharp_corner {
            if !include_dynamic && is_dynamic_handle(c.handle) {
                dynamic_blocker = true;
                break;
            }
            blocked = true;
        }
    }
    if dynamic_blocker || !blocked {
        return None;
    }

    let no_step_no_slide = KinematicCharacterController { autostep: None, snap_to_ground: None, slide: false, ..*controller };
    // Verify the character is grounded (handles horizontal moves where `base.grounded` is false
    // simply because `desired.dot(up) == 0.0`), rejecting mid-air step-ups while falling.
    if !base.grounded {
        let mut grounded_start = false;
        let _ = no_step_no_slide.move_shape(dt, qp, shape, pose, -up * (offset + 0.03), |c| {
            if up.dot(c.hit.normal1) > 0.0 {
                grounded_start = true;
            }
        });
        if !grounded_start {
            return None;
        }
    }

    // Move straight up without sliding so sloped ceilings never push the character laterally.
    let up_move = no_step_no_slide.move_shape(dt, qp, shape, pose, up * (max_height + offset), |_| {});
    let climbed = up_move.translation.dot(up);
    if climbed <= offset * 2.0 {
        return None;
    }

    let raised_pose = rapier3d::math::Pose::from_parts(pose.translation + up_move.translation, pose.rotation);
    let no_step = KinematicCharacterController { autostep: None, snap_to_ground: None, ..*controller };
    let horiz_move = no_step.move_shape(dt, qp, shape, &raised_pose, horiz_desired, |_| {});
    let gained_horiz = horiz_move.translation.dot(horiz_dir);
    if gained_horiz <= base_horiz + 1e-4 {
        return None;
    }

    let after_horiz_pose = rapier3d::math::Pose::from_parts(raised_pose.translation + horiz_move.translation, pose.rotation);
    // Settle downward via `move_shape` (which uses `stop_at_penetration: false`) so adjacent side
    // walls or a low ceiling touched at `offset` never abort the downward settle.
    let mut down_cols = Vec::new();
    let down_move = no_step_no_slide.move_shape(dt, qp, shape, &after_horiz_pose, -up * (climbed + max_height), |c| down_cols.push(c));
    let landing =
        down_cols.iter().filter(|c| up.dot(c.hit.normal1) > 0.0).max_by(|a, b| up.dot(a.hit.normal1).total_cmp(&up.dot(b.hit.normal1)))?;

    if !include_dynamic && is_dynamic_handle(landing.handle) {
        return None;
    }

    let total_translation = up_move.translation + horiz_move.translation + down_move.translation;
    let vertical_gain = total_translation.dot(up);
    if vertical_gain <= 1e-4 || vertical_gain > max_height + 1e-4 {
        return None;
    }

    // Measure the actual top-surface normal and height via downward rays rather than the tilted
    // capsule-hemisphere-vs-corner contact normal (which exceeds `max_slope_climb_angle` on the
    // sharp edge of a flat stair when advancing slowly).
    let feet_offset = up * (half_height + radius);
    let start_feet_y = (pose.translation - feet_offset).dot(up);
    let contact_horiz = landing.hit.witness1 - up * landing.hit.witness1.dot(up);
    let ray_start_y = start_feet_y + climbed + 0.02;
    let ray_max_toi = (ray_start_y - start_feet_y).max(0.0) + 0.05;

    let lip_origin = contact_horiz + up * ray_start_y + horiz_dir * 0.01;
    let (lip_handle, lip_hit) = qp.cast_ray_and_get_normal(&Ray::new(lip_origin, -up), ray_max_toi, true)?;
    if lip_hit.time_of_impact <= 1e-5
        || (!include_dynamic && is_dynamic_handle(lip_handle))
        || up.angle_between(lip_hit.normal) > controller.max_slope_climb_angle
    {
        return None;
    }
    let lip_y = (lip_origin - up * lip_hit.time_of_impact).dot(up);
    if lip_y <= start_feet_y + 1e-4 || lip_y > start_feet_y + max_height + 1e-4 {
        return None;
    }

    // Confirm the walkable surface extends at least `min_width` past the lip at a consistent
    // elevation so thin curbs, steep narrow ridges, and low dynamic obstacles are rejected.
    let probe_shift = (min_width - 1e-3).max(offset);
    let probe_origin = contact_horiz + up * ray_start_y + horiz_dir * probe_shift;
    let (ray_handle, ray_hit) = qp.cast_ray_and_get_normal(&Ray::new(probe_origin, -up), ray_max_toi, true)?;
    if ray_hit.time_of_impact <= 1e-5
        || (!include_dynamic && is_dynamic_handle(ray_handle))
        || up.angle_between(ray_hit.normal) > controller.max_slope_climb_angle
    {
        return None;
    }
    let probe_y = (probe_origin - up * ray_hit.time_of_impact).dot(up);
    let max_slope_delta = probe_shift * libm::tanf(controller.max_slope_climb_angle) + 0.03;
    if probe_y <= start_feet_y + 1e-4 || probe_y > start_feet_y + max_height + 1e-4 || (probe_y - lip_y).abs() > max_slope_delta {
        return None;
    }

    Some(rapier3d::control::EffectiveCharacterMovement { translation: total_translation, grounded: true, is_sliding_down_slope: false })
}
