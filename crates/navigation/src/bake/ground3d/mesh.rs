//! Resumable convex polygon assembly, canonical global vertex heights, height-detail preserving
//! rectangle merging, exact cell-edge reciprocal portals across tile seams, BVH build, 3D link
//! snapping and incremental validation.

use std::collections::BTreeMap;
use std::sync::Arc;

use efeengine_platform::time::Instant;

use crate::bake::ground3d::memory::{check_scratch, reserve_growth};
use crate::bake::ground3d::mesh_finalize::{DraftTrans, TransitionAssembly, draft_link};
use crate::bake::ground3d::mesh_ops::{
    GroundLinkSnap, avg_i32, compute_corner_height, lerp_edge_y, pair_one_portal, rect_height_ok, validate_one_region,
    validate_one_transition,
};
use crate::bake::ground3d::mesh_spatial::GroundSpatialJob;
use crate::bake::ground3d::spans::{NO_SPAN, OPPOSITE_DIR, WalkGrid};
use crate::bake::ground3d::types::NormalizedGround3D;
use crate::bake::types::{BakeError, BakeLimits, BakeStage, GroundInputError};
use crate::graph::mesh::NavMesh;
use crate::graph::region::{PortalEdge, Region, RegionKind, TransitionKind};
use crate::graph::spatial::SpatialIndex;
use crate::units::{AabbQ, NavMode, QPoint};

type PortalKey = (u32, u8, u32);
type PortalRun = (i64, i64, i64);

const MAX_RECT_SIDE: usize = 32;

/// Merged axis-aligned cell rectangle belonging to a single logical tile, area and connected layer.
#[derive(Clone, Copy, Debug)]
struct Rect3D {
    tile_id: u32,
    area: u8,
    cx0: i64,
    cz0: i64,
    cx1: i64, // exclusive
    cz1: i64, // exclusive
    /// Exact global quantized corner heights for `(v0=(cx0,cz0), v1=(cx0,cz1), v2=(cx1,cz1), v3=(cx1,cz0))`.
    y_corners: [i32; 4],
    /// `true` when emitted as 2 CCW triangles (`max_vertices_per_region == 3`).
    region_a: u32,
    region_b: u32,
}

struct GrowRect {
    row_heads: [u32; MAX_RECT_SIDE],
    width: usize,
    height: usize,
    row_end: u32,
    painted_rows: usize,
    corners: [i32; 4],
    flat: bool,
    phase: GrowPhase,
}

enum GrowPhase {
    Widen,
    Deepen,
    Paint,
}

impl GrowRect {
    fn new(seed: u32, corners: [i32; 4], height: i32) -> Self {
        let mut row_heads = [NO_SPAN; MAX_RECT_SIDE];
        row_heads[0] = seed;
        Self {
            row_heads,
            width: 1,
            height: 1,
            row_end: seed,
            painted_rows: 0,
            corners,
            flat: corners == [height; 4],
            phase: GrowPhase::Widen,
        }
    }
}

enum Phase {
    ComputeCornerHeights { cursor: usize },
    MergeScan { cursor: usize },
    Grow { cursor: usize, rect: GrowRect },
    BuildRegions { cursor: usize },
    CollectPortals { span_idx: usize },
    EmitPortals,
    BuildSpatial { builder: Box<GroundSpatialJob> },
    SnapLinks { cursor: usize, spatial: Box<SpatialIndex>, start: Option<(u32, QPoint)>, search: Option<GroundLinkSnap> },
    Finalize { spatial: Box<SpatialIndex>, assembly: Box<TransitionAssembly> },
    PairPortals { cursor: usize, mesh: Box<NavMesh> },
    ValidateRegions { cursor: usize, mesh: Box<NavMesh> },
    ValidateTransitions { cursor: usize, mesh: Box<NavMesh> },
    Done,
}

/// Resumable builder turning a filtered [`WalkGrid`] into a validated [`NavMesh`].
pub struct GroundMeshAssembleJob {
    input: Arc<NormalizedGround3D>,
    limits: BakeLimits,
    grid: WalkGrid,
    region_ids: Vec<u32>,
    /// Canonical corner heights `[SW=(cx,cz), NW=(cx,cz+1), NE=(cx+1,cz+1), SE=(cx+1,cz)]` per span.
    corner_y: Vec<[i32; 4]>,
    /// Which rectangle owns each span once merged (`NO_SPAN` while unassigned).
    span_owner: Vec<u32>,
    rects: Vec<Rect3D>,
    /// Pending cell-edge connections grouped deterministically by `(from_region, dir, to_region)`.
    portal_runs: BTreeMap<PortalKey, Vec<PortalRun>>,
    portal_run_bytes: u64,
    vertices: Vec<QPoint>,
    regions: Vec<Region>,
    draft_trans: TransitionAssembly,
    phase: Phase,
    work_done: u64,
    estimated_total: u64,
}

impl GroundMeshAssembleJob {
    /// Prepare mesh assembly over a filtered [`WalkGrid`] and connected-component `region_ids`.
    pub fn new(input: Arc<NormalizedGround3D>, grid: WalkGrid, region_ids: Vec<u32>, limits: BakeLimits) -> Result<Self, BakeError> {
        let n = grid.spans.len();
        let est = (n as u64).saturating_mul(4).max(1);
        let value = grid.memory_bytes_estimate() + (n * 20 + region_ids.capacity() * 4) as u64;
        let limit = limits.max_scratch_bytes;
        if value > limit {
            return Err(BakeError::Limit { what: "scratch_bytes", value, limit });
        }
        Ok(Self {
            input,
            limits,
            grid,
            region_ids,
            corner_y: Vec::with_capacity(n),
            span_owner: Vec::with_capacity(n),
            rects: Vec::new(),
            portal_runs: BTreeMap::new(),
            portal_run_bytes: 0,
            vertices: Vec::new(),
            regions: Vec::new(),
            draft_trans: TransitionAssembly::default(),
            phase: Phase::ComputeCornerHeights { cursor: 0 },
            work_done: 0,
            estimated_total: est,
        })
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
            Phase::SnapLinks { spatial, .. } => spatial_bytes(spatial),
            Phase::Finalize { spatial, assembly } => spatial_bytes(spatial) + assembly.memory_bytes_estimate(),
            Phase::PairPortals { mesh, .. } | Phase::ValidateRegions { mesh, .. } | Phase::ValidateTransitions { mesh, .. } => {
                mesh_bytes(mesh)
            }
            _ => 0,
        };
        self.grid
            .memory_bytes_estimate()
            .saturating_add(phase_bytes)
            .saturating_add(self.portal_run_bytes)
            .saturating_add((self.corner_y.capacity() * 16 + (self.span_owner.capacity() + self.region_ids.capacity()) * 4) as u64)
            .saturating_add((self.rects.capacity() as u64) * std::mem::size_of::<Rect3D>() as u64)
            .saturating_add((self.regions.capacity() as u64) * std::mem::size_of::<Region>() as u64)
            .saturating_add((self.vertices.capacity() as u64) * std::mem::size_of::<QPoint>() as u64)
            .saturating_add(self.draft_trans.memory_bytes_estimate())
    }

    /// Advance assembly by up to `max_work` units. Returns `Ok(Some(mesh))` once validated.
    pub fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<NavMesh>, BakeError> {
        let cs = i64::from(self.input.settings().cell_size_q);
        let split_tris = self.input.settings().max_vertices_per_region == 3;
        let detail_err = i64::from(self.input.settings().detail_max_error_q);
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
                    if self.grid.spans[cursor].alive {
                        let s = self.grid.spans[cursor];
                        // Corner offsets: 0=(0,0), 1=(0,1), 2=(1,1), 3=(1,0).
                        for (ci, &(ox, oz)) in [(0i64, 0i64), (0, 1), (1, 1), (1, 0)].iter().enumerate() {
                            let detail = self.input.settings().detail_max_error_q;
                            let (y, _) = compute_corner_height(&self.grid, cursor as u32, s.cx + ox, s.cz + oz, detail);
                            heights[ci] = y;
                        }
                    }
                    self.corner_y.push(heights);
                    self.span_owner.push(NO_SPAN);
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::ComputeCornerHeights { cursor };
                }
                Phase::MergeScan { cursor } => {
                    if cursor >= self.grid.spans.len() {
                        self.phase = Phase::BuildRegions { cursor: 0 };
                        continue;
                    }
                    self.phase = if self.grid.spans[cursor].alive && self.span_owner[cursor] == NO_SPAN {
                        Phase::Grow { cursor, rect: GrowRect::new(cursor as u32, self.corner_y[cursor], self.grid.spans[cursor].walk_y_q) }
                    } else {
                        Phase::MergeScan { cursor: cursor + 1 }
                    };
                    self.work_done += 1;
                    remaining -= 1;
                }
                Phase::Grow { cursor, mut rect } => {
                    let done = self.grow_rect(&mut rect, detail_err)?;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = if done { Phase::MergeScan { cursor: cursor + 1 } } else { Phase::Grow { cursor, rect } };
                }
                Phase::BuildRegions { mut cursor } => {
                    if cursor >= self.rects.len() {
                        if self.regions.len() > self.limits.max_regions {
                            return Err(BakeError::Limit {
                                what: "regions",
                                value: self.regions.len() as u64,
                                limit: self.limits.max_regions as u64,
                            });
                        }
                        if self.vertices.len() > self.limits.max_vertices {
                            return Err(BakeError::Limit {
                                what: "vertices",
                                value: self.vertices.len() as u64,
                                limit: self.limits.max_vertices as u64,
                            });
                        }
                        self.phase = Phase::CollectPortals { span_idx: 0 };
                        continue;
                    }
                    self.emit_rect(cursor, cs, split_tris)?;
                    cursor += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::BuildRegions { cursor };
                }
                Phase::CollectPortals { mut span_idx } => {
                    if span_idx >= self.grid.spans.len() {
                        self.phase = Phase::EmitPortals;
                        continue;
                    }
                    let s = self.grid.spans[span_idx];
                    if s.alive {
                        let from_rect = self.span_owner[span_idx];
                        // Only collect `+X` (dir=1) and `+Z` (dir=3) edges to emit both sides symmetrically once.
                        for dir in [1usize, 3usize] {
                            let nb = s.neighbors[dir];
                            if nb == NO_SPAN || !self.grid.spans[nb as usize].alive {
                                continue;
                            }
                            let to_rect = self.span_owner[nb as usize];
                            if from_rect == to_rect || from_rect == NO_SPAN || to_rect == NO_SPAN {
                                continue;
                            }
                            let from_r = self.rect_edge_region(from_rect, dir, split_tris);
                            let to_r = self.rect_edge_region(to_rect, OPPOSITE_DIR[dir], split_tris);
                            let (line, pos) = if dir == 1 { (s.cx + 1, s.cz) } else { (s.cz + 1, s.cx) };
                            let key = (from_r, dir as u8, to_r);
                            let mut bytes = self.memory_bytes_estimate();
                            if !self.portal_runs.contains_key(&key) {
                                bytes += 96;
                                check_scratch(bytes, self.limits)?;
                                self.portal_run_bytes += 96;
                            }
                            let entry = self.portal_runs.entry(key).or_default();
                            let before = entry.capacity();
                            reserve_growth(entry, 1, bytes, self.limits)?;
                            self.portal_run_bytes += ((entry.capacity() - before) * std::mem::size_of::<(i64, i64, i64)>()) as u64;
                            entry.push((line, pos, pos + 1));
                        }
                    }
                    span_idx += 1;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::CollectPortals { span_idx };
                }
                Phase::EmitPortals => {
                    let Some(((from_r, dir, to_r), mut runs)) = self.portal_runs.pop_first() else {
                        let builder = GroundSpatialJob::new(&self.regions);
                        self.phase = Phase::BuildSpatial { builder: Box::new(builder) };
                        continue;
                    };
                    {
                        self.portal_run_bytes -= 96 + (runs.capacity() * std::mem::size_of::<(i64, i64, i64)>()) as u64;
                        runs.sort_unstable();
                        let mut i = 0;
                        while i < runs.len() {
                            let (line, lo, mut hi) = runs[i];
                            let mut j = i + 1;
                            while j < runs.len() && runs[j].0 == line && runs[j].1 == hi {
                                hi = runs[j].2;
                                j += 1;
                            }
                            self.emit_portal_pair(from_r, dir, to_r, line, lo, hi, cs)?;
                            i = j;
                        }
                    }
                    if self.draft_trans.len() > self.limits.max_transitions {
                        return Err(BakeError::Limit {
                            what: "transitions",
                            value: self.draft_trans.len() as u64,
                            limit: self.limits.max_transitions as u64,
                        });
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::EmitPortals;
                }
                Phase::BuildSpatial { mut builder } => {
                    let done = builder.step(&self.regions, self.memory_bytes_estimate(), self.limits)?;
                    self.work_done += 1;
                    remaining -= 1;
                    if done {
                        let spatial = builder.finish();
                        self.phase = Phase::SnapLinks { cursor: 0, spatial: Box::new(spatial), start: None, search: None };
                    } else {
                        self.phase = Phase::BuildSpatial { builder };
                    }
                }
                Phase::SnapLinks { mut cursor, spatial, mut start, mut search } => {
                    let Some(link) = self.input.links().get(cursor) else {
                        self.phase = Phase::Finalize { spatial, assembly: Box::new(std::mem::take(&mut self.draft_trans)) };
                        continue;
                    };
                    let job = search.get_or_insert_with(|| {
                        GroundLinkSnap::new(
                            &spatial,
                            if start.is_none() { link.from } else { link.to },
                            link.snap_horizontal_q,
                            link.snap_up_q,
                            link.snap_down_q,
                        )
                    });
                    if job.step(&self.regions, &self.vertices, &spatial) {
                        let result = search.take().expect("active link search").finish();
                        match start.take() {
                            None => {
                                start = Some(result.ok_or(GroundInputError::InvalidLink {
                                    link_index: cursor,
                                    reason: "link start does not snap onto any generated region",
                                })?);
                            }
                            Some(from) => {
                                let to = result.ok_or(GroundInputError::InvalidLink {
                                    link_index: cursor,
                                    reason: "link end does not snap onto any generated region",
                                })?;
                                for edge in draft_link(cursor, link, from, to)?.into_iter().flatten() {
                                    self.push_transition(edge)?;
                                }
                                cursor += 1;
                            }
                        }
                    }
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = Phase::SnapLinks { cursor, spatial, start, search };
                }
                Phase::Finalize { spatial, mut assembly } => {
                    let resident = self.memory_bytes_estimate() + spatial_bytes(&spatial);
                    let done = assembly.step(&mut self.regions, resident, self.limits)?;
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = if done {
                        let mesh =
                            assembly.finish(&self.input, *spatial, std::mem::take(&mut self.vertices), std::mem::take(&mut self.regions));
                        Phase::PairPortals { cursor: 0, mesh: Box::new(mesh) }
                    } else {
                        Phase::Finalize { spatial, assembly }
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

    fn grow_rect(&mut self, rect: &mut GrowRect, detail_err: i64) -> Result<bool, BakeError> {
        let seed = rect.row_heads[0];
        let start = self.grid.spans[seed as usize];
        let component = self.region_ids[seed as usize];
        let w = rect.width;
        let h = rect.height;
        match rect.phase {
            GrowPhase::Widen => {
                let next = self.grid.spans[rect.row_end as usize].neighbors[1];
                if w < MAX_RECT_SIDE && self.can_include(next, start.tile_id, start.area, component) {
                    let flat = rect.flat && self.cell_is_flat_at(next, start.walk_y_q);
                    if flat || rect_height_ok(&self.grid, &self.corner_y, seed, w + 1, 1, detail_err) {
                        rect.width += 1;
                        rect.row_end = next;
                        rect.flat = flat;
                        return Ok(false);
                    }
                }
                rect.phase = GrowPhase::Deepen;
            }
            GrowPhase::Deepen => {
                let prev_head = rect.row_heads[h - 1];
                let next_head = self.grid.spans[prev_head as usize].neighbors[3];
                if h < MAX_RECT_SIDE && self.can_append_row(prev_head, next_head, w, start.tile_id, start.area, component) {
                    let flat = rect.flat && self.row_is_flat_at(next_head, w, start.walk_y_q);
                    if flat || rect_height_ok(&self.grid, &self.corner_y, seed, w, h + 1, detail_err) {
                        rect.row_heads[h] = next_head;
                        rect.height += 1;
                        rect.flat = flat;
                        return Ok(false);
                    }
                }
                rect.phase = GrowPhase::Paint;
            }
            GrowPhase::Paint => {
                let rect_id = u32::try_from(self.rects.len()).map_err(|_| BakeError::Limit {
                    what: "regions",
                    value: self.rects.len() as u64,
                    limit: u64::from(u32::MAX),
                })?;
                let row = rect.painted_rows;
                let head = rect.row_heads[row];
                let mut span = head;
                for x in 0..w {
                    self.span_owner[span as usize] = rect_id;
                    if x + 1 < w {
                        span = self.grid.spans[span as usize].neighbors[1];
                    }
                }
                if row == 0 {
                    rect.corners[3] = self.corner_y[span as usize][3];
                }
                if row + 1 == h {
                    rect.corners[1] = self.corner_y[head as usize][1];
                    rect.corners[2] = self.corner_y[span as usize][2];
                    let bytes = self.memory_bytes_estimate();
                    reserve_growth(&mut self.rects, 1, bytes, self.limits)?;
                    self.rects.push(Rect3D {
                        tile_id: start.tile_id,
                        area: start.area,
                        cx0: start.cx,
                        cz0: start.cz,
                        cx1: start.cx + w as i64,
                        cz1: start.cz + h as i64,
                        y_corners: rect.corners,
                        region_a: NO_SPAN,
                        region_b: NO_SPAN,
                    });
                    return Ok(true);
                }
                rect.painted_rows += 1;
            }
        }
        Ok(false)
    }

    fn cell_is_flat_at(&self, cell: u32, height: i32) -> bool {
        self.grid.spans[cell as usize].walk_y_q == height && self.corner_y[cell as usize] == [height; 4]
    }

    fn row_is_flat_at(&self, mut cell: u32, len: usize, height: i32) -> bool {
        for _ in 0..len {
            if !self.cell_is_flat_at(cell, height) {
                return false;
            }
            cell = self.grid.spans[cell as usize].neighbors[1];
        }
        true
    }

    fn can_append_row(&self, mut prev: u32, mut next: u32, width: usize, tile: u32, area: u8, component: u32) -> bool {
        for _ in 0..width {
            if !self.can_include(next, tile, area, component) || self.grid.spans[prev as usize].neighbors[3] != next {
                return false;
            }
            prev = self.grid.spans[prev as usize].neighbors[1];
            next = self.grid.spans[next as usize].neighbors[1];
        }
        true
    }

    fn can_include(&self, span_id: u32, tile_id: u32, area: u8, rid_comp: u32) -> bool {
        if span_id == NO_SPAN {
            return false;
        }
        let s = self.grid.spans[span_id as usize];
        s.alive
            && self.span_owner[span_id as usize] == NO_SPAN
            && s.tile_id == tile_id
            && s.area == area
            && self.region_ids[span_id as usize] == rid_comp
    }

    fn rect_edge_region(&self, rect_idx: u32, dir: usize, split_tris: bool) -> u32 {
        let r = self.rects[rect_idx as usize];
        if !split_tris {
            r.region_a
        } else if dir == 0 || dir == 3 {
            // West (`-X`: v0->v1) and South (`+Z`: v1->v2) belong to `ra = (v0, v1, v2)`.
            r.region_a
        } else {
            // East (`+X`: v2->v3) and North (`-Z`: v3->v0) belong to `rb = (v0, v2, v3)`.
            r.region_b
        }
    }

    fn emit_rect(&mut self, rect_idx: usize, cs: i64, split_tris: bool) -> Result<(), BakeError> {
        let r = self.rects[rect_idx];
        let x0 = (r.cx0 * cs) as i32;
        let x1 = (r.cx1 * cs) as i32;
        let z0 = (r.cz0 * cs) as i32;
        let z1 = (r.cz1 * cs) as i32;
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
        self.push_transition(DraftTrans {
            from: ra,
            to: rb,
            kind: TransitionKind::Portal,
            portal: Some(PortalEdge { edge_index: 2, right: v[2], left: v[0], reciprocal: u32::MAX }),
            action: None,
            area: r.area,
            required_capabilities: 0,
            traversal_cost: 0,
            link_id: 0,
            enabled: true,
        })?;
        self.push_transition(DraftTrans {
            from: rb,
            to: ra,
            kind: TransitionKind::Portal,
            portal: Some(PortalEdge { edge_index: 0, right: v[0], left: v[2], reciprocal: u32::MAX }),
            action: None,
            area: r.area,
            required_capabilities: 0,
            traversal_cost: 0,
            link_id: 0,
            enabled: true,
        })?;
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

    fn push_region(&mut self, tile_id: u32, area: u8, verts: &[QPoint]) -> Result<u32, BakeError> {
        let regions = self.regions.len() + 1;
        let vertices = self.vertices.len() + verts.len();
        for (what, value, limit) in [("regions", regions, self.limits.max_regions), ("vertices", vertices, self.limits.max_vertices)] {
            if value > limit {
                return Err(BakeError::Limit { what, value: value as u64, limit: limit as u64 });
            }
        }
        let rid = u32::try_from(self.regions.len()).map_err(|_| BakeError::Limit {
            what: "regions",
            value: self.regions.len() as u64,
            limit: u64::from(u32::MAX),
        })?;
        let v_start = u32::try_from(self.vertices.len()).map_err(|_| BakeError::Limit {
            what: "vertices",
            value: self.vertices.len() as u64,
            limit: u64::from(u32::MAX),
        })?;
        let bytes = self.memory_bytes_estimate();
        reserve_growth(&mut self.vertices, verts.len(), bytes, self.limits)?;
        let bytes = self.memory_bytes_estimate();
        reserve_growth(&mut self.regions, 1, bytes, self.limits)?;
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

    #[allow(clippy::too_many_arguments)]
    fn emit_portal_pair(&mut self, from_r: u32, dir: u8, to_r: u32, line: i64, lo: i64, hi: i64, cs: i64) -> Result<(), BakeError> {
        let p_lo_xz = if dir == 1 { ((line * cs) as i32, (lo * cs) as i32) } else { ((lo * cs) as i32, (line * cs) as i32) };
        let p_hi_xz = if dir == 1 { ((line * cs) as i32, (hi * cs) as i32) } else { ((hi * cs) as i32, (line * cs) as i32) };

        let (e_from, from_right, from_left) = self.find_edge_and_endpoints(from_r, dir as usize, p_lo_xz, p_hi_xz)?;
        let opp = OPPOSITE_DIR[dir as usize];
        let (e_to, to_right, to_left) = self.find_edge_and_endpoints(to_r, opp, p_lo_xz, p_hi_xz)?;

        // Symmetric Y average ensures exact bit-for-bit `portal.right == recip.left` and `portal.left == recip.right`.
        let fr_y = avg_i32(from_right.y, to_left.y);
        let fl_y = avg_i32(from_left.y, to_right.y);

        let right_ab = QPoint::new(from_right.x, fr_y, from_right.z);
        let left_ab = QPoint::new(from_left.x, fl_y, from_left.z);

        let area_from = self.regions[from_r as usize].area;
        let area_to = self.regions[to_r as usize].area;
        self.push_transition(DraftTrans {
            from: from_r,
            to: to_r,
            kind: TransitionKind::Portal,
            portal: Some(PortalEdge { edge_index: e_from, right: right_ab, left: left_ab, reciprocal: u32::MAX }),
            action: None,
            area: area_to,
            required_capabilities: 0,
            traversal_cost: 0,
            link_id: 0,
            enabled: true,
        })?;
        self.push_transition(DraftTrans {
            from: to_r,
            to: from_r,
            kind: TransitionKind::Portal,
            portal: Some(PortalEdge { edge_index: e_to, right: left_ab, left: right_ab, reciprocal: u32::MAX }),
            action: None,
            area: area_from,
            required_capabilities: 0,
            traversal_cost: 0,
            link_id: 0,
            enabled: true,
        })?;
        Ok(())
    }

    fn find_edge_and_endpoints(&self, rid: u32, dir: usize, p_lo: (i32, i32), p_hi: (i32, i32)) -> Result<(u8, QPoint, QPoint), BakeError> {
        let r = &self.regions[rid as usize];
        let vs = r.vertex_start as usize;
        let ve = vs + usize::from(r.vertex_count);
        let verts = &self.vertices[vs..ve];
        // Facing `+X` (1): right is `z=hi`, left is `z=lo`.
        // Facing `-X` (0): right is `z=lo`, left is `z=hi`.
        // Facing `+Z` (3): right is `x=lo`, left is `x=hi`.
        // Facing `-Z` (2): right is `x=hi`, left is `x=lo`.
        let (target_r, target_l) = match dir {
            1 => (p_hi, p_lo),
            0 => (p_lo, p_hi),
            3 => (p_lo, p_hi),
            _ => (p_hi, p_lo),
        };
        for ei in 0..verts.len() {
            let a = verts[ei];
            let b = verts[(ei + 1) % verts.len()];
            let fa = a.plane(NavMode::Ground3D);
            let fb = b.plane(NavMode::Ground3D);
            let pr = QPoint::new(target_r.0, 0, target_r.1).plane(NavMode::Ground3D);
            let pl = QPoint::new(target_l.0, 0, target_l.1).plane(NavMode::Ground3D);
            if crate::geometry::predicates::segment_on_directed_edge_ccw(fa, fb, pr, pl) {
                let ry = lerp_edge_y(a, b, target_r.0, target_r.1);
                let ly = lerp_edge_y(a, b, target_l.0, target_l.1);
                return Ok((ei as u8, QPoint::new(target_r.0, ry, target_r.1), QPoint::new(target_l.0, ly, target_l.1)));
            }
        }
        Err(BakeError::InvalidConfig { reason: "portal endpoints do not align with owning polygon edge" })
    }
}

fn spatial_bytes(spatial: &SpatialIndex) -> u64 {
    (std::mem::size_of_val(spatial.nodes()) + std::mem::size_of_val(spatial.region_order())) as u64
}

fn mesh_bytes(mesh: &NavMesh) -> u64 {
    spatial_bytes(mesh.spatial())
        + (std::mem::size_of_val(mesh.vertices())
            + std::mem::size_of_val(mesh.regions())
            + std::mem::size_of_val(mesh.transitions())
            + std::mem::size_of_val(mesh.portals())
            + std::mem::size_of_val(mesh.actions())
            + std::mem::size_of_val(&*mesh.shortcut_links)) as u64
}
