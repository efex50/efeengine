//! Resumable jump candidate generation, continuous filtering, fixed-step replay,
//! a takeoff margin on both sides (`±1` landing tick) and takeoff-interval widening.

use std::sync::Arc;

use efeengine_core::math::Vec2;

use crate::bake::platformer::arc::{ArcState, TickResult};
use crate::bake::platformer::intervals::{
    GeneratedLink, IFLAG_FORBIDDEN_LANDING, IFLAG_FORBIDDEN_TAKEOFF, IFLAG_PREFERRED_LANDING, IFLAG_PREFERRED_TAKEOFF, IntervalIndex,
    WalkInterval, step_cost_q8,
};
use crate::bake::platformer::settings::NormalizedPlatform2D;
use crate::bake::platformer::sweep::{SweepHit, SweepWorld};
use crate::bake::platformer::types::PlatformInputError;
use crate::bake::types::{BakeError, BakeLimits};
use crate::graph::region::ActionKind;
use crate::units::QPoint;

/// Maximum probes in each direction when widening a verified `takeoff_interval`.
const MAX_WIDEN_STEPS: usize = 6;
/// Distance in quanta by which every jump's takeoff can move without missing the landing.
const TAKEOFF_MARGIN: f64 = 4.0;
/// Extra vertical search bound above nominal `jump_height` when querying `IntervalIndex`.
const HEIGHT_QUERY_PAD: f64 = 0.05;
/// Extra horizontal pad when querying `IntervalIndex`.
const HORIZ_QUERY_PAD: f64 = 0.25;
/// Maximum landing tolerance along Y relative to the destination surface line.
const LAND_Y_TOL: f64 = 0.05;
/// Minimum normal dot product ensuring contact hits the intended surface face.
const FACE_NORMAL_DOT: f64 = 0.95;

#[derive(Clone, Copy, Debug)]
struct JumpCandidate {
    tx: f64,
    lx: f64,
}

#[derive(Clone, Copy, Debug)]
struct ActiveEval {
    tx: f64,
    lx: f64,
    n_cur: u32,
    n_hi: u32,
    best: Option<(u8, u32, f32, (f64, f64))>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    PickSource,
    PickDest,
    EvalCandidate,
    SelectBest,
    Widen,
    Done,
}

#[derive(Clone, Debug)]
struct WidenState {
    link: GeneratedLink,
    tx: f64,
    lo: f64,
    hi: f64,
    cur: f64,
    dir: i8,
    probes_done: usize,
}

/// Incremental jump-link generator evaluating at most one `(takeoff, landing)` candidate per step.
pub struct JumpGenJob {
    norm: Arc<NormalizedPlatform2D>,
    sweep: Arc<SweepWorld>,
    index: Arc<IntervalIndex>,
    b_limits: BakeLimits,
    qpu: u32,
    inv_qpu: f64,
    gravity: f64,
    vy0: f32,
    dt: f64,
    max_air_speed: f64,
    jump_height: f64,
    safe_fall: f64,
    cos_max_slope: f64,
    max_arc_ticks: u32,
    max_candidates: u64,
    samples_per_interval: usize,
    max_links_per_pair: usize,
    phase: Phase,
    src_cursor: usize,
    dest_ids: Vec<u32>,
    dest_cursor: usize,
    cur_dest_id: u32,
    cand_queue: Vec<JumpCandidate>,
    cand_cursor: usize,
    active_eval: Option<ActiveEval>,
    pair_accepted: Vec<GeneratedLink>,
    widen_queue: Vec<WidenState>,
    candidates_checked: u64,
    accepted: Vec<GeneratedLink>,
    work_done: u64,
    estimated_total: u64,
}

impl JumpGenJob {
    /// Create a jump generator over finalized walkable intervals and sweep BVH.
    pub fn new(norm: Arc<NormalizedPlatform2D>, sweep: Arc<SweepWorld>, index: Arc<IntervalIndex>, b_limits: BakeLimits) -> Self {
        let s = norm.settings();
        let qpu = norm.quantizer().quanta_per_unit();
        let inv_qpu = 1.0 / f64::from(qpu);
        let gravity = f64::from(f32::from_bits(s.gravity_bits));
        let vy0 = s.jump_speed();
        let dt = f64::from(f32::from_bits(s.fixed_dt_bits));
        let max_air_speed = f64::from(f32::from_bits(s.max_air_speed_bits));
        let jump_height = f64::from(f32::from_bits(s.jump_height_bits));
        let safe_fall = f64::from(f32::from_bits(s.safe_fall_bits));
        let cos_max_slope = s.cos_max_slope();
        let est = (index.intervals().len() as u64).saturating_mul(8).max(1);
        Self {
            norm,
            sweep,
            index,
            b_limits,
            qpu,
            inv_qpu,
            gravity,
            vy0,
            dt,
            max_air_speed,
            jump_height,
            safe_fall,
            cos_max_slope,
            max_arc_ticks: s.max_arc_ticks,
            max_candidates: u64::from(s.max_candidates),
            samples_per_interval: s.samples_per_interval as usize,
            max_links_per_pair: s.max_links_per_pair as usize,
            phase: if jump_height <= 0.0 || vy0 <= 0.0 { Phase::Done } else { Phase::PickSource },
            src_cursor: 0,
            dest_ids: Vec::new(),
            dest_cursor: 0,
            cur_dest_id: 0,
            cand_queue: Vec::new(),
            cand_cursor: 0,
            active_eval: None,
            pair_accepted: Vec::new(),
            widen_queue: Vec::new(),
            candidates_checked: 0,
            accepted: Vec::new(),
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

    /// Total candidate pairs tested so far.
    pub const fn candidates_checked(&self) -> u64 {
        self.candidates_checked
    }

    /// Approximate scratch heap footprint in bytes.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let bytes = self.dest_ids.capacity() * 4
            + self.cand_queue.capacity() * std::mem::size_of::<JumpCandidate>()
            + (self.pair_accepted.capacity() + self.accepted.capacity()) * std::mem::size_of::<GeneratedLink>();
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
                    if src.flags & IFLAG_FORBIDDEN_TAKEOFF != 0 {
                        self.src_cursor += 1;
                        return Ok(None);
                    }
                    let max_down = self.safe_fall + self.jump_height + HEIGHT_QUERY_PAD;
                    let max_up = self.jump_height + HEIGHT_QUERY_PAD;
                    let vy_d = f64::from(self.vy0);
                    let max_t = ArcState::continuous_land_time(vy_d, self.gravity, -max_down).unwrap_or(0.0);
                    let max_dx = self.max_air_speed * max_t + HORIZ_QUERY_PAD + self.sweep.eff_radius();
                    let b = src.bounds();
                    self.index.query(b.0 - max_dx, b.1 - max_down, b.2 + max_dx, b.3 + max_up, &mut self.dest_ids);
                    self.dest_cursor = 0;
                    self.phase = Phase::PickDest;
                    return Ok(None);
                }
                Phase::PickDest => {
                    if self.dest_cursor >= self.dest_ids.len() {
                        self.src_cursor += 1;
                        self.phase = Phase::PickSource;
                        continue;
                    }
                    let dst_id = self.dest_ids[self.dest_cursor];
                    self.dest_cursor += 1;
                    let intervals = self.index.intervals();
                    let src = &intervals[self.src_cursor];
                    let dst = &intervals[dst_id as usize];
                    if dst.id == src.id || dst.flags & IFLAG_FORBIDDEN_LANDING != 0 {
                        continue;
                    }
                    // Reject pairs that are definitely unreachable under the continuous parabola.
                    let dy_min = dst.a.1.min(dst.b.1) - src.a.1.max(src.b.1);
                    let Some(t_max) = ArcState::continuous_land_time(f64::from(self.vy0), self.gravity, dy_min) else {
                        continue;
                    };
                    let dx_gap = horizontal_gap(src, dst);
                    if dx_gap > self.max_air_speed * t_max + self.sweep.eff_radius() + 0.05 {
                        continue;
                    }
                    self.cur_dest_id = dst_id;
                    self.cand_queue.clear();
                    build_pair_candidates(src, dst, self.sweep.eff_radius(), self.inv_qpu, self.samples_per_interval, &mut self.cand_queue);
                    if self.cand_queue.is_empty() {
                        continue;
                    }
                    self.cand_cursor = 0;
                    self.pair_accepted.clear();
                    self.phase = Phase::EvalCandidate;
                    return Ok(None);
                }
                Phase::EvalCandidate => {
                    let intervals = self.index.intervals();
                    let src = &intervals[self.src_cursor];
                    let dst = &intervals[self.cur_dest_id as usize];
                    if self.active_eval.is_none() {
                        if self.cand_cursor >= self.cand_queue.len() {
                            self.phase = Phase::SelectBest;
                            continue;
                        }
                        let cand = self.cand_queue[self.cand_cursor];
                        self.cand_cursor += 1;
                        self.candidates_checked = self.candidates_checked.saturating_add(1);
                        if self.candidates_checked > self.max_candidates {
                            return Err(PlatformInputError::LimitExceeded {
                                what: "candidates",
                                value: self.candidates_checked,
                                limit: self.max_candidates,
                            }
                            .into());
                        }
                        let dy = dst.y_at(cand.lx) - src.y_at(cand.tx);
                        let Some(t_cont) = ArcState::continuous_land_time(f64::from(self.vy0), self.gravity, dy) else {
                            return Ok(None);
                        };
                        let n_est = (t_cont / self.dt).round() as i64;
                        let n_lo = (n_est - 5).max(1) as u32;
                        let n_hi = (n_est + 2).clamp(1, i64::from(self.max_arc_ticks)) as u32;
                        if n_lo > n_hi {
                            return Ok(None);
                        }
                        self.active_eval = Some(ActiveEval { tx: cand.tx, lx: cand.lx, n_cur: n_lo, n_hi, best: None });
                    }
                    let mut ev = self.active_eval.take().expect("set above");
                    let n = ev.n_cur;
                    let t_n = f64::from(n) * self.dt;
                    let vx = (ev.lx - ev.tx) / t_n;
                    if vx.is_finite() && vx.abs() <= self.max_air_speed + 1.0e-6 {
                        let vx_f = vx.clamp(-self.max_air_speed, self.max_air_speed) as f32;
                        if let Some((hit_ticks, land_foot)) = self.replay_jump(src, dst, ev.tx, vx_f, self.vy0, n.saturating_add(1)) {
                            let robust = self.margin_score(src, dst, ev.tx, land_foot);
                            let better = match ev.best {
                                None => true,
                                Some((b_rob, b_ticks, _, _)) => robust > b_rob || (robust == b_rob && hit_ticks < b_ticks),
                            };
                            if better && self.shifted_jumps_land(src, dst, ev.tx, vx_f, self.vy0, hit_ticks) {
                                ev.best = Some((robust, hit_ticks, vx_f, land_foot));
                            }
                        }
                    }
                    if ev.n_cur < ev.n_hi {
                        ev.n_cur += 1;
                        self.active_eval = Some(ev);
                    } else if let Some((robust_score, duration_ticks, vx_f, land_foot)) = ev.best {
                        let takeoff = src.quantize_on(ev.tx, self.qpu);
                        let landing = dst.quantize_on(land_foot.0, self.qpu);
                        let preferred_score =
                            u8::from(src.flags & IFLAG_PREFERRED_TAKEOFF != 0) + u8::from(dst.flags & IFLAG_PREFERRED_LANDING != 0);
                        let arc_cost =
                            jump_cost_q8(takeoff, landing, duration_ticks, self.dt, self.norm.settings().max_walk_speed_bits, self.qpu);
                        let req_caps = src.required_capabilities | dst.required_capabilities;
                        self.pair_accepted.push(GeneratedLink {
                            from: src.id,
                            to: dst.id,
                            kind: ActionKind::Jump,
                            link_id: 0,
                            takeoff,
                            landing,
                            takeoff_interval: None,
                            support_id: src.support_id,
                            initial_velocity: Some(Vec2::new(vx_f, self.vy0)),
                            duration_ticks,
                            area: dst.area,
                            required_capabilities: req_caps,
                            traversal_cost: arc_cost,
                            user_tag: 0,
                            enabled: true,
                            robust_score,
                            preferred_score,
                        });
                    }
                    return Ok(None);
                }
                Phase::SelectBest => {
                    if !self.pair_accepted.is_empty() {
                        self.pair_accepted.sort_by(|a, b| {
                            b.preferred_score
                                .cmp(&a.preferred_score)
                                .then_with(|| b.robust_score.cmp(&a.robust_score))
                                .then_with(|| a.duration_ticks.cmp(&b.duration_ticks))
                                .then_with(|| a.traversal_cost.cmp(&b.traversal_cost))
                                .then_with(|| a.takeoff.cmp(&b.takeoff))
                                .then_with(|| a.landing.cmp(&b.landing))
                        });
                        // Keep diverse takeoff points among the best `max_links_per_pair` links.
                        let drained: Vec<GeneratedLink> = std::mem::take(&mut self.pair_accepted);
                        self.widen_queue.clear();
                        let mut kept_keys: Vec<(QPoint, QPoint)> = Vec::with_capacity(self.max_links_per_pair);
                        for link in drained {
                            if kept_keys.len() >= self.max_links_per_pair {
                                break;
                            }
                            if kept_keys.iter().any(|k| k.0 == link.takeoff && k.1 == link.landing) {
                                continue;
                            }
                            kept_keys.push((link.takeoff, link.landing));
                            let tx = f64::from(link.takeoff.x) * self.inv_qpu;
                            self.widen_queue.push(WidenState { link, tx, lo: tx, hi: tx, cur: tx, dir: -1, probes_done: 0 });
                        }
                        if !self.widen_queue.is_empty() {
                            self.widen_queue.reverse();
                            self.phase = Phase::Widen;
                            return Ok(None);
                        }
                    }
                    self.phase = Phase::PickDest;
                    return Ok(None);
                }
                Phase::Widen => {
                    let Some(mut ws) = self.widen_queue.pop() else {
                        self.phase = Phase::PickDest;
                        continue;
                    };
                    let src = &self.index.intervals()[self.src_cursor];
                    let dst = &self.index.intervals()[self.cur_dest_id as usize];
                    let mut finished = true;
                    if let Some(vel) = ws.link.initial_velocity {
                        let step_size = (self.sweep.radius * 0.5).max(self.inv_qpu);
                        let tick_lo = ws.link.duration_ticks.saturating_sub(1);
                        let tick_hi = ws.link.duration_ticks.saturating_add(1);
                        let next = (ws.cur + f64::from(ws.dir) * step_size).clamp(src.a.0, src.b.0);
                        let valid_step = ws.probes_done < MAX_WIDEN_STEPS && (next - ws.cur).abs() >= self.inv_qpu * 0.5;
                        let extended = if valid_step {
                            if let Some((ht, _)) = self.replay_jump(src, dst, next, vel.x, vel.y, tick_hi)
                                && ht >= tick_lo
                                && ht <= tick_hi
                                && self.shifted_jumps_land(src, dst, next, vel.x, vel.y, ht)
                            {
                                ws.cur = next;
                                ws.probes_done += 1;
                                if ws.dir < 0 {
                                    ws.lo = next;
                                } else {
                                    ws.hi = next;
                                }
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if extended {
                            finished = false;
                        } else if ws.dir < 0 {
                            ws.dir = 1;
                            ws.cur = ws.tx;
                            ws.probes_done = 0;
                            finished = false;
                        }
                    }
                    if finished {
                        let q_lo = src.quantize_on(ws.lo, self.qpu);
                        let q_hi = src.quantize_on(ws.hi, self.qpu);
                        ws.link.takeoff_interval = if q_lo.x < q_hi.x { Some([q_lo, q_hi]) } else { None };
                        self.accepted.push(ws.link);
                        if self.accepted.len() > self.b_limits.max_transitions {
                            return Err(BakeError::Limit {
                                what: "transitions",
                                value: self.accepted.len() as u64,
                                limit: self.b_limits.max_transitions as u64,
                            });
                        }
                    } else {
                        self.widen_queue.push(ws);
                    }
                    return Ok(None);
                }
                Phase::Done => {
                    return Ok(Some(std::mem::take(&mut self.accepted)));
                }
            }
        }
    }

    /// Replay a jump from `(tx, src.y_at(tx))` with `(vx, vy0)` up to `max_ticks` and verify
    /// a clean descending landing on `dst` with head clearance.
    pub(crate) fn replay_jump(
        &self,
        src: &WalkInterval,
        dst: &WalkInterval,
        tx: f64,
        vx: f32,
        vy0: f32,
        max_ticks: u32,
    ) -> Option<(u32, (f64, f64))> {
        let foot0 = (tx, src.y_at(tx));
        let mut arc = ArcState::start(&self.sweep, foot0, src.normal.1, vx, vy0, src.source_seg, src.support_id, None);
        let limit = max_ticks.min(self.max_arc_ticks);
        for _ in 0..limit {
            match arc.step_one(&self.sweep, self.norm.settings()) {
                TickResult::Free => {}
                TickResult::Hit(hit) => {
                    return self.validate_landing(dst, &arc, hit);
                }
            }
        }
        None
    }

    fn validate_landing(&self, dst: &WalkInterval, arc: &ArcState, hit: SweepHit) -> Option<(u32, (f64, f64))> {
        if hit.penetrating || arc.vy >= 0.0 {
            return None;
        }
        if hit.source_id != dst.support_id {
            return None;
        }
        if hit.normal.1 + 1.0e-6 < self.cos_max_slope {
            return None;
        }
        let dot = hit.normal.0 * dst.normal.0 + hit.normal.1 * dst.normal.1;
        if dot < FACE_NORMAL_DOT {
            return None;
        }
        let land_foot = arc.foot_pos(&self.sweep, dst.normal.1);
        let tol = self.inv_qpu * 1.5;
        if land_foot.0 < dst.a.0 - tol || land_foot.0 > dst.b.0 + tol {
            return None;
        }
        let expected_y = dst.y_at(land_foot.0);
        if (land_foot.1 - expected_y).abs() > self.sweep.skin + LAND_Y_TOL {
            return None;
        }
        let clamped_foot = (land_foot.0.clamp(dst.a.0, dst.b.0), dst.y_at(land_foot.0.clamp(dst.a.0, dst.b.0)));
        if !self.sweep.capsule_headroom_clear(clamped_foot, dst.normal.1, None) {
            return None;
        }
        Some((arc.ticks, clamped_foot))
    }

    /// Whether the jump still lands on `dst` within one tick of `ticks` when it starts
    /// [`TAKEOFF_MARGIN`] quanta to either side. This keeps out jumps that graze a corner or land on
    /// the very end of a platform, where rounding in the game decides between success and failure.
    fn shifted_jumps_land(&self, src: &WalkInterval, dst: &WalkInterval, tx: f64, vx: f32, vy0: f32, ticks: u32) -> bool {
        let margin = TAKEOFF_MARGIN * self.inv_qpu;
        [-margin, margin].into_iter().all(|shift| {
            self.replay_jump(src, dst, tx + shift, vx, vy0, ticks.saturating_add(1)).is_some_and(|(hit, _)| hit.abs_diff(ticks) <= 1)
        })
    }

    /// Prefers takeoffs and landings that are at least a capsule radius away from the platform ends.
    fn margin_score(&self, src: &WalkInterval, dst: &WalkInterval, tx: f64, land_foot: (f64, f64)) -> u8 {
        let r = self.sweep.eff_radius();
        u8::from(land_foot.0 >= dst.a.0 + r && land_foot.0 <= dst.b.0 - r) + u8::from(tx >= src.a.0 + r && tx <= src.b.0 - r)
    }
}

fn horizontal_gap(a: &WalkInterval, b: &WalkInterval) -> f64 {
    if a.b.0 < b.a.0 {
        b.a.0 - a.b.0
    } else if b.b.0 < a.a.0 {
        a.a.0 - b.b.0
    } else {
        0.0
    }
}

fn build_pair_candidates(
    src: &WalkInterval,
    dst: &WalkInterval,
    r_eff: f64,
    inv_qpu: f64,
    samples_per_interval: usize,
    out: &mut Vec<JumpCandidate>,
) {
    let mut tx_list: Vec<f64> = Vec::with_capacity(samples_per_interval + 10);
    let mut lx_list: Vec<f64> = Vec::with_capacity(samples_per_interval + 8);

    // Takeoff: endpoints, inset endpoints, destination projections, and bounded uniform samples.
    push_unique(&mut tx_list, src.a.0, inv_qpu);
    push_unique(&mut tx_list, src.b.0, inv_qpu);
    for inset in [r_eff, 2.0 * r_eff] {
        if src.a.0 + inset < src.b.0 {
            push_unique(&mut tx_list, src.a.0 + inset, inv_qpu);
        }
        if src.b.0 - inset > src.a.0 {
            push_unique(&mut tx_list, src.b.0 - inset, inv_qpu);
        }
    }
    let dst_mid = f64::midpoint(dst.a.0, dst.b.0);
    for proj in [dst.a.0, dst.b.0, dst_mid, dst.a.0 + r_eff, dst.b.0 - r_eff] {
        let p = proj.clamp(src.a.0, src.b.0);
        push_unique(&mut tx_list, p, inv_qpu);
    }
    let interior = samples_per_interval.min(6);
    if interior > 0 && src.width() > 4.0 * inv_qpu {
        for i in 1..=interior {
            let u = i as f64 / (interior + 1) as f64;
            push_unique(&mut tx_list, src.a.0 + u * src.width(), inv_qpu);
        }
    }
    tx_list.sort_by(f64::total_cmp);

    // Landing: endpoints, inset endpoints, midpoint, and source-endpoint projections.
    push_unique(&mut lx_list, dst.a.0, inv_qpu);
    push_unique(&mut lx_list, dst.b.0, inv_qpu);
    push_unique(&mut lx_list, dst_mid, inv_qpu);
    if dst.a.0 + r_eff < dst.b.0 {
        push_unique(&mut lx_list, dst.a.0 + r_eff, inv_qpu);
    }
    if dst.b.0 - r_eff > dst.a.0 {
        push_unique(&mut lx_list, dst.b.0 - r_eff, inv_qpu);
    }
    for proj in [src.a.0, src.b.0] {
        let p = proj.clamp(dst.a.0, dst.b.0);
        push_unique(&mut lx_list, p, inv_qpu);
    }
    lx_list.sort_by(f64::total_cmp);

    // Limit total candidates per pair deterministically while keeping endpoints and closest points.
    const MAX_TX: usize = 8;
    const MAX_LX: usize = 6;
    if tx_list.len() > MAX_TX {
        let mut thinned = Vec::with_capacity(MAX_TX);
        for i in 0..MAX_TX {
            let idx = i * (tx_list.len() - 1) / (MAX_TX - 1);
            thinned.push(tx_list[idx]);
        }
        tx_list = thinned;
    }
    if lx_list.len() > MAX_LX {
        let mut thinned = Vec::with_capacity(MAX_LX);
        for i in 0..MAX_LX {
            let idx = i * (lx_list.len() - 1) / (MAX_LX - 1);
            thinned.push(lx_list[idx]);
        }
        lx_list = thinned;
    }
    for &tx in &tx_list {
        for &lx in &lx_list {
            out.push(JumpCandidate { tx, lx });
        }
    }
}

fn push_unique(list: &mut Vec<f64>, val: f64, inv_qpu: f64) {
    let eps = inv_qpu * 0.5;
    if !list.iter().any(|&x| (x - val).abs() <= eps) {
        list.push(val);
    }
}

fn jump_cost_q8(takeoff: QPoint, landing: QPoint, ticks: u32, dt: f64, walk_speed_bits: u32, qpu: u32) -> u64 {
    let base = step_cost_q8(takeoff, landing);
    let walk_speed = f64::from(f32::from_bits(walk_speed_bits));
    let time_cost = if walk_speed > 1.0e-6 {
        let equiv_dist = f64::from(ticks) * dt * walk_speed;
        (equiv_dist * f64::from(qpu) * 2.0 * 256.0).ceil() as u64
    } else {
        base
    };
    base.max(time_cost).saturating_add(64)
}
