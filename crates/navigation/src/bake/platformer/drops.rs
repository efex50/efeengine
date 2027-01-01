//! Resumable walk-off drop links (both directions, rolling over the corner, `safe_fall`)
//! and directed one-way `DropThrough` links carrying the platform `support_id`.

use std::sync::Arc;

use efeengine_core::math::Vec2;

use crate::bake::platformer::arc::{ArcState, Ledge, TickResult};
use crate::bake::platformer::intervals::{
    GeneratedLink, IFLAG_FORBIDDEN_LANDING, IFLAG_FORBIDDEN_TAKEOFF, IFLAG_NO_DROP, IFLAG_PREFERRED_LANDING, IntervalIndex, step_cost_q8,
};
use crate::bake::platformer::settings::NormalizedPlatform2D;
use crate::bake::platformer::sweep::{SweepHit, SweepWorld};
use crate::bake::types::{BakeError, BakeLimits};
use crate::graph::region::ActionKind;

const LAND_Y_TOL: f64 = 0.05;
const FACE_NORMAL_DOT: f64 = 0.95;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    PickSource,
    EvalWalkOff,
    EvalDropThrough,
    SelectBest,
    Done,
}

#[derive(Clone, Copy, Debug)]
struct DropTask {
    takeoff_x: f64,
    vx: f32,
}

/// Incremental generator for directed `Drop` and `DropThrough` links.
pub struct DropGenJob {
    norm: Arc<NormalizedPlatform2D>,
    sweep: Arc<SweepWorld>,
    index: Arc<IntervalIndex>,
    b_limits: BakeLimits,
    qpu: u32,
    inv_qpu: f64,
    safe_fall: f64,
    walk_speed: f64,
    max_air_speed: f64,
    cos_max_slope: f64,
    max_arc_ticks: u32,
    allow_drop_through: bool,
    max_links_per_pair: usize,
    phase: Phase,
    src_cursor: usize,
    tasks: Vec<DropTask>,
    task_cursor: usize,
    dt_samples: Vec<f64>,
    dt_cursor: usize,
    found_for_src: Vec<GeneratedLink>,
    accepted: Vec<GeneratedLink>,
    query_scratch: Vec<u32>,
    work_done: u64,
    estimated_total: u64,
}

impl DropGenJob {
    /// Create a drop generator over finalized walkable intervals and sweep BVH.
    pub fn new(norm: Arc<NormalizedPlatform2D>, sweep: Arc<SweepWorld>, index: Arc<IntervalIndex>, b_limits: BakeLimits) -> Self {
        let s = norm.settings();
        let qpu = norm.quantizer().quanta_per_unit();
        let inv_qpu = 1.0 / f64::from(qpu);
        let safe_fall = f64::from(f32::from_bits(s.safe_fall_bits));
        let walk_speed = f64::from(f32::from_bits(s.max_walk_speed_bits));
        let max_air_speed = f64::from(f32::from_bits(s.max_air_speed_bits));
        let cos_max_slope = s.cos_max_slope();
        let est = (index.intervals().len() as u64).saturating_mul(4).max(1);
        Self {
            norm,
            sweep,
            index,
            b_limits,
            qpu,
            inv_qpu,
            safe_fall,
            walk_speed,
            max_air_speed,
            cos_max_slope,
            max_arc_ticks: s.max_arc_ticks,
            allow_drop_through: s.allow_drop_through,
            max_links_per_pair: s.max_links_per_pair as usize,
            phase: if safe_fall <= 0.0 { Phase::Done } else { Phase::PickSource },
            src_cursor: 0,
            tasks: Vec::new(),
            task_cursor: 0,
            dt_samples: Vec::new(),
            dt_cursor: 0,
            found_for_src: Vec::new(),
            accepted: Vec::new(),
            query_scratch: Vec::new(),
            work_done: 0,
            estimated_total: est,
        }
    }

    /// Completed step count.
    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    /// Estimated total steps.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate scratch heap footprint in bytes.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let bytes = (self.found_for_src.capacity() + self.accepted.capacity()) * std::mem::size_of::<GeneratedLink>()
            + self.tasks.capacity() * std::mem::size_of::<DropTask>()
            + self.dt_samples.capacity() * 8;
        bytes as u64
    }

    /// Advance by one atomic step. Returns `Ok(Some(links))` once finished.
    pub fn step_one(&mut self) -> Result<Option<Vec<GeneratedLink>>, BakeError> {
        self.work_done = self.work_done.saturating_add(1);
        loop {
            match self.phase {
                Phase::PickSource => {
                    let intervals = self.index.intervals();
                    if self.src_cursor >= intervals.len() {
                        self.phase = Phase::Done;
                        return Ok(Some(std::mem::take(&mut self.accepted)));
                    }
                    let src = &intervals[self.src_cursor];
                    self.tasks.clear();
                    self.dt_samples.clear();
                    self.found_for_src.clear();
                    if src.flags & IFLAG_NO_DROP == 0 {
                        let speed = self.walk_speed.min(self.max_air_speed);
                        if speed > 1.0e-5 {
                            for dir in [-1.0f64, 1.0f64] {
                                let edge_x = if dir > 0.0 { src.b.0 } else { src.a.0 };
                                // An interval may also end below a ceiling or at a border of two areas.
                                // The ground goes on there, so there is no edge to walk off.
                                let (seg_a, seg_b) = src.source_seg;
                                let ground_left = if dir > 0.0 { seg_a.0.max(seg_b.0) - edge_x } else { edge_x - seg_a.0.min(seg_b.0) };
                                if ground_left > self.sweep.grid_slack() {
                                    continue;
                                }
                                // Test both a gentle walk-off speed and full walk speed.
                                for frac in [0.5f64, 1.0f64] {
                                    let vx = (dir * speed * frac) as f32;
                                    self.tasks.push(DropTask { takeoff_x: edge_x, vx });
                                }
                            }
                        }
                        if self.allow_drop_through && src.one_way && src.flags & IFLAG_FORBIDDEN_TAKEOFF == 0 {
                            let r = self.sweep.eff_radius();
                            let mid = f64::midpoint(src.a.0, src.b.0);
                            self.dt_samples.push(mid);
                            if src.a.0 + r < mid {
                                self.dt_samples.push(src.a.0 + r);
                            }
                            if src.b.0 - r > mid {
                                self.dt_samples.push(src.b.0 - r);
                            }
                            self.dt_samples.push(src.a.0);
                            self.dt_samples.push(src.b.0);
                            self.dt_samples.sort_by(f64::total_cmp);
                            self.dt_samples.dedup_by(|a, b| (*a - *b).abs() <= self.inv_qpu * 0.5);
                        }
                    }
                    self.task_cursor = 0;
                    self.dt_cursor = 0;
                    self.phase = Phase::EvalWalkOff;
                    return Ok(None);
                }
                Phase::EvalWalkOff => {
                    if self.task_cursor >= self.tasks.len() {
                        self.phase = Phase::EvalDropThrough;
                        continue;
                    }
                    let task = self.tasks[self.task_cursor];
                    self.task_cursor += 1;
                    let src_idx = self.src_cursor;
                    if let Some(link) = self.eval_walk_off(src_idx, task) {
                        self.found_for_src.push(link);
                    }
                    return Ok(None);
                }
                Phase::EvalDropThrough => {
                    if self.dt_cursor >= self.dt_samples.len() {
                        self.phase = Phase::SelectBest;
                        continue;
                    }
                    let tx = self.dt_samples[self.dt_cursor];
                    self.dt_cursor += 1;
                    let src_idx = self.src_cursor;
                    if let Some(link) = self.eval_drop_through(src_idx, tx) {
                        self.found_for_src.push(link);
                    }
                    return Ok(None);
                }
                Phase::SelectBest => {
                    if !self.found_for_src.is_empty() {
                        self.found_for_src.sort_by(|a, b| {
                            (a.to, kind_rank(a.kind))
                                .cmp(&(b.to, kind_rank(b.kind)))
                                .then_with(|| b.preferred_score.cmp(&a.preferred_score))
                                .then_with(|| b.robust_score.cmp(&a.robust_score))
                                .then_with(|| a.duration_ticks.cmp(&b.duration_ticks))
                                .then_with(|| a.traversal_cost.cmp(&b.traversal_cost))
                                .then_with(|| a.takeoff.cmp(&b.takeoff))
                                .then_with(|| a.landing.cmp(&b.landing))
                        });
                        let mut last_key = (u32::MAX, 255u8);
                        let mut kept_for_key = 0usize;
                        for link in self.found_for_src.drain(..) {
                            let key = (link.to, kind_rank(link.kind));
                            if key != last_key {
                                last_key = key;
                                kept_for_key = 0;
                            }
                            if kept_for_key < self.max_links_per_pair {
                                kept_for_key += 1;
                                self.accepted.push(link);
                            }
                        }
                        if self.accepted.len() > self.b_limits.max_transitions {
                            return Err(BakeError::Limit {
                                what: "transitions",
                                value: self.accepted.len() as u64,
                                limit: self.b_limits.max_transitions as u64,
                            });
                        }
                    }
                    self.src_cursor += 1;
                    self.phase = Phase::PickSource;
                    return Ok(None);
                }
                Phase::Done => {
                    return Ok(Some(std::mem::take(&mut self.accepted)));
                }
            }
        }
    }

    /// Simulates one walk-off; `slow` selects the slide model at the corner (see [`Ledge::slow`]).
    fn simulate_walk_off(&mut self, src_idx: usize, task: DropTask, slow: bool) -> Option<(u32, ArcState)> {
        let src = self.index.intervals()[src_idx].clone();
        let foot0 = (task.takeoff_x, src.y_at(task.takeoff_x));
        let mut arc = ArcState::start(&self.sweep, foot0, src.normal.1, task.vx, 0.0, src.source_seg, src.support_id, None);
        arc.ledge = Some(Ledge { corner: foot0, normal: src.normal, slow });
        let dt = f64::from(f32::from_bits(self.norm.settings().fixed_dt_bits));
        let gravity = f64::from(f32::from_bits(self.norm.settings().gravity_bits));
        let max_t = ArcState::continuous_land_time(0.0, gravity, -(self.safe_fall + 0.5)).unwrap_or(0.0);
        let ledge_ticks = ((3.0 * self.sweep.eff_radius() / f64::from(task.vx).abs().max(1.0e-5)) / dt).ceil() as u32 + 2;
        let fall_ticks = (max_t / dt).ceil() as u32 + 4;
        for _ in 0..ledge_ticks.saturating_add(fall_ticks).min(self.max_arc_ticks) {
            match arc.step_one(&self.sweep, self.norm.settings()) {
                TickResult::Free if foot0.1 - arc.foot_pos(&self.sweep, 1.0).1 > self.safe_fall + 0.1 => return None,
                TickResult::Free => {}
                TickResult::Hit(hit) => {
                    let dst = self.find_landing_interval(hit, &arc, src.id, foot0.1)?;
                    return Some((dst, arc));
                }
            }
        }
        None
    }

    /// Accepts a walk-off only when both slide models land on the same surface.
    fn eval_walk_off(&mut self, src_idx: usize, task: DropTask) -> Option<GeneratedLink> {
        let (dst_fast, fast) = self.simulate_walk_off(src_idx, task, false)?;
        let (dst_id, arc) = self.simulate_walk_off(src_idx, task, true)?;
        if dst_id != dst_fast {
            return None;
        }
        let src = self.index.intervals()[src_idx].clone();
        let dst = &self.index.intervals()[dst_id as usize];
        let takeoff = src.quantize_on(task.takeoff_x, self.qpu);
        let land_foot = arc.foot_pos(&self.sweep, dst.normal.1);
        let clamped_x = land_foot.0.clamp(dst.a.0, dst.b.0);
        let landing = dst.quantize_on(clamped_x, self.qpu);
        let cost = step_cost_q8(takeoff, landing).saturating_add(32);
        let req_caps = src.required_capabilities | dst.required_capabilities;
        let preferred_score = u8::from(dst.flags & IFLAG_PREFERRED_LANDING != 0);
        let r = self.sweep.eff_radius();
        let robust_score = if clamped_x >= dst.a.0 + r && clamped_x <= dst.b.0 - r { 2 } else { 1 };
        Some(GeneratedLink {
            from: src.id,
            to: dst.id,
            kind: ActionKind::Drop,
            link_id: 0,
            takeoff,
            landing,
            takeoff_interval: None,
            support_id: src.support_id,
            initial_velocity: Some(Vec2::new(task.vx, 0.0)),
            duration_ticks: arc.ticks.max(fast.ticks),
            area: dst.area,
            required_capabilities: req_caps,
            traversal_cost: cost,
            user_tag: 0,
            enabled: true,
            robust_score,
            preferred_score,
        })
    }

    fn eval_drop_through(&mut self, src_idx: usize, tx: f64) -> Option<GeneratedLink> {
        let src = self.index.intervals()[src_idx].clone();
        let foot0 = (tx, src.y_at(tx));
        let mut arc = ArcState::start(&self.sweep, foot0, src.normal.1, 0.0, 0.0, src.source_seg, src.support_id, Some(src.support_id));
        let mut hit_opt: Option<SweepHit> = None;
        for _ in 0..self.max_arc_ticks {
            match arc.step_one(&self.sweep, self.norm.settings()) {
                TickResult::Free => {
                    let drop_dist = foot0.1 - arc.foot_pos(&self.sweep, 1.0).1;
                    if drop_dist > self.safe_fall + 0.1 {
                        return None;
                    }
                }
                TickResult::Hit(hit) => {
                    hit_opt = Some(hit);
                    break;
                }
            }
        }
        let hit = hit_opt?;
        let dst_id = self.find_landing_interval(hit, &arc, src.id, foot0.1)?;
        let dst = &self.index.intervals()[dst_id as usize];
        let takeoff = src.quantize_on(tx, self.qpu);
        let land_foot = arc.foot_pos(&self.sweep, dst.normal.1);
        let clamped_x = land_foot.0.clamp(dst.a.0, dst.b.0);
        let landing = dst.quantize_on(clamped_x, self.qpu);
        let cost = step_cost_q8(takeoff, landing).saturating_add(48);
        let req_caps = src.required_capabilities | dst.required_capabilities;
        let preferred_score = u8::from(dst.flags & IFLAG_PREFERRED_LANDING != 0);
        let r = self.sweep.eff_radius();
        let robust_score = if clamped_x >= dst.a.0 + r && clamped_x <= dst.b.0 - r { 2 } else { 1 };
        Some(GeneratedLink {
            from: src.id,
            to: dst.id,
            kind: ActionKind::DropThrough,
            link_id: 0,
            takeoff,
            landing,
            takeoff_interval: None,
            support_id: src.support_id,
            initial_velocity: Some(Vec2::ZERO),
            duration_ticks: arc.ticks,
            area: dst.area,
            required_capabilities: req_caps,
            traversal_cost: cost,
            user_tag: 0,
            enabled: true,
            robust_score,
            preferred_score,
        })
    }

    fn find_landing_interval(&mut self, hit: SweepHit, arc: &ArcState, src_id: u32, start_y: f64) -> Option<u32> {
        if hit.penetrating || arc.vy >= 0.0 || hit.normal.1 + 1.0e-6 < self.cos_max_slope {
            return None;
        }
        let foot_approx = arc.foot_pos(&self.sweep, hit.normal.1);
        let drop_dist = start_y - foot_approx.1;
        if drop_dist <= 1.0e-4 || drop_dist > self.safe_fall + 1.0e-5 {
            return None;
        }
        let tol = self.inv_qpu * 1.5;
        self.index.query(
            foot_approx.0 - tol,
            foot_approx.1 - LAND_Y_TOL,
            foot_approx.0 + tol,
            foot_approx.1 + LAND_Y_TOL,
            &mut self.query_scratch,
        );
        for &dst_id in &self.query_scratch {
            if dst_id == src_id {
                continue;
            }
            let dst = &self.index.intervals()[dst_id as usize];
            if dst.flags & IFLAG_FORBIDDEN_LANDING != 0 {
                continue;
            }
            if dst.support_id != hit.source_id {
                continue;
            }
            if hit.normal.0 * dst.normal.0 + hit.normal.1 * dst.normal.1 < FACE_NORMAL_DOT {
                continue;
            }
            let land_foot = arc.foot_pos(&self.sweep, dst.normal.1);
            if land_foot.0 < dst.a.0 - tol || land_foot.0 > dst.b.0 + tol {
                continue;
            }
            let expected_y = dst.y_at(land_foot.0);
            if (land_foot.1 - expected_y).abs() > self.sweep.skin + LAND_Y_TOL {
                continue;
            }
            let clamped = (land_foot.0.clamp(dst.a.0, dst.b.0), dst.y_at(land_foot.0.clamp(dst.a.0, dst.b.0)));
            if !self.sweep.capsule_headroom_clear(clamped, dst.normal.1, None) {
                continue;
            }
            return Some(dst.id);
        }
        None
    }
}

const fn kind_rank(kind: ActionKind) -> u8 {
    match kind {
        ActionKind::Drop => 0,
        ActionKind::DropThrough => 1,
        _ => 2,
    }
}
