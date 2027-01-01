//! Per-entity runtime state slot owned by [`NavAgents`](super::NavAgents).

use efeengine_core::hecs::Entity;

use crate::error::NavError;
use crate::ids::{MapId, RequestId};
use crate::query::path::{NavPath, PathAction};
use crate::runtime::scheduler::Navigation;
use crate::units::{NavMode, NavPoint};

use super::components::{FollowerState, NavFollower, NavGoal, NavPosition, NavSteering};
use super::events::{AgentEvent, NavActionFinished, NavActionResult, NavAgentErrorKind, NavArrived, NavPathFailed};
use super::geometry::point_dist_any;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ActiveAction {
    pub(crate) serial: u64,
    pub(crate) action: PathAction,
    pub(crate) expected_landing: NavPoint,
    pub(crate) takeoff_cursor: usize,
    pub(crate) after_cursor: usize,
    pub(crate) elapsed_ticks: u32,
    pub(crate) timeout_ticks: u32,
    pub(crate) left_takeoff: bool,
    pub(crate) auto_finish: bool,
    pub(crate) landing_radius: f32,
    pub(crate) mode: NavMode,
}

pub(crate) struct AgentSlot {
    pub(crate) entity: Entity,
    pub(crate) stable_id: u64,
    pub(crate) map: MapId,
    pub(crate) mode: NavMode,
    pub(crate) state: FollowerState,
    pub(crate) cursor: usize,
    pub(crate) pending_request: Option<RequestId>,
    pub(crate) pending_revision: u64,
    pub(crate) path: NavPath,
    pub(crate) has_path: bool,
    pub(crate) suffix_dist: Vec<f32>,
    pub(crate) steering: NavSteering,
    pub(crate) active_action: Option<ActiveAction>,
    pub(crate) last_goal: Option<NavGoal>,
    pub(crate) planned_goal: Option<NavGoal>,
    /// Where the agent stood when the last search was requested.
    pub(crate) planned_from: Option<NavPoint>,
    /// The waiting search already replaced another one: let it finish, or a goal that never rests
    /// would restart the search forever.
    pub(crate) replaced_pending: bool,
    pub(crate) goal_gen: u64,
    /// Goal of the last `NavArrived` and whether it was a partial arrival.
    pub(crate) arrived_goal_gen: Option<(u64, bool)>,
    pub(crate) failed_goal_gen: Option<u64>,
    pub(crate) last_replan_tick: Option<u64>,
    pub(crate) blocked_replan_used: bool,
    pub(crate) force_replan: bool,
    pub(crate) stuck_requested: bool,
    pub(crate) last_overlay_rev: u64,
    pub(crate) last_map_rev: u64,
    pub(crate) seen_epoch: u64,
    pub(crate) config_err_reported: Option<NavAgentErrorKind>,
}

impl AgentSlot {
    pub(crate) fn new(entity: Entity, stable_id: u64, map: MapId, pos: NavPosition) -> Self {
        Self {
            entity,
            stable_id,
            map,
            mode: NavMode::TopDown2D,
            state: FollowerState::Idle,
            cursor: 0,
            pending_request: None,
            pending_revision: 0,
            path: NavPath::with_capacity(64, 64, 16),
            has_path: false,
            suffix_dist: Vec::with_capacity(64),
            steering: NavSteering::standing(pos.feet),
            active_action: None,
            last_goal: None,
            planned_goal: None,
            planned_from: None,
            replaced_pending: false,
            goal_gen: 0,
            arrived_goal_gen: None,
            failed_goal_gen: None,
            last_replan_tick: None,
            blocked_replan_used: false,
            force_replan: false,
            stuck_requested: false,
            last_overlay_rev: 0,
            last_map_rev: 0,
            seen_epoch: 0,
            config_err_reported: None,
        }
    }

    pub(crate) fn end_action(&mut self, result: NavActionResult, outbox: &mut Vec<AgentEvent>) -> Option<ActiveAction> {
        let active = self.active_action.take()?;
        self.steering.action = None;
        outbox.push(AgentEvent::ActionFinished(NavActionFinished {
            entity: self.entity,
            stable_id: self.stable_id,
            serial: active.serial,
            kind: active.action.kind,
            link_id: active.action.link_id,
            user_tag: active.action.user_tag,
            result,
        }));
        Some(active)
    }

    pub(crate) fn clear_path(&mut self) {
        self.has_path = false;
        self.cursor = 0;
        self.path.clear();
        self.suffix_dist.clear();
    }

    pub(crate) fn install_path(&mut self, src: &NavPath) {
        self.path.copy_from(src);
        self.has_path = !src.points().is_empty();
        // The first point is where the agent stood when the search began. It has moved on since then
        // and must not turn back to it.
        self.cursor = usize::from(src.points().len() > 1 && src.points()[0].action.is_none());
        self.blocked_replan_used = false;
        self.suffix_dist.clear();
        let pts = self.path.points();
        let n = pts.len();
        if n > 0 {
            self.suffix_dist.resize(n, 0.0);
            let mut acc = 0.0f64;
            for i in (0..(n - 1)).rev() {
                acc += f64::from(point_dist_any(pts[i].position, pts[i + 1].position));
                self.suffix_dist[i] = acc as f32;
            }
        }
    }

    pub(crate) fn emit_failed_once(&mut self, reason: NavError, outbox: &mut Vec<AgentEvent>) {
        if self.failed_goal_gen != Some(self.goal_gen) {
            self.failed_goal_gen = Some(self.goal_gen);
            outbox.push(AgentEvent::PathFailed(NavPathFailed { entity: self.entity, stable_id: self.stable_id, reason }));
        }
    }

    pub(crate) fn emit_arrived_once(&mut self, partial: bool, outbox: &mut Vec<AgentEvent>) {
        let news = match self.arrived_goal_gen {
            Some((goal_gen, was_partial)) => goal_gen != self.goal_gen || (was_partial && !partial),
            None => true,
        };
        if news {
            self.arrived_goal_gen = Some((self.goal_gen, partial));
            outbox.push(AgentEvent::Arrived(NavArrived { entity: self.entity, stable_id: self.stable_id, partial }));
        }
    }

    pub(crate) fn stand_still(&mut self, at: NavPoint) {
        self.steering = NavSteering::standing(at);
    }

    pub(crate) fn follower_snapshot(&self) -> NavFollower {
        NavFollower { request: self.pending_request, cursor: self.cursor as u32, state: self.state }
    }
}

pub(crate) fn cancel_slot_action_and_request(slot: &mut AgentSlot, nav: &mut Navigation, outbox: &mut Vec<AgentEvent>) {
    if slot.active_action.is_some() {
        let _ = slot.end_action(NavActionResult::Cancelled, outbox);
    }
    if let Some(req) = slot.pending_request.take() {
        let _ = nav.release(req);
    }
}
