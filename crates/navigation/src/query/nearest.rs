//! Bounded deterministic nearest-point query using the flat spatial BVH.

use crate::config::WorkBudget;
use crate::error::NavError;
use crate::geometry::distance::{dist_sq_qpoint, point_to_aabb_dist_sq_plane, point_to_aabb_within_extent};
use crate::geometry::projection::{closest_point_on_convex_2d, closest_point_on_convex_3d, closest_point_on_surface_interval};
use crate::graph::mesh::{NavMesh, NavSnapshot};
use crate::graph::overlay::NavOverlay;
use crate::graph::region::RegionKind;
use crate::ids::{RegionId, RegionRef};
use crate::query::filter::NavFilter;
use crate::query::scratch::SearchScratch;
use crate::units::{NavExtent, NavMode, NavPoint, QPoint};

/// Projected position on a navigation mesh returned by nearest-point queries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavLocation {
    /// Projected world-space position.
    pub point: NavPoint,
    /// Region containing the projected point.
    pub region: RegionRef,
    /// Area identifier of that region.
    pub area: u8,
    /// Euclidean distance from the query point to `point` in world units.
    pub distance: f32,
}

/// Parameters for a bounded nearest-point lookup.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NearestQuery {
    /// World-space position to project.
    pub point: NavPoint,
    /// Explicit horizontal and vertical search extents (`up = 0.0` for downward-only grounding).
    pub extent: NavExtent,
    /// Optional preferred region hint (for disambiguating stacked 3D layers on equal distance).
    pub region_hint: Option<RegionId>,
    /// Whether to consider regions blocked by dynamic obstacles (defaults to `false`).
    pub include_blocked: bool,
}

impl NearestQuery {
    /// Build a nearest-point query with no region hint (skipping blocked regions).
    pub const fn new(point: NavPoint, extent: NavExtent) -> Self {
        Self { point, extent, region_hint: None, include_blocked: false }
    }

    /// Attach a region hint to prefer when disambiguating stacked floors.
    pub const fn with_hint(mut self, hint: RegionId) -> Self {
        self.region_hint = Some(hint);
        self
    }

    /// Set whether regions blocked by dynamic obstacles may be returned.
    pub const fn with_include_blocked(mut self, include: bool) -> Self {
        self.include_blocked = include;
        self
    }
}

/// Cooperative nearest-point search state reusing a caller-owned BVH stack.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NearestState {
    query_q: QPoint,
    h_ext: i64,
    up: i64,
    down: i64,
    hint: Option<u32>,
    leaf_start: usize,
    leaf_end: usize,
    best_dist_sq: u128,
    best_region: u32,
    best_point: QPoint,
    found: bool,
    done: bool,
}

impl NearestState {
    pub(crate) fn init(
        mesh: &NavMesh,
        point: NavPoint,
        extent: NavExtent,
        hint: Option<RegionId>,
        bvh_stack: &mut Vec<u32>,
    ) -> Result<Self, NavError> {
        extent.validate()?;
        let q = mesh.quantizer();
        let query_q = q.quantize_point(mesh.mode(), point)?;
        let h_ext = q.quantize_extent_ceil(extent.horizontal)?;
        let up = q.quantize_extent_ceil(extent.up)?;
        let down = q.quantize_extent_ceil(extent.down)?;
        bvh_stack.clear();
        let empty = mesh.spatial().is_empty();
        if !empty {
            if bvh_stack.capacity() == 0 {
                return Err(NavError::Limit);
            }
            bvh_stack.push(0);
        }
        Ok(Self {
            query_q,
            h_ext,
            up,
            down,
            hint: hint.map(|r| r.0),
            leaf_start: 0,
            leaf_end: 0,
            best_dist_sq: u128::MAX,
            best_region: u32::MAX,
            best_point: QPoint::default(),
            found: false,
            done: empty,
        })
    }

    pub(crate) fn step(
        &mut self,
        mesh: &NavMesh,
        overlay: Option<&NavOverlay>,
        include_blocked: bool,
        filter: &NavFilter,
        bvh_stack: &mut Vec<u32>,
        work: &mut WorkBudget,
    ) -> Result<bool, NavError> {
        let mode = mesh.mode();
        let nodes = mesh.spatial().nodes();
        let order = mesh.spatial().region_order();
        let regions = mesh.regions();

        while !self.done {
            if self.leaf_start < self.leaf_end {
                if !work.consume(1) {
                    return Ok(false);
                }
                let rid = order[self.leaf_start];
                self.leaf_start += 1;
                let r = &regions[rid as usize];
                if !filter.allows_area(r.area) {
                    continue;
                }
                if !include_blocked && overlay.is_some_and(|ov| ov.is_region_blocked(rid)) {
                    continue;
                }
                if !point_to_aabb_within_extent(mode, self.query_q, r.bounds, self.h_ext, self.up, self.down) {
                    continue;
                }
                if let Some(proj) = project_region_bounded(mesh, rid, self.query_q, self.h_ext, self.up, self.down) {
                    let d2 = dist_sq_qpoint(mode, proj, self.query_q);
                    if self.is_better(d2, rid) {
                        self.found = true;
                        self.best_dist_sq = d2;
                        self.best_region = rid;
                        self.best_point = proj;
                    }
                }
                continue;
            }

            let Some(node_idx) = bvh_stack.pop() else {
                self.done = true;
                return Ok(true);
            };
            if !work.consume(1) {
                bvh_stack.push(node_idx);
                return Ok(false);
            }
            let node = nodes[node_idx as usize];
            if !point_to_aabb_within_extent(mode, self.query_q, node.bounds, self.h_ext, self.up, self.down) {
                continue;
            }
            // Lower bound pruning: horizontal distance alone never exceeds full 3D distance.
            if self.found && point_to_aabb_dist_sq_plane(mode, self.query_q, node.bounds) > self.best_dist_sq {
                continue;
            }
            if node.is_leaf() {
                self.leaf_start = node.left_or_start as usize;
                self.leaf_end = self.leaf_start + node.count as usize;
            } else {
                if bvh_stack.len() + 2 > bvh_stack.capacity() {
                    return Err(NavError::Limit);
                }
                let left = node.left_or_start;
                bvh_stack.push(left + 1);
                bvh_stack.push(left);
            }
        }
        Ok(true)
    }

    fn is_better(&self, d2: u128, rid: u32) -> bool {
        if !self.found {
            return true;
        }
        if d2 != self.best_dist_sq {
            return d2 < self.best_dist_sq;
        }
        let new_hinted = self.hint == Some(rid);
        let old_hinted = self.hint == Some(self.best_region);
        if new_hinted == old_hinted { rid < self.best_region } else { new_hinted }
    }

    pub(crate) fn best(&self) -> Option<(u32, QPoint, u128)> {
        if self.found { Some((self.best_region, self.best_point, self.best_dist_sq)) } else { None }
    }

    pub(crate) fn finish_location(&self, mesh: &NavMesh) -> Option<NavLocation> {
        let (rid, pt, d2) = self.best()?;
        let r = &mesh.regions()[rid as usize];
        let q = mesh.quantizer();
        // Exact squared distance converted cleanly to world units via f64 sqrt.
        let dist_world = ((d2 as f64).sqrt() / f64::from(q.quanta_per_unit())) as f32;
        Some(NavLocation {
            point: q.dequantize_point(mesh.mode(), pt),
            region: RegionRef::new(mesh.map_id(), r.tile, mesh.revision() as u32, rid),
            area: r.area,
            distance: dist_world,
        })
    }
}

/// Project `p` onto region `rid` respecting explicit horizontal and vertical extents.
pub(crate) fn project_region_bounded(mesh: &NavMesh, rid: u32, p: QPoint, h_ext: i64, up: i64, down: i64) -> Option<QPoint> {
    let mode = mesh.mode();
    let r = &mesh.regions()[rid as usize];
    let verts = mesh.region_vertices(r);
    match r.kind {
        RegionKind::Waypoint => {
            let wp = verts[0];
            let h_sq = (h_ext as i128) * (h_ext as i128);
            let dx = wp.x as i128 - p.x as i128;
            let h_d2 = match mode {
                NavMode::Ground3D => {
                    let dz = wp.z as i128 - p.z as i128;
                    (dx * dx + dz * dz) as u128
                }
                NavMode::TopDown2D => {
                    let dy = wp.y as i128 - p.y as i128;
                    (dx * dx + dy * dy) as u128
                }
                NavMode::Platform2D => (dx * dx) as u128,
            };
            if h_d2 > h_sq as u128 {
                return None;
            }
            if mode == NavMode::TopDown2D {
                Some(wp)
            } else {
                let y = wp.y as i64;
                if y >= p.y as i64 - down && y <= p.y as i64 + up { Some(wp) } else { None }
            }
        }
        RegionKind::ConvexPolygon => match mode {
            NavMode::Ground3D => closest_point_on_convex_3d(verts, p, h_ext, up, down),
            NavMode::TopDown2D => {
                let c = closest_point_on_convex_2d(mode, verts, p)?;
                let h_sq = (h_ext as i128) * (h_ext as i128);
                let dx = c.x as i128 - p.x as i128;
                let dy = c.y as i128 - p.y as i128;
                if (dx * dx + dy * dy) as u128 <= h_sq as u128 { Some(c) } else { None }
            }
            NavMode::Platform2D => None,
        },
        RegionKind::SurfaceInterval => closest_point_on_surface_interval(verts[0], verts[1], p, h_ext, up, down),
    }
}

/// Project `p` onto region `rid` without extent bounds (used for ranking partial-path endpoints).
pub(crate) fn project_region_unbounded(mesh: &NavMesh, rid: u32, p: QPoint) -> Option<QPoint> {
    let mode = mesh.mode();
    let r = &mesh.regions()[rid as usize];
    let verts = mesh.region_vertices(r);
    match r.kind {
        RegionKind::Waypoint => Some(verts[0]),
        RegionKind::ConvexPolygon => match mode {
            NavMode::Ground3D => {
                let big = i64::from(crate::units::MAX_COORD_Q) * 4;
                closest_point_on_convex_3d(verts, p, big, big, big)
            }
            NavMode::TopDown2D => closest_point_on_convex_2d(mode, verts, p),
            NavMode::Platform2D => None,
        },
        RegionKind::SurfaceInterval => {
            let big = i64::from(crate::units::MAX_COORD_Q) * 4;
            closest_point_on_surface_interval(verts[0], verts[1], p, big, big, big)
        }
    }
}

/// Bounded nearest-point query using caller-owned `scratch` and explicit `work` budget.
///
/// Returns `Ok(None)` if no valid region falls within the extent (or if `work` ran out before
/// finishing — callers that need to resume across frames should use [`NearestSearch`] or check
/// `work.is_exhausted()`).
pub fn nearest_point(
    mesh: &NavMesh,
    query: &NearestQuery,
    filter: &NavFilter,
    scratch: &mut SearchScratch,
    work: &mut WorkBudget,
) -> Result<Option<NavLocation>, NavError> {
    filter.validate()?;
    let mut state = NearestState::init(mesh, query.point, query.extent, query.region_hint, &mut scratch.bvh_stack)?;
    let _done = state.step(mesh, None, query.include_blocked, filter, &mut scratch.bvh_stack, work)?;
    Ok(state.finish_location(mesh))
}

/// Bounded nearest-point query respecting a [`NavSnapshot`]'s dynamic overlay.
pub fn nearest_point_in_snapshot(
    snapshot: &NavSnapshot,
    query: &NearestQuery,
    filter: &NavFilter,
    scratch: &mut SearchScratch,
    work: &mut WorkBudget,
) -> Result<Option<NavLocation>, NavError> {
    filter.validate()?;
    let mesh = snapshot.mesh();
    let mut state = NearestState::init(mesh, query.point, query.extent, query.region_hint, &mut scratch.bvh_stack)?;
    let _done = state.step(mesh, snapshot.overlay(), query.include_blocked, filter, &mut scratch.bvh_stack, work)?;
    Ok(state.finish_location(mesh))
}

/// Zero-allocation bounded nearest-point lookup using a fixed stack buffer (for `&self` callers).
pub(crate) fn nearest_point_stack(
    mesh: &NavMesh,
    overlay: Option<&NavOverlay>,
    query: &NearestQuery,
    filter: &NavFilter,
    work: &mut WorkBudget,
) -> Result<Option<NavLocation>, NavError> {
    const MAX_STACK: usize = 128;
    filter.validate()?;
    query.extent.validate()?;
    let mode = mesh.mode();
    let q = mesh.quantizer();
    let query_q = q.quantize_point(mode, query.point)?;
    let h_ext = q.quantize_extent_ceil(query.extent.horizontal)?;
    let up = q.quantize_extent_ceil(query.extent.up)?;
    let down = q.quantize_extent_ceil(query.extent.down)?;

    if mesh.spatial().is_empty() {
        return Ok(None);
    }
    let nodes = mesh.spatial().nodes();
    let order = mesh.spatial().region_order();
    let regions = mesh.regions();
    let hint = query.region_hint.map(|r| r.0);

    let mut stack = [0u32; MAX_STACK];
    let mut sp = 1usize;
    let mut best: Option<(u32, QPoint, u128)> = None;

    while sp > 0 {
        if !work.consume(1) {
            break;
        }
        sp -= 1;
        let node = nodes[stack[sp] as usize];
        if !point_to_aabb_within_extent(mode, query_q, node.bounds, h_ext, up, down) {
            continue;
        }
        if let Some((_, _, best_d2)) = best
            && point_to_aabb_dist_sq_plane(mode, query_q, node.bounds) > best_d2
        {
            continue;
        }
        if node.is_leaf() {
            let start = node.left_or_start as usize;
            let end = start + node.count as usize;
            for &rid in &order[start..end] {
                if !work.consume(1) {
                    return Ok(finish_best(mesh, best));
                }
                let r = &regions[rid as usize];
                if !filter.allows_area(r.area) {
                    continue;
                }
                if !query.include_blocked && overlay.is_some_and(|ov| ov.is_region_blocked(rid)) {
                    continue;
                }
                if !point_to_aabb_within_extent(mode, query_q, r.bounds, h_ext, up, down) {
                    continue;
                }
                if let Some(proj) = project_region_bounded(mesh, rid, query_q, h_ext, up, down) {
                    let d2 = dist_sq_qpoint(mode, proj, query_q);
                    let replace = match best {
                        None => true,
                        Some((best_rid, _, best_d2)) => {
                            if d2 == best_d2 {
                                let new_h = hint == Some(rid);
                                let old_h = hint == Some(best_rid);
                                if new_h == old_h { rid < best_rid } else { new_h }
                            } else {
                                d2 < best_d2
                            }
                        }
                    };
                    if replace {
                        best = Some((rid, proj, d2));
                    }
                }
            }
        } else {
            if sp + 2 > MAX_STACK {
                return Err(NavError::Limit);
            }
            let left = node.left_or_start;
            stack[sp] = left + 1;
            stack[sp + 1] = left;
            sp += 2;
        }
    }
    Ok(finish_best(mesh, best))
}

fn finish_best(mesh: &NavMesh, best: Option<(u32, QPoint, u128)>) -> Option<NavLocation> {
    let (rid, pt, d2) = best?;
    let r = &mesh.regions()[rid as usize];
    let q = mesh.quantizer();
    let dist_world = ((d2 as f64).sqrt() / f64::from(q.quanta_per_unit())) as f32;
    Some(NavLocation {
        point: q.dequantize_point(mesh.mode(), pt),
        region: RegionRef::new(mesh.map_id(), r.tile, mesh.revision() as u32, rid),
        area: r.area,
        distance: dist_world,
    })
}

/// Cooperative, budget-bounded nearest-point search reusing a pooled [`SearchScratch`].
pub struct NearestSearch {
    snapshot: crate::graph::mesh::NavSnapshot,
    filter: NavFilter,
    include_blocked: bool,
    state: NearestState,
    scratch: SearchScratch,
}

impl NearestSearch {
    /// Validate inputs and start a cooperative nearest-point search.
    ///
    /// Returns `scratch` alongside the error if validation or initialization fails.
    #[allow(clippy::result_large_err)] // Returning scratch inline avoids heap allocation on error.
    pub fn try_begin(
        snapshot: crate::graph::mesh::NavSnapshot,
        query: NearestQuery,
        filter: NavFilter,
        mut scratch: SearchScratch,
    ) -> Result<Self, (NavError, SearchScratch)> {
        let mesh = snapshot.mesh();
        let mode = mesh.mode();
        if !query.point.matches_mode(mode) {
            return Err((NavError::WrongDimension, scratch));
        }
        if let Err(e) = filter.validate() {
            return Err((e, scratch));
        }
        scratch.clear();
        let state = match NearestState::init(mesh, query.point, query.extent, query.region_hint, &mut scratch.bvh_stack) {
            Ok(s) => s,
            Err(e) => return Err((e, scratch)),
        };
        Ok(Self { snapshot, filter, include_blocked: query.include_blocked, state, scratch })
    }

    /// Execute up to `work.remaining()` deterministic work units.
    ///
    /// Returns `Ok(None)` while pending, or `Ok(Some(location))` when finished.
    pub fn advance(&mut self, work: &mut WorkBudget) -> Result<Option<Option<NavLocation>>, NavError> {
        let mesh = self.snapshot.mesh();
        let done = self.state.step(mesh, self.snapshot.overlay(), self.include_blocked, &self.filter, &mut self.scratch.bvh_stack, work)?;
        if done { Ok(Some(self.state.finish_location(mesh))) } else { Ok(None) }
    }

    /// Reclaim the pooled [`SearchScratch`] without allocation.
    pub fn cancel(self) -> SearchScratch {
        self.scratch
    }
}
