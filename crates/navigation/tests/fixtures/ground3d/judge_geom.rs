//! f64 geometry of the ground judge: clipping, capsule contact heights and a triangle index.

use efeengine_navigation::{SourceFlags, SurfaceRole, Triangle3};

/// A point or vector in metres.
pub type P = [f64; 3];

pub fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: P, b: P) -> P {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub fn lerp(a: P, b: P, t: f64) -> P {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Sutherland-Hodgman step: keep the part of `poly` with `sign * (p[axis] - value) >= 0`.
fn clip_half(poly: &[P], axis: usize, value: f64, sign: f64, out: &mut Vec<P>) {
    out.clear();
    let Some(&last) = poly.last() else { return };
    let mut prev = last;
    let mut prev_d = sign * (prev[axis] - value);
    for &cur in poly {
        let d = sign * (cur[axis] - value);
        if (d >= 0.0) != (prev_d >= 0.0) {
            out.push(lerp(prev, cur, prev_d / (prev_d - d)));
        }
        if d >= 0.0 {
            out.push(cur);
        }
        prev = cur;
        prev_d = d;
    }
}

/// Clip a polygon to `lo <= p[axis] <= hi` for every `(axis, lo, hi)`.
pub fn clip(tri: &[P; 3], bounds: &[(usize, f64, f64)]) -> Vec<P> {
    let mut a = tri.to_vec();
    let mut b = Vec::with_capacity(8);
    for &(axis, lo, hi) in bounds {
        clip_half(&a, axis, lo, 1.0, &mut b);
        clip_half(&b, axis, hi, -1.0, &mut a);
    }
    a
}

/// XZ containment in a convex polygon of either winding; a polygon without XZ area contains nothing.
pub fn inside_xz(poly: &[P], x: f64, z: f64, tol: f64) -> bool {
    let n = poly.len();
    let (mut pos, mut neg, mut area) = (false, false, 0.0);
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
        let s = dx * (z - a[2]) - dz * (x - a[0]);
        let t = tol * (dx * dx + dz * dz).sqrt();
        pos |= s > t;
        neg |= s < -t;
        area += a[0] * b[2] - b[0] * a[2];
    }
    area.abs() > 1e-10 && !(pos && neg)
}

/// XZ distance from a point to a polygon (0 inside).
pub fn dist_xz(poly: &[P], x: f64, z: f64) -> f64 {
    if inside_xz(poly, x, z, 0.0) {
        return 0.0;
    }
    let mut best = f64::INFINITY;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
        let l = dx * dx + dz * dz;
        let t = if l <= 1e-18 { 0.0 } else { (((x - a[0]) * dx + (z - a[2]) * dz) / l).clamp(0.0, 1.0) };
        let (cx, cz) = (a[0] + t * dx - x, a[2] + t * dz - z);
        best = best.min((cx * cx + cz * cz).sqrt());
    }
    best
}

/// Largest `t.y - r + sqrt(r^2 - d^2)` over the triangle points `t` with XZ distance `d < r` from
/// `(x, z)`: the feet height at which the lower sphere of a capsule rests on the triangle.
pub fn rest_height(tri: &[P; 3], x: f64, z: f64, r: f64) -> Option<f64> {
    let mut n = cross(sub(tri[1], tri[0]), sub(tri[2], tri[0]));
    let len = dot(n, n).sqrt();
    if len > 1e-12 {
        let s = if n[1] < 0.0 { -1.0 / len } else { 1.0 / len };
        n = [n[0] * s, n[1] * s, n[2] * s];
        if n[1] > 1e-9 {
            let (cx, cz) = (x - n[0] * r, z - n[2] * r);
            if inside_xz(tri, cx, cz, 1e-12) {
                let cy = tri[0][1] - (n[0] * (cx - tri[0][0]) + n[2] * (cz - tri[0][2])) / n[1];
                return Some(cy + n[1] * r - r);
            }
        }
    }
    let mut best: Option<f64> = None;
    for i in 0..3 {
        if let Some(h) = edge_rest(tri[i], tri[(i + 1) % 3], x, z, r) {
            best = Some(best.map_or(h, |b| b.max(h)));
        }
    }
    best
}

/// Closed form of the edge case: along the edge, `k*w + sqrt(rho^2 - w^2)` is concave in the signed
/// horizontal distance `w` from the closest point, so clamping the free maximum is exact.
fn edge_rest(a: P, b: P, x: f64, z: f64, r: f64) -> Option<f64> {
    let (dx, dy, dz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
    let len2 = dx * dx + dz * dz;
    let (ox, oz) = (a[0] - x, a[2] - z);
    if len2 <= 1e-18 {
        let d2 = ox * ox + oz * oz;
        return (d2 < r * r).then(|| a[1].max(b[1]) - r + (r * r - d2).sqrt());
    }
    let u = -(ox * dx + oz * dz) / len2;
    let (mx, mz) = (ox + u * dx, oz + u * dz);
    let rho2 = r * r - (mx * mx + mz * mz);
    if rho2 <= 0.0 {
        return None;
    }
    let (rho, len) = (rho2.sqrt(), len2.sqrt());
    let lo = (-len * u).max(-rho);
    let hi = (len * (1.0 - u)).min(rho);
    if lo >= hi {
        return None;
    }
    let k = dy / len;
    let w = (k * rho / (1.0 + k * k).sqrt()).clamp(lo, hi);
    Some(a[1] + dy * u + k * w + (rho2 - w * w).max(0.0).sqrt() - r)
}

/// Open interval of feet heights at which the capsule (`r`, total height `h`) at `(x, z)` hits `tri`.
pub fn forbidden(tri: &[P; 3], x: f64, z: f64, r: f64, h: f64) -> Option<(f64, f64)> {
    let hi = rest_height(tri, x, z, r)?;
    let mirrored = tri.map(|p| [p[0], -p[1], p[2]]);
    let lo = -rest_height(&mirrored, x, z, r)? - h;
    Some((lo, hi))
}

/// One source triangle prepared for the judge.
pub struct Tri {
    pub p: [P; 3],
    pub min: P,
    pub max: P,
    pub walkable: bool,
    pub sloped: bool,
    pub id: u64,
}

impl Tri {
    /// Whether the XZ box comes within `half` of `(x, z)`.
    pub fn near(&self, x: f64, z: f64, half: f64) -> bool {
        self.min[0] <= x + half && self.max[0] >= x - half && self.min[2] <= z + half && self.max[2] >= z - half
    }
}

/// Non-excluded triangles with an XZ bucket grid; a lookup is valid for query radii up to `margin`.
pub struct TriSet {
    pub tris: Vec<Tri>,
    buckets: Vec<Vec<u32>>,
    origin: [f64; 2],
    size: [usize; 2],
}

const BUCKET: f64 = 0.25;

impl TriSet {
    pub fn new(source: &[Triangle3], cos_max: f64, margin: f64) -> Self {
        let tris: Vec<Tri> = source
            .iter()
            .filter(|t| t.role != SurfaceRole::Excluded)
            .map(|t| {
                let p = [t.a, t.b, t.c].map(|v| [f64::from(v.x), f64::from(v.y), f64::from(v.z)]);
                let mut n = cross(sub(p[1], p[0]), sub(p[2], p[0]));
                let len = dot(n, n).sqrt();
                if t.flags.contains(SourceFlags::TWO_SIDED) && n[1] < 0.0 {
                    n = [-n[0], -n[1], -n[2]];
                }
                let up = if len > 1e-12 { n[1] / len } else { 0.0 };
                let walkable = t.role != SurfaceRole::Obstacle && len > 1e-12 && up >= cos_max - 1e-4;
                let min = [0, 1, 2].map(|i| p[0][i].min(p[1][i]).min(p[2][i]));
                let max = [0, 1, 2].map(|i| p[0][i].max(p[1][i]).max(p[2][i]));
                Tri { p, min, max, walkable, sloped: walkable && max[1] - min[1] > 1e-6, id: t.source_id }
            })
            .collect();
        let lo = [0, 2].map(|i| tris.iter().map(|t| t.min[i]).fold(f64::INFINITY, f64::min) - margin);
        let hi = [0, 2].map(|i| tris.iter().map(|t| t.max[i]).fold(f64::NEG_INFINITY, f64::max) + margin);
        let size = [0, 1].map(|i| (((hi[i] - lo[i]) / BUCKET).ceil().max(1.0) as usize).min(512));
        let mut buckets = vec![Vec::new(); size[0] * size[1]];
        for (index, t) in tris.iter().enumerate() {
            // Bucket indices along grid direction `i`, which is world axis `axis`.
            let cells = |i: usize, axis: usize| {
                let a = (((t.min[axis] - margin - lo[i]) / BUCKET).floor().max(0.0)) as usize;
                let b = (((t.max[axis] + margin - lo[i]) / BUCKET).floor().max(0.0)) as usize;
                a.min(size[i] - 1)..=b.min(size[i] - 1)
            };
            for z in cells(1, 2) {
                for x in cells(0, 0) {
                    buckets[z * size[0] + x].push(index as u32);
                }
            }
        }
        Self { tris, buckets, origin: lo, size }
    }

    /// Triangles that can be within the margin of `(x, z)`.
    pub fn at(&self, x: f64, z: f64) -> impl Iterator<Item = &Tri> {
        let ix = (((x - self.origin[0]) / BUCKET).floor().max(0.0) as usize).min(self.size[0] - 1);
        let iz = (((z - self.origin[1]) / BUCKET).floor().max(0.0) as usize).min(self.size[1] - 1);
        self.buckets[iz * self.size[0] + ix].iter().map(|&i| &self.tris[i as usize])
    }

    /// Whether some walkable surface point lies in the square of half side `half` around `(x, z)`
    /// with a height within `y +- window`.
    pub fn supported(&self, x: f64, y: f64, z: f64, half: f64, window: f64) -> bool {
        let (lo, hi) = (y - window, y + window);
        let candidate = |t: &&Tri| t.walkable && t.max[1] >= lo && t.min[1] <= hi && t.near(x, z, half);
        // Cheap and sufficient: the triangle under the point itself.
        let under = self.at(x, z).filter(candidate).any(|t| {
            let n = cross(sub(t.p[1], t.p[0]), sub(t.p[2], t.p[0]));
            if n[1].abs() < 1e-12 || !inside_xz(&t.p, x, z, 0.0) {
                return false;
            }
            let ty = t.p[0][1] - (n[0] * (x - t.p[0][0]) + n[2] * (z - t.p[0][2])) / n[1];
            ty >= lo && ty <= hi
        });
        under
            || self.at(x, z).filter(candidate).any(|t| {
                let c = clip(&t.p, &[(0, x - half, x + half), (2, z - half, z + half)]);
                let ymin = c.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
                let ymax = c.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
                ymin <= hi && ymax >= lo
            })
    }

    /// Lowest feet height in `[a, b]` at which the capsule is free, with the whole free interval
    /// around it. With `whole` false the upper end is not exact.
    pub fn free_feet(&self, x: f64, z: f64, r: f64, h: f64, a: f64, b: f64, whole: bool) -> Option<(f64, f64)> {
        let mut blocked: Vec<(f64, f64)> = self
            .at(x, z)
            .filter(|t| t.near(x, z, r) && t.max[1] > a && (whole || t.min[1] - h < b))
            .filter_map(|t| forbidden(&t.p, x, z, r, h))
            .collect();
        blocked.sort_by(|l, r| l.0.total_cmp(&r.0));
        let mut f = a;
        let mut top = f64::INFINITY;
        for &(lo, hi) in &blocked {
            if lo < f {
                f = f.max(hi);
            } else {
                top = lo;
                break;
            }
        }
        (f <= b).then_some((f, top))
    }
}
