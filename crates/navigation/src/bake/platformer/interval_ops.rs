//! Surface clipping, zone splitting, collinear merging and step adjacency helpers for
//! [`IntervalBuildJob`](crate::bake::platformer::intervals::IntervalBuildJob).

use crate::bake::platformer::intervals::{
    GeneratedLink, IFLAG_FORBIDDEN_LANDING, IFLAG_FORBIDDEN_TAKEOFF, IFLAG_NO_DROP, IFLAG_PREFERRED_LANDING, IFLAG_PREFERRED_TAKEOFF,
    WalkInterval,
};
use crate::bake::platformer::settings::{NormalizedPlatform2D, NormalizedSurface, NormalizedZoneEffect};
use crate::bake::platformer::sweep::{ONE_WAY_ALLOWED_COS, SweepIgnore, SweepWorld};
use crate::graph::region::ActionKind;
use crate::units::QPoint;

#[derive(Clone, Debug)]
pub(super) struct ActiveSurface {
    pub surf: NormalizedSurface,
    pub full_a: (f64, f64),
    pub full_b: (f64, f64),
    pub clip_a: (f64, f64),
    pub clip_b: (f64, f64),
    pub normal: (f64, f64),
    pub local_up: (f64, f64),
    pub lift_y: f64,
    pub spans: Vec<(f64, f64)>,
}

pub(super) fn prepare_surface(
    _surf_idx: usize,
    surf: NormalizedSurface,
    inv_qpu: f64,
    cos_max_slope: f64,
    sweep: &SweepWorld,
    bounds: Option<((i32, i32), (i32, i32))>,
) -> Option<ActiveSurface> {
    if surf.a.0 >= surf.b.0 {
        return None;
    }
    let nx = f64::from(f32::from_bits(surf.normal_bits[0]));
    let ny = f64::from(f32::from_bits(surf.normal_bits[1]));
    let ux = f64::from(f32::from_bits(surf.local_up_bits[0]));
    let uy = f64::from(f32::from_bits(surf.local_up_bits[1]));
    // Reject steeper than profile slope limit (conservative margin avoids borderline acceptance).
    if ny <= 0.0 || ny + 1.0e-9 < cos_max_slope {
        return None;
    }
    if surf.one_way && (nx * ux + ny * uy) < ONE_WAY_ALLOWED_COS {
        return None;
    }
    let full_a = (f64::from(surf.a.0) * inv_qpu, f64::from(surf.a.1) * inv_qpu);
    let full_b = (f64::from(surf.b.0) * inv_qpu, f64::from(surf.b.1) * inv_qpu);
    let mut clip_a = full_a;
    let mut clip_b = full_b;

    if let Some((bmin, bmax)) = bounds {
        let min_x = f64::from(bmin.0) * inv_qpu;
        let max_x = f64::from(bmax.0) * inv_qpu;
        let min_y = f64::from(bmin.1) * inv_qpu;
        let max_y = f64::from(bmax.1) * inv_qpu;
        let dx = clip_b.0 - clip_a.0;
        let dy = clip_b.1 - clip_a.1;
        let mut t0 = 0.0f64;
        let mut t1 = 1.0f64;
        if !clip_axis(clip_a.0, dx, min_x, max_x, &mut t0, &mut t1) {
            return None;
        }
        if !clip_axis(clip_a.1, dy, min_y, max_y, &mut t0, &mut t1) {
            return None;
        }
        let na = (clip_a.0 + t0 * dx, clip_a.1 + t0 * dy);
        let nb = (clip_a.0 + t1 * dx, clip_a.1 + t1 * dy);
        clip_a = na;
        clip_b = nb;
        if clip_b.0 <= clip_a.0 {
            return None;
        }
    }

    let lift_y = (sweep.radius + sweep.skin) / ny;
    Some(ActiveSurface { surf, full_a, full_b, clip_a, clip_b, normal: (nx, ny), local_up: (ux, uy), lift_y, spans: vec![(0.0, 1.0)] })
}

fn clip_axis(start: f64, delta: f64, lo: f64, hi: f64, t0: &mut f64, t1: &mut f64) -> bool {
    if delta.abs() <= 1.0e-12 {
        return start >= lo && start <= hi;
    }
    let mut a = (lo - start) / delta;
    let mut b = (hi - start) / delta;
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    *t0 = t0.max(a);
    *t1 = t1.min(b);
    *t0 < *t1
}

pub(super) fn subtract_span(spans: &mut Vec<(f64, f64)>, cut0: f64, cut1: f64) {
    if cut1 <= cut0 {
        return;
    }
    let mut next = Vec::with_capacity(spans.len() + 1);
    for &(s0, s1) in spans.iter() {
        if cut1 <= s0 || cut0 >= s1 {
            next.push((s0, s1));
        } else {
            if s0 < cut0 {
                next.push((s0, cut0));
            }
            if cut1 < s1 {
                next.push((cut1, s1));
            }
        }
    }
    *spans = next;
}

pub(super) fn split_interval_by_zones_and_anchors(
    iv: &WalkInterval,
    norm: &NormalizedPlatform2D,
    sweep: &SweepWorld,
    inv_qpu: f64,
    out: &mut Vec<WalkInterval>,
) {
    let mut cuts: Vec<i32> = vec![iv.a_q.0, iv.b_q.0];
    let iv_min_y = iv.a.1.min(iv.b.1);
    let iv_max_y = iv.a.1.max(iv.b.1) + sweep.height + sweep.skin;

    for z in norm.zones() {
        let z_min_y = f64::from(z.min.1) * inv_qpu;
        let z_max_y = f64::from(z.max.1) * inv_qpu;
        if z_max_y < iv_min_y || z_min_y > iv_max_y {
            continue;
        }
        if z.min.0 > iv.a_q.0 && z.min.0 < iv.b_q.0 {
            cuts.push(z.min.0);
        }
        if z.max.0 > iv.a_q.0 && z.max.0 < iv.b_q.0 {
            cuts.push(z.max.0);
        }
    }
    for l in norm.ladders() {
        if l.bottom.0 > iv.a_q.0 && l.bottom.0 < iv.b_q.0 {
            cuts.push(l.bottom.0);
        }
        if l.top.0 > iv.a_q.0 && l.top.0 < iv.b_q.0 {
            cuts.push(l.top.0);
        }
    }
    for entry in norm.links() {
        if entry.link.from.x > iv.a_q.0 && entry.link.from.x < iv.b_q.0 {
            cuts.push(entry.link.from.x);
        }
        if entry.link.to.x > iv.a_q.0 && entry.link.to.x < iv.b_q.0 {
            cuts.push(entry.link.to.x);
        }
    }
    cuts.sort_unstable();
    cuts.dedup();

    let qpu = f64::from(norm.quantizer().quanta_per_unit());
    for win in cuts.windows(2) {
        let x0_q = win[0];
        let x1_q = win[1];
        if x0_q >= x1_q {
            continue;
        }
        let mid_x_q = (i64::from(x0_q) + i64::from(x1_q)) as f64 * 0.5;
        let mid_x = mid_x_q * inv_qpu;
        let mid_y = iv.y_at(mid_x);
        let mut area = iv.area;
        let mut blocked = false;
        let mut flags = iv.flags;
        let mut req_caps = iv.required_capabilities;

        // Zones are canonically sorted ascending by `(priority, id)`, so later entries win.
        for z in norm.zones() {
            if f64::from(z.min.0) <= mid_x_q && mid_x_q <= f64::from(z.max.0) {
                let z_min_y = f64::from(z.min.1) * inv_qpu;
                let z_max_y = f64::from(z.max.1) * inv_qpu;
                if z_min_y <= mid_y + sweep.height + sweep.skin && z_max_y >= mid_y - 1.0e-5 {
                    match z.effect {
                        NormalizedZoneEffect::Area(a) => area = a,
                        NormalizedZoneEffect::Block => blocked = true,
                        NormalizedZoneEffect::RequireCapabilities(m) => req_caps |= m,
                        NormalizedZoneEffect::PreferredTakeoff => flags |= IFLAG_PREFERRED_TAKEOFF,
                        NormalizedZoneEffect::ForbiddenTakeoff => flags |= IFLAG_FORBIDDEN_TAKEOFF,
                        NormalizedZoneEffect::PreferredLanding => flags |= IFLAG_PREFERRED_LANDING,
                        NormalizedZoneEffect::ForbiddenLanding => flags |= IFLAG_FORBIDDEN_LANDING,
                        NormalizedZoneEffect::NoDrop => flags |= IFLAG_NO_DROP,
                        NormalizedZoneEffect::Ladder(_) | NormalizedZoneEffect::Custom(_) => {}
                    }
                }
            }
        }
        // Design section 11.11: a blocking zone always beats an ordinary area override.
        if blocked {
            continue;
        }
        let ax = f64::from(x0_q) * inv_qpu;
        let bx = f64::from(x1_q) * inv_qpu;
        let ay = iv.y_at(ax);
        let by = iv.y_at(bx);
        let ay_q = (ay * qpu).round() as i32;
        let by_q = (by * qpu).round() as i32;
        out.push(WalkInterval {
            id: 0,
            a_q: (x0_q, ay_q),
            b_q: (x1_q, by_q),
            a: (ax, f64::from(ay_q) * inv_qpu),
            b: (bx, f64::from(by_q) * inv_qpu),
            source_seg: iv.source_seg,
            normal: iv.normal,
            local_up: iv.local_up,
            one_way: iv.one_way,
            area,
            support_id: iv.support_id,
            flags,
            required_capabilities: req_caps,
        });
    }
}

pub(super) fn intervals_compatible_and_collinear(prev: &WalkInterval, cur: &WalkInterval) -> bool {
    if prev.support_id != cur.support_id
        || prev.one_way != cur.one_way
        || prev.area != cur.area
        || prev.flags != cur.flags
        || prev.required_capabilities != cur.required_capabilities
    {
        return false;
    }
    if prev.b_q != cur.a_q {
        return false;
    }
    let dx1 = i128::from(prev.b_q.0) - i128::from(prev.a_q.0);
    let dy1 = i128::from(prev.b_q.1) - i128::from(prev.a_q.1);
    let dx2 = i128::from(cur.b_q.0) - i128::from(cur.a_q.0);
    let dy2 = i128::from(cur.b_q.1) - i128::from(cur.a_q.1);
    dx1 * dy2 == dy1 * dx2
}

pub(super) fn try_connect_neighbor(
    a: &WalkInterval,
    b: &WalkInterval,
    norm: &NormalizedPlatform2D,
    sweep: &SweepWorld,
    qpu: u32,
    inv_qpu: f64,
    out: &mut Vec<GeneratedLink>,
) {
    let settings = norm.settings();
    let max_step = f64::from(f32::from_bits(settings.max_step_bits));
    let min_step_width = f64::from(f32::from_bits(settings.min_step_width_bits));
    let seam_tol = inv_qpu * 1.5;

    // Check both endpoint pairs: (a.b <-> b.a) and (a.a <-> b.b).
    for (p_a, p_b) in [(a.b, b.a), (a.a, b.b)] {
        let dx = (p_b.0 - p_a.0).abs();
        let dy_signed = p_b.1 - p_a.1;
        let dy = dy_signed.abs();

        // 1. Touching seam (continuous walk across interval split, slope change, or touching platforms).
        if dx <= seam_tol && dy <= seam_tol {
            let mid = (f64::midpoint(p_a.0, p_b.0), f64::midpoint(p_a.1, p_b.1));
            let ny = a.normal.1.min(b.normal.1);
            if sweep.capsule_headroom_clear(mid, ny, None) {
                let qa = a.quantize_on(p_a.0, qpu);
                let qb = b.quantize_on(p_b.0, qpu);
                let cost = step_cost_q8(qa, qb);
                let req = a.required_capabilities | b.required_capabilities;
                emit_step(out, a.id, b.id, qa, qb, a.area, req, cost, a.support_id);
                emit_step(out, b.id, a.id, qb, qa, b.area, req, cost, b.support_id);
                return;
            }
            continue;
        }

        // 2. Vertical step between neighboring treads (horizontal gap within capsule seam tolerance).
        let gap_tol = sweep.radius + sweep.skin + inv_qpu * 2.0 + 1.0e-4;
        if dy > seam_tol && dy <= max_step + 1.0e-6 && dx <= gap_tol {
            let (low, low_pt, high, high_pt) = if dy_signed > 0.0 { (a, p_a, b, p_b) } else { (b, p_b, a, p_a) };
            // Step up requires sufficient upper tread width and clear headroom along rise + horizontal entry.
            if high.width() + 1.0e-6 < min_step_width {
                continue;
            }
            let q_low = low.quantize_on(low_pt.0, qpu);
            let q_high = high.quantize_on(high_pt.0, qpu);
            let cost = step_cost_q8(q_low, q_high);
            let req = low.required_capabilities | high.required_capabilities;
            // Autostep also needs its minimum width on the tread, and a slope rises further over that width.
            let away = if (high_pt.0 - high.a.0).abs() <= (high_pt.0 - high.b.0).abs() { 1.0 } else { -1.0 };
            let rise_inside = (-away * high.normal.0 / high.normal.1.max(1.0e-6)).max(0.0) * min_step_width;
            let up = dy + rise_inside <= max_step + 1.0e-6 && can_step_up(low, low_pt, high, high_pt, sweep);
            if up {
                emit_step(out, low.id, high.id, q_low, q_high, low.area, req, cost, low.support_id);
            }
            let down = step_down_landing(low, low_pt, high, high_pt, sweep, inv_qpu);
            if let Some(x) = down {
                let landing = low.quantize_on(x, qpu);
                emit_step(out, high.id, low.id, q_high, landing, high.area, req, step_cost_q8(q_high, landing), high.support_id);
            }
            if !up && down.is_none() {
                continue;
            }
            return;
        }
    }
}

/// Whether autostep takes a character from `low_pt` onto `high`.
fn can_step_up(low: &WalkInterval, low_pt: (f64, f64), high: &WalkInterval, high_pt: (f64, f64), sweep: &SweepWorld) -> bool {
    // A one-way platform does not block a character whose feet are below it, so there is nothing to
    // step on: the character walks through. Only a jump reaches it.
    if high.one_way && high_pt.1 - low_pt.1 > 0.05 * sweep.length_unit {
        return false;
    }
    let lifted_ok = sweep.capsule_headroom_clear((low_pt.0, high_pt.1), high.normal.1, None)
        && sweep.capsule_headroom_clear(high_pt, high.normal.1, None);
    if !lifted_ok {
        return false;
    }
    // Also sweep vertically from low to high height above low_pt, then horizontally to high_pt.
    let ny_l = low.normal.1;
    let ny_h = high.normal.1;
    // Tiny tangent-rounding epsilon so horizontal entry onto the destination tread
    // does not falsely self-collide with the tread's own top plane at distance == r_eff.
    let eps = 1.0e-4;
    let lift_l = (sweep.radius + sweep.skin) / ny_l.max(1.0e-6) + eps;
    let lift_h = (sweep.radius + sweep.skin) / ny_h.max(1.0e-6) + eps;
    // The end of `low` is rounded to the grid and may touch the corner of `high` already, so the check
    // starts a little before it.
    let back = sweep.grid_slack().min(0.5 * low.width());
    let x_start = if (low_pt.0 - low.a.0).abs() <= (low_pt.0 - low.b.0).abs() { low_pt.0 + back } else { low_pt.0 - back };
    let p_start = (x_start, low.y_at(x_start) + lift_l);
    let p_mid = (x_start, high_pt.1 + lift_h);
    let p_end = (high_pt.0, high_pt.1 + lift_h);
    let up_ignore = SweepIgnore { takeoff_segment: Some(low.source_seg), takeoff_source_id: Some(low.support_id), exclude_source_id: None };
    let clear_up = sweep.sweep_capsule(p_start, (0.0, p_mid.1 - p_start.1), up_ignore).is_none();
    clear_up
        && sweep
            .sweep_capsule(
                p_mid,
                (p_end.0 - p_mid.0, 0.0),
                SweepIgnore { takeoff_segment: Some(high.source_seg), takeoff_source_id: Some(high.support_id), exclude_source_id: None },
            )
            .is_none()
}

/// Where a character that walks off `high` toward `low` touches down on `low`, if nothing else catches
/// it first. Near the seam it may still stand on the corner of `high`, so the landing point moves
/// into `low` until the way down is free.
fn step_down_landing(
    low: &WalkInterval,
    low_pt: (f64, f64),
    high: &WalkInterval,
    high_pt: (f64, f64),
    sweep: &SweepWorld,
    inv_qpu: f64,
) -> Option<f64> {
    let into_low = if (low_pt.0 - low.a.0).abs() <= (low_pt.0 - low.b.0).abs() { 1.0 } else { -1.0 };
    let r = sweep.eff_radius();
    let start = (high_pt.0, high_pt.1 + r / high.normal.1.max(1.0e-6) + 1.0e-4);
    let over = SweepIgnore { takeoff_segment: Some(high.source_seg), takeoff_source_id: Some(high.support_id), exclude_source_id: None };
    for i in 0..=4 {
        let x = low_pt.0 + into_low * (2.0 * inv_qpu + f64::from(i) * 0.25 * r);
        if x < low.a.0 || x > low.b.0 {
            return None;
        }
        if sweep.sweep_capsule(start, (x - start.0, 0.0), over).is_some() {
            return None;
        }
        let fall = start.1 - low.y_at(x);
        let hit = sweep.sweep_capsule((x, start.1), (0.0, -fall), SweepIgnore::default());
        if let Some(hit) = hit
            && !hit.penetrating
            && hit.source_id == low.support_id
            && hit.normal.0 * low.normal.0 + hit.normal.1 * low.normal.1 >= 0.95
        {
            return Some(x);
        }
    }
    None
}

fn emit_step(
    out: &mut Vec<GeneratedLink>,
    from: u32,
    to: u32,
    takeoff: QPoint,
    landing: QPoint,
    area: u8,
    required_capabilities: u32,
    cost: u64,
    support_id: u64,
) {
    out.push(GeneratedLink {
        from,
        to,
        kind: ActionKind::Step,
        link_id: 0,
        takeoff,
        landing,
        takeoff_interval: None,
        support_id,
        initial_velocity: None,
        duration_ticks: 0,
        area,
        required_capabilities,
        traversal_cost: cost,
        user_tag: 0,
        enabled: true,
        robust_score: 4,
        preferred_score: 0,
    });
}

/// Q8 doubled-quantum Euclidean cost floor matching `astar.rs` distance metric.
pub fn step_cost_q8(a: QPoint, b: QPoint) -> u64 {
    let dx = i128::from(b.x) - i128::from(a.x);
    let dy = i128::from(b.y) - i128::from(a.y);
    let d2 = (dx * dx + dy * dy) as f64;
    // Doubled quantum = 2 * d, times Q8 (256).
    let raw = (libm::sqrt(d2) * 2.0 * 256.0).ceil();
    (raw.max(256.0)) as u64
}
