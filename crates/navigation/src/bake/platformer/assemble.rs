//! Steppable assembly of finalized walkable intervals and generated/authored links into an
//! immutable, validated [`NavMesh`], with incremental BVH building and structural checks.

use std::sync::Arc;

use crate::bake::platformer::intervals::{GeneratedLink, WalkInterval};
use crate::bake::platformer::settings::NormalizedPlatform2D;
use crate::bake::tiles::SpatialBuildJob;
use crate::bake::types::{BakeDiagnostic, BakeError, BakeLimits, BakeStage};
use crate::graph::mesh::NavMesh;
use crate::graph::region::{ActionRecord, Region, RegionKind, Transition, TransitionKind};
use crate::graph::spatial::SpatialIndex;
use crate::graph::validate::validate_spatial;
use crate::units::{AabbQ, MAX_AREAS, NavMode, NavPoint, QPoint};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    BuildRegions,
    SortLinks,
    BuildTransitions,
    BuildSpatial,
    ValidateRegions,
    ValidateTransitions,
    ValidateSpatial,
    Done,
}

/// Incremental assembler turning [`WalkInterval`]s and [`GeneratedLink`]s into a [`NavMesh`].
pub struct PlatformAssembleJob {
    norm: Arc<NormalizedPlatform2D>,
    intervals: Vec<WalkInterval>,
    links: Vec<GeneratedLink>,
    diagnostics: Vec<BakeDiagnostic>,
    phase: Phase,
    cursor: usize,
    vertices: Vec<QPoint>,
    regions: Vec<Region>,
    transitions: Vec<Transition>,
    actions: Vec<ActionRecord>,
    present_areas_mask: u32,
    shortcut_links: Vec<u32>,
    bounds_q: Option<AabbQ>,
    spatial_job: Option<SpatialBuildJob>,
    spatial: Option<SpatialIndex>,
    work_done: u64,
    estimated_total: u64,
}

impl PlatformAssembleJob {
    /// Initialize assembly from completed intervals and deduplicated candidate links.
    pub fn new(
        norm: Arc<NormalizedPlatform2D>,
        b_limits: BakeLimits,
        intervals: Vec<WalkInterval>,
        links: Vec<GeneratedLink>,
        diagnostics: Vec<BakeDiagnostic>,
    ) -> Result<Self, BakeError> {
        if intervals.len() > b_limits.max_regions {
            return Err(BakeError::Limit { what: "regions", value: intervals.len() as u64, limit: b_limits.max_regions as u64 });
        }
        let vert_count = intervals.len().saturating_mul(2);
        if vert_count > b_limits.max_vertices {
            return Err(BakeError::Limit { what: "vertices", value: vert_count as u64, limit: b_limits.max_vertices as u64 });
        }
        if links.len() > b_limits.max_transitions {
            return Err(BakeError::Limit { what: "transitions", value: links.len() as u64, limit: b_limits.max_transitions as u64 });
        }
        let est_bytes = (vert_count * std::mem::size_of::<QPoint>()
            + intervals.len() * std::mem::size_of::<Region>()
            + links.len() * (std::mem::size_of::<Transition>() + std::mem::size_of::<ActionRecord>())) as u64;
        if est_bytes > b_limits.max_scratch_bytes {
            return Err(BakeError::Limit { what: "scratch_bytes", value: est_bytes, limit: b_limits.max_scratch_bytes });
        }
        let estimated_total = (intervals.len() * 2 + links.len() * 2 + 4).max(1) as u64;
        Ok(Self {
            norm,
            intervals,
            links,
            diagnostics,
            phase: Phase::BuildRegions,
            cursor: 0,
            vertices: Vec::new(),
            regions: Vec::new(),
            transitions: Vec::new(),
            actions: Vec::new(),
            present_areas_mask: 0,
            shortcut_links: Vec::new(),
            bounds_q: None,
            spatial_job: None,
            spatial: None,
            work_done: 0,
            estimated_total,
        })
    }

    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    pub const fn is_validating(&self) -> bool {
        matches!(self.phase, Phase::ValidateRegions | Phase::ValidateTransitions | Phase::ValidateSpatial | Phase::Done)
    }

    pub fn diagnostics(&self) -> &[BakeDiagnostic] {
        &self.diagnostics
    }

    pub fn memory_bytes_estimate(&self) -> u64 {
        let bytes = self.vertices.capacity() * std::mem::size_of::<QPoint>()
            + self.regions.capacity() * std::mem::size_of::<Region>()
            + self.transitions.capacity() * std::mem::size_of::<Transition>()
            + self.actions.capacity() * std::mem::size_of::<ActionRecord>()
            + self.intervals.capacity() * std::mem::size_of::<WalkInterval>()
            + self.links.capacity() * std::mem::size_of::<GeneratedLink>();
        bytes as u64
    }

    /// Execute one atomic assembly/validation step. Returns `Ok(Some((mesh, diagnostics)))` when done.
    pub fn step_one(&mut self) -> Result<Option<(NavMesh, Vec<BakeDiagnostic>)>, BakeError> {
        self.work_done = self.work_done.saturating_add(1);
        loop {
            match self.phase {
                Phase::BuildRegions => {
                    if self.cursor >= self.intervals.len() {
                        if self.intervals.is_empty() {
                            self.diagnostics.push(BakeDiagnostic::new(BakeStage::Assemble, "no walkable platform intervals produced"));
                        }
                        self.phase = Phase::SortLinks;
                        self.cursor = 0;
                        continue;
                    }
                    let iv = &self.intervals[self.cursor];
                    let rid = self.cursor as u32;
                    let va = QPoint::new(iv.a_q.0, iv.a_q.1, 0);
                    let vb = QPoint::new(iv.b_q.0, iv.b_q.1, 0);
                    let v_start = self.vertices.len() as u32;
                    self.vertices.push(va);
                    self.vertices.push(vb);
                    let bounds =
                        AabbQ { min: QPoint::new(va.x.min(vb.x), va.y.min(vb.y), 0), max: QPoint::new(va.x.max(vb.x), va.y.max(vb.y), 0) };
                    self.bounds_q = Some(match self.bounds_q {
                        None => bounds,
                        Some(prev) => prev.union(bounds),
                    });
                    if usize::from(iv.area) < MAX_AREAS {
                        self.present_areas_mask |= 1u32 << iv.area;
                    }
                    self.regions.push(Region {
                        id: rid,
                        tile: 0,
                        kind: RegionKind::SurfaceInterval,
                        area: iv.area,
                        vertex_start: v_start,
                        vertex_count: 2,
                        transition_start: 0,
                        transition_count: 0,
                        support: iv.support_id,
                        bounds,
                    });
                    self.cursor += 1;
                    return Ok(None);
                }
                Phase::SortLinks => {
                    // Canonical ordering matches `validate_mesh`: `(from, to, kind, link_id)` plus tie-breakers.
                    self.links.sort_unstable_by(|a, b| {
                        (a.from, a.to, TransitionKind::Link, a.link_id, a.takeoff, a.landing, a.duration_ticks, a.traversal_cost).cmp(&(
                            b.from,
                            b.to,
                            TransitionKind::Link,
                            b.link_id,
                            b.takeoff,
                            b.landing,
                            b.duration_ticks,
                            b.traversal_cost,
                        ))
                    });
                    self.phase = Phase::BuildTransitions;
                    self.cursor = 0;
                    return Ok(None);
                }
                Phase::BuildTransitions => {
                    if self.cursor >= self.links.len() {
                        // Fill contiguous `transition_start` / `transition_count` cursors.
                        let mut start = 0u32;
                        let mut t_idx = 0usize;
                        for r in &mut self.regions {
                            r.transition_start = start;
                            while t_idx < self.transitions.len() && self.transitions[t_idx].from == r.id {
                                t_idx += 1;
                            }
                            let end = t_idx as u32;
                            r.transition_count = end - start;
                            start = end;
                        }
                        self.spatial_job = Some(SpatialBuildJob::new(&self.regions, NavMode::Platform2D));
                        self.phase = Phase::BuildSpatial;
                        self.cursor = 0;
                        continue;
                    }
                    let link = &self.links[self.cursor];
                    self.cursor += 1;
                    if link.from as usize >= self.regions.len() || link.to as usize >= self.regions.len() {
                        return Err(BakeError::InvalidConfig { reason: "platform link references missing interval" });
                    }
                    let action_idx = self.actions.len() as u32;
                    let init_vel = link.initial_velocity.map(NavPoint::Two);
                    let takeoff_interval = link.takeoff_interval.map(|[a, b]| (a, b));
                    self.actions.push(ActionRecord {
                        kind: link.kind,
                        link_id: link.link_id,
                        takeoff: link.takeoff,
                        landing: link.landing,
                        initial_velocity: init_vel,
                        duration_ticks: link.duration_ticks,
                        user_tag: link.user_tag,
                        support_id: link.support_id,
                        takeoff_interval,
                    });
                    if usize::from(link.area) < MAX_AREAS {
                        self.present_areas_mask |= 1u32 << link.area;
                    }
                    let tid = self.transitions.len() as u32;
                    let exit = link.takeoff.to_doubled();
                    let arrival = link.landing.to_doubled();
                    if exit != arrival {
                        self.shortcut_links.push(tid);
                    }
                    self.transitions.push(Transition {
                        id: tid,
                        from: link.from,
                        to: link.to,
                        kind: TransitionKind::Link,
                        portal_or_action: action_idx,
                        exit_point: link.takeoff.to_doubled(),
                        arrival_point: link.landing.to_doubled(),
                        area: link.area,
                        required_capabilities: link.required_capabilities,
                        traversal_cost: link.traversal_cost,
                        link_id: link.link_id,
                        enabled: link.enabled,
                    });
                    return Ok(None);
                }
                Phase::BuildSpatial => {
                    let done = {
                        let job = self.spatial_job.as_mut().expect("spatial job created");
                        job.step_one(&self.regions)?
                    };
                    if done {
                        let job = self.spatial_job.take().expect("spatial job created");
                        self.spatial = Some(job.finish());
                        self.phase = Phase::ValidateRegions;
                        self.cursor = 0;
                    }
                    return Ok(None);
                }
                Phase::ValidateRegions => {
                    if self.cursor >= self.regions.len() {
                        self.phase = Phase::ValidateTransitions;
                        self.cursor = 0;
                        continue;
                    }
                    let r = self.regions[self.cursor];
                    let rid = self.cursor as u32;
                    if r.id != rid || r.kind != RegionKind::SurfaceInterval || r.vertex_count != 2 || usize::from(r.area) >= MAX_AREAS {
                        return Err(
                            crate::error::TopologyError::InvalidVertexCount { region: rid, count: usize::from(r.vertex_count) }.into()
                        );
                    }
                    let vs = r.vertex_start as usize;
                    let va = self.vertices[vs];
                    let vb = self.vertices[vs + 1];
                    if !va.is_in_range(NavMode::Platform2D) || !vb.is_in_range(NavMode::Platform2D) {
                        return Err(crate::error::TopologyError::CoordinateOutOfRange { region: rid }.into());
                    }
                    if va.x >= vb.x {
                        return Err(crate::error::TopologyError::DegenerateSurface { region: rid }.into());
                    }
                    self.cursor += 1;
                    return Ok(None);
                }
                Phase::ValidateTransitions => {
                    if self.cursor >= self.transitions.len() {
                        self.phase = Phase::ValidateSpatial;
                        self.cursor = 0;
                        continue;
                    }
                    let t = self.transitions[self.cursor];
                    let tid = self.cursor as u32;
                    if t.from as usize >= self.regions.len() || t.to as usize >= self.regions.len() {
                        return Err(crate::error::TopologyError::RegionOutOfBounds { transition: tid, region: t.from }.into());
                    }
                    if t.portal_or_action as usize >= self.actions.len() {
                        return Err(crate::error::TopologyError::InvalidActionIndex { transition: tid }.into());
                    }
                    if self.cursor > 0 {
                        let prev = self.transitions[self.cursor - 1];
                        if prev.from == t.from {
                            let ka = (prev.to, prev.kind, prev.link_id);
                            let kb = (t.to, t.kind, t.link_id);
                            if ka > kb {
                                return Err(crate::error::TopologyError::InvalidTransitionRange { region: t.from }.into());
                            }
                        }
                    }
                    self.cursor += 1;
                    return Ok(None);
                }
                Phase::ValidateSpatial => {
                    let profile = self.norm.settings().to_profile().to_agent_profile();
                    let quantizer = self.norm.quantizer();
                    let spatial = self.spatial.take().expect("spatial built");
                    let mesh = NavMesh {
                        map_id: crate::ids::MapId::INVALID,
                        revision: 0,
                        mode: NavMode::Platform2D,
                        profile,
                        quantizer,
                        bounds_q: self.bounds_q,
                        vertices: std::mem::take(&mut self.vertices).into_boxed_slice(),
                        regions: std::mem::take(&mut self.regions).into_boxed_slice(),
                        transitions: std::mem::take(&mut self.transitions).into_boxed_slice(),
                        portals: Box::new([]),
                        actions: std::mem::take(&mut self.actions).into_boxed_slice(),
                        shortcut_links: std::mem::take(&mut self.shortcut_links).into_boxed_slice(),
                        present_areas_mask: self.present_areas_mask,
                        spatial,
                    };
                    validate_spatial(&mesh)?;
                    self.intervals.clear();
                    self.links.clear();
                    self.phase = Phase::Done;
                    return Ok(Some((mesh, std::mem::take(&mut self.diagnostics))));
                }
                Phase::Done => {
                    return Err(BakeError::InvalidConfig { reason: "platform assembly already completed" });
                }
            }
        }
    }
}
