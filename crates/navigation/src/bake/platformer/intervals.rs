//! Steppable walkable-interval extraction, buried-surface clipping, capsule/headroom carving,
//! zone splitting, compatible interval merging, interval BVH and slope/step adjacency.

use std::sync::Arc;

use efeengine_core::math::Vec2;

pub use crate::bake::platformer::interval_ops::step_cost_q8;
use crate::bake::platformer::interval_ops::{
    ActiveSurface, intervals_compatible_and_collinear, prepare_surface, split_interval_by_zones_and_anchors, subtract_span,
    try_connect_neighbor,
};
use crate::bake::platformer::settings::NormalizedPlatform2D;
use crate::bake::platformer::sweep::{Aabb2F, SweepWorld};
use crate::bake::types::BakeError;
use crate::bake::types::BakeLimits;
use crate::graph::region::ActionKind;
use crate::units::QPoint;

/// Zone flag: prefer taking off from this interval.
pub const IFLAG_PREFERRED_TAKEOFF: u8 = 1 << 0;
/// Zone flag: forbid generated jumps and drop-throughs starting on this interval.
pub const IFLAG_FORBIDDEN_TAKEOFF: u8 = 1 << 1;
/// Zone flag: prefer landing on this interval.
pub const IFLAG_PREFERRED_LANDING: u8 = 1 << 2;
/// Zone flag: forbid generated jumps and drops landing on this interval.
pub const IFLAG_FORBIDDEN_LANDING: u8 = 1 << 3;
/// Zone flag: forbid generated walk-off drops and drop-throughs starting on this interval.
pub const IFLAG_NO_DROP: u8 = 1 << 4;

/// Leaf capacity for the walkable-interval BVH.
const INTERVAL_LEAF_SIZE: usize = 4;
const MAX_STACK: usize = 64;

/// Final walkable interval ready for link generation and `NavMesh` assembly.
///
/// Ledge rule: a character's foot center may stand anywhere within `[a.x, b.x]`
/// (`ledge_overhang = 0.0` beyond the support edge). `CharacterController2D`'s rounded
/// bottom hemisphere stays grounded slightly further past a corner (`r * sin(max_slope)`),
/// so stopping at `0.0` is conservative and guarantees grounding on every interval endpoint.
#[derive(Clone, Debug)]
pub struct WalkInterval {
    /// Stable interval index (`0..intervals.len()`).
    pub id: u32,
    /// Quantized left endpoint (`a.x < b.x`, `a.z == 0`).
    pub a_q: (i32, i32),
    /// Quantized right endpoint (`b.x > a.x`, `b.z == 0`).
    pub b_q: (i32, i32),
    /// Origin-relative world left endpoint.
    pub a: (f64, f64),
    /// Origin-relative world right endpoint.
    pub b: (f64, f64),
    /// Original unclipped surface endpoints (used to ignore takeoff support only while separating).
    pub source_seg: ((f64, f64), (f64, f64)),
    /// Unit outward surface normal.
    pub normal: (f64, f64),
    /// Rotated collider `+Y` axis (for one-way checks).
    pub local_up: (f64, f64),
    /// True when this interval lies on a one-way platform.
    pub one_way: bool,
    /// Area ID (`0..32`).
    pub area: u8,
    /// Stable platform support ID.
    pub support_id: u64,
    /// Zone behavior flags (`IFLAG_*`).
    pub flags: u8,
    /// Required capability mask attached by covering `RequireCapabilities` zones.
    pub required_capabilities: u32,
}

impl WalkInterval {
    /// Linearly interpolate foot height `y` on this interval at `x` (clamped to `[a.x, b.x]`).
    pub fn y_at(&self, x: f64) -> f64 {
        let dx = self.b.0 - self.a.0;
        if dx <= 1.0e-12 {
            return self.a.1;
        }
        let u = ((x - self.a.0) / dx).clamp(0.0, 1.0);
        self.a.1 + u * (self.b.1 - self.a.1)
    }

    /// Horizontal width in world units.
    pub fn width(&self) -> f64 {
        self.b.0 - self.a.0
    }

    /// Bounding box `(min_x, min_y, max_x, max_y)` in origin-relative world coordinates.
    pub fn bounds(&self) -> (f64, f64, f64, f64) {
        (self.a.0, self.a.1.min(self.b.1), self.b.0, self.a.1.max(self.b.1))
    }

    /// Quantize `(x, y_at(x))` back into `QPoint` `(qx, qy, 0)`.
    pub fn quantize_on(&self, x: f64, qpu: u32) -> QPoint {
        let cx = x.clamp(self.a.0, self.b.0);
        let cy = self.y_at(cx);
        let qx = (cx * f64::from(qpu)).round() as i32;
        let qy = (cy * f64::from(qpu)).round() as i32;
        QPoint::new(qx.clamp(self.a_q.0, self.b_q.0), qy, 0)
    }
}

/// Directed link emitted by interval adjacency or link generation.
#[derive(Clone, Debug)]
pub struct GeneratedLink {
    pub from: u32,
    pub to: u32,
    pub kind: ActionKind,
    pub link_id: u64,
    pub takeoff: QPoint,
    pub landing: QPoint,
    /// Optional valid takeoff X interval `[min, max]` (both on source interval) for jump links.
    pub takeoff_interval: Option<[QPoint; 2]>,
    /// Support ID of the source/one-way platform (`0` if unused).
    pub support_id: u64,
    pub initial_velocity: Option<Vec2>,
    pub duration_ticks: u32,
    pub area: u8,
    pub required_capabilities: u32,
    pub traversal_cost: u64,
    pub user_tag: u32,
    pub enabled: bool,
    /// Ranking score for best-K filtering (higher robustness wins; smaller cost breaks ties).
    pub robust_score: u8,
    pub preferred_score: u8,
}

#[derive(Clone, Copy, Debug)]
struct IntervalBvhNode {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    left_or_start: u32,
    count: u32,
}

/// Deterministic flat 2D BVH over final [`WalkInterval`]s.
#[derive(Clone, Debug)]
pub struct IntervalIndex {
    intervals: Vec<WalkInterval>,
    order: Vec<u32>,
    nodes: Vec<IntervalBvhNode>,
}

impl IntervalIndex {
    /// Access all intervals in canonical ID order.
    pub fn intervals(&self) -> &[WalkInterval] {
        &self.intervals
    }

    /// Query all interval indices whose AABB intersects `(min_x, min_y, max_x, max_y)`.
    pub fn query(&self, min_x: f64, min_y: f64, max_x: f64, max_y: f64, out: &mut Vec<u32>) {
        out.clear();
        if self.nodes.is_empty() {
            return;
        }
        let mut stack = [0u32; MAX_STACK];
        let mut sp = 1usize;
        stack[0] = 0;
        while sp > 0 {
            sp -= 1;
            let n = self.nodes[stack[sp] as usize];
            if n.max_x < min_x || n.min_x > max_x || n.max_y < min_y || n.min_y > max_y {
                continue;
            }
            if n.count > 0 {
                let s = n.left_or_start as usize;
                let e = s + n.count as usize;
                for &id in &self.order[s..e] {
                    let b = self.intervals[id as usize].bounds();
                    if b.2 >= min_x && b.0 <= max_x && b.3 >= min_y && b.1 <= max_y {
                        out.push(id);
                    }
                }
            } else if sp + 2 <= MAX_STACK {
                stack[sp] = n.left_or_start + 1;
                stack[sp + 1] = n.left_or_start;
                sp += 2;
            }
        }
        out.sort_unstable();
    }
}

struct BvhBuildFrame {
    start: usize,
    end: usize,
    slot: usize,
    depth: usize,
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    PrepareSurface,
    ClipSolid,
    SplitZones,
    Merge,
    BuildBvh,
    Neighbors,
    Done,
}

/// Resumable builder producing [`IntervalIndex`] and touching/step [`GeneratedLink`]s.
pub struct IntervalBuildJob {
    norm: Arc<NormalizedPlatform2D>,
    sweep: Arc<SweepWorld>,
    b_limits: BakeLimits,
    qpu: u32,
    inv_qpu: f64,
    cos_max_slope: f64,
    phase: Phase,
    surf_cursor: usize,
    solid_cursor: usize,
    cur_surf_active: Option<ActiveSurface>,
    solid_hits: Vec<usize>,
    clipped: Vec<WalkInterval>,
    split_cursor: usize,
    pre_merge: Vec<WalkInterval>,
    merged: Vec<WalkInterval>,
    merge_cursor: usize,
    bvh_order: Vec<u32>,
    bvh_nodes: Vec<IntervalBvhNode>,
    bvh_stack: Vec<BvhBuildFrame>,
    index: Option<IntervalIndex>,
    nbr_cursor: usize,
    nbr_candidates: Vec<u32>,
    nbr_sub_cursor: usize,
    step_links: Vec<GeneratedLink>,
    work_done: u64,
    estimated_total: u64,
}

impl IntervalBuildJob {
    /// Initialize the interval builder over normalized input and finished sweep BVH.
    pub fn new(norm: Arc<NormalizedPlatform2D>, sweep: Arc<SweepWorld>, b_limits: BakeLimits) -> Self {
        let qpu = norm.quantizer().quanta_per_unit();
        let inv_qpu = 1.0 / f64::from(qpu);
        let cos_max_slope = norm.settings().cos_max_slope();
        let est = (norm.surfaces().len() as u64).saturating_mul(4).max(1);
        Self {
            norm,
            sweep,
            b_limits,
            qpu,
            inv_qpu,
            cos_max_slope,
            phase: Phase::PrepareSurface,
            surf_cursor: 0,
            solid_cursor: 0,
            cur_surf_active: None,
            solid_hits: Vec::new(),
            clipped: Vec::new(),
            split_cursor: 0,
            pre_merge: Vec::new(),
            merged: Vec::new(),
            merge_cursor: 0,
            bvh_order: Vec::new(),
            bvh_nodes: Vec::new(),
            bvh_stack: Vec::new(),
            index: None,
            nbr_cursor: 0,
            nbr_candidates: Vec::new(),
            nbr_sub_cursor: 0,
            step_links: Vec::new(),
            work_done: 0,
            estimated_total: est,
        }
    }

    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    pub const fn is_merging(&self) -> bool {
        matches!(self.phase, Phase::Merge | Phase::BuildBvh | Phase::Neighbors | Phase::Done)
    }

    pub fn memory_bytes_estimate(&self) -> u64 {
        let bytes = (self.pre_merge.len() + self.merged.len() + self.clipped.len()) * std::mem::size_of::<WalkInterval>()
            + self.step_links.len() * std::mem::size_of::<GeneratedLink>()
            + self.bvh_nodes.len() * std::mem::size_of::<IntervalBvhNode>()
            + self.bvh_order.len() * 4;
        bytes as u64
    }

    /// Execute one atomic step. Returns `Ok(Some((index, step_links)))` when complete.
    pub fn step_one(&mut self) -> Result<Option<(IntervalIndex, Vec<GeneratedLink>)>, BakeError> {
        self.work_done = self.work_done.saturating_add(1);
        loop {
            match self.phase {
                Phase::PrepareSurface => {
                    if self.surf_cursor >= self.norm.surfaces().len() {
                        self.phase = Phase::SplitZones;
                        self.split_cursor = 0;
                        continue;
                    }
                    let idx = self.surf_cursor;
                    self.surf_cursor += 1;
                    let surf = self.norm.surfaces()[idx];
                    if let Some(active) = prepare_surface(idx, surf, self.inv_qpu, self.cos_max_slope, &self.sweep, self.norm.bounds()) {
                        let r_eff = self.sweep.eff_radius();
                        let min_x = active.clip_a.0.min(active.clip_b.0) - r_eff - 1.0e-5;
                        let max_x = active.clip_a.0.max(active.clip_b.0) + r_eff + 1.0e-5;
                        let min_y = active.clip_a.1.min(active.clip_b.1) - 1.0e-5;
                        let max_y = active.clip_a.1.max(active.clip_b.1) + active.lift_y + self.sweep.spine + r_eff + 1.0e-5;
                        self.sweep.collect_solid_clips(Aabb2F::new(min_x, min_y, max_x, max_y), &mut self.solid_hits);
                        self.solid_cursor = 0;
                        self.cur_surf_active = Some(active);
                        self.phase = Phase::ClipSolid;
                    }
                    return Ok(None);
                }
                Phase::ClipSolid => {
                    let Some(active) = self.cur_surf_active.as_mut() else {
                        self.phase = Phase::PrepareSurface;
                        continue;
                    };
                    if self.solid_cursor >= self.solid_hits.len() {
                        let active = self.cur_surf_active.take().expect("checked");
                        for (u0, u1) in active.spans {
                            let ax = active.clip_a.0 + u0 * (active.clip_b.0 - active.clip_a.0);
                            let ay = active.clip_a.1 + u0 * (active.clip_b.1 - active.clip_a.1);
                            let bx = active.clip_a.0 + u1 * (active.clip_b.0 - active.clip_a.0);
                            let by = active.clip_a.1 + u1 * (active.clip_b.1 - active.clip_a.1);
                            let a_q = ((ax * f64::from(self.qpu)).round() as i32, (ay * f64::from(self.qpu)).round() as i32);
                            let b_q = ((bx * f64::from(self.qpu)).round() as i32, (by * f64::from(self.qpu)).round() as i32);
                            if a_q.0 >= b_q.0 {
                                continue;
                            }
                            let a = (f64::from(a_q.0) * self.inv_qpu, f64::from(a_q.1) * self.inv_qpu);
                            let b = (f64::from(b_q.0) * self.inv_qpu, f64::from(b_q.1) * self.inv_qpu);
                            self.clipped.push(WalkInterval {
                                id: 0,
                                a_q,
                                b_q,
                                a,
                                b,
                                source_seg: (active.full_a, active.full_b),
                                normal: active.normal,
                                local_up: active.local_up,
                                one_way: active.surf.one_way,
                                area: active.surf.area,
                                support_id: active.surf.source_id,
                                flags: 0,
                                required_capabilities: 0,
                            });
                        }
                        self.phase = Phase::PrepareSurface;
                        continue;
                    }
                    let solid_idx = self.solid_hits[self.solid_cursor];
                    self.solid_cursor += 1;
                    let r_eff = self.sweep.eff_radius();
                    if let Some((b0, b1)) = self.sweep.buried_interval(solid_idx, active.clip_a, active.clip_b) {
                        subtract_span(&mut active.spans, b0, b1);
                    }
                    if !active.spans.is_empty()
                        && let Some((c0, c1)) = self.sweep.standing_block_interval(
                            solid_idx,
                            active.clip_a,
                            active.clip_b,
                            (active.full_a, active.full_b),
                            active.lift_y,
                            r_eff,
                        )
                    {
                        subtract_span(&mut active.spans, c0, c1);
                    }
                    if active.spans.is_empty() {
                        self.solid_cursor = self.solid_hits.len();
                    }
                    return Ok(None);
                }
                Phase::SplitZones => {
                    if self.split_cursor >= self.clipped.len() {
                        self.pre_merge.sort_unstable_by(|x, y| {
                            (x.support_id, x.one_way, x.area, x.flags, x.required_capabilities, x.a_q, x.b_q).cmp(&(
                                y.support_id,
                                y.one_way,
                                y.area,
                                y.flags,
                                y.required_capabilities,
                                y.a_q,
                                y.b_q,
                            ))
                        });
                        self.merge_cursor = 0;
                        self.phase = Phase::Merge;
                        continue;
                    }
                    let iv = self.clipped[self.split_cursor].clone();
                    self.split_cursor += 1;
                    split_interval_by_zones_and_anchors(&iv, &self.norm, &self.sweep, self.inv_qpu, &mut self.pre_merge);
                    return Ok(None);
                }
                Phase::Merge => {
                    if self.merge_cursor >= self.pre_merge.len() {
                        // Canonical final ordering and stable ID assignment.
                        self.merged.sort_unstable_by(|x, y| {
                            (x.a_q, x.b_q, x.support_id, x.one_way, x.area, x.flags, x.required_capabilities).cmp(&(
                                y.a_q,
                                y.b_q,
                                y.support_id,
                                y.one_way,
                                y.area,
                                y.flags,
                                y.required_capabilities,
                            ))
                        });
                        for (i, iv) in self.merged.iter_mut().enumerate() {
                            iv.id = i as u32;
                        }
                        if self.merged.is_empty() {
                            self.index = Some(IntervalIndex { intervals: Vec::new(), order: Vec::new(), nodes: Vec::new() });
                            self.phase = Phase::Done;
                            return Ok(Some((self.index.take().expect("set"), Vec::new())));
                        }
                        let count = self.merged.len();
                        self.bvh_order = (0..count).map(|i| i as u32).collect();
                        self.bvh_nodes.push(IntervalBvhNode { min_x: 0.0, min_y: 0.0, max_x: 0.0, max_y: 0.0, left_or_start: 0, count: 0 });
                        self.bvh_stack.push(BvhBuildFrame { start: 0, end: count, slot: 0, depth: 1 });
                        self.phase = Phase::BuildBvh;
                        continue;
                    }
                    let cur = self.pre_merge[self.merge_cursor].clone();
                    self.merge_cursor += 1;
                    let can_merge = self.merged.last().is_some_and(|prev| intervals_compatible_and_collinear(prev, &cur));
                    if can_merge {
                        if let Some(prev) = self.merged.last_mut() {
                            prev.b_q = cur.b_q;
                            prev.b = cur.b;
                        }
                    } else {
                        if self.merged.len() >= self.b_limits.max_regions {
                            return Err(BakeError::Limit {
                                what: "regions",
                                value: (self.merged.len() + 1) as u64,
                                limit: self.b_limits.max_regions as u64,
                            });
                        }
                        self.merged.push(cur);
                    }
                    return Ok(None);
                }
                Phase::BuildBvh => {
                    let Some(frame) = self.bvh_stack.pop() else {
                        let intervals = std::mem::take(&mut self.merged);
                        let order = std::mem::take(&mut self.bvh_order);
                        let nodes = std::mem::take(&mut self.bvh_nodes);
                        self.index = Some(IntervalIndex { intervals, order, nodes });
                        self.nbr_cursor = 0;
                        self.nbr_sub_cursor = 0;
                        self.nbr_candidates.clear();
                        self.phase = Phase::Neighbors;
                        continue;
                    };
                    let mut b = self.merged[self.bvh_order[frame.start] as usize].bounds();
                    for &id in &self.bvh_order[(frame.start + 1)..frame.end] {
                        let ob = self.merged[id as usize].bounds();
                        b = (b.0.min(ob.0), b.1.min(ob.1), b.2.max(ob.2), b.3.max(ob.3));
                    }
                    let len = frame.end - frame.start;
                    if len <= INTERVAL_LEAF_SIZE || frame.depth >= MAX_STACK - 1 {
                        self.bvh_nodes[frame.slot] = IntervalBvhNode {
                            min_x: b.0,
                            min_y: b.1,
                            max_x: b.2,
                            max_y: b.3,
                            left_or_start: frame.start as u32,
                            count: len as u32,
                        };
                    } else {
                        let axis_x = (b.2 - b.0) >= (b.3 - b.1);
                        let slice = &mut self.bvh_order[frame.start..frame.end];
                        slice.sort_unstable_by(|&a, &c| {
                            let ba = self.merged[a as usize].bounds();
                            let bc = self.merged[c as usize].bounds();
                            let ca = if axis_x { ba.0 + ba.2 } else { ba.1 + ba.3 };
                            let cc = if axis_x { bc.0 + bc.2 } else { bc.1 + bc.3 };
                            ca.total_cmp(&cc).then_with(|| a.cmp(&c))
                        });
                        let mid = frame.start + len / 2;
                        let left_slot = self.bvh_nodes.len();
                        self.bvh_nodes.push(IntervalBvhNode { min_x: b.0, min_y: b.1, max_x: b.2, max_y: b.3, left_or_start: 0, count: 0 });
                        self.bvh_nodes.push(IntervalBvhNode { min_x: b.0, min_y: b.1, max_x: b.2, max_y: b.3, left_or_start: 0, count: 0 });
                        self.bvh_nodes[frame.slot] =
                            IntervalBvhNode { min_x: b.0, min_y: b.1, max_x: b.2, max_y: b.3, left_or_start: left_slot as u32, count: 0 };
                        self.bvh_stack.push(BvhBuildFrame { start: mid, end: frame.end, slot: left_slot + 1, depth: frame.depth + 1 });
                        self.bvh_stack.push(BvhBuildFrame { start: frame.start, end: mid, slot: left_slot, depth: frame.depth + 1 });
                    }
                    return Ok(None);
                }
                Phase::Neighbors => {
                    let index = self.index.as_ref().expect("built");
                    let count = index.intervals().len();
                    if self.nbr_cursor >= count {
                        self.phase = Phase::Done;
                        return Ok(Some((self.index.take().expect("built"), std::mem::take(&mut self.step_links))));
                    }
                    if self.nbr_sub_cursor == 0 && self.nbr_candidates.is_empty() {
                        let iv = &index.intervals()[self.nbr_cursor];
                        let settings = self.norm.settings();
                        let max_step = f64::from(f32::from_bits(settings.max_step_bits));
                        let gap_tol = self.sweep.radius + self.sweep.skin + self.inv_qpu * 2.0 + 1.0e-4;
                        let b = iv.bounds();
                        index.query(
                            b.0 - gap_tol,
                            b.1 - max_step - 1.0e-4,
                            b.2 + gap_tol,
                            b.3 + max_step + 1.0e-4,
                            &mut self.nbr_candidates,
                        );
                        if self.nbr_candidates.is_empty() {
                            self.nbr_cursor += 1;
                            continue;
                        }
                    }
                    let j_id = self.nbr_candidates[self.nbr_sub_cursor];
                    self.nbr_sub_cursor += 1;
                    let i_id = self.nbr_cursor as u32;
                    if j_id > i_id {
                        let a = &index.intervals()[i_id as usize];
                        let b = &index.intervals()[j_id as usize];
                        try_connect_neighbor(a, b, &self.norm, &self.sweep, self.qpu, self.inv_qpu, &mut self.step_links);
                    }
                    if self.nbr_sub_cursor >= self.nbr_candidates.len() {
                        self.nbr_sub_cursor = 0;
                        self.nbr_candidates.clear();
                        self.nbr_cursor += 1;
                    }
                    return Ok(None);
                }
                Phase::Done => {
                    return Err(BakeError::InvalidConfig { reason: "interval builder already completed" });
                }
            }
        }
    }
}
