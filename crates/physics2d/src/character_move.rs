//! Self-contained 2D capsule move-and-slide implementation built on [`CharacterCastDispatcher`].
//!
//! Avoids two upstream issues in `rapier2d` `0.36.1` / `parry2d` `0.31.1`:
//! 1. Sinking into flat ground on small downward moves (via `CharacterCastDispatcher`).
//! 2. Signed `Vec2::angle_to` in `rapier2d::control::KinematicCharacterController` lines 669 and
//!    831, which treated right-facing walls and steep slopes as walkable flat floors.
//!
//! Also supports one-way platforms (pass through from below or while rising, land solidly from
//! above), symmetric left/right slopes, stair autostep, snap-to-ground, and jump-safety.

use std::collections::HashSet;

use rapier2d::control::{CharacterCollision, EffectiveCharacterMovement};
use rapier2d::dynamics::RigidBodySet;
use rapier2d::geometry::{BroadPhaseBvh, Collider, ColliderHandle, ColliderSet, NarrowPhase, Ray};
use rapier2d::math::{Pose, Vector};
use rapier2d::parry::bounding_volume::BoundingVolume;
use rapier2d::parry::query::{QueryDispatcher, ShapeCastHit, ShapeCastOptions};
use rapier2d::parry::shape::Shape;

use crate::character_cast::CharacterCastDispatcher;
use crate::events::ONE_WAY_ALLOWED_ANGLE;

const MAX_SLIDE_ITERS: usize = 20;
const MAX_DEPEN_ITERS: usize = 4;
const MAX_ONE_WAY_SKIPS: usize = 16;

/// Validated parameters for a single 2D character movement sweep.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MoveParams2D {
    pub(crate) up: Vector,
    pub(crate) half_height: f32,
    pub(crate) radius: f32,
    pub(crate) offset: f32,
    pub(crate) max_slope_climb_angle: f32,
    pub(crate) min_slope_slide_angle: f32,
    pub(crate) step_height: Option<f32>,
    pub(crate) step_min_width: f32,
    pub(crate) step_include_dynamic: bool,
    pub(crate) snap_to_ground: Option<f32>,
    pub(crate) slide: bool,
    pub(crate) normal_nudge_factor: f32,
    pub(crate) length_unit: f32,
}

/// Unsigned angle in `[0, PI]` between two unit 2D vectors.
#[inline]
fn unsigned_angle(a: Vector, b: Vector) -> f32 {
    libm::acosf(a.dot(b).clamp(-1.0, 1.0))
}

/// Normalize `v` if its length exceeds `min_len`.
#[inline]
fn try_norm_len(v: Vector, min_len: f32) -> Option<(Vector, f32)> {
    let len = v.length();
    if len.is_finite() && len > min_len { Some((v / len, len)) } else { None }
}

/// Returns `true` if a one-way collider should block a character whose feet started at
/// `start_center`, moving by `desired`, hitting at `hit`.
fn one_way_blocks_hit(col: &Collider, start_center: Vector, desired: Vector, hit: &ShapeCastHit, params: &MoveParams2D) -> bool {
    let plat_up = col.position().rotation * Vector::Y;
    if desired.dot(plat_up) > 1.0e-4 * params.length_unit {
        return false;
    }
    if hit.normal1.dot(plat_up) < libm::cosf(ONE_WAY_ALLOWED_ANGLE) {
        return false;
    }
    let sign = if params.up.dot(plat_up) >= 0.0 { 1.0 } else { -1.0 };
    let feet = start_center - params.up * (params.half_height * sign) - plat_up * params.radius;
    let tol = 0.05 * params.length_unit + params.offset;
    feet.dot(plat_up) >= hit.witness1.dot(plat_up) - tol
}

fn is_dynamic(colliders: &ColliderSet, bodies: &RigidBodySet, handle: ColliderHandle) -> bool {
    colliders.get(handle).and_then(|co| co.parent()).and_then(|bh| bodies.get(bh)).is_some_and(|rb| rb.is_dynamic())
}

/// Cast `shape` while skipping any one-way platform that should not block this move.
#[allow(clippy::too_many_arguments)]
fn cast_ignoring_one_way(
    broad_phase: &BroadPhaseBvh,
    dispatcher: &CharacterCastDispatcher<'_>,
    bodies: &RigidBodySet,
    colliders: &ColliderSet,
    base_filter: &rapier2d::pipeline::QueryFilter<'_>,
    one_way: &HashSet<ColliderHandle>,
    skipped: &mut HashSet<ColliderHandle>,
    start_center: Vector,
    desired: Vector,
    params: &MoveParams2D,
    pose: &Pose,
    dir: Vector,
    shape: &dyn Shape,
    options: ShapeCastOptions,
) -> Option<(ColliderHandle, ShapeCastHit)> {
    if one_way.is_empty() {
        let qp = broad_phase.as_query_pipeline(dispatcher, bodies, colliders, *base_filter);
        return qp.cast_shape(pose, dir, shape, options);
    }

    for _ in 0..MAX_ONE_WAY_SKIPS {
        let pred = |h: ColliderHandle, c: &Collider| !skipped.contains(&h) && base_filter.predicate.is_none_or(|p| p(h, c));
        let qf = rapier2d::pipeline::QueryFilter {
            flags: base_filter.flags,
            groups: base_filter.groups,
            exclude_collider: base_filter.exclude_collider,
            exclude_rigid_body: base_filter.exclude_rigid_body,
            predicate: Some(&pred),
        };
        let qp = broad_phase.as_query_pipeline(dispatcher, bodies, colliders, qf);
        let hit = qp.cast_shape(pose, dir, shape, options)?;
        let (h, toi) = hit;
        if one_way.contains(&h)
            && let Some(co) = colliders.get(h)
            && !one_way_blocks_hit(co, start_center, desired, &toi, params)
        {
            skipped.insert(h);
            continue;
        }
        return Some(hit);
    }
    None
}

/// Push the character out of overlapping solid colliders when `desired_translation` is near zero.
#[allow(clippy::too_many_arguments)]
fn depenetrate(
    broad_phase: &BroadPhaseBvh,
    dispatcher: &CharacterCastDispatcher<'_>,
    bodies: &RigidBodySet,
    colliders: &ColliderSet,
    base_filter: &rapier2d::pipeline::QueryFilter<'_>,
    one_way: &HashSet<ColliderHandle>,
    skipped: &HashSet<ColliderHandle>,
    params: &MoveParams2D,
    shape: &dyn Shape,
    start_pose: &Pose,
    result: &mut EffectiveCharacterMovement,
) {
    let lu = params.length_unit;
    let max_push = (params.radius + params.half_height) * 2.0;
    let mut applied = 0.0_f32;
    let pred = |h: ColliderHandle, c: &Collider| {
        if skipped.contains(&h) || !base_filter.predicate.is_none_or(|p| p(h, c)) {
            return false;
        }
        if one_way.contains(&h) {
            return false;
        }
        true
    };
    let qf = rapier2d::pipeline::QueryFilter {
        flags: base_filter.flags,
        groups: base_filter.groups,
        exclude_collider: base_filter.exclude_collider,
        exclude_rigid_body: base_filter.exclude_rigid_body,
        predicate: Some(&pred),
    };
    let qp = broad_phase.as_query_pipeline(dispatcher, bodies, colliders, qf);

    for _ in 0..MAX_DEPEN_ITERS {
        let cur_pose = Pose::from_parts(start_pose.translation + result.translation, start_pose.rotation);
        let aabb = shape.compute_aabb(&cur_pose).loosened(params.offset + 1.0e-3 * lu);
        let mut corrected = false;
        for (_handle, col) in qp.intersect_aabb_conservative(aabb) {
            let pos12 = cur_pose.inv_mul(col.position());
            if let Ok(Some(contact)) = dispatcher.contact(&pos12, shape, col.shape(), params.offset)
                && contact.dist < params.offset
            {
                let needed = (params.offset - contact.dist).min((max_push - applied).max(0.0));
                if needed > 1.0e-5 * lu {
                    let push = (cur_pose.rotation * contact.normal1).try_normalize();
                    if let Some(n) = push {
                        result.translation -= n * needed;
                        applied += needed;
                        corrected = true;
                    }
                }
            }
        }
        if !corrected || applied >= max_push {
            break;
        }
    }
}

/// Probe downward to check whether the character is standing on a walkable surface.
#[allow(clippy::too_many_arguments)]
fn detect_grounded(
    broad_phase: &BroadPhaseBvh,
    dispatcher: &CharacterCastDispatcher<'_>,
    bodies: &RigidBodySet,
    colliders: &ColliderSet,
    base_filter: &rapier2d::pipeline::QueryFilter<'_>,
    one_way: &HashSet<ColliderHandle>,
    skipped: &mut HashSet<ColliderHandle>,
    start_center: Vector,
    desired: Vector,
    params: &MoveParams2D,
    shape: &dyn Shape,
    pose: &Pose,
) -> bool {
    // A wall or a tip that touches the side is exactly `offset` away for the whole probe. A slightly
    // slimmer probe passes it instead of reporting it in place of the floor.
    let slack = (1.0e-3 * params.length_unit).min(params.offset * 0.5);
    let opts = ShapeCastOptions {
        max_time_of_impact: params.offset + 0.02 * params.length_unit + slack,
        target_distance: params.offset - slack,
        // A side contact that the probe moves away from must not hide the floor below.
        stop_at_penetration: false,
        compute_impact_geometry_on_penetration: true,
    };
    let Some((_, hit)) = cast_ignoring_one_way(
        broad_phase,
        dispatcher,
        bodies,
        colliders,
        base_filter,
        one_way,
        skipped,
        start_center,
        desired,
        params,
        pose,
        -params.up,
        shape,
        opts,
    ) else {
        return false;
    };
    params.up.dot(hit.normal1) > 0.0 && unsigned_angle(params.up, hit.normal1) <= params.max_slope_climb_angle + 1.0e-4
}

/// Symmetric left/right stair step-up helper.
#[allow(clippy::too_many_arguments)]
fn try_step_up(
    broad_phase: &BroadPhaseBvh,
    dispatcher: &CharacterCastDispatcher<'_>,
    bodies: &RigidBodySet,
    colliders: &ColliderSet,
    base_filter: &rapier2d::pipeline::QueryFilter<'_>,
    one_way: &HashSet<ColliderHandle>,
    skipped: &mut HashSet<ColliderHandle>,
    start_center: Vector,
    params: &MoveParams2D,
    shape: &dyn Shape,
    pose: &Pose,
    desired: Vector,
    grounded_start: bool,
    base: &EffectiveCharacterMovement,
    base_collisions: &[CharacterCollision],
) -> Option<EffectiveCharacterMovement> {
    let lu = params.length_unit;
    let max_h = params.step_height.filter(|&h| h > 0.0)?;
    if desired.dot(params.up) > 1.0e-4 * lu {
        return None;
    }
    let horiz_desired = desired - params.up * desired.dot(params.up);
    let horiz_len = horiz_desired.length();
    if horiz_len <= 1.0e-5 * lu {
        return None;
    }
    let horiz_dir = horiz_desired / horiz_len;
    let base_horiz = base.translation.dot(horiz_dir);
    if base_horiz >= horiz_len - 1.0e-4 * lu {
        return None;
    }

    let mut blocked = false;
    let mut dynamic_blocker = false;
    for c in base_collisions {
        let is_ceiling = params.up.dot(c.hit.normal1) < 0.0;
        if is_ceiling || c.hit.normal1.dot(horiz_dir) >= -0.15 {
            continue;
        }
        let steep = unsigned_angle(params.up, c.hit.normal1) > params.max_slope_climb_angle;
        let sharp_corner = if !steep && base_horiz < horiz_len * 0.5 {
            let probe = c.hit.witness1 + params.up * (0.05 * lu) + horiz_dir * (0.02 * lu);
            let pred = |h: ColliderHandle, col: &Collider| !skipped.contains(&h) && base_filter.predicate.is_none_or(|p| p(h, col));
            let qf = rapier2d::pipeline::QueryFilter {
                flags: base_filter.flags,
                groups: base_filter.groups,
                exclude_collider: base_filter.exclude_collider,
                exclude_rigid_body: base_filter.exclude_rigid_body,
                predicate: Some(&pred),
            };
            let qp = broad_phase.as_query_pipeline(dispatcher, bodies, colliders, qf);
            qp.cast_ray_and_get_normal(&Ray::new(probe, -params.up), 0.15 * lu, true).is_some_and(|(_, hit)| {
                hit.time_of_impact > 1.0e-5 * lu
                    && hit.normal.dot(c.hit.normal1) < 0.98
                    && unsigned_angle(params.up, hit.normal) <= params.max_slope_climb_angle
            })
        } else {
            false
        };
        if steep || sharp_corner {
            if !params.step_include_dynamic && is_dynamic(colliders, bodies, c.handle) {
                dynamic_blocker = true;
                break;
            }
            blocked = true;
        }
    }
    let resting_on_edge =
        !grounded_start && desired.dot(params.up) <= 0.0 && base_collisions.iter().any(|c| c.hit.normal1.dot(params.up) > 0.3);
    if dynamic_blocker || !blocked || (!grounded_start && !resting_on_edge) {
        return None;
    }

    // Move straight up.
    let up_opts = ShapeCastOptions {
        max_time_of_impact: max_h + params.offset,
        target_distance: params.offset,
        stop_at_penetration: false,
        compute_impact_geometry_on_penetration: true,
    };
    let climbed = match cast_ignoring_one_way(
        broad_phase,
        dispatcher,
        bodies,
        colliders,
        base_filter,
        one_way,
        skipped,
        start_center,
        params.up,
        params,
        pose,
        params.up,
        shape,
        up_opts,
    ) {
        Some((_, hit)) => hit.time_of_impact,
        None => max_h + params.offset,
    };
    if climbed <= params.offset * 2.0 {
        return None;
    }
    let up_vec = params.up * climbed;
    let raised_pose = Pose::from_parts(pose.translation + up_vec, pose.rotation);

    // Move forward horizontally at raised height.
    let h_opts = ShapeCastOptions {
        max_time_of_impact: horiz_len,
        target_distance: params.offset,
        stop_at_penetration: false,
        compute_impact_geometry_on_penetration: true,
    };
    let gained_horiz = match cast_ignoring_one_way(
        broad_phase,
        dispatcher,
        bodies,
        colliders,
        base_filter,
        one_way,
        skipped,
        raised_pose.translation,
        horiz_desired,
        params,
        &raised_pose,
        horiz_dir,
        shape,
        h_opts,
    ) {
        Some((_, hit)) => hit.time_of_impact,
        None => horiz_len,
    };
    if gained_horiz <= base_horiz + 1.0e-4 * lu {
        return None;
    }
    let h_vec = horiz_dir * gained_horiz;
    let after_h_pose = Pose::from_parts(raised_pose.translation + h_vec, pose.rotation);

    // Settle down onto the step top.
    let d_opts = ShapeCastOptions {
        max_time_of_impact: climbed + max_h,
        target_distance: params.offset,
        stop_at_penetration: false,
        compute_impact_geometry_on_penetration: true,
    };
    let (land_h, landing) = cast_ignoring_one_way(
        broad_phase,
        dispatcher,
        bodies,
        colliders,
        base_filter,
        one_way,
        skipped,
        after_h_pose.translation,
        -params.up,
        params,
        &after_h_pose,
        -params.up,
        shape,
        d_opts,
    )?;
    if params.up.dot(landing.normal1) <= 0.0 || (!params.step_include_dynamic && is_dynamic(colliders, bodies, land_h)) {
        return None;
    }

    let down_vec = -params.up * landing.time_of_impact;
    let total = up_vec + h_vec + down_vec;
    let vertical_gain = total.dot(params.up);
    if vertical_gain <= 1.0e-4 * lu || vertical_gain > max_h + 1.0e-4 * lu {
        return None;
    }

    // Confirm the landing surface normal and width via downward rays (rejects thin ridges & steep ramps).
    let feet_offset = params.up * (params.half_height + params.radius);
    let start_feet_y = (pose.translation - feet_offset).dot(params.up);
    let contact_horiz = landing.witness1 - params.up * landing.witness1.dot(params.up);
    let ray_start_y = start_feet_y + climbed + 0.02 * lu;
    let ray_max_toi = (ray_start_y - start_feet_y).max(0.0) + 0.05 * lu;
    let pred = |h: ColliderHandle, col: &Collider| !skipped.contains(&h) && base_filter.predicate.is_none_or(|p| p(h, col));
    let qf = rapier2d::pipeline::QueryFilter {
        flags: base_filter.flags,
        groups: base_filter.groups,
        exclude_collider: base_filter.exclude_collider,
        exclude_rigid_body: base_filter.exclude_rigid_body,
        predicate: Some(&pred),
    };
    let qp = broad_phase.as_query_pipeline(dispatcher, bodies, colliders, qf);

    let lip_origin = contact_horiz + params.up * ray_start_y + horiz_dir * (0.01 * lu);
    let (lip_h, lip_hit) = qp.cast_ray_and_get_normal(&Ray::new(lip_origin, -params.up), ray_max_toi, true)?;
    if lip_hit.time_of_impact <= 1.0e-5 * lu
        || (!params.step_include_dynamic && is_dynamic(colliders, bodies, lip_h))
        || unsigned_angle(params.up, lip_hit.normal) > params.max_slope_climb_angle
    {
        return None;
    }
    let lip_y = (lip_origin - params.up * lip_hit.time_of_impact).dot(params.up);
    if lip_y <= start_feet_y + 1.0e-4 * lu || lip_y > start_feet_y + max_h + 1.0e-4 * lu {
        return None;
    }

    let probe_shift = (params.step_min_width - 1.0e-3 * lu).max(params.offset);
    let probe_origin = contact_horiz + params.up * ray_start_y + horiz_dir * probe_shift;
    let (probe_h, probe_hit) = qp.cast_ray_and_get_normal(&Ray::new(probe_origin, -params.up), ray_max_toi, true)?;
    if probe_hit.time_of_impact <= 1.0e-5 * lu
        || (!params.step_include_dynamic && is_dynamic(colliders, bodies, probe_h))
        || unsigned_angle(params.up, probe_hit.normal) > params.max_slope_climb_angle
    {
        return None;
    }
    let probe_y = (probe_origin - params.up * probe_hit.time_of_impact).dot(params.up);
    let max_slope_delta = probe_shift * libm::tanf(params.max_slope_climb_angle) + 0.03 * lu;
    if probe_y <= start_feet_y + 1.0e-4 * lu || probe_y > start_feet_y + max_h + 1.0e-4 * lu || (probe_y - lip_y).abs() > max_slope_delta {
        return None;
    }

    Some(EffectiveCharacterMovement { translation: total, grounded: true, is_sliding_down_slope: false })
}

/// Run a full 2D move-and-slide step for `shape` starting at `start_pose`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn move_shape_2d(
    broad_phase: &BroadPhaseBvh,
    narrow_phase: &NarrowPhase,
    bodies: &RigidBodySet,
    colliders: &ColliderSet,
    base_filter: &rapier2d::pipeline::QueryFilter<'_>,
    one_way: &HashSet<ColliderHandle>,
    params: &MoveParams2D,
    shape: &dyn Shape,
    start_pose: &Pose,
    desired_translation: Vector,
    collisions: &mut Vec<CharacterCollision>,
) -> EffectiveCharacterMovement {
    let lu = params.length_unit;
    let dispatcher = CharacterCastDispatcher { inner: narrow_phase.query_dispatcher(), length_unit: lu };
    let mut skipped_one_way = HashSet::new();
    let mut result = EffectiveCharacterMovement { translation: Vector::ZERO, grounded: false, is_sliding_down_slope: false };
    let rising = desired_translation.dot(params.up) > 1.0e-4 * lu;

    if try_norm_len(desired_translation, 1.0e-5 * lu).is_none() {
        depenetrate(
            broad_phase,
            &dispatcher,
            bodies,
            colliders,
            base_filter,
            one_way,
            &skipped_one_way,
            params,
            shape,
            start_pose,
            &mut result,
        );
    }

    let grounded_start = detect_grounded(
        broad_phase,
        &dispatcher,
        bodies,
        colliders,
        base_filter,
        one_way,
        &mut skipped_one_way,
        start_pose.translation,
        desired_translation,
        params,
        shape,
        &Pose::from_parts(start_pose.translation + result.translation, start_pose.rotation),
    );

    let desired_vert = params.up * desired_translation.dot(params.up);
    let desired_horiz = desired_translation - desired_vert;
    let climbing_intent = desired_vert.dot(params.up) > 1.0e-5 * lu;
    let mut remaining = desired_translation;
    let nudge = params.normal_nudge_factor * lu;

    for _ in 0..MAX_SLIDE_ITERS {
        let Some((dir, dist)) = try_norm_len(remaining, 1.0e-5 * lu) else {
            break;
        };
        let cur_pose = Pose::from_parts(start_pose.translation + result.translation, start_pose.rotation);
        let opts = ShapeCastOptions {
            max_time_of_impact: dist,
            target_distance: params.offset,
            stop_at_penetration: false,
            compute_impact_geometry_on_penetration: true,
        };
        let Some((handle, hit)) = cast_ignoring_one_way(
            broad_phase,
            &dispatcher,
            bodies,
            colliders,
            base_filter,
            one_way,
            &mut skipped_one_way,
            start_pose.translation,
            desired_translation,
            params,
            &cur_pose,
            dir,
            shape,
            opts,
        ) else {
            result.translation += remaining;
            break;
        };

        let allowed = dir * hit.time_of_impact;
        result.translation += allowed;
        remaining -= allowed;

        collisions.push(CharacterCollision {
            handle,
            character_pos: Pose::from_parts(start_pose.translation + result.translation, start_pose.rotation),
            translation_applied: result.translation,
            translation_remaining: remaining,
            hit,
        });

        if !params.slide {
            break;
        }

        let normal = hit.normal1;
        let is_ceiling = params.up.dot(normal) < 0.0;
        let slope_angle = unsigned_angle(params.up, normal);
        let is_wall = slope_angle >= params.max_slope_climb_angle && !is_ceiling;
        let is_nonslip_slope = slope_angle <= params.min_slope_slide_angle;

        let horiz_tangent = desired_horiz - normal * desired_horiz.dot(normal);
        let slipping_intent = params.up.dot(horiz_tangent) < -1.0e-5 * lu;

        let rem_dot_n = remaining.dot(normal);
        let normal_part = if rem_dot_n >= 0.0 { normal * rem_dot_n } else { Vector::ZERO };
        let tangent = remaining - normal * rem_dot_n;

        let climbing = params.up.dot(tangent) > 1.0e-5 * lu;
        let slipping = params.up.dot(tangent) < -1.0e-5 * lu;

        let next_rem = if (is_wall && climbing && !climbing_intent) || (is_nonslip_slope && slipping && !slipping_intent) {
            normal_part
        } else {
            if is_wall || (slipping && !is_nonslip_slope) {
                result.is_sliding_down_slope |= !is_ceiling && slipping && !is_nonslip_slope;
            }
            normal_part + tangent
        };

        if tangent.length_squared() > 1.0e-10 * lu * lu && (next_rem - normal_part).length_squared() > 1.0e-10 * lu * lu {
            remaining = next_rem + normal * nudge;
        } else {
            remaining = next_rem;
        }
    }

    // Attempt symmetric stair step-up when blocked while grounded and not rising.
    if !rising
        && let Some(stepped) = try_step_up(
            broad_phase,
            &dispatcher,
            bodies,
            colliders,
            base_filter,
            one_way,
            &mut skipped_one_way,
            start_pose.translation,
            params,
            shape,
            start_pose,
            desired_translation,
            grounded_start,
            &result,
            collisions,
        )
    {
        return stepped;
    }

    let final_pose = Pose::from_parts(start_pose.translation + result.translation, start_pose.rotation);
    result.grounded = if rising && result.translation.dot(params.up) > 1.0e-4 * lu {
        false
    } else {
        detect_grounded(
            broad_phase,
            &dispatcher,
            bodies,
            colliders,
            base_filter,
            one_way,
            &mut skipped_one_way,
            start_pose.translation,
            desired_translation,
            params,
            shape,
            &final_pose,
        )
    };

    // Snap downward when walking off a gentle slope or ledge (never while jumping).
    if grounded_start
        && !result.grounded
        && !rising
        && let Some(snap_dist) = params.snap_to_ground.filter(|&d| d > 0.0)
    {
        let opts = ShapeCastOptions {
            max_time_of_impact: snap_dist + params.offset,
            target_distance: params.offset,
            stop_at_penetration: true,
            compute_impact_geometry_on_penetration: true,
        };
        if let Some((_, hit)) = cast_ignoring_one_way(
            broad_phase,
            &dispatcher,
            bodies,
            colliders,
            base_filter,
            one_way,
            &mut skipped_one_way,
            start_pose.translation,
            desired_translation,
            params,
            &final_pose,
            -params.up,
            shape,
            opts,
        ) && params.up.dot(hit.normal1) > 0.0
            && unsigned_angle(params.up, hit.normal1) <= params.max_slope_climb_angle + 1.0e-4
        {
            result.translation -= params.up * hit.time_of_impact;
            result.grounded = true;
        }
    }

    result
}
