//! Obstacle shape types, validation and conservative/exact quantized overlap tests against
//! navigation regions and links.

use efeengine_core::math::{Quat, Vec2, Vec3};

use crate::error::NavError;
use crate::geometry::predicates::{orient2d_i64, segments_intersect_closed_i64};
use crate::graph::mesh::NavMesh;
use crate::graph::region::{Region, RegionKind};
use crate::query::filter::AREA_COST_ONE_Q8;
use crate::units::{AabbQ, NavMode, QPoint, Quantizer};

pub(crate) const MAX_BVH_STACK: usize = 128;

/// Dynamic obstacle volume attached to a navigation map at runtime.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ObstacleShape {
    /// 2D circle in the XY plane (valid on `TopDown2D` and `Platform2D` maps).
    Disc2 {
        /// World-space circle center.
        center: Vec2,
        /// Non-negative circle radius in world units.
        radius: f32,
    },
    /// Oriented 2D box in the XY plane (valid on `TopDown2D` and `Platform2D` maps).
    Box2 {
        /// World-space box center.
        center: Vec2,
        /// Non-negative half-extents along local X and Y axes.
        half: Vec2,
        /// Counter-clockwise rotation angle in radians.
        angle: f32,
    },
    /// Upright 3D cylinder aligned with `+Y` (valid on `Ground3D` maps).
    Cylinder3 {
        /// World-space center of the cylinder's bottom disc.
        base: Vec3,
        /// Non-negative cylinder radius in world units.
        radius: f32,
        /// Non-negative cylinder height along `+Y` in world units.
        height: f32,
    },
    /// Arbitrarily rotated 3D box (valid on `Ground3D` maps).
    Box3 {
        /// World-space box center.
        center: Vec3,
        /// Non-negative half-extents along local X, Y and Z axes.
        half: Vec3,
        /// Non-zero finite orientation quaternion.
        rotation: Quat,
    },
}

impl ObstacleShape {
    /// Returns `true` for 2D shapes (`Disc2`, `Box2`).
    pub const fn is_2d(self) -> bool {
        matches!(self, Self::Disc2 { .. } | Self::Box2 { .. })
    }

    /// Returns `true` for 3D shapes (`Cylinder3`, `Box3`).
    pub const fn is_3d(self) -> bool {
        matches!(self, Self::Cylinder3 { .. } | Self::Box3 { .. })
    }

    /// Validate finiteness, non-negative extents, rotation validity and dimension against `mode`.
    pub fn validate(self, mode: NavMode) -> Result<(), NavError> {
        if self.is_3d() != mode.is_3d() {
            return Err(NavError::WrongDimension);
        }
        match self {
            Self::Disc2 { center, radius } => {
                if !center.is_finite() || !radius.is_finite() || radius < 0.0 {
                    return Err(NavError::InvalidArgument);
                }
            }
            Self::Box2 { center, half, angle } => {
                if !center.is_finite() || !half.is_finite() || !angle.is_finite() || half.x < 0.0 || half.y < 0.0 {
                    return Err(NavError::InvalidArgument);
                }
            }
            Self::Cylinder3 { base, radius, height } => {
                if !base.is_finite() || !radius.is_finite() || !height.is_finite() || radius < 0.0 || height < 0.0 {
                    return Err(NavError::InvalidArgument);
                }
            }
            Self::Box3 { center, half, rotation } => {
                if !center.is_finite()
                    || !half.is_finite()
                    || !rotation.is_finite()
                    || half.x < 0.0
                    || half.y < 0.0
                    || half.z < 0.0
                    || rotation.length_squared() <= 1.0e-12
                {
                    return Err(NavError::InvalidArgument);
                }
            }
        }
        Ok(())
    }
}

/// Effect a dynamic obstacle applies to every region and link it touches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObstacleEffect {
    /// Completely closes touched regions and links (agents standing inside a blocked region may still leave).
    Block,
    /// Multiplies traversal cost by `q8 / 256.0` (must be `>= 256` so the A* heuristic remains admissible).
    CostQ8(u16),
}

impl ObstacleEffect {
    /// Validate that `CostQ8` multipliers are at least `256` (`1.0x`).
    pub const fn validate(self) -> Result<(), NavError> {
        match self {
            Self::Block => Ok(()),
            Self::CostQ8(q) if q >= AREA_COST_ONE_Q8 => Ok(()),
            Self::CostQ8(_) => Err(NavError::InvalidArgument),
        }
    }
}

/// Dynamic obstacle descriptor submitted to [`Navigation::add_obstacle`](crate::Navigation::add_obstacle).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Obstacle {
    /// Obstacle volume in world units.
    pub shape: ObstacleShape,
    /// Extra horizontal clearance added around `shape` in world units (`>= 0`).
    pub clearance: f32,
    /// Whether this obstacle blocks traversal or raises traversal cost.
    pub effect: ObstacleEffect,
    /// Caller/module ownership tag (opaque to the core runtime; used by scripts/games).
    pub owner: u64,
    /// When `true` (only valid with [`ObstacleEffect::Block`]), background carving cuts a precise
    /// hole around this obstacle once it has come to rest.
    pub carve: bool,
}

impl Obstacle {
    /// Enable or disable background carving for this obstacle.
    ///
    /// Carving is only allowed for [`ObstacleEffect::Block`] obstacles and has no effect unless
    /// [`NavigationPlugin::with_carving`](crate::NavigationPlugin::with_carving) is enabled and a
    /// map source is registered on [`NavCarving`](crate::NavCarving).
    pub const fn with_carve(mut self, carve: bool) -> Self {
        self.carve = carve;
        self
    }

    /// Validate shape, clearance, effect, carve flag and dimension compatibility with `mode`.
    pub fn validate(self, mode: NavMode) -> Result<(), NavError> {
        if !self.clearance.is_finite() || self.clearance < 0.0 {
            return Err(NavError::InvalidArgument);
        }
        self.effect.validate()?;
        if self.carve && !matches!(self.effect, ObstacleEffect::Block) {
            return Err(NavError::InvalidArgument);
        }
        self.shape.validate(mode)
    }
}

/// Compiled quantized footprint used to find touched regions and links conservatively within 1 quantum.
#[derive(Clone, Debug)]
enum PreparedKind {
    Disc {
        center: (i64, i64),
        radius_q: i64,
    },
    /// Convex CCW hull in the navigation plane (`1..=8` unique vertices) tested at distance `<= pad_q`.
    Convex {
        hull: Vec<(i64, i64)>,
        pad_q: i64,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct PreparedObstacle {
    pub(crate) mode: NavMode,
    kind: PreparedKind,
    pub(crate) query_aabb: AabbQ,
    /// Inclusive vertical overlap range in quanta for 3D (`[obs_min_y_q, obs_max_y_q]`).
    obs_y_min: i64,
    obs_y_max: i64,
    /// Quantized agent height added upward from surface base heights in 3D / `Platform2D`.
    agent_h_q: i64,
}

#[inline]
pub(crate) fn round_to_i64_with_err(v: f64, origin: f64, qpu: f64) -> Result<(i64, f64), NavError> {
    let scaled = (v - origin) * qpu;
    if !scaled.is_finite() || scaled.abs() > 1.0e14 {
        return Err(NavError::Limit);
    }
    let rounded = scaled.round();
    Ok((rounded as i64, (scaled - rounded).abs()))
}

#[inline]
pub(crate) fn clamp_i32(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

fn build_prepared_disc(
    mode: NavMode,
    q: Quantizer,
    cx_w: f64,
    cv_w: f64,
    radius_w: f64,
    clearance_w: f64,
    obs_y_min_w: f64,
    obs_y_max_w: f64,
    agent_h_w: f64,
) -> Result<PreparedObstacle, NavError> {
    let qpu = f64::from(q.quanta_per_unit());
    let origin = q.origin();
    let ox = f64::from(origin.x);
    let oy = f64::from(origin.y);
    let oz = f64::from(origin.z);
    let (u_origin, v_origin) = match mode {
        NavMode::Ground3D => (ox, -oz),
        NavMode::TopDown2D | NavMode::Platform2D => (ox, oy),
    };
    let (cu, eu) = round_to_i64_with_err(cx_w, u_origin, qpu)?;
    let (cv, ev) = round_to_i64_with_err(cv_w, v_origin, qpu)?;
    let center_err = (eu * eu + ev * ev).sqrt();
    let r_scaled = (radius_w + clearance_w) * qpu + center_err;
    if !r_scaled.is_finite() || r_scaled > 1.0e14 {
        return Err(NavError::Limit);
    }
    let radius_q = r_scaled.ceil() as i64;
    let agent_h_q = if mode == NavMode::TopDown2D { 0 } else { (agent_h_w * qpu).ceil().max(0.0) as i64 };
    // In a side view the body reaches from the surface up: an obstacle at head height counts as well.
    let below_q = if mode == NavMode::Platform2D { agent_h_q } else { 0 };
    let (obs_y_min, obs_y_max) = if mode == NavMode::Ground3D {
        (((obs_y_min_w - oy) * qpu).floor() as i64, ((obs_y_max_w - oy) * qpu).ceil() as i64)
    } else {
        (0, 0)
    };
    let query_aabb =
        plane_box_to_aabb(mode, cu - radius_q, cu + radius_q, cv - radius_q - below_q, cv + radius_q, obs_y_min - agent_h_q, obs_y_max);
    Ok(PreparedObstacle { mode, kind: PreparedKind::Disc { center: (cu, cv), radius_q }, query_aabb, obs_y_min, obs_y_max, agent_h_q })
}

fn plane_box_to_aabb(mode: NavMode, u_min: i64, u_max: i64, v_min: i64, v_max: i64, y_min_q: i64, y_max_q: i64) -> AabbQ {
    match mode {
        NavMode::Ground3D => AabbQ {
            min: QPoint::new(clamp_i32(u_min), clamp_i32(y_min_q), clamp_i32(-v_max)),
            max: QPoint::new(clamp_i32(u_max), clamp_i32(y_max_q), clamp_i32(-v_min)),
        },
        NavMode::TopDown2D | NavMode::Platform2D => {
            AabbQ { min: QPoint::new(clamp_i32(u_min), clamp_i32(v_min), 0), max: QPoint::new(clamp_i32(u_max), clamp_i32(v_max), 0) }
        }
    }
}

/// Andrews monotone chain convex hull in CCW order (deduplicated, handles 1/2/N points).
pub(crate) fn convex_hull_ccw(mut pts: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    pts.sort_unstable();
    pts.dedup();
    if pts.len() <= 2 {
        return pts;
    }
    let mut lower: Vec<(i64, i64)> = Vec::with_capacity(pts.len());
    for &p in &pts {
        while lower.len() >= 2 && orient2d_i64(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<(i64, i64)> = Vec::with_capacity(pts.len());
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && orient2d_i64(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn build_prepared_convex(
    mode: NavMode,
    q: Quantizer,
    plane_pts_w: &[(f64, f64)],
    clearance_w: f64,
    obs_y_min_w: f64,
    obs_y_max_w: f64,
    agent_h_w: f64,
) -> Result<PreparedObstacle, NavError> {
    let qpu = f64::from(q.quanta_per_unit());
    let origin = q.origin();
    let ox = f64::from(origin.x);
    let oy = f64::from(origin.y);
    let oz = f64::from(origin.z);
    let (u_origin, v_origin) = match mode {
        NavMode::Ground3D => (ox, -oz),
        NavMode::TopDown2D | NavMode::Platform2D => (ox, oy),
    };
    let mut max_err = 0.0f64;
    let mut qpts = Vec::with_capacity(plane_pts_w.len());
    let (mut u_min, mut u_max) = (i64::MAX, i64::MIN);
    let (mut v_min, mut v_max) = (i64::MAX, i64::MIN);
    for &(uw, vw) in plane_pts_w {
        let (uq, eu) = round_to_i64_with_err(uw, u_origin, qpu)?;
        let (vq, ev) = round_to_i64_with_err(vw, v_origin, qpu)?;
        let err = (eu * eu + ev * ev).sqrt();
        if err > max_err {
            max_err = err;
        }
        u_min = u_min.min(uq);
        u_max = u_max.max(uq);
        v_min = v_min.min(vq);
        v_max = v_max.max(vq);
        qpts.push((uq, vq));
    }
    let hull = convex_hull_ccw(qpts);
    let pad_scaled = clearance_w * qpu + max_err;
    if !pad_scaled.is_finite() || pad_scaled > 1.0e14 {
        return Err(NavError::Limit);
    }
    let pad_q = pad_scaled.ceil() as i64;
    let agent_h_q = if mode == NavMode::TopDown2D { 0 } else { (agent_h_w * qpu).ceil().max(0.0) as i64 };
    // In a side view the body reaches from the surface up: an obstacle at head height counts as well.
    let below_q = if mode == NavMode::Platform2D { agent_h_q } else { 0 };
    let (obs_y_min, obs_y_max) = if mode == NavMode::Ground3D {
        (((obs_y_min_w - oy) * qpu).floor() as i64, ((obs_y_max_w - oy) * qpu).ceil() as i64)
    } else {
        (0, 0)
    };
    let query_aabb =
        plane_box_to_aabb(mode, u_min - pad_q, u_max + pad_q, v_min - pad_q - below_q, v_max + pad_q, obs_y_min - agent_h_q, obs_y_max);
    Ok(PreparedObstacle { mode, kind: PreparedKind::Convex { hull, pad_q }, query_aabb, obs_y_min, obs_y_max, agent_h_q })
}

/// Rotate local `(lx, ly, lz)` by a unit quaternion `(qx, qy, qz, qw)` in `f64` for cross-target determinism.
pub(crate) fn rotate_f64(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let (qx, qy, qz, qw) = (q[0], q[1], q[2], q[3]);
    let tx = 2.0 * (qy * v[2] - qz * v[1]);
    let ty = 2.0 * (qz * v[0] - qx * v[2]);
    let tz = 2.0 * (qx * v[1] - qy * v[0]);
    [v[0] + qw * tx + (qy * tz - qz * ty), v[1] + qw * ty + (qz * tx - qx * tz), v[2] + qw * tz + (qx * ty - qy * tx)]
}

impl PreparedObstacle {
    pub(crate) fn from_shape(mesh: &NavMesh, shape: ObstacleShape, clearance: f32) -> Result<Self, NavError> {
        let mode = mesh.mode();
        let q = mesh.quantizer();
        let agent_h = f64::from(mesh.profile().height);
        let clear = f64::from(clearance);
        match shape {
            ObstacleShape::Disc2 { center, radius } => {
                build_prepared_disc(mode, q, f64::from(center.x), f64::from(center.y), f64::from(radius), clear, 0.0, 0.0, agent_h)
            }
            ObstacleShape::Box2 { center, half, angle } => {
                let a = f64::from(angle);
                let (s, c) = libm::sincos(a);
                let (cx, cy) = (f64::from(center.x), f64::from(center.y));
                let (hx, hy) = (f64::from(half.x), f64::from(half.y));
                let pts = [
                    (cx + (-hx * c - -hy * s), cy + (-hx * s + -hy * c)),
                    (cx + (hx * c - -hy * s), cy + (hx * s + -hy * c)),
                    (cx + (hx * c - hy * s), cy + (hx * s + hy * c)),
                    (cx + (-hx * c - hy * s), cy + (-hx * s + hy * c)),
                ];
                build_prepared_convex(mode, q, &pts, clear, 0.0, 0.0, agent_h)
            }
            ObstacleShape::Cylinder3 { base, radius, height } => build_prepared_disc(
                mode,
                q,
                f64::from(base.x),
                -f64::from(base.z),
                f64::from(radius),
                clear,
                f64::from(base.y),
                f64::from(base.y) + f64::from(height),
                agent_h,
            ),
            ObstacleShape::Box3 { center, half, rotation } => {
                let rlen = ((f64::from(rotation.x) * f64::from(rotation.x))
                    + (f64::from(rotation.y) * f64::from(rotation.y))
                    + (f64::from(rotation.z) * f64::from(rotation.z))
                    + (f64::from(rotation.w) * f64::from(rotation.w)))
                .sqrt();
                let qn = [
                    f64::from(rotation.x) / rlen,
                    f64::from(rotation.y) / rlen,
                    f64::from(rotation.z) / rlen,
                    f64::from(rotation.w) / rlen,
                ];
                let (cx, cy, cz) = (f64::from(center.x), f64::from(center.y), f64::from(center.z));
                let (hx, hy, hz) = (f64::from(half.x), f64::from(half.y), f64::from(half.z));
                let mut plane_pts = Vec::with_capacity(8);
                let (mut y_min, mut y_max) = (f64::INFINITY, f64::NEG_INFINITY);
                for sx in [-hx, hx] {
                    for sy in [-hy, hy] {
                        for sz in [-hz, hz] {
                            let rw = rotate_f64(qn, [sx, sy, sz]);
                            let wy = cy + rw[1];
                            y_min = y_min.min(wy);
                            y_max = y_max.max(wy);
                            plane_pts.push((cx + rw[0], -(cz + rw[2])));
                        }
                    }
                }
                build_prepared_convex(mode, q, &plane_pts, clear, y_min, y_max, agent_h)
            }
        }
    }

    pub(crate) fn touches_region(&self, mesh: &NavMesh, region: &Region) -> bool {
        if !aabb_intersects(self.mode, self.query_aabb, region.bounds) {
            return false;
        }
        if self.mode == NavMode::Ground3D {
            let r_min_y = region.bounds.min.y as i64;
            let r_max_y = region.bounds.max.y as i64;
            if r_max_y + self.agent_h_q < self.obs_y_min || r_min_y > self.obs_y_max {
                return false;
            }
        }
        let verts = mesh.region_vertices(region);
        let mut poly: [(i64, i64); 8] = [(0, 0); 8];
        let poly_len = match region.kind {
            RegionKind::Waypoint => {
                let p = verts[0].plane(self.mode);
                poly[0] = (p.0 as i64, p.1 as i64);
                1
            }
            RegionKind::SurfaceInterval => {
                let a = verts[0].plane(self.mode);
                let b = verts[1].plane(self.mode);
                let a64 = (a.0 as i64, a.1 as i64);
                let b64 = (b.0 as i64, b.1 as i64);
                if self.agent_h_q > 0 {
                    // Extrude platform segment upward by agent height (CCW quad since a.x < b.x).
                    poly[0] = a64;
                    poly[1] = b64;
                    poly[2] = (b64.0, b64.1 + self.agent_h_q);
                    poly[3] = (a64.0, a64.1 + self.agent_h_q);
                    4
                } else {
                    poly[0] = a64;
                    poly[1] = b64;
                    2
                }
            }
            RegionKind::ConvexPolygon => {
                for (i, v) in verts.iter().enumerate() {
                    let p = v.plane(self.mode);
                    poly[i] = (p.0 as i64, p.1 as i64);
                }
                verts.len()
            }
        };
        self.touches_convex(&poly[..poly_len])
    }

    pub(crate) fn touches_segment(&self, a: QPoint, b: QPoint) -> bool {
        if self.mode == NavMode::Ground3D {
            let lo_y = (a.y as i64).min(b.y as i64);
            let hi_y = (a.y as i64).max(b.y as i64);
            if hi_y + self.agent_h_q < self.obs_y_min || lo_y > self.obs_y_max {
                return false;
            }
        }
        let pa = a.plane(self.mode);
        let pb = b.plane(self.mode);
        let seg = [(pa.0 as i64, pa.1 as i64), (pb.0 as i64, pb.1 as i64)];
        if self.mode == NavMode::Platform2D && self.agent_h_q > 0 {
            // The body above the line of the feet, counter-clockwise.
            let [l, r] = if seg[0].0 <= seg[1].0 { seg } else { [seg[1], seg[0]] };
            if l.0 == r.0 {
                return self.touches_convex(&[(l.0, l.1.min(r.1)), (l.0, l.1.max(r.1) + self.agent_h_q)]);
            }
            return self.touches_convex(&[l, r, (r.0, r.1 + self.agent_h_q), (l.0, l.1 + self.agent_h_q)]);
        }
        if seg[0] == seg[1] { self.touches_convex(&seg[..1]) } else { self.touches_convex(&seg) }
    }

    fn touches_convex(&self, poly: &[(i64, i64)]) -> bool {
        match &self.kind {
            PreparedKind::Disc { center, radius_q } => {
                let r_sq = (*radius_q as i128) * (*radius_q as i128);
                point_to_convex_within_dist_sq(*center, poly, r_sq as u128)
            }
            PreparedKind::Convex { hull, pad_q } => {
                let p_sq = (*pad_q as i128) * (*pad_q as i128);
                convex_within_dist_sq(poly, hull, p_sq as u128)
            }
        }
    }

    /// Collect candidate region indices via the mesh's flat BVH and filter by exact/conservative overlap.
    pub(crate) fn collect_regions(&self, mesh: &NavMesh, out: &mut Vec<u32>) {
        out.clear();
        let spatial = mesh.spatial();
        if spatial.is_empty() {
            return;
        }
        let nodes = spatial.nodes();
        let order = spatial.region_order();
        let regions = mesh.regions();
        let mut stack = [0u32; MAX_BVH_STACK];
        let mut sp = 1usize;
        while sp > 0 {
            sp -= 1;
            let node = nodes[stack[sp] as usize];
            if !aabb_intersects(self.mode, self.query_aabb, node.bounds) {
                continue;
            }
            if node.is_leaf() {
                let start = node.left_or_start as usize;
                let end = start + node.count as usize;
                for &rid in &order[start..end] {
                    if self.touches_region(mesh, &regions[rid as usize]) {
                        out.push(rid);
                    }
                }
            } else if sp + 2 <= MAX_BVH_STACK {
                let left = node.left_or_start;
                stack[sp] = left + 1;
                stack[sp + 1] = left;
                sp += 2;
            }
        }
    }
}

#[inline]
pub(crate) fn aabb_intersects(mode: NavMode, a: AabbQ, b: AabbQ) -> bool {
    let x = a.max.x >= b.min.x && a.min.x <= b.max.x;
    let y = a.max.y >= b.min.y && a.min.y <= b.max.y;
    if mode.is_3d() { x && y && a.max.z >= b.min.z && a.min.z <= b.max.z } else { x && y }
}

/// Returns `true` if `p` is inside or on the boundary of a CCW convex polygon (`>= 3` vertices).
fn point_in_convex_ccw(p: (i64, i64), poly: &[(i64, i64)]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        if orient2d_i64(a, b, p) < 0 {
            return false;
        }
    }
    true
}

/// Exact test whether `p` lies within `sqrt(r_sq)` of the segment `[a, b]`, without any rounding.
fn point_to_segment_within_dist_sq(p: (i64, i64), a: (i64, i64), b: (i64, i64), r_sq: u128) -> bool {
    let abx = b.0 as i128 - a.0 as i128;
    let aby = b.1 as i128 - a.1 as i128;
    let apx = p.0 as i128 - a.0 as i128;
    let apy = p.1 as i128 - a.1 as i128;
    let len_sq = (abx * abx + aby * aby) as u128;
    if len_sq == 0 {
        return (apx * apx + apy * apy) as u128 <= r_sq;
    }
    let dot = apx * abx + apy * aby;
    if dot <= 0 {
        return (apx * apx + apy * apy) as u128 <= r_sq;
    }
    if dot as u128 >= len_sq {
        let bpx = p.0 as i128 - b.0 as i128;
        let bpy = p.1 as i128 - b.1 as i128;
        return (bpx * bpx + bpy * bpy) as u128 <= r_sq;
    }
    // Perpendicular distance squared = (ab x ap)^2 / len_sq. Map coordinates stay below 2^28, so the
    // cross product squared fits; a right side that does not fit is larger than any of them.
    let cross = (abx * apy - aby * apx).unsigned_abs();
    let cross_sq = cross.saturating_mul(cross);
    r_sq.checked_mul(len_sq).is_none_or(|rhs| cross_sq <= rhs)
}

/// Exact integer check whether point `p` lies within distance `sqrt(r_sq)` of convex shape `poly`.
fn point_to_convex_within_dist_sq(p: (i64, i64), poly: &[(i64, i64)], r_sq: u128) -> bool {
    match poly.len() {
        0 => false,
        1 => {
            let dx = p.0 as i128 - poly[0].0 as i128;
            let dy = p.1 as i128 - poly[0].1 as i128;
            (dx * dx + dy * dy) as u128 <= r_sq
        }
        2 => point_to_segment_within_dist_sq(p, poly[0], poly[1], r_sq),
        _ => {
            if point_in_convex_ccw(p, poly) {
                return true;
            }
            for i in 0..poly.len() {
                if point_to_segment_within_dist_sq(p, poly[i], poly[(i + 1) % poly.len()], r_sq) {
                    return true;
                }
            }
            false
        }
    }
}

fn convex_within_dist_sq(a: &[(i64, i64)], b: &[(i64, i64)], r_sq: u128) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    // Check direct containment / intersection.
    if a.iter().any(|&p| point_in_convex_ccw(p, b)) || b.iter().any(|&p| point_in_convex_ccw(p, a)) {
        return true;
    }
    let a_edges = if a.len() == 1 {
        0
    } else if a.len() == 2 {
        1
    } else {
        a.len()
    };
    let b_edges = if b.len() == 1 {
        0
    } else if b.len() == 2 {
        1
    } else {
        b.len()
    };
    for i in 0..a_edges {
        let a0 = a[i];
        let a1 = a[(i + 1) % a.len()];
        for j in 0..b_edges {
            let b0 = b[j];
            let b1 = b[(j + 1) % b.len()];
            if segments_intersect_closed_i64(a0, a1, b0, b1) {
                return true;
            }
        }
    }
    // Check exact vertex-to-edge/vertex distances without rounding error.
    if b_edges == 0 {
        for &p in a {
            let dx = p.0 as i128 - b[0].0 as i128;
            let dy = p.1 as i128 - b[0].1 as i128;
            if (dx * dx + dy * dy) as u128 <= r_sq {
                return true;
            }
        }
    } else {
        for &p in a {
            for j in 0..b_edges {
                if point_to_segment_within_dist_sq(p, b[j], b[(j + 1) % b.len()], r_sq) {
                    return true;
                }
            }
        }
    }
    if a_edges == 0 {
        for &p in b {
            let dx = p.0 as i128 - a[0].0 as i128;
            let dy = p.1 as i128 - a[0].1 as i128;
            if (dx * dx + dy * dy) as u128 <= r_sq {
                return true;
            }
        }
    } else {
        for &p in b {
            for i in 0..a_edges {
                if point_to_segment_within_dist_sq(p, a[i], a[(i + 1) % a.len()], r_sq) {
                    return true;
                }
            }
        }
    }
    false
}
