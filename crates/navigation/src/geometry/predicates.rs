//! Exact integer orientation, convexity and segment-intersection predicates.

use crate::units::{MAX_VERTICES_PER_REGION, NavMode, Q2Point, QPoint};

/// Twice the signed area of triangle `(a, b, c)`.
///
/// Positive when `c` lies strictly to the left of directed edge `a -> b`,
/// negative when to the right, and zero when collinear.
pub const fn orient2d_i32(a: (i32, i32), b: (i32, i32), c: (i32, i32)) -> i128 {
    let abx = b.0 as i128 - a.0 as i128;
    let aby = b.1 as i128 - a.1 as i128;
    let acx = c.0 as i128 - a.0 as i128;
    let acy = c.1 as i128 - a.1 as i128;
    abx * acy - aby * acx
}

/// Twice the signed area of triangle `(a, b, c)` in 64-bit integer coordinates.
pub const fn orient2d_i64(a: (i64, i64), b: (i64, i64), c: (i64, i64)) -> i128 {
    let abx = b.0 as i128 - a.0 as i128;
    let aby = b.1 as i128 - a.1 as i128;
    let acx = c.0 as i128 - a.0 as i128;
    let acy = c.1 as i128 - a.1 as i128;
    abx * acy - aby * acx
}

/// Orientation test in the mode's navigation plane (`XY` for 2D, `(x, -z)` for 3D).
pub const fn orient2d_plane(mode: NavMode, a: QPoint, b: QPoint, c: QPoint) -> i128 {
    orient2d_i32(a.plane(mode), b.plane(mode), c.plane(mode))
}

/// Orientation test in the mode's navigation plane for doubled-quantum points.
pub const fn orient2d_plane_q2(mode: NavMode, a: Q2Point, b: Q2Point, c: Q2Point) -> i128 {
    orient2d_i64(a.plane(mode), b.plane(mode), c.plane(mode))
}

/// Round-half-away-from-zero integer division for `den > 0`.
pub const fn div_round_nearest_i128(num: i128, den: i128) -> i128 {
    let half = den / 2;
    if num >= 0 { (num + half) / den } else { (num - half) / den }
}

/// Returns `true` when `p` lies on closed segment `[a, b]`.
pub const fn on_segment_i64(a: (i64, i64), b: (i64, i64), p: (i64, i64)) -> bool {
    if orient2d_i64(a, b, p) != 0 {
        return false;
    }
    let min_x = if a.0 < b.0 { a.0 } else { b.0 };
    let max_x = if a.0 > b.0 { a.0 } else { b.0 };
    let min_y = if a.1 < b.1 { a.1 } else { b.1 };
    let max_y = if a.1 > b.1 { a.1 } else { b.1 };
    p.0 >= min_x && p.0 <= max_x && p.1 >= min_y && p.1 <= max_y
}

/// Returns `true` when closed segments `[a, b]` and `[c, d]` share at least one point.
pub const fn segments_intersect_closed_i64(a: (i64, i64), b: (i64, i64), c: (i64, i64), d: (i64, i64)) -> bool {
    let o1 = orient2d_i64(a, b, c);
    let o2 = orient2d_i64(a, b, d);
    let o3 = orient2d_i64(c, d, a);
    let o4 = orient2d_i64(c, d, b);

    if (o1 > 0 && o2 < 0 || o1 < 0 && o2 > 0) && (o3 > 0 && o4 < 0 || o3 < 0 && o4 > 0) {
        return true;
    }
    (o1 == 0 && on_segment_i64(a, b, c))
        || (o2 == 0 && on_segment_i64(a, b, d))
        || (o3 == 0 && on_segment_i64(c, d, a))
        || (o4 == 0 && on_segment_i64(c, d, b))
}

/// Alias used by corridor validation to check that a smoothed segment crosses a portal.
pub const fn segment_crosses_portal_closed(mode: NavMode, p0: QPoint, p1: QPoint, right: QPoint, left: QPoint) -> bool {
    let a = p0.plane(mode);
    let b = p1.plane(mode);
    let c = right.plane(mode);
    let d = left.plane(mode);
    segments_intersect_closed_i64((a.0 as i64, a.1 as i64), (b.0 as i64, b.1 as i64), (c.0 as i64, c.1 as i64), (d.0 as i64, d.1 as i64))
}

/// Returns `true` when `p` lies inside or on the boundary of a CCW convex polygon in the plane.
pub fn point_in_convex_ccw_plane(mode: NavMode, verts: &[QPoint], p: QPoint) -> bool {
    if verts.len() < 3 {
        return false;
    }
    let pp = p.plane(mode);
    for i in 0..verts.len() {
        let a = verts[i].plane(mode);
        let b = verts[(i + 1) % verts.len()].plane(mode);
        if orient2d_i32(a, b, pp) < 0 {
            return false;
        }
    }
    true
}

/// Result of checking a polygon ring for convexity, CCW winding and self-intersections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolygonCheck {
    Valid,
    InvalidCount,
    SelfIntersecting,
    NonConvexOrCw,
}

/// Validate that `verts` forms a simple CCW convex polygon with positive area in the active plane.
///
/// Collinear intermediate vertices along an edge are permitted (for T-junction portals) as long
/// as at least three strictly convex turns exist, no edges fold back, and no non-adjacent edges
/// intersect (which rejects bow-tie and self-intersecting star rings).
pub fn validate_convex_ccw_plane(mode: NavMode, verts: &[QPoint]) -> PolygonCheck {
    let n = verts.len();
    if !(3..=MAX_VERTICES_PER_REGION).contains(&n) {
        return PolygonCheck::InvalidCount;
    }
    // Reject duplicate vertices anywhere in the plane projection.
    for i in 0..n {
        let pi = verts[i].plane(mode);
        for v in &verts[(i + 1)..] {
            if pi == v.plane(mode) {
                return PolygonCheck::NonConvexOrCw;
            }
        }
    }
    // Reject any intersection between non-adjacent edges (catches bow-ties and overlapping rings).
    for i in 0..n {
        let i_next = (i + 1) % n;
        let a = verts[i].plane(mode);
        let b = verts[i_next].plane(mode);
        let a64 = (a.0 as i64, a.1 as i64);
        let b64 = (b.0 as i64, b.1 as i64);
        for j in (i + 1)..n {
            let j_next = (j + 1) % n;
            if j == i_next || j_next == i {
                continue;
            }
            let c = verts[j].plane(mode);
            let d = verts[j_next].plane(mode);
            if segments_intersect_closed_i64(a64, b64, (c.0 as i64, c.1 as i64), (d.0 as i64, d.1 as i64)) {
                return PolygonCheck::SelfIntersecting;
            }
        }
    }
    // Check signed area > 0 and all turns >= 0 (with at least 3 strict left turns).
    let mut strict_turns = 0usize;
    let mut area2 = 0i128;
    let p0 = verts[0].plane(mode);
    for i in 0..n {
        let a = verts[i].plane(mode);
        let b = verts[(i + 1) % n].plane(mode);
        let c = verts[(i + 2) % n].plane(mode);
        let o = orient2d_i32(a, b, c);
        if o < 0 {
            return PolygonCheck::NonConvexOrCw;
        }
        if o == 0 {
            // Ensure collinear continuation moves forward rather than folding back onto itself.
            let abx = b.0 as i128 - a.0 as i128;
            let aby = b.1 as i128 - a.1 as i128;
            let bcx = c.0 as i128 - b.0 as i128;
            let bcy = c.1 as i128 - b.1 as i128;
            if abx * bcx + aby * bcy <= 0 {
                return PolygonCheck::SelfIntersecting;
            }
        } else {
            strict_turns += 1;
        }
        if i >= 1 && i + 1 < n {
            area2 += orient2d_i32(p0, a, b);
        }
    }
    if area2 <= 0 || strict_turns < 3 {
        return PolygonCheck::NonConvexOrCw;
    }
    PolygonCheck::Valid
}

/// Returns `true` when directed portal `(right -> left)` lies on CCW polygon edge `(a -> b)` with
/// positive length and matching orientation.
pub const fn segment_on_directed_edge_ccw(a: (i32, i32), b: (i32, i32), right: (i32, i32), left: (i32, i32)) -> bool {
    if right.0 == left.0 && right.1 == left.1 {
        return false;
    }
    let a64 = (a.0 as i64, a.1 as i64);
    let b64 = (b.0 as i64, b.1 as i64);
    let r64 = (right.0 as i64, right.1 as i64);
    let l64 = (left.0 as i64, left.1 as i64);
    if !on_segment_i64(a64, b64, r64) || !on_segment_i64(a64, b64, l64) {
        return false;
    }
    let ex = b.0 as i128 - a.0 as i128;
    let ey = b.1 as i128 - a.1 as i128;
    let px = left.0 as i128 - right.0 as i128;
    let py = left.1 as i128 - right.1 as i128;
    ex * px + ey * py > 0
}

/// Compute the plane intersection of non-parallel segments `[a, b]` and `[c, d]`, rounded to `i32`.
///
/// Returns `None` if segments are parallel or do not intersect.
pub const fn intersect_segments_rounded(a: (i32, i32), b: (i32, i32), c: (i32, i32), d: (i32, i32)) -> Option<(i32, i32)> {
    let r_x = b.0 as i128 - a.0 as i128;
    let r_y = b.1 as i128 - a.1 as i128;
    let s_x = d.0 as i128 - c.0 as i128;
    let s_y = d.1 as i128 - c.1 as i128;
    let den = r_x * s_y - r_y * s_x;
    if den == 0 {
        return None;
    }
    let ca_x = c.0 as i128 - a.0 as i128;
    let ca_y = c.1 as i128 - a.1 as i128;
    let num_t = ca_x * s_y - ca_y * s_x;
    let num_u = ca_x * r_y - ca_y * r_x;
    let (den_pos, t_pos, u_pos) = if den > 0 { (den, num_t, num_u) } else { (-den, -num_t, -num_u) };
    if t_pos < 0 || t_pos > den_pos || u_pos < 0 || u_pos > den_pos {
        return None;
    }
    let x = a.0 as i128 + div_round_nearest_i128(t_pos * r_x, den_pos);
    let y = a.1 as i128 + div_round_nearest_i128(t_pos * r_y, den_pos);
    Some((x as i32, y as i32))
}
