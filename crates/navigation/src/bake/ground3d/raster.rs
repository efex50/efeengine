//! Resumable exact-integer triangle rasterization into [`SparseSpanGrid`].
//!
//! Even a single huge triangle yields after bounded cell-intersection steps: the state machine
//! tracks `(tri_idx, cz, cx, cx_row_end)` directly and consumes 1 work unit per cell tested.

use efeengine_platform::time::Instant;

use crate::bake::ground3d::grid::{
    SOLID_RISES_SHIFT, SOLID_SLOPED, SOLID_WALKABLE, SolidSpan, SparseSpanGrid, WALL_AMBIGUOUS, WALL_NEG_X, WALL_NEG_Z, WALL_POS_X,
    WALL_POS_Z,
};
use crate::bake::ground3d::types::{GroundSettingsQ, NormalizedGround3D, NormalizedTri, div_ceil_i128, div_floor_i128};
use crate::bake::tiles::div_floor_i64;
use crate::bake::types::{BakeError, BakeLimits};
use crate::units::{AabbQ, MAX_COORD_Q};

/// Resumable rasterizer populating a [`SparseSpanGrid`] from canonical triangles.
pub struct RasterizeJob {
    settings: GroundSettingsQ,
    explicit_bounds: Option<AabbQ>,
    limits: BakeLimits,
    grid: SparseSpanGrid,
    preflight_idx: usize,
    tri_idx: usize,
    active: Option<ActiveTri>,
    work_done: u64,
    estimated_total: u64,
}

struct ActiveTri {
    tri: NormalizedTri,
    n: (i128, i128, i128),
    sloped: bool,
    wall_mask: u8,
    cz: i64,
    cz_end: i64,
    cx_min_all: i64,
    cx_max_all: i64,
    cx: i64,
    cx_end: i64,
    row_ready: bool,
}

impl RasterizeJob {
    /// Prepare rasterization over `norm`, performing upfront domain cell-cap checks before any
    /// tile buffer allocation occurs.
    pub fn new(norm: &NormalizedGround3D, limits: BakeLimits) -> Result<Self, BakeError> {
        let settings = norm.settings();
        let cs = i64::from(settings.cell_size_q);
        if let Some(b) = norm.explicit_bounds()
            && settings.tile_cells == 0
        {
            let cx0 = div_floor_i64(i64::from(b.min.x), cs);
            let cx1 = div_floor_i64(i64::from(b.max.x), cs);
            let cz0 = div_floor_i64(i64::from(b.min.z), cs);
            let cz1 = div_floor_i64(i64::from(b.max.z), cs);
            let w = (cx1 as i128 - cx0 as i128 + 1).max(0) as u128;
            let d = (cz1 as i128 - cz0 as i128 + 1).max(0) as u128;
            if w.saturating_mul(d) > limits.max_cells as u128 {
                return Err(BakeError::Limit {
                    what: "grid_cells",
                    value: w.saturating_mul(d).min(u128::from(u64::MAX)) as u64,
                    limit: limits.max_cells as u64,
                });
            }
        }

        Ok(Self {
            settings,
            explicit_bounds: norm.explicit_bounds(),
            limits,
            grid: SparseSpanGrid::new(settings.tile_cells, settings.max_spans_per_column, limits),
            preflight_idx: 0,
            tri_idx: 0,
            active: None,
            work_done: 0,
            estimated_total: norm.triangles().len() as u64,
        })
    }

    fn check_triangle_cells(&self, tri: NormalizedTri, cs: i64) -> Result<u64, BakeError> {
        let (cx0, cx1, cz0, cz1) = tri_cell_bounds(tri, cs, self.explicit_bounds);
        if cx0 > cx1 || cz0 > cz1 {
            return Ok(0);
        }
        let w = (cx1 as i128 - cx0 as i128 + 1) as u128;
        let d = (cz1 as i128 - cz0 as i128 + 1) as u128;
        if w > u128::from(i32::MAX as u32) || d > u128::from(i32::MAX as u32) {
            return Err(BakeError::Limit { what: "grid_cells", value: u64::MAX, limit: self.limits.max_cells as u64 });
        }
        let area_est = estimate_tri_cells(tri, cs, self.explicit_bounds);
        if self.settings.tile_cells == 0 && w.saturating_mul(d) > self.limits.max_cells as u128 {
            // Single huge triangle exceeds untiled cell cap.
            return Err(BakeError::Limit {
                what: "grid_cells",
                value: w.saturating_mul(d).min(u128::from(u64::MAX)) as u64,
                limit: self.limits.max_cells as u64,
            });
        }
        if area_est > self.limits.max_cells as u128 {
            return Err(BakeError::Limit {
                what: "grid_cells",
                value: area_est.min(u128::from(u64::MAX)) as u64,
                limit: self.limits.max_cells as u64,
            });
        }
        Ok((area_est as u64).max(1))
    }

    /// Atomic work units completed so far.
    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    /// Estimated total rasterization steps.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate heap bytes currently held by the sparse span grid.
    pub fn memory_bytes_estimate(&self) -> u64 {
        self.grid.memory_bytes_estimate()
    }

    /// Execute up to `max_work` triangle-cell steps. Returns `Ok(true)` once all triangles finish.
    pub fn step(&mut self, norm: &NormalizedGround3D, max_work: u64, deadline: Option<Instant>) -> Result<bool, BakeError> {
        let cs = i64::from(self.settings.cell_size_q);
        let mut remaining = max_work;
        while remaining > 0 {
            if let Some(dl) = deadline
                && remaining < max_work
                && Instant::now() >= dl
            {
                break;
            }
            if let Some(&tri) = norm.triangles().get(self.preflight_idx) {
                let estimate = self.check_triangle_cells(tri, cs)?;
                self.estimated_total = self.estimated_total.saturating_add(estimate);
                self.preflight_idx += 1;
                self.work_done += 1;
                remaining -= 1;
                continue;
            }
            if self.active.is_none() {
                if self.tri_idx >= norm.triangles().len() {
                    return Ok(true);
                }
                let tri = norm.triangles()[self.tri_idx];
                self.tri_idx += 1;
                let (cx0, cx1, cz0, cz1) = tri_cell_bounds(tri, cs, self.explicit_bounds);
                if cx0 > cx1 || cz0 > cz1 {
                    self.work_done += 1;
                    remaining -= 1;
                    continue;
                }
                let n = tri.normal_i128();
                let sloped = n.1 != 0 && (n.0 != 0 || n.2 != 0);
                let wall_mask = if tri.walkable { 0 } else { classify_wall_mask(n, tri.is_two_sided()) };
                self.active = Some(ActiveTri {
                    tri,
                    n,
                    sloped,
                    wall_mask,
                    cz: cz0,
                    cz_end: cz1,
                    cx_min_all: cx0,
                    cx_max_all: cx1,
                    cx: cx0,
                    cx_end: cx0 - 1,
                    row_ready: false,
                });
            }

            let finished_tri = {
                let st = self.active.as_mut().expect("active triangle initialized above");
                if !st.row_ready {
                    if st.cz > st.cz_end {
                        true
                    } else {
                        let z0 = st.cz * cs;
                        let z1 = z0 + cs;
                        let (rmin, rmax) = row_x_span(st.tri, z0, z1, cs, st.cx_min_all, st.cx_max_all);
                        st.cx = rmin;
                        st.cx_end = rmax;
                        st.row_ready = true;
                        if rmin > rmax {
                            st.cz += 1;
                            st.row_ready = false;
                            self.work_done += 1;
                            remaining -= 1;
                        }
                        false
                    }
                } else if st.cx > st.cx_end {
                    st.cz += 1;
                    st.row_ready = false;
                    false
                } else {
                    let cx = st.cx;
                    let cz = st.cz;
                    st.cx += 1;
                    if let Some(span) = clip_tri_to_cell(st.tri, st.n, st.sloped, st.wall_mask, cx, cz, cs, self.explicit_bounds) {
                        self.grid.insert_span(cx, cz, span)?;
                        let mem = self.grid.memory_bytes_estimate();
                        if mem > self.limits.max_scratch_bytes {
                            return Err(BakeError::Limit { what: "scratch_bytes", value: mem, limit: self.limits.max_scratch_bytes });
                        }
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    false
                }
            };
            if finished_tri {
                self.active = None;
            }
        }
        Ok(self.active.is_none() && self.tri_idx >= norm.triangles().len())
    }

    /// Consume the finished job and return its populated [`SparseSpanGrid`].
    pub fn finish(self) -> SparseSpanGrid {
        self.grid
    }
}

fn tri_cell_bounds(tri: NormalizedTri, cs: i64, explicit_bounds: Option<AabbQ>) -> (i64, i64, i64, i64) {
    let min_x = i64::from(tri.a.x.min(tri.b.x).min(tri.c.x));
    let max_x = i64::from(tri.a.x.max(tri.b.x).max(tri.c.x));
    let min_z = i64::from(tri.a.z.min(tri.b.z).min(tri.c.z));
    let max_z = i64::from(tri.a.z.max(tri.b.z).max(tri.c.z));

    let mut cx0 = div_floor_i64(min_x, cs);
    let mut cx1 = div_floor_i64(max_x, cs);
    let mut cz0 = div_floor_i64(min_z, cs);
    let mut cz1 = div_floor_i64(max_z, cs);

    // Include neighbor cell on exact grid lines so vertical outward-normal tie-breaking can hit `k - 1`.
    if min_x % cs == 0 {
        cx0 -= 1;
    }
    if min_z % cs == 0 {
        cz0 -= 1;
    }

    // Emitted cells are whole cells. Never extend a polygon past the requested bounds
    // or beyond representable coordinates, even if a triangle intersects a partial cell.
    let coord_limit = i64::from(MAX_COORD_Q);
    let min_x = explicit_bounds.map_or(-coord_limit, |b| i64::from(b.min.x));
    let max_x = explicit_bounds.map_or(coord_limit, |b| i64::from(b.max.x));
    let min_z = explicit_bounds.map_or(-coord_limit, |b| i64::from(b.min.z));
    let max_z = explicit_bounds.map_or(coord_limit, |b| i64::from(b.max.z));
    cx0 = cx0.max(-div_floor_i64(-min_x, cs));
    cx1 = cx1.min(div_floor_i64(max_x, cs) - 1);
    cz0 = cz0.max(-div_floor_i64(-min_z, cs));
    cz1 = cz1.min(div_floor_i64(max_z, cs) - 1);
    (cx0, cx1, cz0, cz1)
}

fn estimate_tri_cells(tri: NormalizedTri, cs: i64, explicit_bounds: Option<AabbQ>) -> u128 {
    let (cx0, cx1, cz0, cz1) = tri_cell_bounds(tri, cs, explicit_bounds);
    if cx0 > cx1 || cz0 > cz1 {
        return 0;
    }
    let e1x = i64::from(tri.b.x) as i128 - i64::from(tri.a.x) as i128;
    let e1z = i64::from(tri.b.z) as i128 - i64::from(tri.a.z) as i128;
    let e2x = i64::from(tri.c.x) as i128 - i64::from(tri.a.x) as i128;
    let e2z = i64::from(tri.c.z) as i128 - i64::from(tri.a.z) as i128;
    let twice_area = (e1x * e2z - e1z * e2x).unsigned_abs();
    let cs_sq = (cs as u128).saturating_mul(cs as u128).max(1);
    let area_cells = twice_area / (2 * cs_sq);
    let perim_x = (cx1 as i128 - cx0 as i128 + 1) as u128;
    let perim_z = (cz1 as i128 - cz0 as i128 + 1) as u128;
    area_cells.saturating_add(perim_x.saturating_mul(2)).saturating_add(perim_z.saturating_mul(2))
}

fn row_x_span(tri: NormalizedTri, z0: i64, z1: i64, cs: i64, clamp_min: i64, clamp_max: i64) -> (i64, i64) {
    let pts = [tri.a, tri.b, tri.c];
    let mut x_lo = i128::MAX;
    let mut x_hi = i128::MIN;
    let z0i = i128::from(z0);
    let z1i = i128::from(z1);

    for p in pts {
        let pz = i128::from(p.z);
        if pz >= z0i && pz <= z1i {
            let px = i128::from(p.x);
            x_lo = x_lo.min(px);
            x_hi = x_hi.max(px);
        }
    }
    for (p, q) in [(pts[0], pts[1]), (pts[1], pts[2]), (pts[2], pts[0])] {
        let dz = i128::from(q.z) - i128::from(p.z);
        if dz == 0 {
            continue;
        }
        for z_line in [z0i, z1i] {
            let num = z_line - i128::from(p.z);
            let inside = if dz > 0 { num >= 0 && num <= dz } else { num <= 0 && num >= dz };
            if inside {
                let (t, den) = if dz > 0 { (num, dz) } else { (-num, -dz) };
                let dx = i128::from(q.x) - i128::from(p.x);
                let prod = dx * t;
                let base = i128::from(p.x);
                x_lo = x_lo.min(base + div_floor_i128(prod, den));
                x_hi = x_hi.max(base + div_ceil_i128(prod, den));
            }
        }
    }
    if x_lo > x_hi {
        return (1, 0);
    }
    let mut cmin = div_floor_i64(x_lo.clamp(i128::from(i64::MIN / 2), i128::from(i64::MAX / 2)) as i64, cs);
    let cmax = div_floor_i64(x_hi.clamp(i128::from(i64::MIN / 2), i128::from(i64::MAX / 2)) as i64, cs);
    if x_lo % i128::from(cs) == 0 {
        cmin -= 1;
    }
    (cmin.max(clamp_min), cmax.min(clamp_max))
}

fn classify_wall_mask(n: (i128, i128, i128), two_sided: bool) -> u8 {
    if two_sided {
        return WALL_AMBIGUOUS;
    }
    let ax = n.0.unsigned_abs();
    let az = n.2.unsigned_abs();
    if ax == 0 && az == 0 {
        return 0;
    }
    // Only record dominant cardinal normal direction for steep/wall faces.
    if ax >= az {
        if n.0 > 0 { WALL_POS_X } else { WALL_NEG_X }
    } else if n.2 > 0 {
        WALL_POS_Z
    } else {
        WALL_NEG_Z
    }
}

#[allow(clippy::too_many_arguments)]
fn clip_tri_to_cell(
    tri: NormalizedTri,
    n: (i128, i128, i128),
    sloped: bool,
    wall_mask: u8,
    cx: i64,
    cz: i64,
    cs: i64,
    explicit_bounds: Option<AabbQ>,
) -> Option<SolidSpan> {
    let x0 = i128::from(cx * cs);
    let x1 = x0 + i128::from(cs);
    let z0 = i128::from(cz * cs);
    let z1 = z0 + i128::from(cs);

    let mut y_min = i128::MAX;
    let mut y_max = i128::MIN;
    let mut px_min = i128::MAX;
    let mut px_max = i128::MIN;
    let mut pz_min = i128::MAX;
    let mut pz_max = i128::MIN;
    let mut hit_any = false;
    let mut has_gt_x0 = false;
    let mut has_lt_x1 = false;
    let mut has_gt_z0 = false;
    let mut has_lt_z1 = false;

    let pts = [tri.a, tri.b, tri.c];
    for p in pts {
        let px = i128::from(p.x);
        let py = i128::from(p.y);
        let pz = i128::from(p.z);
        if px >= x0 && px <= x1 && pz >= z0 && pz <= z1 {
            hit_any = true;
            y_min = y_min.min(py);
            y_max = y_max.max(py);
            px_min = px_min.min(px);
            px_max = px_max.max(px);
            pz_min = pz_min.min(pz);
            pz_max = pz_max.max(pz);
            if px > x0 {
                has_gt_x0 = true;
            }
            if px < x1 {
                has_lt_x1 = true;
            }
            if pz > z0 {
                has_gt_z0 = true;
            }
            if pz < z1 {
                has_lt_z1 = true;
            }
        }
    }

    for (p, q) in [(pts[0], pts[1]), (pts[1], pts[2]), (pts[2], pts[0])] {
        let px = i128::from(p.x);
        let py = i128::from(p.y);
        let pz = i128::from(p.z);
        let dx = i128::from(q.x) - px;
        let dy = i128::from(q.y) - py;
        let dz = i128::from(q.z) - pz;

        if dx != 0 {
            for x_line in [x0, x1] {
                let num = x_line - px;
                let inside = if dx > 0 { num >= 0 && num <= dx } else { num <= 0 && num >= dx };
                if inside {
                    let (t, den) = if dx > 0 { (num, dx) } else { (-num, -dx) };
                    let z_num = pz * den + dz * t;
                    if z_num >= z0 * den && z_num <= z1 * den {
                        let z_lo = pz + div_floor_i128(dz * t, den);
                        let z_hi = pz + div_ceil_i128(dz * t, den);
                        let y_lo = py + div_floor_i128(dy * t, den);
                        let y_hi = py + div_ceil_i128(dy * t, den);
                        hit_any = true;
                        y_min = y_min.min(y_lo);
                        y_max = y_max.max(y_hi);
                        px_min = px_min.min(x_line);
                        px_max = px_max.max(x_line);
                        pz_min = pz_min.min(z_lo.max(z0));
                        pz_max = pz_max.max(z_hi.min(z1));
                        if x_line > x0 {
                            has_gt_x0 = true;
                        }
                        if x_line < x1 {
                            has_lt_x1 = true;
                        }
                        if z_num > z0 * den {
                            has_gt_z0 = true;
                        }
                        if z_num < z1 * den {
                            has_lt_z1 = true;
                        }
                    }
                }
            }
        }
        if dz != 0 {
            for z_line in [z0, z1] {
                let num = z_line - pz;
                let inside = if dz > 0 { num >= 0 && num <= dz } else { num <= 0 && num >= dz };
                if inside {
                    let (t, den) = if dz > 0 { (num, dz) } else { (-num, -dz) };
                    let x_num = px * den + dx * t;
                    if x_num >= x0 * den && x_num <= x1 * den {
                        let x_lo = px + div_floor_i128(dx * t, den);
                        let x_hi = px + div_ceil_i128(dx * t, den);
                        let y_lo = py + div_floor_i128(dy * t, den);
                        let y_hi = py + div_ceil_i128(dy * t, den);
                        hit_any = true;
                        y_min = y_min.min(y_lo);
                        y_max = y_max.max(y_hi);
                        px_min = px_min.min(x_lo.max(x0));
                        px_max = px_max.max(x_hi.min(x1));
                        pz_min = pz_min.min(z_line);
                        pz_max = pz_max.max(z_line);
                        if x_num > x0 * den {
                            has_gt_x0 = true;
                        }
                        if x_num < x1 * den {
                            has_lt_x1 = true;
                        }
                        if z_line > z0 {
                            has_gt_z0 = true;
                        }
                        if z_line < z1 {
                            has_lt_z1 = true;
                        }
                    }
                }
            }
        }
    }

    if n.1 != 0 {
        let sign_pos = n.1 > 0;
        for (cx_p, cz_p) in [(x0, z0), (x1, z0), (x0, z1), (x1, z1)] {
            if point_in_tri_xz(tri, cx_p, cz_p, sign_pos) {
                let (y_lo, y_hi) = plane_y_bounds(tri.a, n, cx_p, cz_p);
                y_min = y_min.min(y_lo);
                y_max = y_max.max(y_hi);
                px_min = px_min.min(cx_p);
                px_max = px_max.max(cx_p);
                pz_min = pz_min.min(cz_p);
                pz_max = pz_max.max(cz_p);
                if cx_p > x0 {
                    has_gt_x0 = true;
                }
                if cx_p < x1 {
                    has_lt_x1 = true;
                }
                if cz_p > z0 {
                    has_gt_z0 = true;
                }
                if cz_p < z1 {
                    has_lt_z1 = true;
                }
            }
        }
        if !(has_gt_x0 && has_lt_x1 && has_gt_z0 && has_lt_z1) {
            return None;
        }
    } else {
        if !hit_any {
            return None;
        }
        let two_sided = tri.is_two_sided();
        if !has_gt_x0 {
            if (!two_sided && n.0 >= 0) || !(has_gt_z0 && has_lt_z1) {
                return None;
            }
        } else if !has_lt_x1 {
            if (!two_sided && n.0 <= 0) || !(has_gt_z0 && has_lt_z1) {
                return None;
            }
        } else if !has_gt_z0 {
            if (!two_sided && n.2 >= 0) || !(has_gt_x0 && has_lt_x1) {
                return None;
            }
        } else if !has_lt_z1 && ((!two_sided && n.2 <= 0) || !(has_gt_x0 && has_lt_x1)) {
            return None;
        }
    }

    let mut walkable = tri.walkable;
    if let Some(b) = explicit_bounds {
        let by0 = i128::from(b.min.y);
        let by1 = i128::from(b.max.y);
        if y_max < by0 || y_min > by1 {
            return None;
        }
        walkable &= y_min >= by0 && y_max <= by1;
        // Retain an intersecting solid even when it cannot supply support.
        y_min = y_min.max(by0);
        y_max = y_max.min(by1);
    }

    let y_min_q = y_min.clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;
    let y_max_q = y_max.clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;
    if y_min_q > y_max_q {
        return None;
    }

    // Evaluate walkable height at cell center (in doubled integer coordinates for exactness) when
    // the triangle covers the cell center, otherwise use the midpoint of `[y_min_q, y_max_q]`.
    let walk_y_q = if walkable && n.1 != 0 {
        let cx2 = x0 + x1;
        let cz2 = z0 + z1;
        if point_in_tri_xz_doubled(tri, cx2, cz2, n.1 > 0) {
            let y2 = plane_y_doubled(tri.a, n, cx2, cz2);
            y2.clamp(i128::from(y_min_q), i128::from(y_max_q)) as i32
        } else {
            i32::midpoint(y_min_q, y_max_q)
        }
    } else {
        y_max_q
    };

    // `from_settings` keeps `cs` within `u16`.
    let top = |v: i128| v.clamp(0, i128::from(cs)) as u16;

    Some(SolidSpan {
        y_min_q,
        y_max_q,
        walk_y_q,
        surf_min_q: y_min_q,
        winding: centre_winding(tri, n, x0 + x1, z0 + z1),
        area: tri.area,
        flags: if walkable { SOLID_WALKABLE } else { 0 } | if sloped { SOLID_SLOPED } else { 0 } | rise_bits(n),
        wall_mask,
        top_x0: top(px_min - x0),
        top_x1: top(px_max - x0),
        top_z0: top(pz_min - z0),
        top_z1: top(pz_max - z0),
    })
}

/// The [`SOLID_RISES`] bits of a surface with normal `n`: its height changes by `-n.x / n.y` along X
/// and by `-n.z / n.y` along Z.
const fn rise_bits(n: (i128, i128, i128)) -> u8 {
    let along_x = -n.0.signum() * n.1.signum();
    let along_z = -n.2.signum() * n.1.signum();
    ((along_x < 0) as u8 | ((along_x > 0) as u8) << 1 | ((along_z < 0) as u8) << 2 | ((along_z > 0) as u8) << 3) << SOLID_RISES_SHIFT
}

/// [`SolidSpan::winding`] of one triangle for the cell with the doubled centre `(x2, z2)`.
///
/// Coverage is half open: a centre on an edge belongs to the triangle that a point moved by a tiny
/// `(e, -e^2)` would lie in. So two triangles of one face that share an edge or a vertex count a
/// centre exactly once, with any winding order.
///
/// A triangle that covers the centre is never dropped by the clip in `clip_tri_to_cell`: the centre
/// is strictly inside the cell, so the part of the triangle in the cell has points on both sides of
/// it on both axes. Only explicit bounds remove faces; geometry outside them is not part of the input.
fn centre_winding(tri: NormalizedTri, n: (i128, i128, i128), x2: i128, z2: i128) -> i16 {
    if tri.is_two_sided() || n.1 == 0 {
        return 0;
    }
    // Order the corners so that the inside is on the positive side of every edge.
    let v = if n.1 > 0 { [tri.a, tri.b, tri.c] } else { [tri.a, tri.c, tri.b] };
    let v = v.map(|p| (i128::from(p.x) * 2, i128::from(p.z) * 2));
    for (p, q) in [(v[0], v[1]), (v[1], v[2]), (v[2], v[0])] {
        let side = orient_xz(p.0, p.1, q.0, q.1, x2, z2);
        let owns_edge = q.1 > p.1 || (q.1 == p.1 && q.0 > p.0);
        if side < 0 || (side == 0 && !owns_edge) {
            return 0;
        }
    }
    if n.1 > 0 { 1 } else { -1 }
}

fn orient_xz(ax: i128, az: i128, bx: i128, bz: i128, px: i128, pz: i128) -> i128 {
    // `(x, -z)` CCW plane: `(bx - ax) * (-pz + az) - (-bz + az) * (px - ax)`.
    (bx - ax) * (az - pz) - (az - bz) * (px - ax)
}

fn point_in_tri_xz(tri: NormalizedTri, px: i128, pz: i128, ccw_pos: bool) -> bool {
    let o0 = orient_xz(i128::from(tri.a.x), i128::from(tri.a.z), i128::from(tri.b.x), i128::from(tri.b.z), px, pz);
    let o1 = orient_xz(i128::from(tri.b.x), i128::from(tri.b.z), i128::from(tri.c.x), i128::from(tri.c.z), px, pz);
    let o2 = orient_xz(i128::from(tri.c.x), i128::from(tri.c.z), i128::from(tri.a.x), i128::from(tri.a.z), px, pz);
    if ccw_pos { o0 >= 0 && o1 >= 0 && o2 >= 0 } else { o0 <= 0 && o1 <= 0 && o2 <= 0 }
}

fn point_in_tri_xz_doubled(tri: NormalizedTri, px2: i128, pz2: i128, ccw_pos: bool) -> bool {
    let o0 = orient_xz(i128::from(tri.a.x) * 2, i128::from(tri.a.z) * 2, i128::from(tri.b.x) * 2, i128::from(tri.b.z) * 2, px2, pz2);
    let o1 = orient_xz(i128::from(tri.b.x) * 2, i128::from(tri.b.z) * 2, i128::from(tri.c.x) * 2, i128::from(tri.c.z) * 2, px2, pz2);
    let o2 = orient_xz(i128::from(tri.c.x) * 2, i128::from(tri.c.z) * 2, i128::from(tri.a.x) * 2, i128::from(tri.a.z) * 2, px2, pz2);
    if ccw_pos { o0 >= 0 && o1 >= 0 && o2 >= 0 } else { o0 <= 0 && o1 <= 0 && o2 <= 0 }
}

fn plane_y_bounds(a: crate::units::QPoint, n: (i128, i128, i128), x: i128, z: i128) -> (i128, i128) {
    let mut num = -n.0 * (x - i128::from(a.x)) - n.2 * (z - i128::from(a.z));
    let mut den = n.1;
    if den < 0 {
        num = -num;
        den = -den;
    }
    let ay = i128::from(a.y);
    (ay + div_floor_i128(num, den), ay + div_ceil_i128(num, den))
}

fn plane_y_doubled(a: crate::units::QPoint, n: (i128, i128, i128), x2: i128, z2: i128) -> i128 {
    let mut num = -n.0 * (x2 - i128::from(a.x) * 2) - n.2 * (z2 - i128::from(a.z) * 2);
    let mut den = n.1 * 2;
    if den < 0 {
        num = -num;
        den = -den;
    }
    let q = div_floor_i128(num + den / 2, den);
    i128::from(a.y) + q
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::QPoint;

    fn tri(a: (i32, i32), b: (i32, i32), c: (i32, i32)) -> NormalizedTri {
        let v = |p: (i32, i32)| QPoint::new(p.0, 0, p.1);
        NormalizedTri { a: v(a), b: v(b), c: v(c), area: 0, role: 0, flags: 0, walkable: true, source_id: 0 }
    }

    /// A 6 x 6 grid of squares with both diagonals in turn, cell centres on the shared edges and
    /// vertices: every centre is counted exactly once, whatever the winding.
    #[test]
    fn centre_coverage_counts_shared_edges_and_vertices_once() {
        const CS: i32 = 10;
        for (origin, step) in [(5, 10), (0, 10), (5, 15)] {
            let mut tris = Vec::new();
            for i in 0..6 {
                for j in 0..6 {
                    let (x0, z0) = (origin + i * step, origin + j * step);
                    let (x1, z1) = (x0 + step, z0 + step);
                    let (a, b, c, d) = ((x0, z0), (x1, z0), (x1, z1), (x0, z1));
                    if (i + j) % 2 == 0 {
                        tris.extend([tri(a, b, c), tri(a, c, d)]);
                    } else {
                        tris.extend([tri(a, b, d), tri(b, c, d)]);
                    }
                }
            }
            // Turn every third triangle over, so both winding orders meet on shared edges.
            for t in tris.iter_mut().step_by(3) {
                std::mem::swap(&mut t.b, &mut t.c);
            }
            let end = origin + 6 * step;
            for cx in -1..=(end / CS) {
                for cz in -1..=(end / CS) {
                    let (x2, z2) = (i128::from(2 * cx * CS + CS), i128::from(2 * cz * CS + CS));
                    let count: i16 = tris.iter().map(|&t| centre_winding(t, t.normal_i128(), x2, z2).abs()).sum();
                    let inside = |v2: i128| v2 > i128::from(2 * origin) && v2 < i128::from(2 * end);
                    if inside(x2) && inside(z2) {
                        assert_eq!(count, 1, "cell ({cx}, {cz}), origin {origin}, step {step}");
                    } else {
                        assert!(count <= 1, "cell ({cx}, {cz})");
                    }
                }
            }
        }
    }
}
