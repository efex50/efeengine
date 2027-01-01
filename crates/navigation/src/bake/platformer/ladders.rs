//! Resumable ladder link validation (entry, exit and climbing-volume clearance) and
//! explicit author link snapping / physics validation.

use std::sync::Arc;

use efeengine_core::math::Vec2;

use crate::bake::input::action_kind_from_code;
use crate::bake::platformer::arc::{ArcState, TickResult};
use crate::bake::platformer::intervals::{GeneratedLink, IntervalIndex, WalkInterval, step_cost_q8};
use crate::bake::platformer::settings::{NormalizedLadder, NormalizedPlatform2D, NormalizedPlatformLink};
use crate::bake::platformer::sweep::{SweepIgnore, SweepWorld};
use crate::bake::types::BakeError;
use crate::graph::region::ActionKind;

const LAND_Y_TOL: f64 = 0.05;
const FACE_NORMAL_DOT: f64 = 0.95;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Ladders,
    AuthorLinks,
    Done,
}

/// Incremental validator emitting ladder and explicit author links.
pub struct LadderLinkJob {
    norm: Arc<NormalizedPlatform2D>,
    sweep: Arc<SweepWorld>,
    index: Arc<IntervalIndex>,
    qpu: u32,
    inv_qpu: f64,
    phase: Phase,
    cursor: usize,
    accepted: Vec<GeneratedLink>,
    dropped_links: u32,
    work_done: u64,
    estimated_total: u64,
}

impl LadderLinkJob {
    /// Initialize ladder and explicit-link validation over finalized intervals.
    pub fn new(norm: Arc<NormalizedPlatform2D>, sweep: Arc<SweepWorld>, index: Arc<IntervalIndex>) -> Self {
        let qpu = norm.quantizer().quanta_per_unit();
        let inv_qpu = 1.0 / f64::from(qpu);
        let est = (norm.ladders().len() + norm.links().len()).max(1) as u64;
        Self {
            norm,
            sweep,
            index,
            qpu,
            inv_qpu,
            phase: Phase::Ladders,
            cursor: 0,
            accepted: Vec::new(),
            dropped_links: 0,
            work_done: 0,
            estimated_total: est,
        }
    }

    pub const fn dropped_links(&self) -> u32 {
        self.dropped_links
    }

    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    pub fn memory_bytes_estimate(&self) -> u64 {
        (self.accepted.capacity() * std::mem::size_of::<GeneratedLink>()) as u64
    }

    /// Process one ladder or author link per step. Returns `Ok(Some(links))` once finished.
    pub fn step_one(&mut self) -> Result<Option<Vec<GeneratedLink>>, BakeError> {
        self.work_done = self.work_done.saturating_add(1);
        loop {
            match self.phase {
                Phase::Ladders => {
                    if self.cursor >= self.norm.ladders().len() {
                        self.phase = Phase::AuthorLinks;
                        self.cursor = 0;
                        continue;
                    }
                    let lad = self.norm.ladders()[self.cursor];
                    self.cursor += 1;
                    self.eval_ladder(lad);
                    return Ok(None);
                }
                Phase::AuthorLinks => {
                    if self.cursor >= self.norm.links().len() {
                        self.phase = Phase::Done;
                        return Ok(Some(std::mem::take(&mut self.accepted)));
                    }
                    let entry = self.norm.links()[self.cursor].clone();
                    self.cursor += 1;
                    self.eval_author_link(&entry);
                    return Ok(None);
                }
                Phase::Done => {
                    return Ok(Some(std::mem::take(&mut self.accepted)));
                }
            }
        }
    }

    fn eval_ladder(&mut self, lad: NormalizedLadder) {
        let bx = f64::from(lad.bottom.0) * self.inv_qpu;
        let by = f64::from(lad.bottom.1) * self.inv_qpu;
        let tx = f64::from(lad.top.0) * self.inv_qpu;
        let ty = f64::from(lad.top.1) * self.inv_qpu;
        let hw = (lad.half_width_q as f64 * self.inv_qpu).max(self.sweep.eff_radius());
        let snap_y = self.sweep.height.max(0.5);

        let Some((bot_iv, bot_x)) = find_interval_near(&self.index, bx, by, hw, snap_y) else {
            self.dropped_links = self.dropped_links.saturating_add(1);
            return;
        };
        let Some((top_iv, top_x)) = find_interval_near(&self.index, tx, ty, hw, snap_y) else {
            self.dropped_links = self.dropped_links.saturating_add(1);
            return;
        };
        if bot_iv.id == top_iv.id {
            return;
        }
        let bot_foot = (bot_x, bot_iv.y_at(bot_x));
        let top_foot = (top_x, top_iv.y_at(top_x));
        if top_foot.1 <= bot_foot.1 + 1.0e-4 {
            return;
        }

        // Check entry and exit standing + head clearance against all solid obstacles.
        if !self.sweep.capsule_headroom_clear(bot_foot, bot_iv.normal.1, None) {
            return;
        }
        if !self.sweep.capsule_headroom_clear(top_foot, top_iv.normal.1, None) {
            return;
        }

        // Sweep climbing capsule volume from bottom entry to top exit (solids block; one-way platforms do not).
        let bot_c = (bot_foot.0, bot_foot.1 + (self.sweep.radius + self.sweep.skin) / bot_iv.normal.1.max(1.0e-6));
        let top_c = (top_foot.0, top_foot.1 + (self.sweep.radius + self.sweep.skin) / top_iv.normal.1.max(1.0e-6));
        // Also check horizontal corridor width margins on both sides if ladder half_width > capsule radius.
        let extra = (lad.half_width_q as f64 * self.inv_qpu - self.sweep.eff_radius()).max(0.0);
        let climb_ignore =
            SweepIgnore { takeoff_segment: Some(bot_iv.source_seg), takeoff_source_id: Some(bot_iv.support_id), exclude_source_id: None };
        let climb_ok = self.sweep.sweep_capsule(bot_c, (top_c.0 - bot_c.0, top_c.1 - bot_c.1), climb_ignore).is_none()
            && (extra <= 1.0e-6
                || !self.sweep.capsule_overlaps_solid((top_c.0 - extra, top_c.1), self.sweep.eff_radius(), None)
                    && !self.sweep.capsule_overlaps_solid((top_c.0 + extra, top_c.1), self.sweep.eff_radius(), None));
        if !climb_ok {
            return;
        }

        let ladder_speed = f64::from(f32::from_bits(self.norm.settings().ladder_speed_bits));
        if ladder_speed <= 1.0e-6 {
            return;
        }
        let dx = top_foot.0 - bot_foot.0;
        let dy = top_foot.1 - bot_foot.1;
        let length = libm::sqrt(dx * dx + dy * dy);
        let walk_speed = f64::from(f32::from_bits(self.norm.settings().max_walk_speed_bits)).max(ladder_speed);
        let q_bot = bot_iv.quantize_on(bot_foot.0, self.qpu);
        let q_top = top_iv.quantize_on(top_foot.0, self.qpu);
        let equiv_dist = (length / ladder_speed) * walk_speed;
        let cost = ((equiv_dist * f64::from(self.qpu) * 2.0 * 256.0).ceil() as u64).max(step_cost_q8(q_bot, q_top));
        let req = lad.required_capabilities | bot_iv.required_capabilities | top_iv.required_capabilities;
        let dt = f64::from(f32::from_bits(self.norm.settings().fixed_dt_bits));
        let ticks = ((length / ladder_speed) / dt).ceil().max(1.0) as u32;

        self.accepted.push(GeneratedLink {
            from: bot_iv.id,
            to: top_iv.id,
            kind: ActionKind::Ladder,
            link_id: lad.id,
            takeoff: q_bot,
            landing: q_top,
            takeoff_interval: None,
            support_id: lad.id,
            initial_velocity: Some(Vec2::new(0.0, ladder_speed as f32)),
            duration_ticks: ticks,
            area: top_iv.area,
            required_capabilities: req,
            traversal_cost: cost,
            user_tag: 0,
            enabled: true,
            robust_score: 4,
            preferred_score: 0,
        });
        if lad.direction != 0 {
            self.accepted.push(GeneratedLink {
                from: top_iv.id,
                to: bot_iv.id,
                kind: ActionKind::Ladder,
                link_id: lad.id,
                takeoff: q_top,
                landing: q_bot,
                takeoff_interval: None,
                support_id: lad.id,
                initial_velocity: Some(Vec2::new(0.0, -(ladder_speed as f32))),
                duration_ticks: ticks,
                area: bot_iv.area,
                required_capabilities: req,
                traversal_cost: cost,
                user_tag: 0,
                enabled: true,
                robust_score: 4,
                preferred_score: 0,
            });
        }
    }

    fn eval_author_link(&mut self, entry: &NormalizedPlatformLink) {
        let l = &entry.link;
        let h_ext = l.snap_horizontal_q as f64 * self.inv_qpu;
        let up_ext = l.snap_up_q as f64 * self.inv_qpu;
        let down_ext = l.snap_down_q as f64 * self.inv_qpu;

        let fx = f64::from(l.from.x) * self.inv_qpu;
        let fy = f64::from(l.from.y) * self.inv_qpu;
        let tx = f64::from(l.to.x) * self.inv_qpu;
        let ty = f64::from(l.to.y) * self.inv_qpu;

        let Some((from_iv, from_x)) = find_interval_extent(&self.index, fx, fy, h_ext, up_ext, down_ext) else {
            self.dropped_links = self.dropped_links.saturating_add(1);
            return;
        };
        let Some((to_iv, to_x)) = find_interval_extent(&self.index, tx, ty, h_ext, up_ext, down_ext) else {
            self.dropped_links = self.dropped_links.saturating_add(1);
            return;
        };

        let kind = action_kind_from_code(l.kind_code);
        let q_from = from_iv.quantize_on(from_x, self.qpu);
        let q_to = to_iv.quantize_on(to_x, self.qpu);
        let mut init_vel = l.initial_velocity_bits.map(|[x, y]| Vec2::new(f32::from_bits(x), f32::from_bits(y)));
        let mut ticks = l.duration_ticks;

        let mut rev_pair: Option<(Vec2, u32)> = None;
        if entry.validated_physics {
            let Some((vel, hit_ticks)) = self.validate_physical_link(from_iv, to_iv, from_x, to_x, init_vel, ticks) else {
                return;
            };
            init_vel = Some(vel);
            ticks = hit_ticks;
            if l.direction != 0 {
                // Bidirectional physical link must validate both directions.
                let Some(rev) = self.validate_physical_link(to_iv, from_iv, to_x, from_x, None, 0) else {
                    return;
                };
                rev_pair = Some(rev);
            }
        }

        let cost = if l.traversal_cost > 0 { l.traversal_cost } else { step_cost_q8(q_from, q_to) };
        let req = l.required_capabilities | from_iv.required_capabilities | to_iv.required_capabilities;
        self.accepted.push(GeneratedLink {
            from: from_iv.id,
            to: to_iv.id,
            kind,
            link_id: l.id,
            takeoff: q_from,
            landing: q_to,
            takeoff_interval: None,
            support_id: from_iv.support_id,
            initial_velocity: init_vel,
            duration_ticks: ticks,
            area: l.area,
            required_capabilities: req,
            traversal_cost: cost,
            user_tag: l.user_tag,
            enabled: l.enabled,
            robust_score: 4,
            preferred_score: 1,
        });
        if l.direction != 0 && from_iv.id != to_iv.id {
            let (rev_vel, rev_ticks) = match rev_pair {
                Some((v, t)) => (Some(v), t),
                None => (init_vel, ticks),
            };
            self.accepted.push(GeneratedLink {
                from: to_iv.id,
                to: from_iv.id,
                kind,
                link_id: l.id,
                takeoff: q_to,
                landing: q_from,
                takeoff_interval: None,
                support_id: to_iv.support_id,
                initial_velocity: rev_vel,
                duration_ticks: rev_ticks,
                area: l.area,
                required_capabilities: req,
                traversal_cost: cost,
                user_tag: l.user_tag,
                enabled: l.enabled,
                robust_score: 4,
                preferred_score: 1,
            });
        }
    }

    fn validate_physical_link(
        &self,
        src: &WalkInterval,
        dst: &WalkInterval,
        fx: f64,
        tx: f64,
        explicit_vel: Option<Vec2>,
        explicit_ticks: u32,
    ) -> Option<(Vec2, u32)> {
        let s = self.norm.settings();
        let dt = f64::from(f32::from_bits(s.fixed_dt_bits));
        let gravity = f64::from(f32::from_bits(s.gravity_bits));
        let max_air = f64::from(f32::from_bits(s.max_air_speed_bits));
        let cos_max_slope = s.cos_max_slope();
        let foot0 = (fx, src.y_at(fx));

        let (vel, max_ticks) = if let Some(v) = explicit_vel {
            let limit = if explicit_ticks > 0 { explicit_ticks.saturating_add(2) } else { s.max_arc_ticks };
            (v, limit.min(s.max_arc_ticks))
        } else {
            let vy0 = s.jump_speed();
            let dy = dst.y_at(tx) - foot0.1;
            let t_cont = ArcState::continuous_land_time(f64::from(vy0), gravity, dy)?;
            let vx = (tx - fx) / t_cont;
            if !vx.is_finite() || vx.abs() > max_air + 1.0e-6 {
                return None;
            }
            (Vec2::new(vx.clamp(-max_air, max_air) as f32, vy0), ((t_cont / dt).ceil() as u32 + 4).min(s.max_arc_ticks))
        };

        let mut arc = ArcState::start(&self.sweep, foot0, src.normal.1, vel.x, vel.y, src.source_seg, src.support_id, None);
        for _ in 0..max_ticks {
            match arc.step_one(&self.sweep, s) {
                TickResult::Free => {}
                TickResult::Hit(hit) => {
                    if hit.penetrating || arc.vy >= 0.0 || hit.source_id != dst.support_id {
                        return None;
                    }
                    if hit.normal.1 + 1.0e-6 < cos_max_slope || hit.normal.0 * dst.normal.0 + hit.normal.1 * dst.normal.1 < FACE_NORMAL_DOT
                    {
                        return None;
                    }
                    let land_foot = arc.foot_pos(&self.sweep, dst.normal.1);
                    let tol = self.inv_qpu * 1.5;
                    if land_foot.0 < dst.a.0 - tol || land_foot.0 > dst.b.0 + tol {
                        return None;
                    }
                    if (land_foot.1 - dst.y_at(land_foot.0)).abs() > self.sweep.skin + LAND_Y_TOL {
                        return None;
                    }
                    let clamped = (land_foot.0.clamp(dst.a.0, dst.b.0), dst.y_at(land_foot.0.clamp(dst.a.0, dst.b.0)));
                    if !self.sweep.capsule_headroom_clear(clamped, dst.normal.1, None) {
                        return None;
                    }
                    return Some((vel, arc.ticks));
                }
            }
        }
        None
    }
}

fn find_interval_near(index: &IntervalIndex, x: f64, y: f64, half_w: f64, snap_y: f64) -> Option<(&WalkInterval, f64)> {
    find_interval_extent(index, x, y, half_w, snap_y, snap_y)
}

fn find_interval_extent(index: &IntervalIndex, x: f64, y: f64, h_ext: f64, up_ext: f64, down_ext: f64) -> Option<(&WalkInterval, f64)> {
    let mut ids = Vec::new();
    index.query(x - h_ext, y - down_ext, x + h_ext, y + up_ext, &mut ids);
    let mut best: Option<(&WalkInterval, f64, f64)> = None;
    for id in ids {
        let iv = &index.intervals()[id as usize];
        let cx = x.clamp(iv.a.0, iv.b.0);
        let cy = iv.y_at(cx);
        let dx = (cx - x).abs();
        let dy = cy - y;
        if dx > h_ext + 1.0e-6 || dy > up_ext + 1.0e-6 || -dy > down_ext + 1.0e-6 {
            continue;
        }
        let d2 = dx * dx + dy * dy;
        let take = match best {
            None => true,
            Some((prev, _, pd2)) => d2 + 1.0e-12 < pd2 || ((d2 - pd2).abs() <= 1.0e-12 && iv.id < prev.id),
        };
        if take {
            best = Some((iv, cx, d2));
        }
    }
    best.map(|(iv, cx, _)| (iv, cx))
}
