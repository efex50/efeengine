//! Resumable convex polygon assembly, canonical global vertex heights, height-detail preserving
//! rectangle merging, exact cell-edge reciprocal portals across tile seams, BVH build, 3D link
//! snapping and incremental validation.

mod merge;
mod portals;

use std::sync::Arc;

use efeengine_platform::time::Instant;

use crate::bake::ground3d::memory::check_scratch;
use crate::bake::ground3d::mesh::merge::{GrowRect, MergeView, Rect3D};
use crate::bake::ground3d::mesh::portals::{BORDERS, Polygons, border_runs, rect_edge_region};
use crate::bake::ground3d::mesh_finalize::{DraftKind, DraftTrans, TransitionAssembly, draft_link};
use crate::bake::ground3d::mesh_ops::{
    GroundLinkSnap, compute_corner_height, pair_one_portal, validate_one_region, validate_one_transition,
};
use crate::bake::ground3d::mesh_spatial::GroundSpatialJob;
use crate::bake::ground3d::spans::{NO_SPAN, OPPOSITE_DIR, WalkGrid};
use crate::bake::ground3d::storage::ChunkVec;
use crate::bake::ground3d::types::NormalizedGround3D;
use crate::bake::types::{BakeError, BakeLimits, BakeStage, GroundInputError};
use crate::graph::mesh::NavMesh;
use crate::graph::region::{PortalEdge, Region, RegionKind};
use crate::graph::spatial::SpatialIndex;
use crate::units::{AabbQ, QPoint};

enum Phase {
    ComputeCornerHeights {
        cursor: usize,
    },
    MergeScan {
        cursor: usize,
    },
    Grow {
        cursor: usize,
        rect: GrowRect,
    },
    BuildRegions {
        cursor: usize,
    },
    CollectPortals {
        rect: usize,
        border: usize,
    },
    /// Free the cells, which nothing reads after the portals.
    ReleaseGrid,
    BuildSpatial {
        builder: Box<GroundSpatialJob>,
    },
    SnapLinks {
        cursor: usize,
        start: Option<(u32, QPoint)>,
        search: Option<GroundLinkSnap>,
    },
    Finalize,
    PairPortals {
        cursor: usize,
        mesh: Box<NavMesh>,
    },
    ValidateRegions {
        cursor: usize,
        mesh: Box<NavMesh>,
    },
    ValidateTransitions {
        cursor: usize,
        mesh: Box<NavMesh>,
    },
    Done,
}

/// Resumable builder turning a filtered [`WalkGrid`] into a validated [`NavMesh`].
pub struct GroundMeshAssembleJob {
    input: Arc<NormalizedGround3D>,
    limits: BakeLimits,
    grid: WalkGrid,
    region_ids: ChunkVec<u32>,
    /// Canonical corner heights `[SW=(cx,cz), NW=(cx,cz+1), NE=(cx+1,cz+1), SE=(cx+1,cz)]` per span.
    corner_y: ChunkVec<[i32; 4]>,
    /// Which rectangle owns each span once merged (`NO_SPAN` while unassigned).
    span_owner: ChunkVec<u32>,
    rects: ChunkVec<Rect3D>,
    vertices: Vec<QPoint>,
    regions: Vec<Region>,
    /// The BVH, from its construction to the final mesh.
    spatial: Option<SpatialIndex>,
    draft_trans: TransitionAssembly,
    drop_unsnapped_links: bool,
    dropped_links: u32,
    phase: Phase,
    work_done: u64,
    estimated_total: u64,
}

impl GroundMeshAssembleJob {
    /// Prepare mesh assembly over a filtered [`WalkGrid`] and connected-component `region_ids`.
    pub fn new(input: Arc<NormalizedGround3D>, grid: WalkGrid, region_ids: ChunkVec<u32>, limits: BakeLimits) -> Result<Self, BakeError> {
        let n = grid.spans.len();
        let est = (n as u64).saturating_mul(4).max(1);
        check_scratch(grid.memory_bytes_estimate() + region_ids.memory_bytes(), limits)?;
        Ok(Self {
            input,
            limits,
            grid,
            region_ids,
            corner_y: ChunkVec::new(),
            span_owner: ChunkVec::new(),
            rects: ChunkVec::new(),
            vertices: Vec::new(),
            regions: Vec::new(),
            spatial: None,
            draft_trans: TransitionAssembly::default(),
            drop_unsnapped_links: false,
            dropped_links: 0,
            phase: Phase::ComputeCornerHeights { cursor: 0 },
            work_done: 0,
            estimated_total: est,
        })
    }

    pub(crate) fn with_drop_unsnapped_links(mut self, drop: bool) -> Self {
        self.drop_unsnapped_links = drop;
        self
    }

    pub(crate) const fn dropped_links(&self) -> u32 {
        self.dropped_links
    }

    /// Atomic work units completed so far.
    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    /// Estimated total atomic work units.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Public progress phase corresponding to the current assembly operation.
    pub(super) const fn stage(&self) -> BakeStage {
        match self.phase {
            Phase::BuildSpatial { .. } => BakeStage::SpatialIndex,
            Phase::PairPortals { .. } | Phase::ValidateRegions { .. } | Phase::ValidateTransitions { .. } => BakeStage::Validate,
            _ => BakeStage::Assemble,
        }
    }

    /// Approximate heap bytes currently held.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let phase_bytes = match &self.phase {
            Phase::BuildSpatial { builder } => builder.memory_bytes_estimate(),
            Phase::PairPortals { mesh, .. } | Phase::ValidateRegions { mesh, .. } | Phase::ValidateTransitions { mesh, .. } => {
                mesh_bytes(mesh)
            }
            _ => 0,
        };
        let cells = self.grid.memory_bytes_estimate()
            + self.corner_y.memory_bytes()
            + self.span_owner.memory_bytes()
            + self.region_ids.memory_bytes()
            + self.rects.memory_bytes();
        let polygons = (self.regions.capacity() * size_of::<Region>() + self.vertices.capacity() * size_of::<QPoint>()) as u64;
        cells + polygons + phase_bytes + self.spatial.as_ref().map_or(0, spatial_bytes) + self.draft_trans.memory_bytes_estimate()
    }

    /// Free a piece of what only the cell phases need. `true` once all of it is gone.
    fn release_cells(&mut self) -> bool {
        self.grid.release_step()
            && self.region_ids.release_step()
            && self.corner_y.release_step()
            && self.span_owner.release_step()
            && self.rects.release_step()
    }

    /// Check the output limits and allocate regions and vertices at their exact size.
    fn reserve_polygons(&mut self, split_tris: bool) -> Result<(), BakeError> {
        let (per_rect, corners) = if split_tris { (2, 3) } else { (1, 4) };
        let regions = self.rects.len().saturating_mul(per_rect);
        let vertices = regions.saturating_mul(corners);
        for (what, value, limit) in [("regions", regions, self.limits.max_regions), ("vertices", vertices, self.limits.max_vertices)] {
            if value > limit || u32::try_from(value).is_err() {
                return Err(BakeError::Limit { what, value: value as u64, limit: limit as u64 });
            }
        }
        let value = self.memory_bytes_estimate() + (regions * size_of::<Region>() + vertices * size_of::<QPoint>()) as u64;
        check_scratch(value, self.limits)?;
        let limit = self.limits.max_scratch_bytes;
        let error = |_| BakeError::Limit { what: "scratch_bytes", value, limit };
        self.regions.try_reserve_exact(regions).map_err(error)?;
        self.vertices.try_reserve_exact(vertices).map_err(error)
    }

    /// Advance assembly by up to `max_work` units. Returns `Ok(Some(mesh))` once validated.
    pub fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<NavMesh>, BakeError> {
        let cs = i64::from(self.input.settings().cell_size_q);
        let split_tris = self.input.settings().max_vertices_per_region == 3;
        let detail = self.input.settings().detail_max_error_q;
        let mut remaining = max_work;

        while remaining > 0 {
            if let Some(dl) = deadline
                && remaining < max_work
                && Instant::now() >= dl
            {
                break;
            }
            let current = std::mem::replace(&mut self.phase, Phase::Done);
            match current {
                Phase::ComputeCornerHeights { mut cursor } => {
                    if cursor >= self.grid.spans.len() {
                        self.phase = Phase::MergeScan { cursor: 0 };
                        continue;
                    }
                    let mut heights = [0; 4];
                    let s = self.grid.spans[cursor];
                    if s.alive() {
                        // Corner offsets: 0=(0,0), 1=(0,1), 2=(1,1), 3=(1,0).
                        for (ci, &(ox, oz)) in [(0i64, 0i64), (0, 1), (1, 1), (1, 0)].iter().enumerate() {
                            let (vx, vz) = (i64::from(s.cx) + ox, i64::from(s.cz) + oz);
                            heights[ci] = compute_corner_height(&self.grid, cursor as u32, vx, vz, detail).0;
                        }
                    }
                    let bytes = self.memory_bytes_estimate();
                    self.corner_y.push(heights, bytes, self.limits)?;
                    let bytes = self.memory_bytes_estimate();
                    self.span_owner.push(NO_SPAN, bytes, self.limits)?;
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::ComputeCornerHeights { cursor };
                }
                Phase::MergeScan { cursor } => {
                    if cursor >= self.grid.spans.len() {
                        self.reserve_polygons(split_tris)?;
                        self.phase = Phase::BuildRegions { cursor: 0 };
                        continue;
                    }
                    self.phase = if self.grid.spans[cursor].alive() && self.span_owner[cursor] == NO_SPAN {
                        Phase::Grow { cursor, rect: GrowRect::new(cursor as u32, self.corner_y[cursor], self.grid.spans[cursor].walk_y_q) }
                    } else {
                        Phase::MergeScan { cursor: cursor + 1 }
                    };
                    self.work_done += 1;
                    remaining -= 1;
                }
                Phase::Grow { cursor, mut rect } => {
                    let rect_id = u32::try_from(self.rects.len()).map_err(|_| BakeError::Limit {
                        what: "regions",
                        value: self.rects.len() as u64,
                        limit: u64::from(u32::MAX),
                    })?;
                    let view = MergeView {
                        grid: &self.grid,
                        region_ids: &self.region_ids,
                        corner_y: &self.corner_y,
                        detail_err: i64::from(detail),
                    };
                    self.phase = match rect.step(&view, &mut self.span_owner, rect_id) {
                        Some(done) => {
                            let bytes = self.memory_bytes_estimate();
                            self.rects.push(done, bytes, self.limits)?;
                            Phase::MergeScan { cursor: cursor + 1 }
                        }
                        None => Phase::Grow { cursor, rect },
                    };
                    self.work_done += 1;
                    remaining -= 1;
                }
                Phase::BuildRegions { mut cursor } => {
                    if cursor >= self.rects.len() {
                        self.phase = Phase::CollectPortals { rect: 0, border: 0 };
                        continue;
                    }
                    self.emit_rect(cursor, cs, split_tris)?;
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::BuildRegions { cursor };
                }
                Phase::CollectPortals { mut rect, mut border } => {
                    if rect >= self.rects.len() {
                        self.phase = Phase::ReleaseGrid;
                        continue;
                    }
                    self.emit_border(rect, BORDERS[border], cs, split_tris)?;
                    border += 1;
                    if border == BORDERS.len() {
                        (rect, border) = (rect + 1, 0);
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::CollectPortals { rect, border };
                }
                Phase::ReleaseGrid => {
                    if self.release_cells() {
                        let resident = self.memory_bytes_estimate();
                        let builder = GroundSpatialJob::new(&self.regions, resident, self.limits)?;
                        self.phase = Phase::BuildSpatial { builder: Box::new(builder) };
                        continue;
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::ReleaseGrid;
                }
                Phase::BuildSpatial { mut builder } => {
                    let done = builder.step(&self.regions);
                    self.work_done += 1;
                    remaining -= 1;
                    if done {
                        self.spatial = Some(builder.finish());
                        self.phase = Phase::SnapLinks { cursor: 0, start: None, search: None };
                    } else {
                        self.phase = Phase::BuildSpatial { builder };
                    }
                }
                Phase::SnapLinks { mut cursor, mut start, mut search } => {
                    let spatial = self.spatial.as_ref().expect("spatial index was built");
                    let Some(link) = self.input.links().get(cursor) else {
                        let resident = self.memory_bytes_estimate();
                        self.draft_trans.reserve(resident, self.limits)?;
                        self.phase = Phase::Finalize;
                        continue;
                    };
                    let job = search.get_or_insert_with(|| {
                        GroundLinkSnap::new(
                            spatial,
                            if start.is_none() { link.from } else { link.to },
                            link.snap_horizontal_q,
                            link.snap_up_q,
                            link.snap_down_q,
                        )
                    });
                    let mut edges = [None, None];
                    if job.step(&self.regions, &self.vertices, spatial) {
                        let result = search.take().expect("active link search").finish();
                        match start.take() {
                            None => match result {
                                Some(from) => start = Some(from),
                                None if self.drop_unsnapped_links => {
                                    self.dropped_links = self.dropped_links.saturating_add(1);
                                    cursor += 1;
                                }
                                None => {
                                    return Err(GroundInputError::InvalidLink {
                                        link_index: cursor,
                                        reason: "link start does not snap onto any generated region",
                                    }
                                    .into());
                                }
                            },
                            Some(from) => match result {
                                Some(to) => {
                                    edges = draft_link(cursor, link, from, to)?;
                                    cursor += 1;
                                }
                                None if self.drop_unsnapped_links => {
                                    self.dropped_links = self.dropped_links.saturating_add(1);
                                    cursor += 1;
                                }
                                None => {
                                    return Err(GroundInputError::InvalidLink {
                                        link_index: cursor,
                                        reason: "link end does not snap onto any generated region",
                                    }
                                    .into());
                                }
                            },
                        }
                    }
                    for edge in edges.into_iter().flatten() {
                        self.push_transition(edge)?;
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::SnapLinks { cursor, start, search };
                }
                Phase::Finalize => {
                    let done = self.draft_trans.step(&mut self.regions);
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = if done {
                        let spatial = self.spatial.take().expect("spatial index was built");
                        let mesh = std::mem::take(&mut self.draft_trans).finish(
                            &self.input,
                            spatial,
                            std::mem::take(&mut self.vertices),
                            std::mem::take(&mut self.regions),
                        );
                        Phase::PairPortals { cursor: 0, mesh: Box::new(mesh) }
                    } else {
                        Phase::Finalize
                    };
                }
                Phase::PairPortals { mut cursor, mut mesh } => {
                    if cursor >= mesh.transitions.len() {
                        self.phase = Phase::ValidateRegions { cursor: 0, mesh };
                        continue;
                    }
                    pair_one_portal(&mut mesh, cursor)?;
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::PairPortals { cursor, mesh };
                }
                Phase::ValidateRegions { mut cursor, mesh } => {
                    if cursor >= mesh.regions.len() {
                        self.phase = Phase::ValidateTransitions { cursor: 0, mesh };
                        continue;
                    }
                    validate_one_region(&mesh, cursor)?;
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::ValidateRegions { cursor, mesh };
                }
                Phase::ValidateTransitions { mut cursor, mesh } => {
                    if cursor >= mesh.transitions.len() {
                        self.phase = Phase::Done;
                        return Ok(Some(*mesh));
                    }
                    validate_one_transition(&mesh, cursor)?;
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::ValidateTransitions { cursor, mesh };
                }
                Phase::Done => {
                    return Err(BakeError::InvalidConfig { reason: "mesh assemble job already completed" });
                }
            }
        }
        Ok(None)
    }

    fn emit_rect(&mut self, rect_idx: usize, cs: i64, split_tris: bool) -> Result<(), BakeError> {
        let r = self.rects[rect_idx];
        let x0 = (i64::from(r.cx0) * cs) as i32;
        let x1 = (i64::from(r.cx1) * cs) as i32;
        let z0 = (i64::from(r.cz0) * cs) as i32;
        let z1 = (i64::from(r.cz1) * cs) as i32;
        let v = [
            QPoint::new(x0, r.y_corners[0], z0),
            QPoint::new(x0, r.y_corners[1], z1),
            QPoint::new(x1, r.y_corners[2], z1),
            QPoint::new(x1, r.y_corners[3], z0),
        ];
        if !split_tris {
            let rid = self.push_region(r.tile_id, r.area, &v)?;
            self.rects[rect_idx].region_a = rid;
            return Ok(());
        }
        let ra = self.push_region(r.tile_id, r.area, &[v[0], v[1], v[2]])?;
        let rb = self.push_region(r.tile_id, r.area, &[v[0], v[2], v[3]])?;
        self.rects[rect_idx].region_a = ra;
        self.rects[rect_idx].region_b = rb;
        // Internal diagonal portal `ra -> rb` (edge 2: v2 -> v0) and `rb -> ra` (edge 0: v0 -> v2).
        for (from, to, edge_index, right, left) in [(ra, rb, 2, v[2], v[0]), (rb, ra, 0, v[0], v[2])] {
            self.push_transition(DraftTrans {
                from,
                to,
                kind: DraftKind::Portal(PortalEdge { edge_index, right, left, reciprocal: u32::MAX }),
                area: r.area,
                link_id: 0,
                enabled: true,
            })?;
        }
        Ok(())
    }

    /// The portals of one border of a rectangle.
    fn emit_border(&mut self, rect_idx: usize, dir: usize, cs: i64, split_tris: bool) -> Result<(), BakeError> {
        let rect = self.rects[rect_idx];
        let (runs, len) = border_runs(&self.grid, &self.span_owner, rect, rect_idx as u32, dir);
        let from_r = rect_edge_region(rect, dir, split_tris);
        let line = if dir == 1 { rect.cx1 } else { rect.cz1 };
        for run in &runs[..len] {
            let to_r = rect_edge_region(self.rects[run.to_rect as usize], OPPOSITE_DIR[dir], split_tris);
            let polygons = Polygons { regions: &self.regions, vertices: &self.vertices, cs };
            for edge in polygons.portal_pair(from_r, dir, to_r, line, (run.lo, run.hi))? {
                self.push_transition(edge)?;
            }
        }
        Ok(())
    }

    fn push_transition(&mut self, transition: DraftTrans) -> Result<(), BakeError> {
        let value = self.draft_trans.len() + 1;
        let limit = self.limits.max_transitions;
        if value > limit {
            return Err(BakeError::Limit { what: "transitions", value: value as u64, limit: limit as u64 });
        }
        check_scratch(self.memory_bytes_estimate() + TransitionAssembly::DRAFT_BYTES, self.limits)?;
        self.draft_trans.push(transition);
        Ok(())
    }

    /// Append a region into the space [`Self::reserve_polygons`] made.
    fn push_region(&mut self, tile_id: u32, area: u8, verts: &[QPoint]) -> Result<u32, BakeError> {
        let rid = self.regions.len() as u32;
        let v_start = self.vertices.len() as u32;
        self.vertices.extend_from_slice(verts);
        let bounds = AabbQ::from_points(verts).ok_or(BakeError::InvalidConfig { reason: "empty polygon" })?;
        self.regions.push(Region {
            id: rid,
            tile: tile_id,
            kind: RegionKind::ConvexPolygon,
            area,
            vertex_start: v_start,
            vertex_count: verts.len() as u8,
            transition_start: 0,
            transition_count: 0,
            support: 0,
            bounds,
        });
        Ok(rid)
    }
}

fn spatial_bytes(spatial: &SpatialIndex) -> u64 {
    (std::mem::size_of_val(spatial.nodes()) + std::mem::size_of_val(spatial.region_order())) as u64
}

/// Heap bytes of the arrays of a finished mesh.
pub(super) fn mesh_bytes(mesh: &NavMesh) -> u64 {
    spatial_bytes(mesh.spatial())
        + (std::mem::size_of_val(mesh.vertices())
            + std::mem::size_of_val(mesh.regions())
            + std::mem::size_of_val(mesh.transitions())
            + std::mem::size_of_val(mesh.portals())
            + std::mem::size_of_val(mesh.actions())
            + std::mem::size_of_val(&*mesh.shortcut_links)) as u64
}
