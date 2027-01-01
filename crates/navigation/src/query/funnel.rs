//! Incremental integer-predicate funnel smoothing split cleanly at actions and waypoints.

use crate::config::WorkBudget;
use crate::error::NavError;
use crate::geometry::predicates::orient2d_plane;
use crate::geometry::projection::interpolate_height_on_convex_3d;
use crate::graph::mesh::NavMesh;
use crate::graph::region::{RegionKind, TransitionKind};
use crate::query::corridor::{build_midpoint_fallback, expand_segment_boundaries, push_dedup, validate_run_points};
use crate::query::scratch::{FunnelPortal, PendingAction, RawPathPoint, SearchScratch};
use crate::units::{NavMode, QPoint};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FunnelSubPhase {
    ScanCorridor,
    RunFunnel,
    ExpandBoundaries,
    ValidateRun,
    Done,
}

/// Cooperative funnel smoothing state executing over `scratch.corridor_steps`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FunnelState {
    sub: FunnelSubPhase,
    corridor_cursor: usize,
    start_pt: QPoint,
    end_pt: QPoint,
    run_start_pt: QPoint,
    run_end_pt: QPoint,
    run_start_region: u32,
    run_end_region: u32,
    run_start_area: u8,
    run_end_area: u8,
    run_start_step: u32,
    run_end_step: u32,
    // Funnel loop state.
    portal_apex: QPoint,
    portal_left: QPoint,
    portal_right: QPoint,
    apex_index: usize,
    left_index: usize,
    right_index: usize,
    funnel_idx: usize,
    funnel_steps: usize,
    funnel_step_limit: usize,
    funnel_failed: bool,
    // Boundary expansion / validation cursor.
    expand_idx: usize,
    portal_cursor: usize,
    // Tracking next action / region transition right after a portal run finishes.
    after_run_step: Option<usize>,
    /// Where the last portal run ended, when the corridor goes on from there (at a takeoff).
    after_run_pt: Option<QPoint>,
    finished: bool,
}

impl FunnelState {
    pub(crate) fn new(start_pt: QPoint, end_pt: QPoint) -> Self {
        Self {
            sub: FunnelSubPhase::ScanCorridor,
            corridor_cursor: 0,
            start_pt,
            end_pt,
            run_start_pt: start_pt,
            run_end_pt: end_pt,
            run_start_region: 0,
            run_end_region: 0,
            run_start_area: 0,
            run_end_area: 0,
            run_start_step: 0,
            run_end_step: 0,
            portal_apex: start_pt,
            portal_left: start_pt,
            portal_right: start_pt,
            apex_index: 0,
            left_index: 0,
            right_index: 0,
            funnel_idx: 0,
            funnel_steps: 0,
            funnel_step_limit: 0,
            funnel_failed: false,
            expand_idx: 0,
            portal_cursor: 0,
            after_run_step: None,
            after_run_pt: None,
            finished: false,
        }
    }

    pub(crate) fn step(&mut self, mesh: &NavMesh, scratch: &mut SearchScratch, work: &mut WorkBudget) -> Result<bool, NavError> {
        let mode = mesh.mode();
        let regions = mesh.regions();
        let transitions = mesh.transitions();

        while !self.finished {
            match self.sub {
                FunnelSubPhase::ScanCorridor => {
                    if !work.consume(1) {
                        return Ok(false);
                    }
                    let steps_len = scratch.corridor_steps.len();
                    if steps_len == 0 {
                        self.sub = FunnelSubPhase::Done;
                        continue;
                    }
                    if self.corridor_cursor >= steps_len {
                        self.sub = FunnelSubPhase::Done;
                        continue;
                    }

                    // Special case: single region (start == goal region, no transitions).
                    if steps_len == 1 {
                        let r0 = &regions[scratch.corridor_steps[0].region as usize];
                        push_raw_dedup(
                            &mut scratch.raw_points,
                            RawPathPoint { pos: self.start_pt, area: r0.area, action: None, corridor_idx: 0 },
                        )?;
                        if self.end_pt != self.start_pt {
                            push_raw_dedup(
                                &mut scratch.raw_points,
                                RawPathPoint { pos: self.end_pt, area: r0.area, action: None, corridor_idx: 0 },
                            )?;
                        }
                        self.corridor_cursor = 1;
                        self.sub = FunnelSubPhase::Done;
                        continue;
                    }

                    // Start a new segment/run from `corridor_cursor`.
                    let cur_step = scratch.corridor_steps[self.corridor_cursor];
                    let cur_region = &regions[cur_step.region as usize];
                    // `arrival` is the middle of the portal into this region. A portal run already left
                    // it behind, so going on from there would send the path back.
                    let entry_pt = match self.after_run_pt.take() {
                        Some(pt) => pt,
                        None if self.corridor_cursor == 0 => self.start_pt,
                        None => cur_step.arrival.to_qpoint_rounded(),
                    };

                    if self.corridor_cursor + 1 >= steps_len {
                        // Trailing walk from the last arrival point to `end_pt`.
                        if cur_region.kind == RegionKind::SurfaceInterval {
                            emit_surface_walk(
                                &mut scratch.raw_points,
                                entry_pt,
                                self.end_pt,
                                cur_region.area,
                                self.corridor_cursor as u32,
                            )?;
                        } else {
                            push_raw_dedup(
                                &mut scratch.raw_points,
                                RawPathPoint {
                                    pos: entry_pt,
                                    area: cur_region.area,
                                    action: None,
                                    corridor_idx: self.corridor_cursor as u32,
                                },
                            )?;
                            if self.end_pt != entry_pt {
                                push_raw_dedup(
                                    &mut scratch.raw_points,
                                    RawPathPoint {
                                        pos: self.end_pt,
                                        area: cur_region.area,
                                        action: None,
                                        corridor_idx: self.corridor_cursor as u32,
                                    },
                                )?;
                            }
                        }
                        self.corridor_cursor = steps_len;
                        self.sub = FunnelSubPhase::Done;
                        continue;
                    }

                    let next_step = scratch.corridor_steps[self.corridor_cursor + 1];
                    let next_t = &transitions[next_step.incoming_tid as usize];
                    match next_t.kind {
                        TransitionKind::WaypointEdge => {
                            let wp_pos = regions[cur_step.region as usize].bounds.min;
                            push_raw_dedup(
                                &mut scratch.raw_points,
                                RawPathPoint {
                                    pos: wp_pos,
                                    area: cur_region.area,
                                    action: None,
                                    corridor_idx: self.corridor_cursor as u32,
                                },
                            )?;
                            self.corridor_cursor += 1;
                        }
                        TransitionKind::Link => {
                            let action = mesh.actions()[next_t.portal_or_action as usize];
                            if cur_region.kind == RegionKind::SurfaceInterval {
                                emit_surface_walk(
                                    &mut scratch.raw_points,
                                    entry_pt,
                                    action.takeoff,
                                    cur_region.area,
                                    self.corridor_cursor as u32,
                                )?;
                            } else {
                                push_raw_dedup(
                                    &mut scratch.raw_points,
                                    RawPathPoint {
                                        pos: entry_pt,
                                        area: cur_region.area,
                                        action: None,
                                        corridor_idx: self.corridor_cursor as u32,
                                    },
                                )?;
                            }
                            let action_idx = scratch.push_pending_action(PendingAction {
                                kind: action.kind,
                                link_id: action.link_id,
                                takeoff: action.takeoff,
                                landing: action.landing,
                                initial_velocity: action.initial_velocity,
                                duration_ticks: action.duration_ticks,
                                user_tag: action.user_tag,
                                support_id: action.support_id,
                                takeoff_interval: action.takeoff_interval,
                            })?;
                            scratch.push_link(next_t.link_id)?;
                            // Attach action reference to takeoff point (replacing trailing point if same pos).
                            let takeoff_pt = RawPathPoint {
                                pos: action.takeoff,
                                area: cur_region.area,
                                action: Some(action_idx),
                                corridor_idx: self.corridor_cursor as u32,
                            };
                            if let Some(last) = scratch.raw_points.last_mut()
                                && last.pos == action.takeoff
                                && last.action.is_none()
                            {
                                *last = takeoff_pt;
                            } else {
                                if scratch.raw_points.len() == scratch.raw_points.capacity() {
                                    return Err(NavError::Limit);
                                }
                                scratch.raw_points.push(takeoff_pt);
                            }
                            let to_area = regions[next_step.region as usize].area;
                            if scratch.raw_points.len() == scratch.raw_points.capacity() {
                                return Err(NavError::Limit);
                            }
                            scratch.raw_points.push(RawPathPoint {
                                pos: action.landing,
                                area: to_area,
                                action: None,
                                corridor_idx: (self.corridor_cursor + 1) as u32,
                            });
                            self.corridor_cursor += 1;
                        }
                        TransitionKind::Portal => {
                            // Collect maximal contiguous run of Portal transitions.
                            scratch.portals.clear();
                            let mut end_idx = self.corridor_cursor;
                            while end_idx + 1 < steps_len {
                                let ns = scratch.corridor_steps[end_idx + 1];
                                let nt = &transitions[ns.incoming_tid as usize];
                                if nt.kind != TransitionKind::Portal {
                                    break;
                                }
                                let p = mesh.portals()[nt.portal_or_action as usize];
                                let from_area = regions[nt.from as usize].area;
                                let to_area = regions[nt.to as usize].area;
                                let dup = scratch.portals.last().is_some_and(|prev| prev.right == p.right && prev.left == p.left);
                                if !dup && p.right.plane(mode) != p.left.plane(mode) {
                                    scratch.push_portal(FunnelPortal {
                                        right: p.right,
                                        left: p.left,
                                        from_region: nt.from,
                                        to_region: nt.to,
                                        from_area,
                                        to_area,
                                        to_step: (end_idx + 1) as u32,
                                    })?;
                                }
                                end_idx += 1;
                            }

                            let run_end_step = scratch.corridor_steps[end_idx];
                            let run_end_region = &regions[run_end_step.region as usize];
                            let run_end_pt = if end_idx + 1 >= steps_len {
                                self.end_pt
                            } else {
                                let after_t = &transitions[scratch.corridor_steps[end_idx + 1].incoming_tid as usize];
                                match after_t.kind {
                                    TransitionKind::Link => mesh.actions()[after_t.portal_or_action as usize].takeoff,
                                    _ => run_end_step.arrival.to_qpoint_rounded(),
                                }
                            };

                            self.run_start_pt = entry_pt;
                            self.run_end_pt = run_end_pt;
                            self.run_start_region = cur_step.region;
                            self.run_end_region = run_end_step.region;
                            self.run_start_area = cur_region.area;
                            self.run_end_area = run_end_region.area;
                            self.run_start_step = self.corridor_cursor as u32;
                            self.run_end_step = end_idx as u32;
                            self.after_run_step = Some(end_idx);

                            // Prepare funnel state.
                            scratch.run_points.clear();
                            scratch.fallback_points.clear();
                            push_dedup(
                                &mut scratch.run_points,
                                RawPathPoint { pos: entry_pt, area: cur_region.area, action: None, corridor_idx: self.run_start_step },
                            )?;
                            self.portal_apex = entry_pt;
                            self.portal_left = entry_pt;
                            self.portal_right = entry_pt;
                            self.apex_index = 0;
                            self.left_index = 0;
                            self.right_index = 0;
                            self.funnel_idx = 0;
                            self.funnel_steps = 0;
                            let m = scratch.portals.len() + 1;
                            self.funnel_step_limit = m.saturating_mul(m).saturating_add(m).saturating_add(8);
                            self.funnel_failed = false;
                            self.sub = FunnelSubPhase::RunFunnel;
                        }
                    }
                }
                FunnelSubPhase::RunFunnel => {
                    if !work.consume(1) {
                        return Ok(false);
                    }
                    let portal_count = scratch.portals.len();
                    if self.funnel_idx > portal_count {
                        // Emit final endpoint.
                        if !self.funnel_failed {
                            push_dedup(
                                &mut scratch.run_points,
                                RawPathPoint {
                                    pos: self.run_end_pt,
                                    area: self.run_end_area,
                                    action: None,
                                    corridor_idx: self.run_end_step,
                                },
                            )?;
                        }
                        self.expand_idx = 0;
                        self.portal_cursor = 0;
                        self.sub = FunnelSubPhase::ExpandBoundaries;
                        continue;
                    }
                    if self.funnel_steps >= self.funnel_step_limit {
                        self.funnel_failed = true;
                        self.sub = FunnelSubPhase::ValidateRun;
                        continue;
                    }
                    self.funnel_steps += 1;

                    let i = self.funnel_idx;
                    let (right, left) = if i < portal_count {
                        let p = scratch.portals[i];
                        (p.right, p.left)
                    } else {
                        (self.run_end_pt, self.run_end_pt)
                    };

                    // Update right leg.
                    if orient2d_plane(mode, self.portal_apex, self.portal_right, right) >= 0 {
                        if self.portal_apex.plane(mode) == self.portal_right.plane(mode)
                            || orient2d_plane(mode, self.portal_apex, self.portal_left, right) <= 0
                        {
                            self.portal_right = right;
                            self.right_index = i;
                        } else {
                            let corner = restore_corner_height(mesh, &scratch.portals, self.left_index, self.portal_left);
                            let corner_area = corner_area_at(&scratch.portals, self.left_index, self.run_end_area);
                            let corner_step = corner_step_at(&scratch.portals, self.left_index, self.run_end_step);
                            push_dedup(
                                &mut scratch.run_points,
                                RawPathPoint { pos: corner, area: corner_area, action: None, corridor_idx: corner_step },
                            )?;
                            self.portal_apex = self.portal_left;
                            self.apex_index = self.left_index;
                            self.portal_left = self.portal_apex;
                            self.portal_right = self.portal_apex;
                            self.left_index = self.apex_index;
                            self.right_index = self.apex_index;
                            self.funnel_idx = self.apex_index + 1;
                            continue;
                        }
                    }

                    // Update left leg.
                    if orient2d_plane(mode, self.portal_apex, self.portal_left, left) <= 0 {
                        if self.portal_apex.plane(mode) == self.portal_left.plane(mode)
                            || orient2d_plane(mode, self.portal_apex, self.portal_right, left) >= 0
                        {
                            self.portal_left = left;
                            self.left_index = i;
                        } else {
                            let corner = restore_corner_height(mesh, &scratch.portals, self.right_index, self.portal_right);
                            let corner_area = corner_area_at(&scratch.portals, self.right_index, self.run_end_area);
                            let corner_step = corner_step_at(&scratch.portals, self.right_index, self.run_end_step);
                            push_dedup(
                                &mut scratch.run_points,
                                RawPathPoint { pos: corner, area: corner_area, action: None, corridor_idx: corner_step },
                            )?;
                            self.portal_apex = self.portal_right;
                            self.apex_index = self.right_index;
                            self.portal_left = self.portal_apex;
                            self.portal_right = self.portal_apex;
                            self.left_index = self.apex_index;
                            self.right_index = self.apex_index;
                            self.funnel_idx = self.apex_index + 1;
                            continue;
                        }
                    }

                    self.funnel_idx += 1;
                }
                FunnelSubPhase::ExpandBoundaries => {
                    if !work.consume(1) {
                        return Ok(false);
                    }
                    if self.funnel_failed || scratch.run_points.len() < 2 {
                        self.sub = FunnelSubPhase::ValidateRun;
                        continue;
                    }
                    if self.expand_idx == 0 {
                        scratch.fallback_points.clear();
                        push_dedup(&mut scratch.fallback_points, scratch.run_points[0])?;
                    }
                    if self.expand_idx + 1 >= scratch.run_points.len() {
                        // Replace run_points with boundary-expanded polyline.
                        std::mem::swap(&mut scratch.run_points, &mut scratch.fallback_points);
                        self.sub = FunnelSubPhase::ValidateRun;
                        continue;
                    }
                    let a = scratch.run_points[self.expand_idx];
                    let b = scratch.run_points[self.expand_idx + 1];
                    expand_segment_boundaries(mesh, &scratch.portals, &mut self.portal_cursor, a, b, &mut scratch.fallback_points)?;
                    self.expand_idx += 1;
                }
                FunnelSubPhase::ValidateRun => {
                    if !work.consume(1) {
                        return Ok(false);
                    }
                    let valid = !self.funnel_failed
                        && validate_run_points(mesh, &scratch.portals, self.run_start_region, self.run_end_region, &scratch.run_points);
                    if !valid {
                        build_midpoint_fallback(
                            mesh,
                            &scratch.portals,
                            self.run_start_pt,
                            self.run_start_area,
                            self.run_start_step,
                            self.run_end_pt,
                            self.run_end_area,
                            self.run_end_step,
                            &mut scratch.fallback_points,
                        )?;
                        std::mem::swap(&mut scratch.run_points, &mut scratch.fallback_points);
                    }
                    for &pt in &scratch.run_points {
                        push_raw_dedup(&mut scratch.raw_points, pt)?;
                    }
                    if let Some(end_idx) = self.after_run_step.take() {
                        if end_idx + 1 >= scratch.corridor_steps.len() {
                            self.corridor_cursor = scratch.corridor_steps.len();
                            self.sub = FunnelSubPhase::Done;
                        } else {
                            self.corridor_cursor = end_idx;
                            self.after_run_pt = Some(self.run_end_pt);
                            self.sub = FunnelSubPhase::ScanCorridor;
                        }
                    } else {
                        self.sub = FunnelSubPhase::Done;
                    }
                }
                FunnelSubPhase::Done => {
                    self.finished = true;
                    return Ok(true);
                }
            }
        }
        Ok(true)
    }
}

fn restore_corner_height(mesh: &NavMesh, portals: &[FunnelPortal], index: usize, corner: QPoint) -> QPoint {
    if mesh.mode() != NavMode::Ground3D {
        return corner;
    }
    if let Some(p) = portals.get(index) {
        let verts = mesh.region_vertices(&mesh.regions()[p.to_region as usize]);
        if let Some(y) = interpolate_height_on_convex_3d(verts, corner) {
            return QPoint::new(corner.x, y, corner.z);
        }
    }
    corner
}

fn corner_area_at(portals: &[FunnelPortal], index: usize, fallback_area: u8) -> u8 {
    portals.get(index).map_or(fallback_area, |p| p.to_area)
}

fn corner_step_at(portals: &[FunnelPortal], index: usize, fallback_step: u32) -> u32 {
    portals.get(index).map_or(fallback_step, |p| p.to_step)
}

fn emit_surface_walk(out: &mut Vec<RawPathPoint>, a: QPoint, b: QPoint, area: u8, corridor_idx: u32) -> Result<(), NavError> {
    push_raw_dedup(out, RawPathPoint { pos: a, area, action: None, corridor_idx })?;
    if b != a {
        // Merge collinear consecutive walking instructions on the same surface and area.
        if out.len() >= 2 {
            let len = out.len();
            let prev = out[len - 2];
            let last = out[len - 1];
            if prev.area == area
                && last.area == area
                && last.action.is_none()
                && orient2d_plane(NavMode::Platform2D, prev.pos, last.pos, b) == 0
                && same_dir_x(prev.pos, last.pos, b)
            {
                out[len - 1] = RawPathPoint { pos: b, area, action: None, corridor_idx };
                return Ok(());
            }
        }
        push_raw_dedup(out, RawPathPoint { pos: b, area, action: None, corridor_idx })?;
    }
    Ok(())
}

const fn same_dir_x(a: QPoint, b: QPoint, c: QPoint) -> bool {
    let dx1 = b.x as i64 - a.x as i64;
    let dx2 = c.x as i64 - b.x as i64;
    (dx1 > 0 && dx2 > 0) || (dx1 < 0 && dx2 < 0)
}

fn push_raw_dedup(out: &mut Vec<RawPathPoint>, pt: RawPathPoint) -> Result<(), NavError> {
    push_dedup(out, pt)
}
