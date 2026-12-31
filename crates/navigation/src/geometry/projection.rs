//! Exact integer projections onto segments, convex polygons and surface intervals.

use crate::geometry::distance::{dist_sq_2d_i128, dist_sq_qpoint};
use crate::geometry::predicates::{div_round_nearest_i128, orient2d_i32, orient2d_plane};
use crate::units::{NavMode, QPoint};

/// Closest integer point on closed 2D segment `[a, b]` to `p`.
pub const fn closest_point_on_segment_2d(a: (i32, i32), b: (i32, i32), p: (i32, i32)) -> (i32, i32) {
    let abx = b.0 as i128 - a.0 as i128;
    let aby = b.1 as i128 - a.1 as i128;
    let len_sq = abx * abx + aby * aby;
    if len_sq == 0 {
        return a;
    }
    let apx = p.0 as i128 - a.0 as i128;
    let apy = p.1 as i128 - a.1 as i128;
    let dot = apx * abx + apy * aby;
    if dot <= 0 {
        return a;
    }
    if dot >= len_sq {
        return b;
    }
    let x = a.0 as i128 + div_round_nearest_i128(dot * abx, len_sq);
    let y = a.1 as i128 + div_round_nearest_i128(dot * aby, len_sq);
    (x as i32, y as i32)
}

/// Closest integer point on closed 3D segment `[a, b]` to `p`.
pub const fn closest_point_on_segment_3d(a: QPoint, b: QPoint, p: QPoint) -> QPoint {
    let abx = b.x as i128 - a.x as i128;
    let aby = b.y as i128 - a.y as i128;
    let abz = b.z as i128 - a.z as i128;
    let len_sq = abx * abx + aby * aby + abz * abz;
    if len_sq == 0 {
        return a;
    }
    let apx = p.x as i128 - a.x as i128;
    let apy = p.y as i128 - a.y as i128;
    let apz = p.z as i128 - a.z as i128;
    let dot = apx * abx + apy * aby + apz * abz;
    if dot <= 0 {
        return a;
    }
    if dot >= len_sq {
        return b;
    }
    let x = a.x as i128 + div_round_nearest_i128(dot * abx, len_sq);
    let y = a.y as i128 + div_round_nearest_i128(dot * aby, len_sq);
    let z = a.z as i128 + div_round_nearest_i128(dot * abz, len_sq);
    QPoint::new(x as i32, y as i32, z as i32)
}

/// Closest point on a CCW convex 2D polygon (`TopDown2D`) to `p`.
pub fn closest_point_on_convex_2d(mode: NavMode, verts: &[QPoint], p: QPoint) -> Option<QPoint> {
    if verts.len() < 3 {
        return None;
    }
    let pp = p.plane(mode);
    let mut inside = true;
    for i in 0..verts.len() {
        let a = verts[i].plane(mode);
        let b = verts[(i + 1) % verts.len()].plane(mode);
        if orient2d_i32(a, b, pp) < 0 {
            inside = false;
            break;
        }
    }
    if inside {
        return Some(QPoint::from_plane_height(mode, pp.0, pp.1, 0));
    }
    let pp64 = (pp.0 as i64, pp.1 as i64);
    let mut best = verts[0].plane(mode);
    let mut best_d2 = u128::MAX;
    for i in 0..verts.len() {
        let a = verts[i].plane(mode);
        let b = verts[(i + 1) % verts.len()].plane(mode);
        let c = closest_point_on_segment_2d(a, b, pp);
        let d2 = dist_sq_2d_i128((c.0 as i64, c.1 as i64), pp64);
        if d2 < best_d2 {
            best_d2 = d2;
            best = c;
        }
    }
    Some(QPoint::from_plane_height(mode, best.0, best.1, 0))
}

/// Interpolate height `y` on the fan triangle of a 3D CCW convex polygon containing `p` in XZ.
///
/// Returns `None` if `p` lies outside the polygon's XZ footprint.
pub fn interpolate_height_on_convex_3d(verts: &[QPoint], p: QPoint) -> Option<i32> {
    if verts.len() < 3 {
        return None;
    }
    let a = verts[0];
    for i in 1..(verts.len() - 1) {
        let b = verts[i];
        let c = verts[i + 1];
        let area2 = orient2d_plane(NavMode::Ground3D, a, b, c);
        if area2 == 0 {
            // Degenerate fan triangle (from collinear edge vertices); skip unless `p` sits on it.
            continue;
        }
        let wb = orient2d_plane(NavMode::Ground3D, c, a, p);
        let wc = orient2d_plane(NavMode::Ground3D, a, b, p);
        let wa = orient2d_plane(NavMode::Ground3D, b, c, p);
        if wa >= 0 && wb >= 0 && wc >= 0 {
            let num = wa * a.y as i128 + wb * b.y as i128 + wc * c.y as i128;
            let y = div_round_nearest_i128(num, area2);
            let min_y = a.y.min(b.y).min(c.y) as i128;
            let max_y = a.y.max(b.y).max(c.y) as i128;
            return Some(y.clamp(min_y, max_y) as i32);
        }
    }
    None
}

/// Closest supported point on a 3D convex polygon surface to `p`.
///
/// If `p` projects vertically inside the polygon's XZ footprint, its foot point `(p.x, y, p.z)`
/// is returned when `y` lies within `[p.y - down, p.y + up]`; otherwise boundary edges are tested
/// against the supplied horizontal and vertical extents.
pub fn closest_point_on_convex_3d(verts: &[QPoint], p: QPoint, h_ext: i64, up: i64, down: i64) -> Option<QPoint> {
    if verts.len() < 3 {
        return None;
    }
    let h_sq = (h_ext as i128) * (h_ext as i128);
    let min_y = p.y as i64 - down;
    let max_y = p.y as i64 + up;

    if let Some(y) = interpolate_height_on_convex_3d(verts, p) {
        let yi = y as i64;
        if yi >= min_y && yi <= max_y {
            return Some(QPoint::new(p.x, y, p.z));
        }
        // Directly above or below the interior outside vertical bounds: still check edges in case
        // a steep slope intersects the caller's vertical band, rejecting flat layers out of range.
    }

    let mut best: Option<QPoint> = None;
    let mut best_d2 = u128::MAX;
    for i in 0..verts.len() {
        let a = verts[i];
        let b = verts[(i + 1) % verts.len()];
        let c = closest_point_on_segment_3d(a, b, p);
        let dx = c.x as i128 - p.x as i128;
        let dz = c.z as i128 - p.z as i128;
        let h_d2 = (dx * dx + dz * dz) as u128;
        if h_d2 > h_sq as u128 {
            continue;
        }
        let cy = c.y as i64;
        if cy < min_y || cy > max_y {
            continue;
        }
        let d2 = dist_sq_qpoint(NavMode::Ground3D, c, p);
        if d2 < best_d2 {
            best_d2 = d2;
            best = Some(c);
        }
    }
    best
}

/// Closest supported foot point on a `Platform2D` surface interval `[a, b]` within extents.
///
/// Setting `up = 0` performs downward-only grounding beneath an airborne actor.
pub fn closest_point_on_surface_interval(a: QPoint, b: QPoint, p: QPoint, h_ext: i64, up: i64, down: i64) -> Option<QPoint> {
    let min_x = a.x.min(b.x);
    let max_x = a.x.max(b.x);
    let min_y = p.y as i64 - down;
    let max_y = p.y as i64 + up;

    // First try vertical projection onto the interval when `p.x` is horizontally covered.
    if p.x >= min_x && p.x <= max_x && a.x != b.x {
        let dx_seg = b.x as i128 - a.x as i128;
        let dy_seg = b.y as i128 - a.y as i128;
        let t_num = p.x as i128 - a.x as i128;
        let (num, den) = if dx_seg > 0 { (t_num * dy_seg, dx_seg) } else { (-t_num * dy_seg, -dx_seg) };
        let y = (a.y as i128 + div_round_nearest_i128(num, den)).clamp(a.y.min(b.y) as i128, a.y.max(b.y) as i128) as i32;
        if (y as i64) >= min_y && (y as i64) <= max_y {
            return Some(QPoint::new(p.x, y, 0));
        }
    }

    // Otherwise clamp horizontally within the segment and verify both extents.
    let c2 = closest_point_on_segment_2d((a.x, a.y), (b.x, b.y), (p.x, p.y));
    let dx = (c2.0 as i64 - p.x as i64).abs();
    if dx <= h_ext && (c2.1 as i64) >= min_y && (c2.1 as i64) <= max_y { Some(QPoint::new(c2.0, c2.1, 0)) } else { None }
}
