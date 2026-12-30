//! Shape casts for the character controller: a `QueryDispatcher` that works around inexact
//! `parry3d` 0.31.1 results close to the target distance (the capsule sank into flat ground).

use rapier3d::parry::query::QueryDispatcher;

/// Margin beyond `target_distance` within which [`CharacterCastDispatcher`] resolves casts via
/// `contact_manifolds` and conservative advancement instead of `RoundShapeRef` GJK raycasting.
const CA_BAND: f32 = 0.005;
/// Prediction window used when verifying a hit returned by the inner `cast_shapes` dispatcher.
const REFINE_BAND: f32 = 0.05;
/// Maximum conservative-advancement iterations before falling back to the inner dispatcher.
const MAX_CA_ITERS: usize = 16;

/// `QueryDispatcher` wrapper used during character movement to work around `parry3d` `0.31.1`
/// GJK/EPA failures when a `SupportMap` shape starts within or near `target_distance` (including
/// penetration) of another `SupportMap` shape, or returns a premature/inaccurate hit on large
/// flat cuboids and triangles.
///
/// Composite shapes (`TriMesh`, `Compound`), `HeightField`, and `Voxels` recurse with `self` so
/// their leaf shapes receive the same workaround.
pub(crate) struct CharacterCastDispatcher<'a> {
    pub(crate) inner: &'a dyn QueryDispatcher,
}

#[inline]
fn skin_epsilon(target_distance: f32) -> f32 {
    if target_distance > 0.0 { (target_distance * 0.1).clamp(1.0e-5, 1.0e-4) } else { 1.0e-5 }
}

fn closest_contact_via_manifolds(
    pos12: &rapier3d::math::Pose,
    g1: &dyn rapier3d::parry::shape::Shape,
    g2: &dyn rapier3d::parry::shape::Shape,
    prediction: f32,
    manifolds: &mut Vec<rapier3d::parry::query::ContactManifold<(), ()>>,
) -> Result<Option<rapier3d::parry::query::Contact>, rapier3d::parry::query::Unsupported> {
    use rapier3d::parry::query::{Contact, DefaultQueryDispatcher, PersistentQueryDispatcher};

    manifolds.clear();
    DefaultQueryDispatcher.contact_manifolds(pos12, g1, g2, prediction, manifolds, &mut None)?;
    let mut best: Option<Contact> = None;
    for m in manifolds.iter() {
        for pt in &m.points {
            if pt.dist <= prediction && best.is_none_or(|b| pt.dist < b.dist) {
                best = Some(Contact::new(pt.local_p1, pt.local_p2, m.local_n1, m.local_n2, pt.dist));
            }
        }
    }
    Ok(best)
}

fn hit_from_contact(
    t: f32,
    curr_pos12: &rapier3d::math::Pose,
    contact: &rapier3d::parry::query::Contact,
    normal1: rapier3d::math::Vector,
) -> rapier3d::parry::query::ShapeCastHit {
    use rapier3d::parry::query::{ShapeCastHit, ShapeCastStatus};

    let normal2 = contact.normal2.try_normalize().unwrap_or_else(|| curr_pos12.rotation.inverse() * -normal1);
    let status = if t == 0.0 { ShapeCastStatus::PenetratingOrWithinTargetDist } else { ShapeCastStatus::Converged };
    ShapeCastHit {
        time_of_impact: t,
        witness1: contact.point1,
        witness2: contact.point2,
        normal1,
        normal2,
        status,
        subshape1: 0,
        subshape2: 0,
    }
}

/// Runs conservative advancement from `(t, curr_pos12)` up to `options.max_time_of_impact`.
///
/// Returns `Ok(Some(hit_or_none))` when definitively resolved, or `Ok(None)` when the shapes
/// leave `prediction`, yield a degenerate normal, or exhaust `MAX_CA_ITERS`.
#[allow(clippy::too_many_arguments)]
fn ca_advance(
    curr_pos12: &mut rapier3d::math::Pose,
    t: &mut f32,
    local_vel12: rapier3d::math::Vector,
    g1: &dyn rapier3d::parry::shape::Shape,
    g2: &dyn rapier3d::parry::shape::Shape,
    options: rapier3d::parry::query::ShapeCastOptions,
    prediction: f32,
    manifolds: &mut Vec<rapier3d::parry::query::ContactManifold<(), ()>>,
) -> Result<Option<Option<rapier3d::parry::query::ShapeCastHit>>, rapier3d::parry::query::Unsupported> {
    let td = options.target_distance.max(0.0);
    let skin_eps = skin_epsilon(td);

    for _ in 0..MAX_CA_ITERS {
        let Some(contact) = closest_contact_via_manifolds(curr_pos12, g1, g2, prediction, manifolds)? else {
            return Ok(None);
        };
        let Some(normal1) = contact.normal1.try_normalize() else {
            return Ok(None);
        };
        let normal_vel = local_vel12.dot(normal1);

        if contact.dist <= td + skin_eps {
            if *t == 0.0 && !options.stop_at_penetration && normal_vel >= 0.0 {
                return Ok(Some(None));
            }
            return Ok(Some(Some(hit_from_contact(*t, curr_pos12, &contact, normal1))));
        }

        // For two convex shapes separated by `dist > td`, moving parallel or away from the
        // separating hyperplane guarantees distance remains `> td` for all future `t`.
        if normal_vel >= 0.0 {
            return Ok(Some(None));
        }

        let dt = (contact.dist - td) / (-normal_vel);
        let next_t = *t + dt;
        if !next_t.is_finite() || next_t > options.max_time_of_impact {
            return Ok(Some(None));
        }
        *t = next_t;
        curr_pos12.translation += local_vel12 * dt;
    }

    Ok(None)
}

/// Validates and refines a hit returned by the inner `RoundShapeRef` GJK cast using
/// `contact_manifolds`, eliminating premature hits, bogus normals, and small overshoots.
#[allow(clippy::too_many_arguments)]
fn refine_inner_hit(
    start_pos12: &rapier3d::math::Pose,
    t_start: f32,
    local_vel12: rapier3d::math::Vector,
    g1: &dyn rapier3d::parry::shape::Shape,
    g2: &dyn rapier3d::parry::shape::Shape,
    options: rapier3d::parry::query::ShapeCastOptions,
    hit: rapier3d::parry::query::ShapeCastHit,
    manifolds: &mut Vec<rapier3d::parry::query::ContactManifold<(), ()>>,
) -> Result<Option<rapier3d::parry::query::ShapeCastHit>, rapier3d::parry::query::Unsupported> {
    let td = options.target_distance.max(0.0);
    let skin_eps = skin_epsilon(td);
    let mut t = hit.time_of_impact;
    let mut hit_pos12 = *start_pos12;
    hit_pos12.translation += local_vel12 * (t - t_start);

    let prediction = td + REFINE_BAND;
    let Some(contact) = closest_contact_via_manifolds(&hit_pos12, g1, g2, prediction, manifolds)? else {
        return Ok(Some(hit));
    };
    let Some(normal1) = contact.normal1.try_normalize() else {
        return Ok(Some(hit));
    };

    if contact.dist > td + skin_eps {
        // Premature hit (e.g. GJK stopping early on a large triangle seam or slope): advance
        // conservatively from `hit` so non-impacts become `None` and real impacts get exact normals.
        if let Some(resolved) = ca_advance(&mut hit_pos12, &mut t, local_vel12, g1, g2, options, prediction, manifolds)? {
            return Ok(resolved);
        }
        return Ok(Some(hit));
    }

    if contact.dist < td - skin_eps {
        // Slight overshoot past `target_distance`: step back along the contact normal if approaching.
        let normal_vel = local_vel12.dot(normal1);
        if normal_vel < -1.0e-4 {
            let t_back = (t - (td - contact.dist) / (-normal_vel)).max(t_start);
            let mut back_pos12 = *start_pos12;
            back_pos12.translation += local_vel12 * (t_back - t_start);
            if let Ok(Some(back_contact)) = closest_contact_via_manifolds(&back_pos12, g1, g2, prediction, manifolds)
                && let Some(back_n1) = back_contact.normal1.try_normalize()
            {
                return Ok(Some(hit_from_contact(t_back, &back_pos12, &back_contact, back_n1)));
            }
        }
    }

    Ok(Some(hit_from_contact(t, &hit_pos12, &contact, normal1)))
}

fn robust_cast_support_map(
    inner: &dyn QueryDispatcher,
    pos12: &rapier3d::math::Pose,
    local_vel12: rapier3d::math::Vector,
    g1: &dyn rapier3d::parry::shape::Shape,
    g2: &dyn rapier3d::parry::shape::Shape,
    options: rapier3d::parry::query::ShapeCastOptions,
) -> Result<Option<rapier3d::parry::query::ShapeCastHit>, rapier3d::parry::query::Unsupported> {
    use rapier3d::parry::bounding_volume::BoundingVolume;
    use rapier3d::parry::query::ShapeCastOptions;

    let td = options.target_distance.max(0.0);
    let prediction = td + CA_BAND;
    let mut manifolds = Vec::new();
    let mut curr_pos12 = *pos12;
    let mut t = 0.0_f32;

    let aabb1 = g1.compute_local_aabb().loosened(prediction);
    let aabb2 = g2.compute_aabb(pos12);
    if aabb1.intersects(&aabb2)
        && let Some(resolved) = ca_advance(&mut curr_pos12, &mut t, local_vel12, g1, g2, options, prediction, &mut manifolds)?
    {
        return Ok(resolved);
    }

    let remaining = ShapeCastOptions { max_time_of_impact: (options.max_time_of_impact - t).max(0.0), ..options };
    let Some(mut hit) = inner.cast_shapes(&curr_pos12, local_vel12, g1, g2, remaining)? else {
        return Ok(None);
    };
    hit.time_of_impact += t;
    refine_inner_hit(&curr_pos12, t, local_vel12, g1, g2, options, hit, &mut manifolds)
}

impl QueryDispatcher for CharacterCastDispatcher<'_> {
    fn intersection_test(
        &self,
        pos12: &rapier3d::math::Pose,
        g1: &dyn rapier3d::parry::shape::Shape,
        g2: &dyn rapier3d::parry::shape::Shape,
    ) -> Result<rapier3d::parry::query::ShapeIntersection, rapier3d::parry::query::Unsupported> {
        self.inner.intersection_test(pos12, g1, g2)
    }

    fn distance(
        &self,
        pos12: &rapier3d::math::Pose,
        g1: &dyn rapier3d::parry::shape::Shape,
        g2: &dyn rapier3d::parry::shape::Shape,
    ) -> Result<rapier3d::parry::query::ShapeDistance, rapier3d::parry::query::Unsupported> {
        self.inner.distance(pos12, g1, g2)
    }

    fn contact(
        &self,
        pos12: &rapier3d::math::Pose,
        g1: &dyn rapier3d::parry::shape::Shape,
        g2: &dyn rapier3d::parry::shape::Shape,
        prediction: rapier3d::math::Real,
    ) -> Result<Option<rapier3d::parry::query::Contact>, rapier3d::parry::query::Unsupported> {
        use rapier3d::parry::shape::HalfSpace;
        if g1.as_support_map().is_some()
            && g2.as_support_map().is_some()
            && !(g1.as_ball().is_some() && g2.as_ball().is_some())
            && g1.as_shape::<HalfSpace>().is_none()
            && g2.as_shape::<HalfSpace>().is_none()
        {
            let mut manifolds = Vec::new();
            if let Ok(res) = closest_contact_via_manifolds(pos12, g1, g2, prediction, &mut manifolds) {
                return Ok(res);
            }
        }
        self.inner.contact(pos12, g1, g2, prediction)
    }

    fn closest_points(
        &self,
        pos12: &rapier3d::math::Pose,
        g1: &dyn rapier3d::parry::shape::Shape,
        g2: &dyn rapier3d::parry::shape::Shape,
        max_dist: rapier3d::math::Real,
    ) -> Result<rapier3d::parry::query::ClosestPoints, rapier3d::parry::query::Unsupported> {
        self.inner.closest_points(pos12, g1, g2, max_dist)
    }

    fn cast_shapes(
        &self,
        pos12: &rapier3d::math::Pose,
        local_vel12: rapier3d::math::Vector,
        g1: &dyn rapier3d::parry::shape::Shape,
        g2: &dyn rapier3d::parry::shape::Shape,
        options: rapier3d::parry::query::ShapeCastOptions,
    ) -> Result<Option<rapier3d::parry::query::ShapeCastHit>, rapier3d::parry::query::Unsupported> {
        use rapier3d::parry::query::details;
        use rapier3d::parry::shape::HalfSpace;

        if (g1.as_ball().is_some() && g2.as_ball().is_some())
            || (g1.as_shape::<HalfSpace>().is_some() && g2.as_support_map().is_some())
            || (g1.as_support_map().is_some() && g2.as_shape::<HalfSpace>().is_some())
        {
            return self.inner.cast_shapes(pos12, local_vel12, g1, g2, options);
        }
        if let Some(hf1) = g1.as_heightfield() {
            return details::cast_shapes_heightfield_shape(self, pos12, local_vel12, hf1, g2, options);
        }
        if let Some(hf2) = g2.as_heightfield() {
            return details::cast_shapes_shape_heightfield(self, pos12, local_vel12, g1, hf2, options);
        }
        if g1.as_support_map().is_some() && g2.as_support_map().is_some() {
            return robust_cast_support_map(self.inner, pos12, local_vel12, g1, g2, options);
        }
        if let Some(c1) = g1.as_composite_shape() {
            return Ok(details::cast_shapes_composite_shape_shape(self, pos12, local_vel12, c1, g2, options));
        }
        if let Some(c2) = g2.as_composite_shape() {
            return Ok(details::cast_shapes_shape_composite_shape(self, pos12, local_vel12, g1, c2, options));
        }
        if let Some(v1) = g1.as_voxels() {
            return Ok(details::cast_shapes_voxels_shape(self, pos12, local_vel12, v1, g2, options));
        }
        if let Some(v2) = g2.as_voxels() {
            return Ok(details::cast_shapes_shape_voxels(self, pos12, local_vel12, g1, v2, options));
        }
        self.inner.cast_shapes(pos12, local_vel12, g1, g2, options)
    }

    fn cast_shapes_nonlinear(
        &self,
        motion1: &rapier3d::parry::query::NonlinearRigidMotion,
        g1: &dyn rapier3d::parry::shape::Shape,
        motion2: &rapier3d::parry::query::NonlinearRigidMotion,
        g2: &dyn rapier3d::parry::shape::Shape,
        start_time: rapier3d::math::Real,
        end_time: rapier3d::math::Real,
        stop_at_penetration: bool,
    ) -> Result<Option<rapier3d::parry::query::ShapeCastHit>, rapier3d::parry::query::Unsupported> {
        self.inner.cast_shapes_nonlinear(motion1, g1, motion2, g2, start_time, end_time, stop_at_penetration)
    }
}
