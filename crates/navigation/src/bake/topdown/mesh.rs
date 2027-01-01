//! Deterministic greedy rectangle merging, O(n log n) shared-edge portal generation,
//! link snapping, incremental BVH assembly and structural validation for top-down 2D meshes.

use std::sync::Arc;

use efeengine_core::math::Vec2;
use efeengine_platform::time::Instant;

use crate::bake::input::{NormalizedLink, NormalizedTopDown, action_kind_from_code};
use crate::bake::tiles::SpatialBuildJob;
use crate::bake::topdown::mesh_check::{snap_point_2d, validate_one_region, validate_one_transition};
use crate::bake::topdown::subdivide::AcceptedCell;
use crate::bake::types::{BakeDiagnostic, BakeError, BakeLimits, BakeStage, TopDownInputError};
use crate::config::AgentProfile;
use crate::graph::mesh::NavMesh;
use crate::graph::region::{ActionRecord, PortalEdge, Region, RegionKind, Transition, TransitionKind};
use crate::graph::spatial::SpatialIndex;
use crate::graph::validate::validate_spatial;
use crate::ids::MapId;
use crate::units::{AabbQ, NavMode, NavPoint, QPoint};

const MAX_MERGE_ROUNDS: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RectRegion {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    area: u8,
}

impl RectRegion {
    const fn bounds_q(self) -> AabbQ {
        AabbQ { min: QPoint::new(self.x0, self.y0, 0), max: QPoint::new(self.x1, self.y1, 0) }
    }

    const fn vertices_q(self) -> [QPoint; 4] {
        [
            QPoint::new(self.x0, self.y0, 0),
            QPoint::new(self.x1, self.y0, 0),
            QPoint::new(self.x1, self.y1, 0),
            QPoint::new(self.x0, self.y1, 0),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HalfEdge {
    line: i32,
    lo: i32,
    hi: i32,
    /// `true` for bottom/right edges (facing `-Y` / `+X`); `false` for top/left edges.
    positive_side: bool,
    region: u32,
}

struct DraftTrans {
    from: u32,
    to: u32,
    kind: TransitionKind,
    portal: Option<PortalEdge>,
    action: Option<ActionRecord>,
    area: u8,
    required_capabilities: u32,
    traversal_cost: u64,
    link_id: u64,
    enabled: bool,
}

enum AssemblePhase {
    MergeInit,
    MergeHorizontal { cursor: usize },
    MergeVertical { cursor: usize },
    SortRegions,
    BuildHalfEdges { cursor: usize },
    SortHalfEdges,
    SweepHorizontal { i: usize, j_end: usize, ui: usize, di: usize, line_pos: usize },
    SweepVertical { i: usize, j_end: usize, ui: usize, di: usize, line_pos: usize },
    BuildRegions { cursor: usize },
    BuildSpatial { builder: Box<SpatialBuildJob> },
    SnapLinks { cursor: usize, spatial: Box<SpatialIndex> },
    FinalizeTransitions { spatial: Box<SpatialIndex> },
    PairPortals { cursor: usize, mesh: Box<NavMesh> },
    ValidateRegions { cursor: usize, mesh: Box<NavMesh> },
    ValidateTransitions { cursor: usize, mesh: Box<NavMesh> },
    Done,
}

/// Resumable builder turning accepted cells into a validated immutable [`NavMesh`].
pub struct MeshAssembleJob {
    input: Arc<NormalizedTopDown>,
    limits: BakeLimits,
    rects: Vec<RectRegion>,
    merge_out: Vec<RectRegion>,
    merge_round: u8,
    round_changed: bool,
    h_edges: Vec<HalfEdge>,
    v_edges: Vec<HalfEdge>,
    h_ups: Vec<HalfEdge>,
    h_downs: Vec<HalfEdge>,
    v_ups: Vec<HalfEdge>,
    v_downs: Vec<HalfEdge>,
    vertices: Vec<QPoint>,
    regions: Vec<Region>,
    draft_trans: Vec<DraftTrans>,
    diagnostics: Vec<BakeDiagnostic>,
    drop_unsnapped_links: bool,
    dropped_links: u32,
    phase: AssemblePhase,
    work_done: u64,
    estimated_total: u64,
}

impl MeshAssembleJob {
    /// Start merging, portal construction, link snapping and validation over `cells`.
    pub fn new(input: Arc<NormalizedTopDown>, cells: Vec<AcceptedCell>, diagnostics: Vec<BakeDiagnostic>, limits: BakeLimits) -> Self {
        let rects: Vec<RectRegion> =
            cells.into_iter().map(|c| RectRegion { x0: c.x0, y0: c.y0, x1: c.x1, y1: c.y1, area: c.area }).collect();
        let estimated_total = (rects.len() as u64).saturating_mul(6).max(1);
        let phase = if input.settings().merge_regions && rects.len() > 1 { AssemblePhase::MergeInit } else { AssemblePhase::SortRegions };
        Self {
            input,
            limits,
            rects,
            merge_out: Vec::new(),
            merge_round: 0,
            round_changed: false,
            h_edges: Vec::new(),
            v_edges: Vec::new(),
            h_ups: Vec::new(),
            h_downs: Vec::new(),
            v_ups: Vec::new(),
            v_downs: Vec::new(),
            vertices: Vec::new(),
            regions: Vec::new(),
            draft_trans: Vec::new(),
            diagnostics,
            drop_unsnapped_links: false,
            dropped_links: 0,
            phase,
            work_done: 0,
            estimated_total,
        }
    }

    pub(crate) fn with_drop_unsnapped_links(mut self, drop: bool) -> Self {
        self.drop_unsnapped_links = drop;
        self
    }

    pub(crate) const fn dropped_links(&self) -> u32 {
        self.dropped_links
    }

    /// Current high-level stage (`Merge`, `Assemble` or `Validate`).
    pub const fn stage(&self) -> BakeStage {
        match self.phase {
            AssemblePhase::MergeInit | AssemblePhase::MergeHorizontal { .. } | AssemblePhase::MergeVertical { .. } => BakeStage::Merge,
            AssemblePhase::ValidateRegions { .. } | AssemblePhase::ValidateTransitions { .. } => BakeStage::Validate,
            AssemblePhase::Done => BakeStage::Done,
            _ => BakeStage::Assemble,
        }
    }

    /// Work units executed so far.
    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    /// Rough total work estimate.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate scratch memory currently allocated in bytes.
    pub fn memory_bytes_estimate(&self) -> u64 {
        (self.rects.capacity() * std::mem::size_of::<RectRegion>()
            + self.merge_out.capacity() * std::mem::size_of::<RectRegion>()
            + self.h_edges.capacity() * std::mem::size_of::<HalfEdge>()
            + self.v_edges.capacity() * std::mem::size_of::<HalfEdge>()
            + self.draft_trans.capacity() * std::mem::size_of::<DraftTrans>()) as u64
    }

    /// Advance assembly by up to `max_work` units or until `deadline`.
    ///
    /// Returns `Some((mesh, diagnostics))` once validated and complete.
    pub fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<(NavMesh, Vec<BakeDiagnostic>)>, BakeError> {
        let mut spent = 0u64;
        while spent < max_work {
            if let Some(dl) = deadline
                && spent > 0
                && Instant::now() >= dl
            {
                break;
            }
            spent += 1;
            self.work_done += 1;
            if let Some(done) = self.step_one()? {
                return Ok(Some(done));
            }
        }
        Ok(None)
    }

    fn step_one(&mut self) -> Result<Option<(NavMesh, Vec<BakeDiagnostic>)>, BakeError> {
        let phase = std::mem::replace(&mut self.phase, AssemblePhase::Done);
        match phase {
            AssemblePhase::MergeInit => {
                self.rects.sort_by_key(|r| (r.area, r.y0, r.y1, r.x0, r.x1));
                self.merge_out.clear();
                self.round_changed = false;
                self.phase = AssemblePhase::MergeHorizontal { cursor: 0 };
                Ok(None)
            }
            AssemblePhase::MergeHorizontal { cursor } => {
                if cursor < self.rects.len() {
                    let r = self.rects[cursor];
                    if let Some(last) = self.merge_out.last_mut()
                        && last.area == r.area
                        && last.y0 == r.y0
                        && last.y1 == r.y1
                        && last.x1 == r.x0
                    {
                        last.x1 = r.x1;
                        self.round_changed = true;
                    } else {
                        self.merge_out.push(r);
                    }
                    self.phase = AssemblePhase::MergeHorizontal { cursor: cursor + 1 };
                } else {
                    std::mem::swap(&mut self.rects, &mut self.merge_out);
                    self.merge_out.clear();
                    self.rects.sort_by_key(|r| (r.area, r.x0, r.x1, r.y0, r.y1));
                    self.phase = AssemblePhase::MergeVertical { cursor: 0 };
                }
                Ok(None)
            }
            AssemblePhase::MergeVertical { cursor } => {
                if cursor < self.rects.len() {
                    let r = self.rects[cursor];
                    if let Some(last) = self.merge_out.last_mut()
                        && last.area == r.area
                        && last.x0 == r.x0
                        && last.x1 == r.x1
                        && last.y1 == r.y0
                    {
                        last.y1 = r.y1;
                        self.round_changed = true;
                    } else {
                        self.merge_out.push(r);
                    }
                    self.phase = AssemblePhase::MergeVertical { cursor: cursor + 1 };
                } else {
                    std::mem::swap(&mut self.rects, &mut self.merge_out);
                    self.merge_out.clear();
                    self.merge_round += 1;
                    if self.round_changed && self.merge_round < MAX_MERGE_ROUNDS && self.rects.len() > 1 {
                        self.phase = AssemblePhase::MergeInit;
                    } else {
                        self.phase = AssemblePhase::SortRegions;
                    }
                }
                Ok(None)
            }
            AssemblePhase::SortRegions => {
                if self.rects.len() > self.limits.max_regions {
                    return Err(BakeError::Limit {
                        what: "regions",
                        value: self.rects.len() as u64,
                        limit: self.limits.max_regions as u64,
                    });
                }
                let v_count = self.rects.len().saturating_mul(4);
                if v_count > self.limits.max_vertices {
                    return Err(BakeError::Limit { what: "vertices", value: v_count as u64, limit: self.limits.max_vertices as u64 });
                }
                self.rects.sort_by_key(|r| (r.y0, r.x0, r.y1, r.x1, r.area));
                self.h_edges.reserve(self.rects.len() * 2);
                self.v_edges.reserve(self.rects.len() * 2);
                self.phase = AssemblePhase::BuildHalfEdges { cursor: 0 };
                Ok(None)
            }
            AssemblePhase::BuildHalfEdges { cursor } => {
                if cursor < self.rects.len() {
                    let r = self.rects[cursor];
                    let rid = cursor as u32;
                    self.h_edges.push(HalfEdge { line: r.y0, lo: r.x0, hi: r.x1, positive_side: true, region: rid });
                    self.h_edges.push(HalfEdge { line: r.y1, lo: r.x0, hi: r.x1, positive_side: false, region: rid });
                    self.v_edges.push(HalfEdge { line: r.x1, lo: r.y0, hi: r.y1, positive_side: true, region: rid });
                    self.v_edges.push(HalfEdge { line: r.x0, lo: r.y0, hi: r.y1, positive_side: false, region: rid });
                    self.phase = AssemblePhase::BuildHalfEdges { cursor: cursor + 1 };
                } else {
                    self.phase = AssemblePhase::SortHalfEdges;
                }
                Ok(None)
            }
            AssemblePhase::SortHalfEdges => {
                self.h_edges.sort_by_key(|e| (e.line, e.lo, e.hi, e.positive_side, e.region));
                self.v_edges.sort_by_key(|e| (e.line, e.lo, e.hi, e.positive_side, e.region));
                self.phase = AssemblePhase::SweepHorizontal { i: 0, j_end: 0, ui: 0, di: 0, line_pos: 0 };
                Ok(None)
            }
            AssemblePhase::SweepHorizontal { i, j_end, ui, di, line_pos } => {
                self.phase = self.step_sweep(true, i, j_end, ui, di, line_pos)?;
                Ok(None)
            }
            AssemblePhase::SweepVertical { i, j_end, ui, di, line_pos } => {
                self.phase = self.step_sweep(false, i, j_end, ui, di, line_pos)?;
                Ok(None)
            }
            AssemblePhase::BuildRegions { cursor } => {
                if cursor < self.rects.len() {
                    let r = self.rects[cursor];
                    let v_start = u32::try_from(self.vertices.len()).map_err(|_| BakeError::Limit {
                        what: "vertices",
                        value: self.vertices.len() as u64,
                        limit: u64::from(u32::MAX),
                    })?;
                    self.vertices.extend_from_slice(&r.vertices_q());
                    self.regions.push(Region {
                        id: cursor as u32,
                        tile: 0,
                        kind: RegionKind::ConvexPolygon,
                        area: r.area,
                        vertex_start: v_start,
                        vertex_count: 4,
                        transition_start: 0,
                        transition_count: 0,
                        support: 0,
                        bounds: r.bounds_q(),
                    });
                    self.phase = AssemblePhase::BuildRegions { cursor: cursor + 1 };
                } else {
                    self.h_edges.clear();
                    self.v_edges.clear();
                    self.h_ups.clear();
                    self.h_downs.clear();
                    self.v_ups.clear();
                    self.v_downs.clear();
                    let builder = SpatialBuildJob::new(&self.regions, NavMode::TopDown2D);
                    self.phase = AssemblePhase::BuildSpatial { builder: Box::new(builder) };
                }
                Ok(None)
            }
            AssemblePhase::BuildSpatial { mut builder } => {
                if builder.step_one(&self.regions)? {
                    let spatial = builder.finish();
                    self.phase = AssemblePhase::SnapLinks { cursor: 0, spatial: Box::new(spatial) };
                } else {
                    self.phase = AssemblePhase::BuildSpatial { builder };
                }
                Ok(None)
            }
            AssemblePhase::SnapLinks { cursor, spatial } => {
                let link_count = self.input.links().len();
                if cursor < link_count {
                    if self.regions.is_empty() {
                        self.diagnostics.push(BakeDiagnostic::new(
                            BakeStage::Assemble,
                            format!("skipped {link_count} authored link(s) because no walkable regions remained"),
                        ));
                        self.phase = AssemblePhase::FinalizeTransitions { spatial };
                        return Ok(None);
                    }
                    let link = self.input.links()[cursor].clone();
                    self.snap_one_link(cursor, &link, &spatial)?;
                    self.phase = AssemblePhase::SnapLinks { cursor: cursor + 1, spatial };
                } else {
                    self.phase = AssemblePhase::FinalizeTransitions { spatial };
                }
                Ok(None)
            }
            AssemblePhase::FinalizeTransitions { spatial } => {
                let mesh = self.finalize_mesh(*spatial)?;
                self.phase = AssemblePhase::PairPortals { cursor: 0, mesh: Box::new(mesh) };
                Ok(None)
            }
            AssemblePhase::PairPortals { cursor, mut mesh } => {
                if cursor < mesh.transitions.len() {
                    pair_one_portal(&mut mesh, cursor);
                    self.phase = AssemblePhase::PairPortals { cursor: cursor + 1, mesh };
                } else {
                    self.phase = AssemblePhase::ValidateRegions { cursor: 0, mesh };
                }
                Ok(None)
            }
            AssemblePhase::ValidateRegions { cursor, mesh } => {
                if cursor < mesh.regions.len() {
                    validate_one_region(&mesh, cursor)?;
                    self.phase = AssemblePhase::ValidateRegions { cursor: cursor + 1, mesh };
                } else {
                    self.phase = AssemblePhase::ValidateTransitions { cursor: 0, mesh };
                }
                Ok(None)
            }
            AssemblePhase::ValidateTransitions { cursor, mesh } => {
                if cursor < mesh.transitions.len() {
                    validate_one_transition(&mesh, cursor)?;
                    self.phase = AssemblePhase::ValidateTransitions { cursor: cursor + 1, mesh };
                } else {
                    validate_spatial(&mesh)?;
                    self.phase = AssemblePhase::Done;
                    return Ok(Some((*mesh, std::mem::take(&mut self.diagnostics))));
                }
                Ok(None)
            }
            AssemblePhase::Done => Err(BakeError::InvalidConfig { reason: "mesh assemble job already finished" }),
        }
    }

    fn step_sweep(
        &mut self,
        horizontal: bool,
        i: usize,
        j_end: usize,
        mut ui: usize,
        mut di: usize,
        mut line_pos: usize,
    ) -> Result<AssemblePhase, BakeError> {
        let edges = if horizontal { &self.h_edges } else { &self.v_edges };
        let ups = if horizontal { &mut self.h_ups } else { &mut self.v_ups };
        let downs = if horizontal { &mut self.h_downs } else { &mut self.v_downs };

        if i == j_end {
            if i >= edges.len() {
                return Ok(if horizontal {
                    AssemblePhase::SweepVertical { i: 0, j_end: 0, ui: 0, di: 0, line_pos: 0 }
                } else {
                    AssemblePhase::BuildRegions { cursor: 0 }
                });
            }
            let line = edges[i].line;
            let mut end = i;
            while end < edges.len() && edges[end].line == line {
                end += 1;
            }
            ups.clear();
            downs.clear();
            line_pos = i;
            return Ok(if horizontal {
                AssemblePhase::SweepHorizontal { i, j_end: end, ui: 0, di: 0, line_pos }
            } else {
                AssemblePhase::SweepVertical { i, j_end: end, ui: 0, di: 0, line_pos }
            });
        }

        // Partition one edge per step into `ups` / `downs` for this coordinate line.
        if line_pos < j_end {
            let e = edges[line_pos];
            if e.positive_side {
                ups.push(e);
            } else {
                downs.push(e);
            }
            line_pos += 1;
            return Ok(if horizontal {
                AssemblePhase::SweepHorizontal { i, j_end, ui, di, line_pos }
            } else {
                AssemblePhase::SweepVertical { i, j_end, ui, di, line_pos }
            });
        }

        if ui < ups.len() && di < downs.len() {
            let u = ups[ui];
            let d = downs[di];
            let lo = u.lo.max(d.lo);
            let hi = u.hi.min(d.hi);
            if lo < hi && u.region != d.region {
                if self.draft_trans.len().saturating_add(2) > self.limits.max_transitions {
                    return Err(BakeError::Limit {
                        what: "transitions",
                        value: (self.draft_trans.len() + 2) as u64,
                        limit: self.limits.max_transitions as u64,
                    });
                }
                let (u_right, u_left, d_right, d_left, u_edge, d_edge) = if horizontal {
                    (
                        QPoint::new(lo, u.line, 0),
                        QPoint::new(hi, u.line, 0),
                        QPoint::new(hi, u.line, 0),
                        QPoint::new(lo, u.line, 0),
                        0u8,
                        2u8,
                    )
                } else {
                    (
                        QPoint::new(u.line, lo, 0),
                        QPoint::new(u.line, hi, 0),
                        QPoint::new(u.line, hi, 0),
                        QPoint::new(u.line, lo, 0),
                        1u8,
                        3u8,
                    )
                };
                self.draft_trans.push(DraftTrans {
                    from: u.region,
                    to: d.region,
                    kind: TransitionKind::Portal,
                    portal: Some(PortalEdge { edge_index: u_edge, right: u_right, left: u_left, reciprocal: u32::MAX }),
                    action: None,
                    area: self.rects[d.region as usize].area,
                    required_capabilities: 0,
                    traversal_cost: 0,
                    link_id: 0,
                    enabled: true,
                });
                self.draft_trans.push(DraftTrans {
                    from: d.region,
                    to: u.region,
                    kind: TransitionKind::Portal,
                    portal: Some(PortalEdge { edge_index: d_edge, right: d_right, left: d_left, reciprocal: u32::MAX }),
                    action: None,
                    area: self.rects[u.region as usize].area,
                    required_capabilities: 0,
                    traversal_cost: 0,
                    link_id: 0,
                    enabled: true,
                });
            }
            match u.hi.cmp(&d.hi) {
                std::cmp::Ordering::Less => ui += 1,
                std::cmp::Ordering::Greater => di += 1,
                std::cmp::Ordering::Equal => {
                    ui += 1;
                    di += 1;
                }
            }
            return Ok(if horizontal {
                AssemblePhase::SweepHorizontal { i, j_end, ui, di, line_pos }
            } else {
                AssemblePhase::SweepVertical { i, j_end, ui, di, line_pos }
            });
        }

        Ok(if horizontal {
            AssemblePhase::SweepHorizontal { i: j_end, j_end, ui: 0, di: 0, line_pos: j_end }
        } else {
            AssemblePhase::SweepVertical { i: j_end, j_end, ui: 0, di: 0, line_pos: j_end }
        })
    }

    fn snap_one_link(&mut self, idx: usize, link: &NormalizedLink, spatial: &SpatialIndex) -> Result<(), BakeError> {
        let Some((from_r, from_pt)) = snap_point_2d(&self.regions, &self.vertices, spatial, link.from, link.snap_horizontal_q) else {
            if self.drop_unsnapped_links {
                self.dropped_links = self.dropped_links.saturating_add(1);
                self.diagnostics.push(BakeDiagnostic::new(
                    BakeStage::Assemble,
                    format!("dropped link #{idx}: start point could not snap within snap_extent"),
                ));
                return Ok(());
            }
            return Err(TopDownInputError::InvalidLink { link_index: idx, reason: "start point could not snap within snap_extent" }.into());
        };
        let Some((to_r, to_pt)) = snap_point_2d(&self.regions, &self.vertices, spatial, link.to, link.snap_horizontal_q) else {
            if self.drop_unsnapped_links {
                self.dropped_links = self.dropped_links.saturating_add(1);
                self.diagnostics.push(BakeDiagnostic::new(
                    BakeStage::Assemble,
                    format!("dropped link #{idx}: end point could not snap within snap_extent"),
                ));
                return Ok(());
            }
            return Err(TopDownInputError::InvalidLink { link_index: idx, reason: "end point could not snap within snap_extent" }.into());
        };
        let kind = action_kind_from_code(link.kind_code);
        let vel = link.initial_velocity_bits.map(|[x, y]| NavPoint::Two(Vec2::new(f32::from_bits(x), f32::from_bits(y))));
        let extra = if link.direction == 1 { 2 } else { 1 };
        if self.draft_trans.len().saturating_add(extra) > self.limits.max_transitions {
            return Err(BakeError::Limit {
                what: "transitions",
                value: (self.draft_trans.len() + extra) as u64,
                limit: self.limits.max_transitions as u64,
            });
        }
        self.draft_trans.push(DraftTrans {
            from: from_r,
            to: to_r,
            kind: TransitionKind::Link,
            portal: None,
            action: Some(ActionRecord {
                kind,
                link_id: link.id,
                takeoff: from_pt,
                landing: to_pt,
                initial_velocity: vel,
                duration_ticks: link.duration_ticks,
                user_tag: link.user_tag,
                support_id: 0,
                takeoff_interval: None,
            }),
            area: link.area,
            required_capabilities: link.required_capabilities,
            traversal_cost: link.traversal_cost,
            link_id: link.id,
            enabled: link.enabled,
        });
        if link.direction == 1 {
            self.draft_trans.push(DraftTrans {
                from: to_r,
                to: from_r,
                kind: TransitionKind::Link,
                portal: None,
                action: Some(ActionRecord {
                    kind,
                    link_id: link.id,
                    takeoff: to_pt,
                    landing: from_pt,
                    initial_velocity: vel,
                    duration_ticks: link.duration_ticks,
                    user_tag: link.user_tag,
                    support_id: 0,
                    takeoff_interval: None,
                }),
                area: link.area,
                required_capabilities: link.required_capabilities,
                traversal_cost: link.traversal_cost,
                link_id: link.id,
                enabled: link.enabled,
            });
        }
        Ok(())
    }

    fn finalize_mesh(&mut self, spatial: SpatialIndex) -> Result<NavMesh, BakeError> {
        let mut draft = std::mem::take(&mut self.draft_trans);
        draft.sort_by_key(|t| {
            let (pr, pl) = match t.portal {
                Some(p) => (p.right, p.left),
                None => (QPoint::default(), QPoint::default()),
            };
            (t.from, t.to, t.kind, t.link_id, pr, pl)
        });

        let mut counts = vec![0u32; self.regions.len()];
        for t in &draft {
            counts[t.from as usize] += 1;
        }
        let mut bounds_q: Option<AabbQ> = None;
        let mut present_areas_mask = 0u32;
        let mut cursor = 0u32;
        for (i, r) in self.regions.iter_mut().enumerate() {
            r.transition_start = cursor;
            r.transition_count = counts[i];
            cursor = cursor.saturating_add(counts[i]);
            present_areas_mask |= 1u32 << r.area;
            bounds_q = Some(match bounds_q {
                None => r.bounds,
                Some(b) => b.union(r.bounds),
            });
        }

        let mut transitions = Vec::with_capacity(draft.len());
        let mut portals = Vec::new();
        let mut actions = Vec::new();
        let mut shortcut_links = Vec::new();

        for (idx, t) in draft.into_iter().enumerate() {
            let tid = idx as u32;
            present_areas_mask |= 1u32 << t.area;
            let (portal_or_action, exit_point, arrival_point) = match t.kind {
                TransitionKind::Portal => {
                    let edge = t.portal.ok_or(BakeError::InvalidConfig { reason: "missing portal record" })?;
                    let pid = portals.len() as u32;
                    let mid = QPoint::midpoint_doubled(edge.right, edge.left);
                    portals.push(edge);
                    (pid, mid, mid)
                }
                TransitionKind::Link => {
                    let action = t.action.ok_or(BakeError::InvalidConfig { reason: "missing action record" })?;
                    let aid = actions.len() as u32;
                    let exit = action.takeoff.to_doubled();
                    let arrival = action.landing.to_doubled();
                    if exit != arrival {
                        shortcut_links.push(tid);
                    }
                    actions.push(action);
                    (aid, exit, arrival)
                }
                TransitionKind::WaypointEdge => {
                    return Err(BakeError::InvalidConfig { reason: "unexpected waypoint edge in top-down bake" });
                }
            };
            transitions.push(Transition {
                id: tid,
                from: t.from,
                to: t.to,
                kind: t.kind,
                portal_or_action,
                exit_point,
                arrival_point,
                area: t.area,
                required_capabilities: t.required_capabilities,
                traversal_cost: t.traversal_cost,
                link_id: t.link_id,
                enabled: t.enabled,
            });
        }

        let s = self.input.settings();
        let inv = 1.0 / f64::from(self.input.quantizer().quanta_per_unit());
        let profile = AgentProfile {
            radius: (s.radius_q as f64 * inv) as f32,
            height: 0.0,
            max_step: 0.0,
            min_step_width: 0.0,
            max_slope_radians: 0.0,
            max_drop: 0.0,
            skin: (s.skin_q as f64 * inv) as f32,
        };

        Ok(NavMesh {
            map_id: MapId::INVALID,
            revision: 1,
            mode: NavMode::TopDown2D,
            profile,
            quantizer: self.input.quantizer(),
            bounds_q,
            vertices: std::mem::take(&mut self.vertices).into_boxed_slice(),
            regions: std::mem::take(&mut self.regions).into_boxed_slice(),
            transitions: transitions.into_boxed_slice(),
            portals: portals.into_boxed_slice(),
            actions: actions.into_boxed_slice(),
            shortcut_links: shortcut_links.into_boxed_slice(),
            present_areas_mask,
            spatial,
        })
    }
}

fn pair_one_portal(mesh: &mut NavMesh, idx: usize) {
    let t = mesh.transitions[idx];
    if t.kind != TransitionKind::Portal {
        return;
    }
    let pi = t.portal_or_action as usize;
    if mesh.portals[pi].reciprocal != u32::MAX {
        return;
    }
    let right_i = mesh.portals[pi].right;
    let left_i = mesh.portals[pi].left;
    let r_to = mesh.regions[t.to as usize];
    let start = r_to.transition_start as usize;
    let end = start + r_to.transition_count as usize;
    for j in start..end {
        let tj = mesh.transitions[j];
        if tj.kind == TransitionKind::Portal && tj.to == t.from {
            let pj = tj.portal_or_action as usize;
            if mesh.portals[pj].reciprocal == u32::MAX && mesh.portals[pj].left == right_i && mesh.portals[pj].right == left_i {
                mesh.portals[pi].reciprocal = j as u32;
                mesh.portals[pj].reciprocal = idx as u32;
                break;
            }
        }
    }
}
