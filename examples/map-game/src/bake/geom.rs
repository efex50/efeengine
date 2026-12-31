//! Basic 2D geometry helpers in `f64` world units and exact `i64`/`i128` grid arithmetic.

/// Integer quantization scale shared with the packed binary format (`1_000` grid units = 1 world
/// unit ≈ 10 m at the equator, strictly injective in `f32` across `[-2048, +2048]`).
pub const GRID_SCALE: f64 = crate::map::PACK_SCALE as f64;

/// Quantizes a world point to the exact integer grid.
pub fn quantize(p: [f64; 2]) -> [i64; 2] {
    [(p[0] * GRID_SCALE).round() as i64, (p[1] * GRID_SCALE).round() as i64]
}

/// Converts a quantized integer grid point back to world units.
pub fn dequantize(p: [i64; 2]) -> [f64; 2] {
    [p[0] as f64 / GRID_SCALE, p[1] as f64 / GRID_SCALE]
}

/// Exact twice-signed triangle area on integer coordinates (`> 0` is counter-clockwise).
pub fn orient2d_i(a: [i64; 2], b: [i64; 2], c: [i64; 2]) -> i128 {
    let abx = (b[0] - a[0]) as i128;
    let aby = (b[1] - a[1]) as i128;
    let acx = (c[0] - a[0]) as i128;
    let acy = (c[1] - a[1]) as i128;
    abx * acy - aby * acx
}

/// Twice-signed area of an integer ring.
pub fn signed_area2_i(ring: &[[i64; 2]]) -> i128 {
    if ring.len() < 3 {
        return 0;
    }
    let mut sum = 0_i128;
    let n = ring.len();
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        sum += a[0] as i128 * b[1] as i128 - b[0] as i128 * a[1] as i128;
    }
    sum
}

/// Signed area of a polygon ring in world units squared (`> 0` is counter-clockwise).
pub fn signed_area(ring: &[[f64; 2]]) -> f64 {
    if ring.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    let n = ring.len();
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    0.5 * sum
}

/// Twice-signed area of a triangle in `f64`.
pub fn tri_cross_f64(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Squared Euclidean distance between two points.
pub fn dist_sq(a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    dx * dx + dy * dy
}

/// Squared distance from point `p` to segment `a..b`.
pub fn point_to_seg_dist_sq(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let vx = b[0] - a[0];
    let vy = b[1] - a[1];
    let len_sq = vx * vx + vy * vy;
    if len_sq <= 1e-24 {
        return dist_sq(p, a);
    }
    let t = (((p[0] - a[0]) * vx + (p[1] - a[1]) * vy) / len_sq).clamp(0.0, 1.0);
    let proj = [a[0] + t * vx, a[1] + t * vy];
    dist_sq(p, proj)
}

/// Total Euclidean length of a polyline.
pub fn polyline_length(pts: &[[f64; 2]]) -> f64 {
    pts.windows(2).map(|w| dist_sq(w[0], w[1]).sqrt()).sum()
}

/// Axis-aligned bounding box `[min_x, min_y, max_x, max_y]`.
pub fn bbox_of(pts: &[[f64; 2]]) -> Option<[f64; 4]> {
    let &first = pts.first()?;
    let mut bb = [first[0], first[1], first[0], first[1]];
    for &p in &pts[1..] {
        bb[0] = bb[0].min(p[0]);
        bb[1] = bb[1].min(p[1]);
        bb[2] = bb[2].max(p[0]);
        bb[3] = bb[3].max(p[1]);
    }
    Some(bb)
}

/// Axis-aligned bounding box for integer grid points `[min_x, min_y, max_x, max_y]`.
pub fn seg_bbox_i(a: [i64; 2], b: [i64; 2]) -> [i64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]
}

/// True when two integer bounding boxes overlap or touch.
pub fn bboxes_overlap_i(a: [i64; 4], b: [i64; 4]) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

/// True when `p` lies strictly between `a` and `b` on the same line.
pub fn point_on_seg_strict_i(p: [i64; 2], a: [i64; 2], b: [i64; 2]) -> bool {
    if p == a || p == b || orient2d_i(a, b, p) != 0 {
        return false;
    }
    p[0] >= a[0].min(b[0]) && p[0] <= a[0].max(b[0]) && p[1] >= a[1].min(b[1]) && p[1] <= a[1].max(b[1])
}

/// Computes the rounded integer intersection point of two properly crossing integer segments.
/// Returns `None` if they do not cross strictly in both interiors.
pub fn proper_intersection_rounded_i(a: [i64; 2], b: [i64; 2], c: [i64; 2], d: [i64; 2]) -> Option<[i64; 2]> {
    let o1 = orient2d_i(a, b, c);
    let o2 = orient2d_i(a, b, d);
    let o3 = orient2d_i(c, d, a);
    let o4 = orient2d_i(c, d, b);
    let cross_ab = (o1 > 0 && o2 < 0) || (o1 < 0 && o2 > 0);
    let cross_cd = (o3 > 0 && o4 < 0) || (o3 < 0 && o4 > 0);
    if !(cross_ab && cross_cd) {
        return None;
    }
    let rx = (b[0] - a[0]) as i128;
    let ry = (b[1] - a[1]) as i128;
    let sx = (d[0] - c[0]) as i128;
    let sy = (d[1] - c[1]) as i128;
    let denom = rx * sy - ry * sx;
    if denom == 0 {
        return None;
    }
    let qpx = (c[0] - a[0]) as i128;
    let qpy = (c[1] - a[1]) as i128;
    let num = qpx * sy - qpy * sx;
    let (num, denom) = if denom < 0 { (-num, -denom) } else { (num, denom) };
    let px = a[0] as i128 + div_round_i128(rx * num, denom);
    let py = a[1] as i128 + div_round_i128(ry * num, denom);
    Some([px as i64, py as i64])
}

/// Rounds `num / den` (`den > 0`) to nearest integer, half away from zero.
fn div_round_i128(num: i128, den: i128) -> i128 {
    let half = den / 2;
    if num >= 0 { (num + half) / den } else { (num - half) / den }
}

/// True when `p` lies inside or on the boundary of triangle `(a, b, c)` (any winding).
pub fn point_in_triangle_inclusive_i(p: [i64; 2], a: [i64; 2], b: [i64; 2], c: [i64; 2]) -> bool {
    let area2 = orient2d_i(a, b, c);
    if area2 == 0 {
        return point_on_seg_inclusive_i(p, a, b) || point_on_seg_inclusive_i(p, b, c) || point_on_seg_inclusive_i(p, c, a);
    }
    let o1 = orient2d_i(a, b, p);
    let o2 = orient2d_i(b, c, p);
    let o3 = orient2d_i(c, a, p);
    if area2 > 0 { o1 >= 0 && o2 >= 0 && o3 >= 0 } else { o1 <= 0 && o2 <= 0 && o3 <= 0 }
}

/// True when `p` lies on the closed segment `a..b`.
pub fn point_on_seg_inclusive_i(p: [i64; 2], a: [i64; 2], b: [i64; 2]) -> bool {
    orient2d_i(a, b, p) == 0 && p[0] >= a[0].min(b[0]) && p[0] <= a[0].max(b[0]) && p[1] >= a[1].min(b[1]) && p[1] <= a[1].max(b[1])
}

/// True when segments `a..b` and `c..d` share an interior crossing point (exact integer test).
pub fn segs_intersect_strict_i(a: [i64; 2], b: [i64; 2], c: [i64; 2], d: [i64; 2]) -> bool {
    let o1 = orient2d_i(a, b, c);
    let o2 = orient2d_i(a, b, d);
    let o3 = orient2d_i(c, d, a);
    let o4 = orient2d_i(c, d, b);
    let cross_ab = (o1 > 0 && o2 < 0) || (o1 < 0 && o2 > 0);
    let cross_cd = (o3 > 0 && o4 < 0) || (o3 < 0 && o4 > 0);
    cross_ab && cross_cd
}

/// Quantizes a closed ring, drops consecutive duplicates and zero-area spikes, and discards empty rings.
pub fn clean_ring_i(raw: &[[f64; 2]]) -> Option<Vec<[i64; 2]>> {
    let mut ring: Vec<[i64; 2]> = Vec::with_capacity(raw.len());
    for &p in raw {
        let q = quantize(p);
        if ring.last() != Some(&q) {
            ring.push(q);
        }
    }
    while ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    // Iteratively drop zero-area backtracks (a -> b -> a).
    let mut changed = true;
    while changed && ring.len() >= 3 {
        changed = false;
        let mut out: Vec<[i64; 2]> = Vec::with_capacity(ring.len());
        let n = ring.len();
        for i in 0..n {
            let prev = if let Some(&p) = out.last() { p } else { ring[n - 1] };
            let cur = ring[i];
            let next = ring[(i + 1) % n];
            if cur == prev || prev == next {
                changed = true;
                continue;
            }
            out.push(cur);
        }
        ring = out;
        while ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
    }
    if ring.len() < 3 || signed_area2_i(&ring) == 0 {
        return None;
    }
    Some(ring)
}

/// True when `p` lies inside or on the boundary of triangle `(a, b, c)` in `f64`.
pub fn point_in_tri_f64(p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
    let o1 = tri_cross_f64(a, b, p);
    let o2 = tri_cross_f64(b, c, p);
    let o3 = tri_cross_f64(c, a, p);
    let has_neg = o1 < -1e-12 || o2 < -1e-12 || o3 < -1e-12;
    let has_pos = o1 > 1e-12 || o2 > 1e-12 || o3 > 1e-12;
    !(has_neg && has_pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_intersections_and_point_tests() {
        let a = [0, 0];
        let b = [100, 100];
        let c = [0, 100];
        let d = [100, 0];
        assert_eq!(proper_intersection_rounded_i(a, b, c, d), Some([50, 50]));
        assert!(point_on_seg_strict_i([50, 50], a, b));
        assert!(!point_on_seg_strict_i([0, 0], a, b));
        assert!(point_in_triangle_inclusive_i([20, 10], [0, 0], [100, 0], [0, 100]));
        assert!(!point_in_triangle_inclusive_i([80, 80], [0, 0], [100, 0], [0, 100]));
    }

    #[test]
    fn clean_ring_removes_duplicates_and_spikes() {
        let ring = clean_ring_i(&[[0.0, 0.0], [0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]]).unwrap();
        assert_eq!(ring.len(), 4);
        assert!(signed_area2_i(&ring) > 0);
    }
}
