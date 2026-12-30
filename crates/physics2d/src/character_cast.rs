//! Shape casts for the 2D character controller: a `QueryDispatcher` wrapper that works around
//! inexact `parry2d` `0.31.1` GJK/EPA results close to `target_distance`, scaled by `length_unit`.

use rapier2d::parry::query::QueryDispatcher;

/// Margin (in metres, multiplied by `length_unit`) beyond `target_distance` within which
/// [`CharacterCastDispatcher`] resolves casts via `contact_manifolds` and conservative advancement.
const CA_BAND: f32 = 0.005;
/// Prediction window (in metres, multiplied by `length_unit`) when refining an inner hit.
const REFINE_BAND: f32 = 0.05;
/// Maximum conservative-advancement iterations before falling back to the inner dispatcher.
const MAX_CA_ITERS: usize = 16;

/// `QueryDispatcher` wrapper used during 2D character movement so capsules do not sink into flat
/// ground or stall on premature GJK hits near `target_distance`, at any `length_unit` scale.
pub(crate) struct CharacterCastDispatcher<'a> {
    pub(crate) inner: &'a dyn QueryDispatcher,
    pub(crate) length_unit: f32,
}

#[inline]
fn skin_epsilon(target_distance: f32, lu: f32) -> f32 {
    if target_distance > 0.0 { (target_distance * 0.1).clamp(1.0e-5 * lu, 1.0e-4 * lu) } else { 1.0e-5 * lu }
}

/// Exact closest contact between a 2D `Triangle` and a non-penetrating `Capsule`, avoiding
/// `parry2d` `0.31.1`'s GJK normal jitter (~0.06 rad) on long flat triangle edges.
fn exact_triangle_capsule_contact(
    pos12: &rapier2d::math::Pose,
    tri: &rapier2d::parry::shape::Triangle,
    cap: &rapier2d::parry::shape::Capsule,
    prediction: f32,
) -> Option<rapier2d::parry::query::Contact> {
    use rapier2d::parry::query::Contact;
    let verts = [tri.a, tri.b, tri.c];
    let signed_area2 = (tri.b - tri.a).perp_dot(tri.c - tri.a);
    if signed_area2.abs() <= 1e-12 {
        return None;
    }
    let ccw = signed_area2 > 0.0;
    let cap_pts = [pos12 * cap.segment.a, pos12 * cap.segment.b];

    // If either capsule spine endpoint lies strictly inside the triangle, let GJK/EPA handle penetration.
    for &p in &cap_pts {
        let inside = (0..3).all(|i| {
            let e = verts[(i + 1) % 3] - verts[i];
            let s = e.perp_dot(p - verts[i]);
            if ccw { s > 0.0 } else { s < 0.0 }
        });
        if inside {
            return None;
        }
    }

    let mut best: Option<(f32, rapier2d::math::Vector, rapier2d::math::Vector, rapier2d::math::Vector)> = None;
    for i in 0..3 {
        let a = verts[i];
        let b = verts[(i + 1) % 3];
        let ab = b - a;
        let ab_len_sq = ab.length_squared();
        if ab_len_sq <= 1e-12 {
            continue;
        }
        let edge_n = if ccw { rapier2d::math::Vector::new(ab.y, -ab.x) } else { rapier2d::math::Vector::new(-ab.y, ab.x) };
        let Some(edge_n) = edge_n.try_normalize() else { continue };
        for &p in &cap_pts {
            let t = ((p - a).dot(ab) / ab_len_sq).clamp(0.0, 1.0);
            let q = a + ab * t;
            let diff = p - q;
            let d = diff.length();
            if d <= 1e-9 {
                return None;
            }
            // Reject interior-side hits where the spine endpoint already crossed the edge plane.
            let signed = diff.dot(edge_n);
            if signed < 0.0 {
                continue;
            }
            let dist = d - cap.radius;
            if dist <= prediction && best.is_none_or(|b| dist < b.0) {
                let n1 = if t > 0.0 && t < 1.0 { edge_n } else { diff / d };
                best = Some((dist, q, p - n1 * cap.radius, n1));
            }
        }
    }
    let (dist, p1, p2_in_1, n1) = best?;
    let inv = pos12.inverse();
    let p2 = inv * p2_in_1;
    let n2 = inv.rotation * -n1;
    Some(Contact::new(p1, p2, n1, n2, dist))
}

fn closest_contact_via_manifolds(
    pos12: &rapier2d::math::Pose,
    g1: &dyn rapier2d::parry::shape::Shape,
    g2: &dyn rapier2d::parry::shape::Shape,
    prediction: f32,
    manifolds: &mut Vec<rapier2d::parry::query::ContactManifold<(), ()>>,
) -> Result<Option<rapier2d::parry::query::Contact>, rapier2d::parry::query::Unsupported> {
    use rapier2d::parry::query::{Contact, DefaultQueryDispatcher, PersistentQueryDispatcher};

    if let (Some(tri), Some(cap)) = (g1.as_triangle(), g2.as_capsule())
        && let Some(c) = exact_triangle_capsule_contact(pos12, tri, cap, prediction)
    {
        return Ok(Some(c));
    }
    if let (Some(cap), Some(tri)) = (g1.as_capsule(), g2.as_triangle())
        && let Some(c) = exact_triangle_capsule_contact(&pos12.inverse(), tri, cap, prediction)
    {
        return Ok(Some(c.flipped()));
    }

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
    curr_pos12: &rapier2d::math::Pose,
    contact: &rapier2d::parry::query::Contact,
    normal1: rapier2d::math::Vector,
) -> rapier2d::parry::query::ShapeCastHit {
    use rapier2d::parry::query::{ShapeCastHit, ShapeCastStatus};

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

#[allow(clippy::too_many_arguments)]
fn ca_advance(
    curr_pos12: &mut rapier2d::math::Pose,
    t: &mut f32,
    local_vel12: rapier2d::math::Vector,
    g1: &dyn rapier2d::parry::shape::Shape,
    g2: &dyn rapier2d::parry::shape::Shape,
    options: rapier2d::parry::query::ShapeCastOptions,
    prediction: f32,
    lu: f32,
    manifolds: &mut Vec<rapier2d::parry::query::ContactManifold<(), ()>>,
) -> Result<Option<Option<rapier2d::parry::query::ShapeCastHit>>, rapier2d::parry::query::Unsupported> {
    let td = options.target_distance.max(0.0);
    let skin_eps = skin_epsilon(td, lu);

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

#[allow(clippy::too_many_arguments)]
fn refine_inner_hit(
    start_pos12: &rapier2d::math::Pose,
    t_start: f32,
    local_vel12: rapier2d::math::Vector,
    g1: &dyn rapier2d::parry::shape::Shape,
    g2: &dyn rapier2d::parry::shape::Shape,
    options: rapier2d::parry::query::ShapeCastOptions,
    hit: rapier2d::parry::query::ShapeCastHit,
    lu: f32,
    manifolds: &mut Vec<rapier2d::parry::query::ContactManifold<(), ()>>,
) -> Result<Option<rapier2d::parry::query::ShapeCastHit>, rapier2d::parry::query::Unsupported> {
    let td = options.target_distance.max(0.0);
    let skin_eps = skin_epsilon(td, lu);
    let mut t = hit.time_of_impact;
    let mut hit_pos12 = *start_pos12;
    hit_pos12.translation += local_vel12 * (t - t_start);

    let prediction = td + REFINE_BAND * lu;
    let Some(contact) = closest_contact_via_manifolds(&hit_pos12, g1, g2, prediction, manifolds)? else {
        return Ok(Some(hit));
    };
    let Some(normal1) = contact.normal1.try_normalize() else {
        return Ok(Some(hit));
    };

    if contact.dist > td + skin_eps {
        if let Some(resolved) = ca_advance(&mut hit_pos12, &mut t, local_vel12, g1, g2, options, prediction, lu, manifolds)? {
            return Ok(resolved);
        }
        return Ok(Some(hit));
    }

    if contact.dist < td - skin_eps {
        let normal_vel = local_vel12.dot(normal1);
        if normal_vel < -1.0e-4 * lu {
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
    pos12: &rapier2d::math::Pose,
    local_vel12: rapier2d::math::Vector,
    g1: &dyn rapier2d::parry::shape::Shape,
    g2: &dyn rapier2d::parry::shape::Shape,
    options: rapier2d::parry::query::ShapeCastOptions,
    lu: f32,
) -> Result<Option<rapier2d::parry::query::ShapeCastHit>, rapier2d::parry::query::Unsupported> {
    use rapier2d::parry::bounding_volume::BoundingVolume;
    use rapier2d::parry::query::ShapeCastOptions;

    let td = options.target_distance.max(0.0);
    let prediction = td + CA_BAND * lu;
    let mut manifolds = Vec::new();
    let mut curr_pos12 = *pos12;
    let mut t = 0.0_f32;

    let aabb1 = g1.compute_local_aabb().loosened(prediction);
    let aabb2 = g2.compute_aabb(pos12);
    if aabb1.intersects(&aabb2)
        && let Some(resolved) = ca_advance(&mut curr_pos12, &mut t, local_vel12, g1, g2, options, prediction, lu, &mut manifolds)?
    {
        return Ok(resolved);
    }

    let remaining = ShapeCastOptions { max_time_of_impact: (options.max_time_of_impact - t).max(0.0), ..options };
    let Some(mut hit) = inner.cast_shapes(&curr_pos12, local_vel12, g1, g2, remaining)? else {
        return Ok(None);
    };
    hit.time_of_impact += t;
    refine_inner_hit(&curr_pos12, t, local_vel12, g1, g2, options, hit, lu, &mut manifolds)
}

impl QueryDispatcher for CharacterCastDispatcher<'_> {
    fn intersection_test(
        &self,
        pos12: &rapier2d::math::Pose,
        g1: &dyn rapier2d::parry::shape::Shape,
        g2: &dyn rapier2d::parry::shape::Shape,
    ) -> Result<rapier2d::parry::query::ShapeIntersection, rapier2d::parry::query::Unsupported> {
        self.inner.intersection_test(pos12, g1, g2)
    }

    fn distance(
        &self,
        pos12: &rapier2d::math::Pose,
        g1: &dyn rapier2d::parry::shape::Shape,
        g2: &dyn rapier2d::parry::shape::Shape,
    ) -> Result<rapier2d::parry::query::ShapeDistance, rapier2d::parry::query::Unsupported> {
        self.inner.distance(pos12, g1, g2)
    }

    fn contact(
        &self,
        pos12: &rapier2d::math::Pose,
        g1: &dyn rapier2d::parry::shape::Shape,
        g2: &dyn rapier2d::parry::shape::Shape,
        prediction: rapier2d::math::Real,
    ) -> Result<Option<rapier2d::parry::query::Contact>, rapier2d::parry::query::Unsupported> {
        use rapier2d::parry::shape::HalfSpace;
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
        pos12: &rapier2d::math::Pose,
        g1: &dyn rapier2d::parry::shape::Shape,
        g2: &dyn rapier2d::parry::shape::Shape,
        max_dist: rapier2d::math::Real,
    ) -> Result<rapier2d::parry::query::ClosestPoints, rapier2d::parry::query::Unsupported> {
        self.inner.closest_points(pos12, g1, g2, max_dist)
    }

    fn cast_shapes(
        &self,
        pos12: &rapier2d::math::Pose,
        local_vel12: rapier2d::math::Vector,
        g1: &dyn rapier2d::parry::shape::Shape,
        g2: &dyn rapier2d::parry::shape::Shape,
        options: rapier2d::parry::query::ShapeCastOptions,
    ) -> Result<Option<rapier2d::parry::query::ShapeCastHit>, rapier2d::parry::query::Unsupported> {
        use rapier2d::parry::query::details;
        use rapier2d::parry::shape::HalfSpace;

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
            return robust_cast_support_map(self.inner, pos12, local_vel12, g1, g2, options, self.length_unit);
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
        motion1: &rapier2d::parry::query::NonlinearRigidMotion,
        g1: &dyn rapier2d::parry::shape::Shape,
        motion2: &rapier2d::parry::query::NonlinearRigidMotion,
        g2: &dyn rapier2d::parry::shape::Shape,
        start_time: rapier2d::math::Real,
        end_time: rapier2d::math::Real,
        stop_at_penetration: bool,
    ) -> Result<Option<rapier2d::parry::query::ShapeCastHit>, rapier2d::parry::query::Unsupported> {
        self.inner.cast_shapes_nonlinear(motion1, g1, motion2, g2, start_time, end_time, stop_at_penetration)
    }
}
