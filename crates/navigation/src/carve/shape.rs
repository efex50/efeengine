//! Conservative outward-quantized conversion of dynamic obstacle shapes into baker primitives.
//!
//! Every generated polygon or prism strictly contains the real obstacle shape grown horizontally
//! by `clearance` (and matches or contains the overlay's quantized footprint), without adding the
//! agent's own radius (each baker applies its own erosion/clearance).

use std::f64::consts::PI;

use efeengine_core::math::Vec2;

use crate::bake::ground3d::types::{NormalizedTri, SourceFlags, SurfaceRole};
use crate::bake::input::{Aabb2Q, NormalizedPolygon, NormalizedRing};
use crate::bake::platformer::NormalizedSolid;
use crate::bake::types::BakeError;
use crate::runtime::overlay_geom::{ObstacleShape, convex_hull_ccw, rotate_f64, round_to_i64_with_err};
use crate::units::{AabbQ, MAX_COORD_Q, QPoint, Quantizer};

const MIN_DISC_CORNERS: usize = 16;
const MAX_DISC_CORNERS: usize = 64;

fn check_coord_i32(v: i64) -> Result<i32, BakeError> {
    let limit = i64::from(MAX_COORD_Q);
    if v < -limit || v > limit {
        return Err(BakeError::Limit { what: "carve_coord", value: v.unsigned_abs(), limit: limit as u64 });
    }
    Ok(v as i32)
}

fn rotate_min_vertex(mut pts: Vec<(i32, i32)>) -> Box<[(i32, i32)]> {
    if let Some((min_idx, _)) = pts.iter().enumerate().min_by_key(|&(_, p)| *p) {
        pts.rotate_left(min_idx);
    }
    pts.into_boxed_slice()
}

fn twice_signed_area_i128(pts: &[(i32, i32)]) -> i128 {
    let mut sum = 0i128;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        sum += i128::from(a.0) * i128::from(b.1) - i128::from(b.0) * i128::from(a.1);
    }
    sum
}

fn finalize_ccw_hull(hull_i64: Vec<(i64, i64)>) -> Result<Vec<(i32, i32)>, BakeError> {
    if hull_i64.len() < 3 {
        return Err(BakeError::InvalidConfig { reason: "carved obstacle polygon collapsed" });
    }
    let mut out = Vec::with_capacity(hull_i64.len());
    for (u, v) in hull_i64 {
        out.push((check_coord_i32(u)?, check_coord_i32(v)?));
    }
    if twice_signed_area_i128(&out) <= 0 {
        return Err(BakeError::InvalidConfig { reason: "carved obstacle polygon has non-positive area" });
    }
    Ok(rotate_min_vertex(out).into_vec())
}

/// Choose an even multiple-of-4 corner count in `16..=64` keeping radial overshoot small.
fn disc_corner_count(base_r_q: f64, qpu: f64) -> usize {
    let max_sagitta_q = (0.02 * qpu).max(1.0);
    let raw = libm::ceil(PI * libm::sqrt(base_r_q / (2.0 * max_sagitta_q)));
    let clamped = (raw as usize).clamp(MIN_DISC_CORNERS, MAX_DISC_CORNERS);
    if clamped < MAX_DISC_CORNERS { clamped.div_ceil(4) * 4 } else { MAX_DISC_CORNERS }
}

/// Circumscribing regular polygon in quantized `(u, v)` coordinates strictly containing the disc
/// `(cx_w, cv_w)` grown by `clearance_w` (plus overlay center-quantization error).
fn disc_polygon_q(
    cx_w: f64,
    cv_w: f64,
    radius_w: f64,
    clearance_w: f64,
    q: Quantizer,
    u_origin: f64,
    v_origin: f64,
) -> Result<Vec<(i32, i32)>, BakeError> {
    let qpu = f64::from(q.quanta_per_unit());
    let (cu, eu) = round_to_i64_with_err(cx_w, u_origin, qpu).map_err(BakeError::Nav)?;
    let (cv, ev) = round_to_i64_with_err(cv_w, v_origin, qpu).map_err(BakeError::Nav)?;
    let center_err = libm::sqrt(eu * eu + ev * ev);
    let r_scaled = (radius_w + clearance_w) * qpu + center_err;
    if !r_scaled.is_finite() || r_scaled > 1.0e14 {
        return Err(BakeError::Limit { what: "carve_radius", value: u64::MAX, limit: 100_000_000_000_000 });
    }
    let base_r_q = libm::ceil(r_scaled).max(1.0);
    let n = disc_corner_count(base_r_q, qpu);
    // Add 1 quantum before rounding vertices: nearest-integer rounding moves each vertex by at most
    // sqrt(0.5) < 1.0 quanta, so every edge of the rounded hull stays strictly outside `base_r_q`.
    let r_eff = (base_r_q + 1.0) / libm::cos(PI / (n as f64));
    let mut pts = Vec::with_capacity(n);
    for k in 0..n {
        let phi = 2.0 * PI * (k as f64 + 0.5) / (n as f64);
        let (s, c) = libm::sincos(phi);
        let u = cu + libm::round(r_eff * c) as i64;
        let v = cv + libm::round(r_eff * s) as i64;
        pts.push((u, v));
    }
    finalize_ccw_hull(convex_hull_ccw(pts))
}

/// 4-corner oriented rectangle in quantized `(x, y)` coordinates strictly containing `Box2` grown
/// by `clearance` (and strictly containing the overlay's rounded quantized box).
fn box2_polygon_q(center: Vec2, half: Vec2, angle: f32, clearance: f32, q: Quantizer) -> Result<Vec<(i32, i32)>, BakeError> {
    let qpu = f64::from(q.quanta_per_unit());
    let origin = q.origin();
    let cx_q = (f64::from(center.x) - f64::from(origin.x)) * qpu;
    let cy_q = (f64::from(center.y) - f64::from(origin.y)) * qpu;
    if !cx_q.is_finite() || !cy_q.is_finite() {
        return Err(BakeError::Limit { what: "carve_coord", value: u64::MAX, limit: MAX_COORD_Q as u64 });
    }
    // 0.75 covers overlay corner rounding error (`<= sqrt(0.5)`) and +1.0 covers our own rounding.
    let pad_q = libm::ceil(f64::from(clearance) * qpu + 0.75) + 1.0;
    let hx_q = f64::from(half.x) * qpu + pad_q;
    let hy_q = f64::from(half.y) * qpu + pad_q;
    if !hx_q.is_finite() || !hy_q.is_finite() || hx_q > 1.0e14 || hy_q > 1.0e14 {
        return Err(BakeError::Limit { what: "carve_coord", value: u64::MAX, limit: MAX_COORD_Q as u64 });
    }
    let (s, c) = libm::sincos(f64::from(angle));
    let corners = [(-hx_q, -hy_q), (hx_q, -hy_q), (hx_q, hy_q), (-hx_q, hy_q)];
    let mut pts = Vec::with_capacity(4);
    for (lx, ly) in corners {
        let u = libm::round(cx_q + (lx * c - ly * s)) as i64;
        let v = libm::round(cy_q + (lx * s + ly * c)) as i64;
        pts.push((u, v));
    }
    finalize_ccw_hull(convex_hull_ccw(pts))
}

fn cross_f64(o: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

fn convex_hull_ccw_f64(mut pts: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    pts.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    pts.dedup_by(|a, b| (a.0 - b.0).abs() <= 1.0e-9 && (a.1 - b.1).abs() <= 1.0e-9);
    if pts.len() <= 2 {
        return pts;
    }
    let mut lower: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    for &p in &pts {
        while lower.len() >= 2 && cross_f64(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 1.0e-9 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross_f64(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 1.0e-9 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Expand a convex 2D point cloud outward by `pad_q` in quanta and round to a CCW integer hull.
///
/// Right-angle boxes keep exact 4 corners; sharper corners emit circumscribed arc bevel points so
/// no edge ever cuts inside the Minkowski sum `conv(pts) + disc(pad_q - sqrt(0.5))`.
fn expand_hull_2d_q(pts_q: Vec<(f64, f64)>, pad_q: f64) -> Result<Vec<(i32, i32)>, BakeError> {
    let hull = convex_hull_ccw_f64(pts_q);
    let mut expanded: Vec<(f64, f64)> = Vec::new();
    match hull.len() {
        0 => return Err(BakeError::InvalidConfig { reason: "carved 3D box has no vertices" }),
        1 => {
            let (px, py) = hull[0];
            expanded.extend_from_slice(&[
                (px - pad_q, py - pad_q),
                (px + pad_q, py - pad_q),
                (px + pad_q, py + pad_q),
                (px - pad_q, py + pad_q),
            ]);
        }
        2 => {
            let (a, b) = (hull[0], hull[1]);
            let dx = b.0 - a.0;
            let dy = b.1 - a.1;
            let len = libm::hypot(dx, dy);
            let (tx, ty) = (dx / len, dy / len);
            let (nx, ny) = (ty, -tx);
            expanded.extend_from_slice(&[
                (a.0 - pad_q * tx + pad_q * nx, a.1 - pad_q * ty + pad_q * ny),
                (b.0 + pad_q * tx + pad_q * nx, b.1 + pad_q * ty + pad_q * ny),
                (b.0 + pad_q * tx - pad_q * nx, b.1 + pad_q * ty - pad_q * ny),
                (a.0 - pad_q * tx - pad_q * nx, a.1 - pad_q * ty - pad_q * ny),
            ]);
        }
        m => {
            let mut tangents = Vec::with_capacity(m);
            let mut normals = Vec::with_capacity(m);
            for i in 0..m {
                let a = hull[i];
                let b = hull[(i + 1) % m];
                let dx = b.0 - a.0;
                let dy = b.1 - a.1;
                let len = libm::hypot(dx, dy);
                if len <= 1.0e-12 {
                    return Err(BakeError::InvalidConfig { reason: "carved 3D box hull has degenerate edge" });
                }
                let t = (dx / len, dy / len);
                tangents.push(t);
                // CCW winding: outward unit normal is right-hand perpendicular `(dy, -dx) / len`.
                normals.push((t.1, -t.0));
            }
            for i in 0..m {
                let prev = (i + m - 1) % m;
                let v = hull[i];
                let n0 = normals[prev];
                let n1 = normals[i];
                let t0 = tangents[prev];
                let p0 = (v.0 + pad_q * n0.0, v.1 + pad_q * n0.1);
                let p1 = (v.0 + pad_q * n1.0, v.1 + pad_q * n1.1);
                let denom = t0.0 * n1.0 + t0.1 * n1.1;
                let miter = if denom.abs() > 1.0e-9 {
                    let s = -((p0.0 - p1.0) * n1.0 + (p0.1 - p1.1) * n1.1) / denom;
                    let mp = (p0.0 + s * t0.0, p0.1 + s * t0.1);
                    let dist = libm::hypot(mp.0 - v.0, mp.1 - v.1);
                    (dist <= pad_q * 1.45).then_some(mp)
                } else {
                    None
                };
                if let Some(mp) = miter {
                    expanded.push(mp);
                } else {
                    let a0 = libm::atan2(n0.1, n0.0);
                    let mut delta = libm::atan2(n0.0 * n1.1 - n0.1 * n1.0, n0.0 * n1.0 + n0.1 * n1.1);
                    if delta < 0.0 {
                        delta += 2.0 * PI;
                    }
                    let steps = (libm::ceil(delta / (PI / 8.0)) as usize).max(1);
                    let step_a = delta / (steps as f64);
                    let r_arc = pad_q / libm::cos(step_a * 0.5);
                    expanded.push((v.0 + pad_q * n0.0, v.1 + pad_q * n0.1));
                    for s in 0..steps {
                        let ang = a0 + (s as f64 + 0.5) * step_a;
                        let (sa, ca) = libm::sincos(ang);
                        expanded.push((v.0 + r_arc * ca, v.1 + r_arc * sa));
                    }
                    expanded.push((v.0 + pad_q * n1.0, v.1 + pad_q * n1.1));
                }
            }
        }
    }
    let rounded: Vec<(i64, i64)> = expanded.into_iter().map(|(u, v)| (libm::round(u) as i64, libm::round(v) as i64)).collect();
    finalize_ccw_hull(convex_hull_ccw(rounded))
}

fn rotate_tri_canonical(pts: [QPoint; 3]) -> [QPoint; 3] {
    let min_idx = if pts[0] <= pts[1] && pts[0] <= pts[2] {
        0
    } else if pts[1] <= pts[2] {
        1
    } else {
        2
    };
    [pts[min_idx], pts[(min_idx + 1) % 3], pts[(min_idx + 2) % 3]]
}

fn make_obstacle_tri(pts: [QPoint; 3]) -> Option<NormalizedTri> {
    let [a, b, c] = rotate_tri_canonical(pts);
    let nt =
        NormalizedTri { a, b, c, area: 0, role: SurfaceRole::Obstacle.code(), flags: SourceFlags::NONE.0, walkable: false, source_id: 0 };
    (nt.normal_i128() != (0, 0, 0)).then_some(nt)
}

/// Convert a 2D obstacle `(shape, clearance)` into a quantized CCW polygon ring.
pub(crate) fn obstacle_ring_2d(shape: ObstacleShape, clearance: f32, q: Quantizer) -> Result<Vec<(i32, i32)>, BakeError> {
    let origin = q.origin();
    match shape {
        ObstacleShape::Disc2 { center, radius } => disc_polygon_q(
            f64::from(center.x),
            f64::from(center.y),
            f64::from(radius),
            f64::from(clearance),
            q,
            f64::from(origin.x),
            f64::from(origin.y),
        ),
        ObstacleShape::Box2 { center, half, angle } => box2_polygon_q(center, half, angle, clearance, q),
        ObstacleShape::Cylinder3 { .. } | ObstacleShape::Box3 { .. } => Err(BakeError::Nav(crate::error::NavError::WrongDimension)),
    }
}

/// Convert a 2D obstacle into a canonical [`NormalizedPolygon`] for `TopDown2D` baking.
pub(crate) fn obstacle_to_topdown_polygon(shape: ObstacleShape, clearance: f32, q: Quantizer) -> Result<NormalizedPolygon, BakeError> {
    let verts = obstacle_ring_2d(shape, clearance, q)?;
    let bounds = Aabb2Q::from_points(&verts).ok_or(BakeError::InvalidConfig { reason: "empty carved polygon" })?;
    let twice_area = twice_signed_area_i128(&verts);
    Ok(NormalizedPolygon {
        outer: NormalizedRing { vertices: verts.into_boxed_slice(), bounds, twice_area },
        holes: Box::new([]),
        area: 0,
        source_id: 0,
    })
}

/// Convert a 2D obstacle into a canonical [`NormalizedSolid::Convex`] for `Platform2D` baking.
pub(crate) fn obstacle_to_platform_solid(shape: ObstacleShape, clearance: f32, q: Quantizer) -> Result<NormalizedSolid, BakeError> {
    let verts = obstacle_ring_2d(shape, clearance, q)?;
    Ok(NormalizedSolid::Convex { vertices: verts.into_boxed_slice(), area: 0, source_id: 0 })
}

#[inline]
fn aabb_intersects_3d(a: AabbQ, b: AabbQ) -> bool {
    a.min.x <= b.max.x && a.max.x >= b.min.x && a.min.y <= b.max.y && a.max.y >= b.min.y && a.min.z <= b.max.z && a.max.z >= b.min.z
}

/// Convert a 3D obstacle into closed, outward-facing, non-walkable [`NormalizedTri`] triangles.
///
/// Returns `Ok(None)` when the obstacle's quantized prism bounds lie completely outside `map_bounds`.
pub(crate) fn obstacle_to_ground_tris(
    shape: ObstacleShape,
    clearance: f32,
    q: Quantizer,
    map_bounds: Option<AabbQ>,
) -> Result<Option<Vec<NormalizedTri>>, BakeError> {
    let qpu = f64::from(q.quanta_per_unit());
    let origin = q.origin();
    let ox = f64::from(origin.x);
    let oy = f64::from(origin.y);
    let oz = f64::from(origin.z);

    let (hull_uv, y_min_w, y_max_w) = match shape {
        ObstacleShape::Cylinder3 { base, radius, height } => {
            let hull = disc_polygon_q(f64::from(base.x), -f64::from(base.z), f64::from(radius), f64::from(clearance), q, ox, -oz)?;
            (hull, f64::from(base.y), f64::from(base.y) + f64::from(height))
        }
        ObstacleShape::Box3 { center, half, rotation } => {
            let rx = f64::from(rotation.x);
            let ry = f64::from(rotation.y);
            let rz = f64::from(rotation.z);
            let rw = f64::from(rotation.w);
            let rlen = libm::sqrt(rx * rx + ry * ry + rz * rz + rw * rw);
            if !rlen.is_finite() || rlen <= 1.0e-6 {
                return Err(BakeError::Nav(crate::error::NavError::InvalidArgument));
            }
            let qn = [rx / rlen, ry / rlen, rz / rlen, rw / rlen];
            let (cx, cy, cz) = (f64::from(center.x), f64::from(center.y), f64::from(center.z));
            let (hx, hy, hz) = (f64::from(half.x), f64::from(half.y), f64::from(half.z));
            let mut pts_q = Vec::with_capacity(8);
            let (mut y_min, mut y_max) = (f64::INFINITY, f64::NEG_INFINITY);
            for sx in [-hx, hx] {
                for sy in [-hy, hy] {
                    for sz in [-hz, hz] {
                        let r = rotate_f64(qn, [sx, sy, sz]);
                        let wy = cy + r[1];
                        y_min = y_min.min(wy);
                        y_max = y_max.max(wy);
                        pts_q.push(((cx + r[0] - ox) * qpu, (-(cz + r[2]) + oz) * qpu));
                    }
                }
            }
            let pad_q = libm::ceil(f64::from(clearance) * qpu + 0.75) + 1.0;
            if !pad_q.is_finite() || pad_q > 1.0e14 {
                return Err(BakeError::Limit { what: "carve_coord", value: u64::MAX, limit: MAX_COORD_Q as u64 });
            }
            let hull = expand_hull_2d_q(pts_q, pad_q)?;
            (hull, y_min, y_max)
        }
        ObstacleShape::Disc2 { .. } | ObstacleShape::Box2 { .. } => return Err(BakeError::Nav(crate::error::NavError::WrongDimension)),
    };

    let y_min_i = libm::floor((y_min_w - oy) * qpu) as i64;
    let mut y_max_i = libm::ceil((y_max_w - oy) * qpu) as i64;
    if y_max_i <= y_min_i {
        y_max_i = y_min_i + 1;
    }
    let y_min_q = check_coord_i32(y_min_i)?;
    let y_max_q = check_coord_i32(y_max_i)?;

    let bounds = Aabb2Q::from_points(&hull_uv).ok_or(BakeError::InvalidConfig { reason: "empty carved 3D prism" })?;
    let obs_aabb = AabbQ {
        min: QPoint::new(bounds.min.0, y_min_q, check_coord_i32(-i64::from(bounds.max.1))?),
        max: QPoint::new(bounds.max.0, y_max_q, check_coord_i32(-i64::from(bounds.min.1))?),
    };
    if let Some(mb) = map_bounds
        && !aabb_intersects_3d(obs_aabb, mb)
    {
        return Ok(None);
    }

    let m = hull_uv.len();
    let mut tris = Vec::with_capacity(4 * m - 4);
    let top_p = |i: usize| {
        let (u, v) = hull_uv[i];
        QPoint::new(u, y_max_q, -v)
    };
    let bot_p = |i: usize| {
        let (u, v) = hull_uv[i];
        QPoint::new(u, y_min_q, -v)
    };
    // Top cap (+Y normal) and bottom cap (-Y normal) for CCW polygon in (X, -Z).
    for i in 1..(m - 1) {
        if let Some(t) = make_obstacle_tri([top_p(0), top_p(i), top_p(i + 1)]) {
            tris.push(t);
        }
        if let Some(t) = make_obstacle_tri([bot_p(0), bot_p(i + 1), bot_p(i)]) {
            tris.push(t);
        }
    }
    // Outward side walls.
    for i in 0..m {
        let j = (i + 1) % m;
        let bi = bot_p(i);
        let bj = bot_p(j);
        let tj = top_p(j);
        let ti = top_p(i);
        if let Some(t) = make_obstacle_tri([bi, bj, tj]) {
            tris.push(t);
        }
        if let Some(t) = make_obstacle_tri([bi, tj, ti]) {
            tris.push(t);
        }
    }
    Ok(Some(tris))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::QUANTUM_METERS;

    fn point_in_ccw_poly_f64(p: (f64, f64), poly: &[(i32, i32)], q: Quantizer, v_flip: bool) -> bool {
        let qpu = f64::from(q.quanta_per_unit());
        let o = q.origin();
        let px = (p.0 - f64::from(o.x)) * qpu;
        let py = if v_flip { (-p.1 + f64::from(o.z)) * qpu } else { (p.1 - f64::from(o.y)) * qpu };
        for i in 0..poly.len() {
            let a = (f64::from(poly[i].0), f64::from(poly[i].1));
            let b = (f64::from(poly[(i + 1) % poly.len()].0), f64::from(poly[(i + 1) % poly.len()].1));
            if (b.0 - a.0) * (py - a.1) - (b.1 - a.1) * (px - a.0) < -1.0e-6 {
                return false;
            }
        }
        true
    }

    #[test]
    fn disc_hull_strictly_contains_grown_circle_across_radii() {
        let q = Quantizer::new(efeengine_core::math::Vec3::new(0.13, -0.27, 0.0), QUANTUM_METERS).unwrap();
        for &(r, c) in &[(0.0, 0.0), (0.01, 0.0), (0.35, 0.15), (1.0, 0.5), (5.0, 0.25), (12.0, 0.0)] {
            let center = Vec2::new(1.234, -2.567);
            let poly = obstacle_ring_2d(ObstacleShape::Disc2 { center, radius: r }, c, q).unwrap();
            assert!(poly.len() >= 3);
            if r + c >= 0.1 {
                assert!(poly.len() >= 16, "r={r} c={c} yielded only {} corners", poly.len());
            }
            let total = f64::from(r) + f64::from(c);
            for k in 0..360 {
                let a = (k as f64) * PI / 180.0;
                let p = (f64::from(center.x) + total * libm::cos(a), f64::from(center.y) + total * libm::sin(a));
                assert!(point_in_ccw_poly_f64(p, &poly, q, false), "r={r} c={c} angle={k} fell outside hull");
            }
        }
    }

    #[test]
    fn box2_is_four_corners_and_contains_grown_box() {
        let q = Quantizer::meters();
        let center = Vec2::new(3.1, -1.7);
        let half = Vec2::new(0.8, 0.3);
        let angle = 0.63f32;
        let clearance = 0.25f32;
        let poly = obstacle_ring_2d(ObstacleShape::Box2 { center, half, angle }, clearance, q).unwrap();
        assert_eq!(poly.len(), 4);
        let (s, c) = libm::sincos(f64::from(angle));
        for sx in [-1.0f64, 1.0] {
            for sy in [-1.0f64, 1.0] {
                let lx = sx * f64::from(half.x);
                let ly = sy * f64::from(half.y);
                let wx = f64::from(center.x) + lx * c - ly * s;
                let wy = f64::from(center.y) + lx * s + ly * c;
                for k in 0..32 {
                    let a = (k as f64) * 2.0 * PI / 32.0;
                    let p = (wx + f64::from(clearance) * libm::cos(a), wy + f64::from(clearance) * libm::sin(a));
                    assert!(point_in_ccw_poly_f64(p, &poly, q, false), "box corner k={k} escaped");
                }
            }
        }
    }

    #[test]
    fn box3_axis_aligned_has_12_outward_non_walkable_triangles() {
        let q = Quantizer::meters();
        let tris = obstacle_to_ground_tris(
            ObstacleShape::Box3 {
                center: efeengine_core::math::Vec3::new(1.0, 0.5, 2.0),
                half: efeengine_core::math::Vec3::new(0.5, 0.5, 0.7),
                rotation: efeengine_core::math::Quat::IDENTITY,
            },
            0.1,
            q,
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(tris.len(), 12);
        let cx = i128::from((1.0 * 1024.0) as i32);
        let cy = i128::from((0.5 * 1024.0) as i32);
        let cz = i128::from((2.0 * 1024.0) as i32);
        for t in &tris {
            assert_eq!(t.role, SurfaceRole::Obstacle.code());
            assert_eq!(t.flags, SourceFlags::NONE.0);
            assert!(!t.walkable);
            let n = t.normal_i128();
            let mx = (i128::from(t.a.x) + i128::from(t.b.x) + i128::from(t.c.x)) / 3;
            let my = (i128::from(t.a.y) + i128::from(t.b.y) + i128::from(t.c.y)) / 3;
            let mz = (i128::from(t.a.z) + i128::from(t.b.z) + i128::from(t.c.z)) / 3;
            let dot = n.0 * (mx - cx) + n.1 * (my - cy) + n.2 * (mz - cz);
            assert!(dot > 0, "triangle normal points inward: {t:?} n={n:?}");
        }
    }

    #[test]
    fn tilted_thin_box3_prism_contains_grown_projection() {
        let q = Quantizer::meters();
        let center = efeengine_core::math::Vec3::new(0.2, 0.5, -0.3);
        let half = efeengine_core::math::Vec3::new(0.02, 1.0, 0.8);
        let rot = efeengine_core::math::Quat::from_euler(efeengine_core::math::EulerRot::XYZ, 0.7, 0.5, 0.4);
        let clearance = 0.3f32;
        let tris = obstacle_to_ground_tris(ObstacleShape::Box3 { center, half, rotation: rot }, clearance, q, None).unwrap().unwrap();
        assert!(tris.len() >= 12);
        // Extract unique top-cap (u, v) = (x, -z) hull vertices.
        let max_y = tris.iter().flat_map(|t| [t.a.y, t.b.y, t.c.y]).max().unwrap();
        let mut top_uv: Vec<(i64, i64)> =
            tris.iter().flat_map(|t| [t.a, t.b, t.c]).filter(|p| p.y == max_y).map(|p| (i64::from(p.x), -i64::from(p.z))).collect();
        top_uv = convex_hull_ccw(top_uv);
        let poly_i32: Vec<(i32, i32)> = top_uv.into_iter().map(|(u, v)| (u as i32, v as i32)).collect();
        for sx in [-half.x, half.x] {
            for sy in [-half.y, half.y] {
                for sz in [-half.z, half.z] {
                    let wp = center + rot * efeengine_core::math::Vec3::new(sx, sy, sz);
                    for k in 0..32 {
                        let a = (k as f64) * 2.0 * PI / 32.0;
                        let p =
                            (f64::from(wp.x) + f64::from(clearance) * libm::cos(a), f64::from(wp.z) + f64::from(clearance) * libm::sin(a));
                        assert!(point_in_ccw_poly_f64(p, &poly_i32, q, true), "tilted corner escaped k={k}");
                    }
                }
            }
        }
    }
}
