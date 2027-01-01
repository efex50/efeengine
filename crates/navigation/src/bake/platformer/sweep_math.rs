//! Low-level exact 2D Minkowski vertical-capsule sweep and segment/convex overlap helpers.

#[derive(Clone, Copy, Debug)]
pub(super) struct LocalHit {
    pub toi: f64,
    pub normal: (f64, f64),
    pub witness: (f64, f64),
    pub penetrating: bool,
}

/// Exact swept vertical capsule (`p0`, spine length `s`, radius `r_eff`) along `d` vs segment `[a, b]`.
/// Reduces via Minkowski difference `[a, b] (+) [(0, -s), (0, 0)]` to a circle sweep against a
/// CCW parallelogram (or vertical/degenerate segment).
pub(super) fn sweep_capsule_vs_segment(
    p0: (f64, f64),
    spine: f64,
    d: (f64, f64),
    r_eff: f64,
    a: (f64, f64),
    b: (f64, f64),
) -> Option<LocalHit> {
    let mut mink = [(0.0, 0.0); 4];
    let count = build_minkowski_verts(a, b, spine, &mut mink);
    let verts = &mink[..count];

    let (closest, dist_sq) = closest_point_on_poly_or_seg(p0, verts);
    let r_sq = r_eff * r_eff;
    let eps = 1.0e-9;

    if dist_sq <= (r_eff + eps) * (r_eff + eps) {
        let normal = if dist_sq > 1.0e-24 {
            let len = libm::sqrt(dist_sq);
            ((p0.0 - closest.0) / len, (p0.1 - closest.1) / len)
        } else {
            // Exactly on segment/interior: push along upward segment normal or opposing motion.
            seg_normal_toward(a, b, d)
        };
        let approaching = normal.0 * d.0 + normal.1 * d.1 < -1.0e-12;
        let strictly_inside = dist_sq < (r_eff - 1.0e-7).max(0.0).powi(2);
        if approaching || strictly_inside {
            let witness = closest_point_on_segment(a, b, (p0.0, p0.1 + spine * 0.5));
            let witness = closest_point_between_vertical_and_seg(p0, spine, a, b, witness);
            return Some(LocalHit { toi: 0.0, normal, witness, penetrating: strictly_inside });
        }
        return None;
    }

    if d.0 == 0.0 && d.1 == 0.0 {
        return None;
    }

    let mut best_t = f64::INFINITY;
    let mut best_n = (0.0, 1.0);

    // 1. Test edges offset outward by `r_eff`.
    if count == 2 {
        let (va, vb) = (verts[0], verts[1]);
        let ex = vb.0 - va.0;
        let ey = vb.1 - va.1;
        let len = libm::sqrt(ex * ex + ey * ey);
        if len > 1.0e-12 {
            for sign in [1.0, -1.0] {
                let n = (sign * ey / len, -sign * ex / len);
                test_offset_edge(p0, d, va, vb, n, r_eff, &mut best_t, &mut best_n);
            }
        }
    } else if count >= 3 {
        for i in 0..count {
            let va = verts[i];
            let vb = verts[(i + 1) % count];
            let ex = vb.0 - va.0;
            let ey = vb.1 - va.1;
            let len = libm::sqrt(ex * ex + ey * ey);
            if len > 1.0e-12 {
                // CCW winding => outward normal is (ey, -ex) / len.
                let n = (ey / len, -ex / len);
                test_offset_edge(p0, d, va, vb, n, r_eff, &mut best_t, &mut best_n);
            }
        }
    }

    // 2. Test vertex caps (disks of radius `r_eff`).
    let a_q = d.0 * d.0 + d.1 * d.1;
    if a_q > 0.0 {
        for &v in verts {
            let ox = p0.0 - v.0;
            let oy = p0.1 - v.1;
            let b_q = ox * d.0 + oy * d.1;
            if b_q >= 0.0 {
                continue;
            }
            let c_q = ox * ox + oy * oy - r_sq;
            let disc = b_q * b_q - a_q * c_q;
            if disc >= 0.0 {
                let t = ((-b_q - libm::sqrt(disc)) / a_q).max(0.0);
                if t <= 1.0 && t < best_t {
                    let qx = p0.0 + t * d.0 - v.0;
                    let qy = p0.1 + t * d.1 - v.1;
                    let len = libm::sqrt(qx * qx + qy * qy);
                    if len > 1.0e-12 {
                        best_t = t;
                        best_n = (qx / len, qy / len);
                    }
                }
            }
        }
    }

    if best_t <= 1.0 {
        let p_hit = (p0.0 + best_t * d.0, p0.1 + best_t * d.1);
        let fallback = closest_point_on_segment(a, b, p_hit);
        let witness = closest_point_between_vertical_and_seg(p_hit, spine, a, b, fallback);
        Some(LocalHit { toi: best_t, normal: best_n, witness, penetrating: false })
    } else {
        None
    }
}

fn test_offset_edge(
    p0: (f64, f64),
    d: (f64, f64),
    va: (f64, f64),
    vb: (f64, f64),
    n: (f64, f64),
    r_eff: f64,
    best_t: &mut f64,
    best_n: &mut (f64, f64),
) {
    let vn = n.0 * d.0 + n.1 * d.1;
    if vn >= 0.0 {
        return;
    }
    let s0 = n.0 * (p0.0 - va.0) + n.1 * (p0.1 - va.1) - r_eff;
    if s0 < -1.0e-9 {
        return;
    }
    let t = (s0 / (-vn)).max(0.0);
    if t > 1.0 || t >= *best_t {
        return;
    }
    let qx = p0.0 + t * d.0 - n.0 * r_eff;
    let qy = p0.1 + t * d.1 - n.1 * r_eff;
    let ex = vb.0 - va.0;
    let ey = vb.1 - va.1;
    let len_sq = ex * ex + ey * ey;
    let proj = (qx - va.0) * ex + (qy - va.1) * ey;
    if proj >= -1.0e-9 * len_sq && proj <= len_sq * (1.0 + 1.0e-9) {
        *best_t = t;
        *best_n = n;
    }
}

fn build_minkowski_verts(a: (f64, f64), b: (f64, f64), spine: f64, out: &mut [(f64, f64); 4]) -> usize {
    if spine <= 1.0e-12 {
        out[0] = a;
        out[1] = b;
        return 2;
    }
    let dx = b.0 - a.0;
    if dx.abs() <= 1.0e-12 {
        let min_y = a.1.min(b.1) - spine;
        let max_y = a.1.max(b.1);
        out[0] = (a.0, min_y);
        out[1] = (a.0, max_y);
        return 2;
    }
    let (l, r) = if a.x_lt(b) { (a, b) } else { (b, a) };
    // CCW parallelogram: l_bot -> r_bot -> r_top -> l_top
    out[0] = (l.0, l.1 - spine);
    out[1] = (r.0, r.1 - spine);
    out[2] = r;
    out[3] = l;
    4
}

trait TupleXLt {
    fn x_lt(self, other: Self) -> bool;
}
impl TupleXLt for (f64, f64) {
    fn x_lt(self, other: Self) -> bool {
        self.0 < other.0
    }
}

fn seg_normal_toward(a: (f64, f64), b: (f64, f64), d: (f64, f64)) -> (f64, f64) {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len = libm::sqrt(dx * dx + dy * dy);
    if len <= 1.0e-12 {
        return (0.0, 1.0);
    }
    let n = (-dy / len, dx / len);
    if n.0 * d.0 + n.1 * d.1 <= 0.0 { n } else { (-n.0, -n.1) }
}

pub(super) fn closest_point_on_segment(a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> (f64, f64) {
    let ex = b.0 - a.0;
    let ey = b.1 - a.1;
    let len_sq = ex * ex + ey * ey;
    if len_sq <= 1.0e-24 {
        return a;
    }
    let t = (((p.0 - a.0) * ex + (p.1 - a.1) * ey) / len_sq).clamp(0.0, 1.0);
    (a.0 + t * ex, a.1 + t * ey)
}

pub(super) fn closest_point_on_poly_or_seg(p: (f64, f64), verts: &[(f64, f64)]) -> ((f64, f64), f64) {
    if verts.len() >= 3 && point_in_convex_ccw(p, verts) {
        return (p, 0.0);
    }
    let mut best_c = verts[0];
    let mut best_d2 = f64::INFINITY;
    let edge_count = if verts.len() == 2 { 1 } else { verts.len() };
    for i in 0..edge_count {
        let c = closest_point_on_segment(verts[i], verts[(i + 1) % verts.len()], p);
        let dx = p.0 - c.0;
        let dy = p.1 - c.1;
        let d2 = dx * dx + dy * dy;
        if d2 < best_d2 {
            best_d2 = d2;
            best_c = c;
        }
    }
    (best_c, best_d2)
}

fn point_in_convex_ccw(p: (f64, f64), verts: &[(f64, f64)]) -> bool {
    let n = verts.len();
    for i in 0..n {
        let a = verts[i];
        let b = verts[(i + 1) % n];
        let cross = (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
        if cross < -1.0e-12 {
            return false;
        }
    }
    true
}

pub(super) fn point_strictly_in_convex_ccw(p: (f64, f64), verts: &[(f64, f64)], margin: f64) -> bool {
    let n = verts.len();
    for i in 0..n {
        let a = verts[i];
        let b = verts[(i + 1) % n];
        let ex = b.0 - a.0;
        let ey = b.1 - a.1;
        let len = libm::sqrt(ex * ex + ey * ey);
        if len <= 1.0e-12 {
            continue;
        }
        let cross = (ex * (p.1 - a.1) - ey * (p.0 - a.0)) / len;
        if cross <= margin {
            return false;
        }
    }
    true
}

fn closest_point_between_vertical_and_seg(p_bot: (f64, f64), spine: f64, a: (f64, f64), b: (f64, f64), fallback: (f64, f64)) -> (f64, f64) {
    let mut best = fallback;
    let mut best_d2 = f64::INFINITY;
    let p_top = (p_bot.0, p_bot.1 + spine);
    for sp in [p_bot, p_top] {
        let c = closest_point_on_segment(a, b, sp);
        let d2 = (sp.0 - c.0).powi(2) + (sp.1 - c.1).powi(2);
        if d2 < best_d2 {
            best_d2 = d2;
            best = c;
        }
    }
    for ep in [a, b] {
        let clamped_y = ep.1.clamp(p_bot.1, p_top.1);
        let d2 = (ep.0 - p_bot.0).powi(2) + (ep.1 - clamped_y).powi(2);
        if d2 < best_d2 {
            best_d2 = d2;
            best = ep;
        }
    }
    best
}

pub(super) fn segment_capsule_dist_sq(p_bot: (f64, f64), spine: f64, a: (f64, f64), b: (f64, f64)) -> f64 {
    let mut mink = [(0.0, 0.0); 4];
    let count = build_minkowski_verts(a, b, spine, &mut mink);
    closest_point_on_poly_or_seg(p_bot, &mink[..count]).1
}

pub(super) fn capsule_overlaps_convex(p_bot: (f64, f64), spine: f64, r_eff: f64, verts: &[(f64, f64)]) -> bool {
    let p_top = (p_bot.0, p_bot.1 + spine);
    if point_in_convex_ccw(p_bot, verts) || point_in_convex_ccw(p_top, verts) {
        return true;
    }
    let r_sq = r_eff.max(0.0) * r_eff.max(0.0);
    let n = verts.len();
    for i in 0..n {
        if segment_capsule_dist_sq(p_bot, spine, verts[i], verts[(i + 1) % n]) < r_sq {
            return true;
        }
    }
    false
}

pub(super) fn closest_point_on_convex_to_spine(p_bot: (f64, f64), spine: f64, verts: &[(f64, f64)]) -> (f64, f64) {
    let mut best = verts[0];
    let mut best_d2 = f64::INFINITY;
    let n = verts.len();
    for i in 0..n {
        let a = verts[i];
        let b = verts[(i + 1) % n];
        let c = closest_point_between_vertical_and_seg(p_bot, spine, a, b, a);
        let d2 = segment_capsule_dist_sq(p_bot, spine, c, c);
        if d2 < best_d2 {
            best_d2 = d2;
            best = c;
        }
    }
    best
}

pub(super) fn best_separation_normal_convex(p_bot: (f64, f64), spine: f64, verts: &[(f64, f64)]) -> (f64, f64) {
    let mid = (p_bot.0, p_bot.1 + spine * 0.5);
    let mut best_n = (0.0, 1.0);
    let mut best_pen = f64::INFINITY;
    let n = verts.len();
    for i in 0..n {
        let a = verts[i];
        let b = verts[(i + 1) % n];
        let ex = b.0 - a.0;
        let ey = b.1 - a.1;
        let len = libm::sqrt(ex * ex + ey * ey);
        if len <= 1.0e-12 {
            continue;
        }
        let normal = (ey / len, -ex / len);
        let signed = (mid.0 - a.0) * normal.0 + (mid.1 - a.1) * normal.1;
        let pen = (-signed).max(0.0);
        if pen < best_pen {
            best_pen = pen;
            best_n = normal;
        }
    }
    best_n
}

pub(super) fn segments_match_approx(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> bool {
    let tol = 1.0e-5;
    let near = |p: (f64, f64), q: (f64, f64)| (p.0 - q.0).abs() <= tol && (p.1 - q.1).abs() <= tol;
    (near(a, c) && near(b, d)) || (near(a, d) && near(b, c))
}

pub(super) fn is_own_supporting_poly(verts: &[(f64, f64)], foot_a: (f64, f64), foot_b: (f64, f64)) -> bool {
    let n = verts.len();
    for i in 0..n {
        if segments_match_approx(verts[i], verts[(i + 1) % n], foot_a, foot_b) {
            return true;
        }
    }
    false
}

/// Exact parameter interval `u in [0, 1]` where line `p0 -> p1` lies within distance `r` of `[a, b] (+) [0, -s]`.
pub(super) fn capsule_line_vs_segment_overlap_range(
    p0: (f64, f64),
    p1: (f64, f64),
    spine: f64,
    r: f64,
    a: (f64, f64),
    b: (f64, f64),
) -> Option<(f64, f64)> {
    let mut mink = [(0.0, 0.0); 4];
    let count = build_minkowski_verts(a, b, spine, &mut mink);
    line_vs_convex_within_r(p0, p1, &mink[..count], r)
}

/// Exact parameter interval `u in [0, 1]` where capsule standing along `p0 -> p1` strictly overlaps convex `verts`.
pub(super) fn capsule_line_vs_convex_overlap_range(
    p0: (f64, f64),
    p1: (f64, f64),
    spine: f64,
    r: f64,
    verts: &[(f64, f64)],
) -> Option<(f64, f64)> {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut merge = |opt: Option<(f64, f64)>| {
        if let Some((u0, u1)) = opt {
            lo = lo.min(u0);
            hi = hi.max(u1);
        }
    };
    let n = verts.len();
    for i in 0..n {
        merge(capsule_line_vs_segment_overlap_range(p0, p1, spine, r, verts[i], verts[(i + 1) % n]));
    }
    merge(line_segment_in_convex_range(p0, p1, verts, 1.0e-9));
    merge(line_segment_in_convex_range((p0.0, p0.1 + spine), (p1.0, p1.1 + spine), verts, 1.0e-9));
    if lo < hi && hi > 0.0 && lo < 1.0 { Some((lo.clamp(0.0, 1.0), hi.clamp(0.0, 1.0))) } else { None }
}

/// Exact range `u in [0, 1]` where line segment `p0 -> p1` lies inside CCW convex polygon `verts`.
pub(super) fn line_segment_in_convex_range(p0: (f64, f64), p1: (f64, f64), verts: &[(f64, f64)], margin: f64) -> Option<(f64, f64)> {
    let dx = p1.0 - p0.0;
    let dy = p1.1 - p0.1;
    let mut t0 = 0.0f64;
    let mut t1 = 1.0f64;
    let n = verts.len();
    for i in 0..n {
        let a = verts[i];
        let b = verts[(i + 1) % n];
        let ex = b.0 - a.0;
        let ey = b.1 - a.1;
        let len = libm::sqrt(ex * ex + ey * ey);
        if len <= 1.0e-12 {
            continue;
        }
        // Inward unit normal for CCW polygon.
        let nx = -ey / len;
        let ny = ex / len;
        let s0 = (p0.0 - a.0) * nx + (p0.1 - a.1) * ny - margin;
        let ds = dx * nx + dy * ny;
        if ds.abs() <= 1.0e-12 {
            if s0 <= 0.0 {
                return None;
            }
        } else {
            let t = -s0 / ds;
            if ds > 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 >= t1 {
                return None;
            }
        }
    }
    if t0 < t1 { Some((t0, t1)) } else { None }
}

/// Exact range `u in [0, 1]` where point `p0 + u*(p1 - p0)` has distance `< r` from convex polygon/segment `poly`.
fn line_vs_convex_within_r(p0: (f64, f64), p1: (f64, f64), poly: &[(f64, f64)], r: f64) -> Option<(f64, f64)> {
    if r <= 0.0 {
        return None;
    }
    let dx = p1.0 - p0.0;
    let dy = p1.1 - p0.1;
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut merge = |u0: f64, u1: f64| {
        let a = u0.clamp(0.0, 1.0);
        let b = u1.clamp(0.0, 1.0);
        if a < b {
            lo = lo.min(a);
            hi = hi.max(b);
        }
    };

    if poly.len() >= 3
        && let Some((a, b)) = line_segment_in_convex_range(p0, p1, poly, 0.0)
    {
        merge(a, b);
    }

    // Distance < r from polygon boundary = union of strips of width r around edges and disks of radius r at vertices.
    let r_sq = r * r;
    let a_q = dx * dx + dy * dy;
    if a_q > 1.0e-24 {
        for &v in poly {
            let ox = p0.0 - v.0;
            let oy = p0.1 - v.1;
            let b_q = ox * dx + oy * dy;
            let c_q = ox * ox + oy * oy - r_sq;
            let disc = b_q * b_q - a_q * c_q;
            if disc > 0.0 {
                let s = libm::sqrt(disc);
                merge((-b_q - s) / a_q, (-b_q + s) / a_q);
            }
        }
    }

    let edge_count = if poly.len() == 2 { 1 } else { poly.len() };
    for i in 0..edge_count {
        let va = poly[i];
        let vb = poly[(i + 1) % poly.len()];
        let ex = vb.0 - va.0;
        let ey = vb.1 - va.1;
        let len = libm::sqrt(ex * ex + ey * ey);
        if len <= 1.0e-12 {
            continue;
        }
        let ux = ex / len;
        let uy = ey / len;
        let nx = -uy;
        let ny = ux;
        // Strip: 0 <= proj <= len and -r < signed_dist < r.
        let mut t0 = 0.0f64;
        let mut t1 = 1.0f64;
        let p_proj0 = (p0.0 - va.0) * ux + (p0.1 - va.1) * uy;
        let d_proj = dx * ux + dy * uy;
        if !clip_band(p_proj0, d_proj, 0.0, len, &mut t0, &mut t1) {
            continue;
        }
        let p_n0 = (p0.0 - va.0) * nx + (p0.1 - va.1) * ny;
        let d_n = dx * nx + dy * ny;
        if !clip_band(p_n0, d_n, -r, r, &mut t0, &mut t1) {
            continue;
        }
        merge(t0, t1);
    }

    if lo < hi { Some((lo, hi)) } else { None }
}

fn clip_band(start: f64, delta: f64, lo: f64, hi: f64, t0: &mut f64, t1: &mut f64) -> bool {
    if delta.abs() <= 1.0e-12 {
        return start > lo && start < hi;
    }
    let mut a = (lo - start) / delta;
    let mut b = (hi - start) / delta;
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    *t0 = t0.max(a);
    *t1 = t1.min(b);
    *t0 < *t1
}
