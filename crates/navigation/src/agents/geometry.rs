//! Pure distance, cursor-advance, takeoff-interval and steering geometry helpers for agents.

use efeengine_core::math::{Vec2, Vec3};

use crate::graph::region::ActionKind;
use crate::query::path::{NavPath, PathAction, PathPoint};
use crate::units::{NavMode, NavPoint};

use super::components::NavPosition;

/// Minimum distance moved from takeoff before `auto_finish` treats the agent as having left takeoff.
const TAKEOFF_LEAVE_EPS: f32 = 0.05;
/// Part of `arrival_radius` by which an agent may miss a takeoff interval, so that one step of a fast
/// agent cannot jump over a very short interval.
const INTERVAL_TOLERANCE: f32 = 0.3;
/// Least height difference at which a side-view agent still counts as being at a path point.
const WAYPOINT_HEIGHT_TOLERANCE: f32 = 0.5;

#[inline]
pub(crate) const fn is_auto_finish_kind(kind: ActionKind) -> bool {
    matches!(kind, ActionKind::Step | ActionKind::Jump | ActionKind::Drop | ActionKind::DropThrough | ActionKind::Ladder)
}

pub(crate) fn has_left_takeoff(mode: NavMode, action: &PathAction, pos: NavPosition) -> bool {
    if matches!(action.kind, ActionKind::Jump | ActionKind::Drop | ActionKind::DropThrough) && !pos.grounded {
        return true;
    }
    let takeoff_ref = closest_on_takeoff_interval(mode, pos.feet, action);
    let d_from_takeoff = point_dist_any(pos.feet, takeoff_ref);
    let d_to_landing = point_dist_any(pos.feet, action.landing);
    d_from_takeoff > TAKEOFF_LEAVE_EPS && (d_to_landing < point_dist_any(takeoff_ref, action.landing) || d_from_takeoff > 0.25)
}

fn closest_on_takeoff_interval(mode: NavMode, feet: NavPoint, action: &PathAction) -> NavPoint {
    if mode == NavMode::Platform2D
        && let Some((NavPoint::Two(lo), NavPoint::Two(hi))) = action.takeoff_interval
        && let NavPoint::Two(p) = feet
    {
        let dx = hi.x - lo.x;
        let t = if dx.abs() > 1e-6 { ((p.x - lo.x) / dx).clamp(0.0, 1.0) } else { 0.0 };
        return NavPoint::Two(lo + (hi - lo) * t);
    }
    action.takeoff
}

pub(crate) fn reached_takeoff(
    mode: NavMode,
    feet: NavPoint,
    pt_pos: NavPoint,
    action: &PathAction,
    arrival_radius: f32,
    cursor: usize,
    pts: &[PathPoint],
) -> bool {
    if mode == NavMode::Platform2D
        && let Some((NavPoint::Two(lo), NavPoint::Two(hi))) = action.takeoff_interval
        && let NavPoint::Two(p) = feet
    {
        // The jump works from inside the interval only. An agent that ran past it goes back.
        let dx = hi.x - lo.x;
        let t = if dx.abs() > 1e-6 { ((p.x - lo.x) / dx).clamp(0.0, 1.0) } else { 0.0 };
        let on = lo + (hi - lo) * t;
        return (p.x - on.x).abs() <= arrival_radius * INTERVAL_TOLERANCE && (p.y - on.y).abs() <= arrival_radius.max(0.35);
    }
    if point_dist_any(feet, pt_pos) <= arrival_radius {
        return true;
    }
    reached_waypoint(mode, feet, cursor, pts, arrival_radius)
}

pub(crate) fn reached_waypoint(mode: NavMode, feet: NavPoint, cursor: usize, pts: &[PathPoint], arrival_radius: f32) -> bool {
    let target = pts[cursor].position;
    match (mode, feet, target) {
        (NavMode::Platform2D, NavPoint::Two(p), NavPoint::Two(t)) => {
            let v_tol = arrival_radius.max(WAYPOINT_HEIGHT_TOLERANCE);
            if (p.y - t.y).abs() > v_tol {
                return false;
            }
            if (p.x - t.x).abs() <= arrival_radius {
                return true;
            }
            if cursor > 0
                && let NavPoint::Two(prev) = pts[cursor - 1].position
            {
                let seg_x = t.x - prev.x;
                if seg_x.abs() > 1e-5 && (p.x - t.x) * seg_x >= 0.0 {
                    return true;
                }
            }
            false
        }
        (NavMode::TopDown2D, NavPoint::Two(p), NavPoint::Two(t)) => {
            if p.distance(t) <= arrival_radius {
                return true;
            }
            if cursor > 0
                && let NavPoint::Two(prev) = pts[cursor - 1].position
            {
                let seg = t - prev;
                if seg.length_squared() > 1e-8 && (p - t).dot(seg) >= 0.0 {
                    return true;
                }
            }
            false
        }
        (NavMode::Ground3D, NavPoint::Three(p), NavPoint::Three(t)) => {
            if p.distance(t) <= arrival_radius {
                return true;
            }
            let h_dist = Vec2::new(p.x - t.x, p.z - t.z).length();
            if h_dist <= arrival_radius && (p.y - t.y).abs() <= arrival_radius.max(1.0) {
                return true;
            }
            if cursor > 0
                && let NavPoint::Three(prev) = pts[cursor - 1].position
            {
                let seg = Vec2::new(t.x - prev.x, t.z - prev.z);
                let rel = Vec2::new(p.x - t.x, p.z - t.z);
                if seg.length_squared() > 1e-8 && rel.dot(seg) >= 0.0 && (p.y - t.y).abs() <= arrival_radius.max(1.0) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

/// Side view only: true when a standing agent is on another height than its path. A side-view path
/// follows the surface exactly, so walking on can never reach the next point from there.
pub(crate) fn on_wrong_level(mode: NavMode, pos: NavPosition, pts: &[PathPoint], cursor: usize, arrival_radius: f32) -> bool {
    if mode != NavMode::Platform2D || !pos.grounded {
        return false;
    }
    let (NavPoint::Two(p), Some(next)) = (pos.feet, pts.get(cursor)) else { return false };
    let NavPoint::Two(b) = next.position else { return false };
    let mut y = b.y;
    // A segment that starts with an action is a flight or a ladder, not ground.
    if let Some(prev) = cursor.checked_sub(1).map(|i| &pts[i])
        && prev.action.is_none()
        && let NavPoint::Two(a) = prev.position
        && (b.x - a.x).abs() > 1e-5
    {
        y = a.y + (b.y - a.y) * ((p.x - a.x) / (b.x - a.x)).clamp(0.0, 1.0);
    }
    (p.y - y).abs() > arrival_radius.max(WAYPOINT_HEIGHT_TOLERANCE)
}

pub(crate) fn dist_to_corridor(mode: NavMode, feet: NavPoint, pts: &[PathPoint], cursor: usize) -> f32 {
    if pts.is_empty() {
        return 0.0;
    }
    let idx = cursor.min(pts.len() - 1);
    if idx == 0 {
        return point_dist_any(feet, pts[0].position);
    }
    let a = pts[idx - 1].position;
    let b = pts[idx].position;
    match (mode, feet, a, b) {
        (NavMode::TopDown2D | NavMode::Platform2D, NavPoint::Two(p), NavPoint::Two(pa), NavPoint::Two(pb)) => {
            let ab = pb - pa;
            let len_sq = ab.length_squared();
            let t = if len_sq > 1e-8 { ((p - pa).dot(ab) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
            p.distance(pa + ab * t)
        }
        (NavMode::Ground3D, NavPoint::Three(p), NavPoint::Three(pa), NavPoint::Three(pb)) => {
            let ab = pb - pa;
            let len_sq = ab.length_squared();
            let t = if len_sq > 1e-8 { ((p - pa).dot(ab) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
            p.distance(pa + ab * t)
        }
        _ => 0.0,
    }
}

#[inline]
pub(crate) fn remaining_along_path(feet: NavPoint, path: &NavPath, suffix_dist: &[f32], cursor: usize) -> f32 {
    let pts = path.points();
    if cursor >= pts.len() {
        return 0.0;
    }
    let tail = suffix_dist.get(cursor).copied().unwrap_or(0.0);
    point_dist_any(feet, pts[cursor].position) + tail
}

#[inline]
pub(crate) fn point_dist_any(a: NavPoint, b: NavPoint) -> f32 {
    a.distance(b).unwrap_or(0.0)
}

#[inline]
pub(crate) const fn zero_point_like(p: NavPoint) -> NavPoint {
    match p {
        NavPoint::Two(_) => NavPoint::Two(Vec2::ZERO),
        NavPoint::Three(_) => NavPoint::Three(Vec3::ZERO),
    }
}

#[inline]
pub(crate) fn unit_dir(from: NavPoint, to: NavPoint) -> NavPoint {
    match (from, to) {
        (NavPoint::Two(a), NavPoint::Two(b)) => NavPoint::Two((b - a).normalize_or_zero()),
        (NavPoint::Three(a), NavPoint::Three(b)) => NavPoint::Three((b - a).normalize_or_zero()),
        _ => zero_point_like(from),
    }
}
