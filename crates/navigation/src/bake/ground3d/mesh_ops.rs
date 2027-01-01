//! Height interpolation, portal pairing, per-item validation and BVH-accelerated 3D link
//! snapping helpers for [`GroundMeshAssembleJob`](crate::bake::ground3d::mesh::GroundMeshAssembleJob).

use crate::bake::ground3d::spans::{NO_SPAN, WalkGrid, smooth};
use crate::bake::types::BakeError;
use crate::error::TopologyError;
use crate::geometry::distance::{dist_sq_qpoint, point_to_aabb_within_extent};
use crate::geometry::predicates::{PolygonCheck, div_round_nearest_i128, validate_convex_ccw_plane};
use crate::geometry::projection::closest_point_on_convex_3d;
use crate::graph::mesh::NavMesh;
use crate::graph::region::{Region, TransitionKind};
use crate::graph::spatial::SpatialIndex;
use crate::units::{AabbQ, MAX_AREAS, NavMode, QPoint};

/// Symmetric integer midpoint rounded nearest.
pub(crate) fn avg_i32(a: i32, b: i32) -> i32 {
    div_round_nearest_i128(i128::from(a) + i128::from(b), 2) as i32
}

/// Linearly interpolate height `y` along 3D segment `(a, b)` at `(px, pz)`.
pub(crate) fn lerp_edge_y(a: QPoint, b: QPoint, px: i32, pz: i32) -> i32 {
    let dx = i128::from(b.x) - i128::from(a.x);
    let dz = i128::from(b.z) - i128::from(a.z);
    if dx.abs() >= dz.abs() {
        if dx == 0 {
            return a.y;
        }
        let num = (i128::from(b.y) - i128::from(a.y)) * (i128::from(px) - i128::from(a.x));
        (i128::from(a.y) + div_round_nearest_i128(num, dx)) as i32
    } else {
        let num = (i128::from(b.y) - i128::from(a.y)) * (i128::from(pz) - i128::from(a.z));
        (i128::from(a.y) + div_round_nearest_i128(num, dz)) as i32
    }
}

/// Compute layer-safe canonical height of grid corner `(vx, vz)` by BFS over the connected
/// walkable spans among the 4 cells incident to `(vx, vz)`. Only links over a continuous surface
/// are followed (see [`smooth`]), so each side of a stair riser gets its own height.
pub(crate) fn compute_corner_height(wg: &WalkGrid, seed: u32, vx: i64, vz: i64, detail_max_error_q: i32) -> (i32, u32) {
    let mut visited = [NO_SPAN; 4];
    let mut v_len = 0usize;
    let mut stack = [seed, NO_SPAN, NO_SPAN, NO_SPAN];
    let mut s_len = 1usize;

    let in_quad = |cx: i64, cz: i64| -> bool { (cx == vx - 1 || cx == vx) && (cz == vz - 1 || cz == vz) };

    while s_len > 0 {
        s_len -= 1;
        let u = stack[s_len];
        if visited[..v_len].contains(&u) {
            continue;
        }
        if v_len < 4 {
            visited[v_len] = u;
            v_len += 1;
        }
        let su = wg.spans[u as usize];
        for dir in 0..4 {
            let nb = su.neighbors[dir];
            if nb == NO_SPAN || !wg.spans[nb as usize].alive {
                continue;
            }
            let sn = wg.spans[nb as usize];
            if in_quad(sn.cx, sn.cz) && smooth(&su, &sn, detail_max_error_q) && !visited[..v_len].contains(&nb) && s_len < 4 {
                stack[s_len] = nb;
                s_len += 1;
            }
        }
    }

    let mut sum = 0i128;
    let mut min_id = seed;
    for &id in &visited[..v_len] {
        sum += i128::from(wg.spans[id as usize].walk_y_q);
        if id < min_id {
            min_id = id;
        }
    }
    let y = div_round_nearest_i128(sum, v_len as i128) as i32;
    (y, min_id)
}

/// Check that every cell inside candidate rectangle `[w x h]` rooted at `seed` matches the
/// height interpolated across its 4 corners' fan triangles within `detail_err`.
pub(crate) fn rect_height_ok(wg: &WalkGrid, corner_y: &[[i32; 4]], seed: u32, w: usize, h: usize, detail_err: i64) -> bool {
    let mut row_head = seed;
    let mut top_right = seed;
    let mut bot_left = seed;
    let mut bot_right = seed;
    for rz in 0..h {
        let mut cur = row_head;
        for rx in 0..w {
            if rz == 0 && rx + 1 == w {
                top_right = cur;
            }
            if rz + 1 == h && rx == 0 {
                bot_left = cur;
            }
            if rz + 1 == h && rx + 1 == w {
                bot_right = cur;
            }
            if rx + 1 < w {
                cur = wg.spans[cur as usize].neighbors[1];
                if cur == NO_SPAN {
                    return false;
                }
            }
        }
        if rz + 1 < h {
            row_head = wg.spans[row_head as usize].neighbors[3];
            if row_head == NO_SPAN {
                return false;
            }
        }
    }

    let y0 = i64::from(corner_y[seed as usize][0]);
    let y1 = i64::from(corner_y[bot_left as usize][1]);
    let y2 = i64::from(corner_y[bot_right as usize][2]);
    let y3 = i64::from(corner_y[top_right as usize][3]);

    let flat = y0 == y1 && y1 == y2 && y2 == y3;
    let wi = w as i128;
    let hi = h as i128;

    let mut row_head = seed;
    for rz in 0..h {
        let mut cur = row_head;
        for rx in 0..w {
            let cy = corner_y[cur as usize];
            if flat {
                let s = wg.spans[cur as usize];
                if (i64::from(s.walk_y_q) - y0).abs() > detail_err {
                    return false;
                }
                for &v in &cy {
                    if (i64::from(v) - y0).abs() > detail_err {
                        return false;
                    }
                }
            } else {
                for (ci, &(ox, oz)) in [(0usize, 0usize), (0, 1), (1, 1), (1, 0)].iter().enumerate() {
                    let interp = fan_interp(y0, y1, y2, y3, (rx + ox) as i128, (rz + oz) as i128, wi, hi);
                    if (i64::from(cy[ci]) - interp).abs() > detail_err {
                        return false;
                    }
                }
                let s = wg.spans[cur as usize];
                let interp_c = fan_interp(y0, y1, y2, y3, rx as i128 * 2 + 1, rz as i128 * 2 + 1, wi * 2, hi * 2);
                if (i64::from(s.walk_y_q) - interp_c).abs() > detail_err {
                    return false;
                }
            }
            if rx + 1 < w {
                cur = wg.spans[cur as usize].neighbors[1];
            }
        }
        if rz + 1 < h {
            row_head = wg.spans[row_head as usize].neighbors[3];
        }
    }
    true
}

fn fan_interp(y0: i64, y1: i64, y2: i64, y3: i64, u: i128, v: i128, w: i128, h: i128) -> i64 {
    // Diagonal `(0,0) -> (w,h)`: `u * h <= v * w` uses `(v0, v1, v2)`, else `(v0, v2, v3)`.
    let den = w * h;
    let num = if u * h <= v * w {
        (h - v) * w * i128::from(y0) + (v * w - u * h) * i128::from(y1) + u * h * i128::from(y2)
    } else {
        (w - u) * h * i128::from(y0) + v * w * i128::from(y2) + (u * h - v * w) * i128::from(y3)
    };
    div_round_nearest_i128(num, den) as i64
}

/// Pair one portal transition with its exact reversed reciprocal on the target region.
pub(crate) fn pair_one_portal(mesh: &mut NavMesh, idx: usize) -> Result<(), BakeError> {
    let t = mesh.transitions[idx];
    if t.kind != TransitionKind::Portal {
        return Ok(());
    }
    let p_idx = t.portal_or_action as usize;
    if mesh.portals[p_idx].reciprocal != u32::MAX {
        return Ok(());
    }
    let p = mesh.portals[p_idx];
    let to_r = &mesh.regions[t.to as usize];
    let start = to_r.transition_start as usize;
    let end = start + to_r.transition_count as usize;
    let candidates = &mesh.transitions[start..end];
    let offset = start + candidates.partition_point(|edge| edge.to < t.from);
    for cand in offset..end {
        let ct = mesh.transitions[cand];
        if ct.to != t.from || ct.kind != TransitionKind::Portal {
            break;
        }
        {
            let cp_idx = ct.portal_or_action as usize;
            let cp = mesh.portals[cp_idx];
            if cp.left == p.right && cp.right == p.left {
                mesh.portals[p_idx].reciprocal = cand as u32;
                mesh.portals[cp_idx].reciprocal = idx as u32;
                return Ok(());
            }
        }
    }
    Err(TopologyError::ReciprocalPortalMismatch { transition: idx as u32 }.into())
}

/// Validate invariants for a single generated 3D ground region.
pub(crate) fn validate_one_region(mesh: &NavMesh, idx: usize) -> Result<(), BakeError> {
    let r = &mesh.regions[idx];
    if r.id != idx as u32 {
        return Err(TopologyError::InvalidTransitionRange { region: r.id }.into());
    }
    if usize::from(r.area) >= MAX_AREAS {
        return Err(TopologyError::InvalidArea { region: r.id, area: r.area }.into());
    }
    let verts = mesh.region_vertices(r);
    if !(3..=8).contains(&verts.len()) || verts.iter().any(|v| !v.is_in_range(NavMode::Ground3D)) {
        return Err(TopologyError::InvalidVertexCount { region: r.id, count: verts.len() }.into());
    }
    if validate_convex_ccw_plane(NavMode::Ground3D, verts) != PolygonCheck::Valid {
        return Err(TopologyError::NonConvexPolygon { region: r.id }.into());
    }
    let bounds = AabbQ::from_points(verts).ok_or(BakeError::InvalidConfig { reason: "empty polygon" })?;
    if bounds != r.bounds {
        return Err(TopologyError::InvalidBounds { region: r.id }.into());
    }
    Ok(())
}

/// Validate invariants for a single generated 3D ground transition.
pub(crate) fn validate_one_transition(mesh: &NavMesh, idx: usize) -> Result<(), BakeError> {
    let t = &mesh.transitions[idx];
    let tid = idx as u32;
    if t.id != tid || t.from as usize >= mesh.regions.len() || t.to as usize >= mesh.regions.len() {
        return Err(TopologyError::RegionOutOfBounds { transition: tid, region: t.to }.into());
    }
    match t.kind {
        TransitionKind::Portal => {
            if t.from == t.to {
                return Err(TopologyError::SelfLoop { transition: tid }.into());
            }
            let p = mesh.portals.get(t.portal_or_action as usize).ok_or(TopologyError::InvalidPortalIndex { transition: tid })?;
            let recip_t = mesh.transitions.get(p.reciprocal as usize).ok_or(TopologyError::ReciprocalPortalMismatch { transition: tid })?;
            let recip_p =
                mesh.portals.get(recip_t.portal_or_action as usize).ok_or(TopologyError::ReciprocalPortalMismatch { transition: tid })?;
            if recip_t.kind != TransitionKind::Portal
                || recip_t.from != t.to
                || recip_t.to != t.from
                || recip_p.reciprocal != tid
                || recip_p.left != p.right
                || recip_p.right != p.left
            {
                return Err(TopologyError::ReciprocalPortalMismatch { transition: tid }.into());
            }
        }
        TransitionKind::Link => {
            let a = mesh.actions.get(t.portal_or_action as usize).ok_or(TopologyError::InvalidActionIndex { transition: tid })?;
            if !a.takeoff.is_in_range(NavMode::Ground3D) || !a.landing.is_in_range(NavMode::Ground3D) {
                return Err(TopologyError::CoordinateOutOfRange { region: t.from }.into());
            }
        }
        TransitionKind::WaypointEdge => {
            return Err(TopologyError::IncompatibleTransitionKind { transition: tid }.into());
        }
    }
    Ok(())
}

fn point_to_aabb_dist_sq_3d(p: QPoint, bounds: AabbQ, h_ext_q: i64, up_q: i64, down_q: i64) -> Option<u128> {
    if !point_to_aabb_within_extent(NavMode::Ground3D, p, bounds, h_ext_q, up_q, down_q) {
        return None;
    }
    let dx = if p.x < bounds.min.x {
        i128::from(bounds.min.x) - i128::from(p.x)
    } else if p.x > bounds.max.x {
        i128::from(p.x) - i128::from(bounds.max.x)
    } else {
        0
    };
    let dy = if p.y < bounds.min.y {
        i128::from(bounds.min.y) - i128::from(p.y)
    } else if p.y > bounds.max.y {
        i128::from(p.y) - i128::from(bounds.max.y)
    } else {
        0
    };
    let dz = if p.z < bounds.min.z {
        i128::from(bounds.min.z) - i128::from(p.z)
    } else if p.z > bounds.max.z {
        i128::from(p.z) - i128::from(bounds.max.z)
    } else {
        0
    };
    Some((dx * dx + dy * dy + dz * dz) as u128)
}

/// Resumable closest-point snap in `Ground3D` for off-mesh link attachment.
pub(super) struct GroundLinkSnap {
    point: QPoint,
    horizontal: i64,
    up: i64,
    down: i64,
    best: Option<(u128, u32, QPoint)>,
    stack: Vec<u32>,
}

impl GroundLinkSnap {
    pub(super) fn new(spatial: &SpatialIndex, point: QPoint, horizontal: i64, up: i64, down: i64) -> Self {
        let stack = if spatial.is_empty() { Vec::new() } else { vec![0] };
        Self { point, horizontal, up, down, best: None, stack }
    }

    pub(super) fn step(&mut self, regions: &[Region], vertices: &[QPoint], spatial: &SpatialIndex) -> bool {
        let Some(index) = self.stack.pop() else { return true };
        let node = spatial.nodes()[index as usize];
        if self.may_improve(node.bounds) {
            if node.is_leaf() {
                let start = node.left_or_start as usize;
                let end = start + node.count as usize;
                for &rid in &spatial.region_order()[start..end] {
                    let region = &regions[rid as usize];
                    if !self.may_improve(region.bounds) {
                        continue;
                    }
                    let start = region.vertex_start as usize;
                    let end = start + usize::from(region.vertex_count);
                    if let Some(projected) =
                        closest_point_on_convex_3d(&vertices[start..end], self.point, self.horizontal, self.up, self.down)
                    {
                        let distance = dist_sq_qpoint(NavMode::Ground3D, projected, self.point);
                        if self.best.is_none_or(|(d, id, _)| (distance, rid) < (d, id)) {
                            self.best = Some((distance, rid, projected));
                        }
                    }
                }
            } else {
                let left = node.left_or_start;
                self.stack.push(left + 1);
                self.stack.push(left);
            }
        }
        self.stack.is_empty()
    }

    fn may_improve(&self, bounds: AabbQ) -> bool {
        let best = self.best.map_or(u128::MAX, |(distance, _, _)| distance);
        point_to_aabb_dist_sq_3d(self.point, bounds, self.horizontal, self.up, self.down).is_some_and(|d| d <= best)
    }

    pub(super) fn finish(self) -> Option<(u32, QPoint)> {
        self.best.map(|(_, region, point)| (region, point))
    }
}
