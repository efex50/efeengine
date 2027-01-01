//! [`NavAgents`] runtime resource and the fixed-tick `nav_agent_requests` / `nav_follow` systems.
//!
//! Navigation never moves a character or plays an animation: it emits [`NavSteering`] and action
//! events in deterministic `(stable_id, entity_bits)` order.

use std::collections::BTreeMap;

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec2;
use efeengine_core::prelude::Ctx;

use crate::error::NavError;
use crate::graph::region::ActionKind;
use crate::query::astar::PathQuery;
use crate::query::path::PathOutcome;
use crate::runtime::scheduler::Navigation;
use crate::runtime::stats::{PathValidity, RequestStatus};
use crate::units::{NavMode, NavPoint};

use super::components::{FollowerState, NavAgent, NavFollower, NavGoal, NavPosition, NavSteering, NextAction};
use super::events::{AgentEvent, NavActionResult, NavActionStarted, NavAgentError, NavAgentErrorKind};
use super::geometry::{
    dist_to_corridor, has_left_takeoff, is_auto_finish_kind, on_wrong_level, point_dist_any, reached_takeoff, reached_waypoint,
    remaining_along_path, unit_dir, zero_point_like,
};
use super::slot::{ActiveAction, AgentSlot, cancel_slot_action_and_request};

/// Owner key prefix separating ECS agent requests from game (`0..`) and script (`1<<63`) owners.
const AGENT_OWNER_TAG: u64 = 1u64 << 62;
/// Minimum default timeout in fixed ticks for any active action when `action_timeout_ticks` is `None`.
const MIN_DEFAULT_ACTION_TIMEOUT: u32 = 120;

#[inline]
const fn agent_owner_key(stable_id: u64) -> u64 {
    AGENT_OWNER_TAG | (stable_id & 0x3FFF_FFFF_FFFF_FFFF)
}

#[derive(Clone, Copy, Debug)]
struct AgentRow {
    entity: Entity,
    bits: u64,
    agent: NavAgent,
    pos: NavPosition,
    goal: Option<NavGoal>,
}

pub struct NavAgents {
    slots: BTreeMap<u64, AgentSlot>,
    next_serial: u64,
    epoch: u64,
    outbox: Vec<AgentEvent>,
    scratch_rows: Vec<AgentRow>,
    scratch_removed: Vec<u64>,
    #[cfg(feature = "scripts")]
    pending_script_events: Vec<AgentEvent>,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<NavAgents>();
};

impl Default for NavAgents {
    fn default() -> Self {
        Self::new()
    }
}

impl NavAgents {
    /// Create an empty agent coordinator with no initial allocations.
    pub fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
            next_serial: 1,
            epoch: 0,
            outbox: Vec::new(),
            scratch_rows: Vec::new(),
            scratch_removed: Vec::new(),
            #[cfg(feature = "scripts")]
            pending_script_events: Vec::new(),
        }
    }

    /// Number of currently tracked agent entities.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Returns `true` when no agents are tracked.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Read the current [`FollowerState`] for `entity`, if tracked.
    pub fn state(&self, entity: Entity) -> Option<FollowerState> {
        self.slots.get(&entity_to_bits(entity)).map(|s| s.state)
    }

    /// Read the latest [`NavSteering`] computed for `entity`, if tracked.
    pub fn steering(&self, entity: Entity) -> Option<NavSteering> {
        self.slots.get(&entity_to_bits(entity)).map(|s| s.steering)
    }

    /// Read the active action serial for `entity` when it is in [`FollowerState::Acting`].
    pub fn action_serial(&self, entity: Entity) -> Option<u64> {
        self.slots.get(&entity_to_bits(entity)).and_then(|s| s.active_action.map(|a| a.serial))
    }

    /// Iterate read-only agent snapshots `(entity_bits, stable_id, state, steering)` in deterministic order.
    #[cfg(feature = "scripts")]
    pub(crate) fn iter_snapshots(&self) -> impl Iterator<Item = (u64, u64, FollowerState, NavSteering)> + '_ {
        self.slots.iter().map(|(&bits, slot)| (bits, slot.stable_id, slot.state, slot.steering))
    }

    /// Acknowledge completion of the active action `(entity, serial)`.
    ///
    /// A wrong, old or missing `serial` emits [`NavAgentErrorKind::InvalidActionSerial`], changes
    /// nothing and returns [`NavError::InvalidHandle`].
    pub fn finish_action(&mut self, entity: Entity, serial: u64) -> Result<(), NavError> {
        let bits = entity_to_bits(entity);
        let Some(slot) = self.slots.get_mut(&bits) else {
            self.outbox.push(AgentEvent::Error(NavAgentError { entity, stable_id: 0, kind: NavAgentErrorKind::InvalidActionSerial }));
            return Err(NavError::InvalidHandle);
        };
        if serial == 0 || slot.active_action.is_none_or(|a| a.serial != serial) {
            self.outbox.push(AgentEvent::Error(NavAgentError {
                entity,
                stable_id: slot.stable_id,
                kind: NavAgentErrorKind::InvalidActionSerial,
            }));
            return Err(NavError::InvalidHandle);
        }
        if let Some(done) = slot.end_action(NavActionResult::Done, &mut self.outbox) {
            slot.cursor = done.after_cursor;
            slot.state = FollowerState::Moving;
        }
        Ok(())
    }

    /// Report failure of the active action `(entity, serial)` and schedule an immediate replan.
    ///
    /// A wrong, old or missing `serial` emits [`NavAgentErrorKind::InvalidActionSerial`], changes
    /// nothing and returns [`NavError::InvalidHandle`].
    pub fn fail_action(&mut self, entity: Entity, serial: u64) -> Result<(), NavError> {
        let bits = entity_to_bits(entity);
        let Some(slot) = self.slots.get_mut(&bits) else {
            self.outbox.push(AgentEvent::Error(NavAgentError { entity, stable_id: 0, kind: NavAgentErrorKind::InvalidActionSerial }));
            return Err(NavError::InvalidHandle);
        };
        if serial == 0 || slot.active_action.is_none_or(|a| a.serial != serial) {
            self.outbox.push(AgentEvent::Error(NavAgentError {
                entity,
                stable_id: slot.stable_id,
                kind: NavAgentErrorKind::InvalidActionSerial,
            }));
            return Err(NavError::InvalidHandle);
        }
        if slot.end_action(NavActionResult::Failed, &mut self.outbox).is_some() {
            slot.clear_path();
            slot.state = FollowerState::Waiting;
            slot.force_replan = true;
            slot.blocked_replan_used = false;
            slot.stand_still(slot.steering.target);
        }
        Ok(())
    }

    /// Signal that the game detected a stuck character; triggers a replan once not `Acting`.
    pub fn report_stuck(&mut self, entity: Entity) -> Result<(), NavError> {
        let bits = entity_to_bits(entity);
        let slot = self.slots.get_mut(&bits).ok_or(NavError::InvalidHandle)?;
        slot.stuck_requested = true;
        Ok(())
    }

    fn collect_sorted_rows(&mut self, cx: &Ctx<'_>) {
        self.scratch_rows.clear();
        for (entity, agent, pos) in &mut cx.world.query::<(Entity, &NavAgent, &NavPosition)>() {
            let goal = cx.world.get::<&NavGoal>(entity).ok().map(|g| *g);
            self.scratch_rows.push(AgentRow { entity, bits: entity_to_bits(entity), agent: *agent, pos: *pos, goal });
        }
        self.scratch_rows.sort_by_key(|r| (r.agent.stable_id, r.bits));
    }

    fn emit_outbox(&mut self, cx: &mut Ctx<'_>) {
        if self.outbox.is_empty() {
            return;
        }
        let mut started = Vec::new();
        let mut finished = Vec::new();
        let mut arrived = Vec::new();
        let mut failed = Vec::new();
        let mut errs = Vec::new();
        for ev in self.outbox.drain(..) {
            #[cfg(feature = "scripts")]
            self.pending_script_events.push(ev);
            match ev {
                AgentEvent::ActionStarted(e) => started.push(e),
                AgentEvent::ActionFinished(e) => finished.push(e),
                AgentEvent::Arrived(e) => arrived.push(e),
                AgentEvent::PathFailed(e) => failed.push(e),
                AgentEvent::Error(e) => errs.push(e),
            }
        }
        if !started.is_empty() {
            cx.send_batch_now(started);
        }
        if !finished.is_empty() {
            cx.send_batch_now(finished);
        }
        if !arrived.is_empty() {
            cx.send_batch_now(arrived);
        }
        if !failed.is_empty() {
            cx.send_batch_now(failed);
        }
        if !errs.is_empty() {
            cx.send_batch_now(errs);
        }
        #[cfg(feature = "scripts")]
        if !self.pending_script_events.is_empty() {
            let evs = std::mem::take(&mut self.pending_script_events);
            crate::scripting::emit_agent_events(cx, &evs);
        }
    }

    fn sync_components(&self, cx: &mut Ctx<'_>) {
        // Mirror NavSteering and NavFollower only for rows visited in `scratch_rows`.
        for row in &self.scratch_rows {
            let Some(slot) = self.slots.get(&row.bits) else {
                continue;
            };
            let follower = slot.follower_snapshot();
            let steering = slot.steering;
            let has_s = if let Ok(mut st) = cx.world.get::<&mut NavSteering>(row.entity) {
                *st = steering;
                true
            } else {
                false
            };
            if !has_s {
                let _ = cx.world.insert_one(row.entity, steering);
            }
            let has_f = if let Ok(mut fl) = cx.world.get::<&mut NavFollower>(row.entity) {
                *fl = follower;
                true
            } else {
                false
            };
            if !has_f {
                let _ = cx.world.insert_one(row.entity, follower);
            }
        }
    }
}

/// `FixedUpdate` system (`order::EARLY + 20`): validates agents in `stable_id` order, handles
/// removals, polls completed paths and submits/replaces requests respecting cooldowns.
pub fn run_agent_requests(cx: &mut Ctx<'_>) {
    let Some(mut agents) = cx.resources.remove::<NavAgents>() else {
        return;
    };
    let Some(mut nav) = cx.resources.remove::<Navigation>() else {
        cx.resources.insert(agents);
        return;
    };

    agents.epoch = agents.epoch.wrapping_add(1);
    let epoch = agents.epoch;
    let tick = nav.stats().current_tick;
    agents.collect_sorted_rows(cx);

    let mut prev_stable_id: Option<u64> = None;
    let row_count = agents.scratch_rows.len();
    for i in 0..row_count {
        let row = agents.scratch_rows[i];
        let slot = agents.slots.entry(row.bits).or_insert_with(|| AgentSlot::new(row.entity, row.agent.stable_id, row.agent.map, row.pos));
        slot.entity = row.entity;
        slot.seen_epoch = epoch;

        // 1. Validate stable_id (0 or duplicate emits an error event once per conflict).
        if row.agent.stable_id == 0 {
            if slot.config_err_reported != Some(NavAgentErrorKind::ZeroStableId) {
                slot.config_err_reported = Some(NavAgentErrorKind::ZeroStableId);
                agents.outbox.push(AgentEvent::Error(NavAgentError {
                    entity: row.entity,
                    stable_id: 0,
                    kind: NavAgentErrorKind::ZeroStableId,
                }));
            }
            cancel_slot_action_and_request(slot, &mut nav, &mut agents.outbox);
            slot.clear_path();
            slot.planned_goal = None;
            slot.state = FollowerState::Failed(NavError::InvalidArgument);
            slot.stand_still(row.pos.feet);
            continue;
        }
        if prev_stable_id == Some(row.agent.stable_id) {
            if slot.config_err_reported != Some(NavAgentErrorKind::DuplicateStableId) {
                slot.config_err_reported = Some(NavAgentErrorKind::DuplicateStableId);
                agents.outbox.push(AgentEvent::Error(NavAgentError {
                    entity: row.entity,
                    stable_id: row.agent.stable_id,
                    kind: NavAgentErrorKind::DuplicateStableId,
                }));
            }
            cancel_slot_action_and_request(slot, &mut nav, &mut agents.outbox);
            slot.clear_path();
            slot.planned_goal = None;
            slot.state = FollowerState::Failed(NavError::InvalidArgument);
            slot.stand_still(row.pos.feet);
            continue;
        }
        prev_stable_id = Some(row.agent.stable_id);
        slot.config_err_reported = None;
        slot.stable_id = row.agent.stable_id;

        // 2. Map change / removal check.
        let map_changed = slot.map != row.agent.map;
        if map_changed {
            cancel_slot_action_and_request(slot, &mut nav, &mut agents.outbox);
            slot.clear_path();
            slot.map = row.agent.map;
            slot.last_overlay_rev = 0;
            slot.force_replan = true;
            slot.blocked_replan_used = false;
        }
        let Ok(mode) = nav.map_mode(row.agent.map) else {
            cancel_slot_action_and_request(slot, &mut nav, &mut agents.outbox);
            slot.clear_path();
            slot.planned_goal = None;
            slot.state = FollowerState::Failed(NavError::InvalidHandle);
            slot.stand_still(row.pos.feet);
            if row.goal.is_some() {
                slot.emit_failed_once(NavError::InvalidHandle, &mut agents.outbox);
            }
            continue;
        };
        slot.mode = mode;

        // 3. Goal removal cancels everything (including any active action -> Cancelled once).
        let Some(goal) = row.goal else {
            cancel_slot_action_and_request(slot, &mut nav, &mut agents.outbox);
            slot.clear_path();
            slot.last_goal = None;
            slot.planned_goal = None;
            slot.arrived_goal_gen = None;
            slot.failed_goal_gen = None;
            slot.force_replan = false;
            slot.stuck_requested = false;
            slot.state = FollowerState::Idle;
            slot.stand_still(row.pos.feet);
            continue;
        };

        // 4. Dimension validation.
        if !row.pos.feet.matches_mode(mode) || !goal.position.matches_mode(mode) {
            cancel_slot_action_and_request(slot, &mut nav, &mut agents.outbox);
            slot.clear_path();
            slot.planned_goal = None;
            slot.state = FollowerState::Failed(NavError::WrongDimension);
            slot.stand_still(row.pos.feet);
            slot.emit_failed_once(NavError::WrongDimension, &mut agents.outbox);
            continue;
        }

        // 5. While Acting, nobody replans or moves the cursor; a new goal waits until the action ends.
        if slot.active_action.is_some() {
            slot.state = FollowerState::Acting;
            continue;
        }

        // 6. Track goal changes using `replan_distance` hysteresis.
        let goal_moved = match slot.last_goal {
            None => true,
            Some(prev) => {
                prev.allow_partial != goal.allow_partial || point_dist_any(prev.position, goal.position) > row.agent.replan_distance
            }
        };
        if goal_moved {
            slot.last_goal = Some(goal);
            slot.goal_gen = slot.goal_gen.wrapping_add(1);
            slot.arrived_goal_gen = None;
            slot.failed_goal_gen = None;
        }

        // 7. Harvest pending request if terminal.
        if let Some(req) = slot.pending_request {
            match nav.status(req) {
                Ok(status) if status.is_terminal() => {
                    match status {
                        RequestStatus::Complete | RequestStatus::Partial(_) => {
                            if let Ok(path) = nav.path(req) {
                                slot.install_path(path);
                                slot.state = FollowerState::Moving;
                                slot.failed_goal_gen = None;
                            } else {
                                slot.clear_path();
                                slot.state = FollowerState::Failed(NavError::NotReady);
                                slot.emit_failed_once(NavError::NotReady, &mut agents.outbox);
                            }
                        }
                        RequestStatus::NoPath => {
                            slot.clear_path();
                            slot.state = FollowerState::Blocked;
                            slot.emit_failed_once(NavError::NoPath, &mut agents.outbox);
                        }
                        RequestStatus::Cancelled => {}
                        // The path in use is checked against the new map below; it may still be good.
                        RequestStatus::Stale => {
                            if !slot.has_path {
                                slot.state = FollowerState::Waiting;
                            }
                            slot.force_replan = true;
                        }
                        RequestStatus::Failed(err) => {
                            slot.clear_path();
                            slot.state = FollowerState::Failed(err);
                            slot.emit_failed_once(err, &mut agents.outbox);
                        }
                        RequestStatus::Queued | RequestStatus::Running => {}
                    }
                    let _ = nav.release(req);
                    slot.pending_request = None;
                    slot.pending_revision = 0;
                    slot.replaced_pending = false;
                }
                Err(_) => {
                    slot.pending_request = None;
                    slot.pending_revision = 0;
                    slot.replaced_pending = false;
                }
                Ok(_) => {}
            }
        }

        let live_map_rev = nav.map_revision(row.agent.map).unwrap_or(0);
        let map_rev_changed = live_map_rev != slot.last_map_rev;

        // 8. Validate any retained path against the live map & dynamic overlay.
        let mut path_blocked_or_stale = false;
        if slot.has_path {
            match nav.validate_path(&slot.path, slot.cursor) {
                PathValidity::Valid => {}
                PathValidity::Blocked => {
                    slot.clear_path();
                    slot.state = FollowerState::Waiting;
                    slot.stand_still(row.pos.feet);
                    path_blocked_or_stale = true;
                    if !slot.blocked_replan_used {
                        slot.force_replan = true;
                        slot.blocked_replan_used = true;
                    }
                }
                PathValidity::Stale => {
                    if nav.path_clear_after_carve_replace(&slot.path, slot.cursor) {
                        // A carve publish replaced the map while the remaining path still avoids
                        // every live obstacle: keep walking and refresh the path in the background.
                        if slot.pending_request.is_none() || slot.pending_revision != live_map_rev {
                            path_blocked_or_stale = true;
                            slot.force_replan = true;
                        }
                    } else {
                        slot.clear_path();
                        slot.state = FollowerState::Waiting;
                        slot.stand_still(row.pos.feet);
                        path_blocked_or_stale = true;
                        slot.force_replan = true;
                    }
                }
                PathValidity::MapRemoved => {
                    slot.clear_path();
                    slot.state = FollowerState::Failed(NavError::InvalidHandle);
                    slot.stand_still(row.pos.feet);
                    slot.emit_failed_once(NavError::InvalidHandle, &mut agents.outbox);
                    continue;
                }
                // The end was reached; `nav_follow` reports the arrival.
                PathValidity::CursorOutOfRange => {}
            }
        }

        // 9. Determine whether a (re)plan is needed.
        let overlay_rev = nav.overlay_revision(row.agent.map);
        let overlay_changed = overlay_rev != slot.last_overlay_rev;
        let goal_differs_from_plan = match slot.planned_goal {
            None => true,
            Some(prev) => {
                prev.allow_partial != goal.allow_partial || point_dist_any(prev.position, goal.position) > row.agent.replan_distance
            }
        };
        let off_corridor = slot.state == FollowerState::Moving
            && slot.has_path
            && (dist_to_corridor(mode, row.pos.feet, slot.path.points(), slot.cursor) > row.agent.off_corridor_distance
                || on_wrong_level(mode, row.pos, slot.path.points(), slot.cursor, row.agent.arrival_radius));
        let stopped_short = slot.state == FollowerState::Arrived && slot.has_path && matches!(slot.path.outcome, PathOutcome::Partial(_));
        let blocked_wakeup = (slot.state == FollowerState::Blocked || stopped_short) && (overlay_changed || map_rev_changed);
        // Pushed or carried away since the failed search: the goal may be reachable from here.
        let moved_since_failure = matches!(slot.state, FollowerState::Blocked | FollowerState::Failed(_))
            && slot.planned_from.is_some_and(|from| point_dist_any(from, row.pos.feet) > row.agent.replan_distance);
        let need_initial_path =
            !slot.has_path && slot.pending_request.is_none() && matches!(slot.state, FollowerState::Idle | FollowerState::Waiting);

        let want_replan = need_initial_path
            || path_blocked_or_stale
            || slot.force_replan
            || slot.stuck_requested
            || goal_differs_from_plan
            || off_corridor
            || blocked_wakeup
            || moved_since_failure;
        let let_search_finish = slot.pending_request.is_some() && slot.replaced_pending && !slot.force_replan;

        let cooldown_ok = match slot.last_replan_tick {
            None => true,
            Some(last) => tick.saturating_sub(last) >= u64::from(row.agent.replan_cooldown_ticks),
        };
        let bypass_cooldown = slot.force_replan || (need_initial_path && slot.last_replan_tick.is_none());

        if want_replan && !let_search_finish && (bypass_cooldown || cooldown_ok) {
            slot.planned_from = Some(row.pos.feet);
            // Replace any waiting request instead of queueing a second one.
            if let Some(old_req) = slot.pending_request.take() {
                let _ = nav.release(old_req);
                slot.replaced_pending = true;
            }
            let mut q = PathQuery::new(row.agent.map, row.pos.feet, goal.position, row.agent.filter, row.agent.query_extent);
            q.allow_partial = goal.allow_partial;
            q.priority = row.agent.priority;
            q.owner = agent_owner_key(row.agent.stable_id);
            match nav.request_path(q) {
                Ok(req) => {
                    slot.pending_request = Some(req);
                    slot.pending_revision = live_map_rev;
                    slot.planned_goal = Some(goal);
                    slot.last_replan_tick = Some(tick);
                    slot.last_overlay_rev = overlay_rev;
                    slot.last_map_rev = live_map_rev;
                    slot.force_replan = false;
                    slot.stuck_requested = false;
                    if !slot.has_path {
                        slot.state = FollowerState::Waiting;
                        slot.stand_still(row.pos.feet);
                    }
                }
                // All request slots are in use: not the goal's fault, try again after the cooldown.
                Err(NavError::QueueFull | NavError::Limit) => {
                    slot.last_replan_tick = Some(tick);
                    slot.force_replan = false;
                    slot.planned_goal = None;
                    if !slot.has_path {
                        slot.state = FollowerState::Waiting;
                        slot.stand_still(row.pos.feet);
                    }
                }
                Err(err) => {
                    slot.last_replan_tick = Some(tick);
                    slot.force_replan = false;
                    slot.stuck_requested = false;
                    if !slot.has_path {
                        slot.state = FollowerState::Failed(err);
                        slot.stand_still(row.pos.feet);
                    }
                    slot.emit_failed_once(err, &mut agents.outbox);
                }
            }
        } else if (overlay_changed || map_rev_changed) && !blocked_wakeup {
            slot.last_overlay_rev = overlay_rev;
            slot.last_map_rev = live_map_rev;
        }
    }

    // 10. Clean up despawned entities / entities that lost `NavAgent` (emits Cancelled if Acting).
    agents.scratch_removed.clear();
    for (&bits, slot) in &agents.slots {
        if slot.seen_epoch != epoch {
            agents.scratch_removed.push(bits);
        }
    }
    for idx in 0..agents.scratch_removed.len() {
        let bits = agents.scratch_removed[idx];
        if let Some(mut slot) = agents.slots.remove(&bits) {
            cancel_slot_action_and_request(&mut slot, &mut nav, &mut agents.outbox);
        }
    }

    agents.sync_components(cx);
    agents.emit_outbox(cx);
    cx.resources.insert(nav);
    cx.resources.insert(agents);
}

/// `FixedUpdate` system (`order::EARLY + 40`): updates active actions (timeout / `auto_finish`),
/// advances cursors (multiple waypoints per tick permitted), triggers new actions and writes
/// [`NavSteering`] and [`NavFollower`].
pub fn run_follow(cx: &mut Ctx<'_>) {
    let Some(mut agents) = cx.resources.remove::<NavAgents>() else {
        return;
    };
    let Some(mut nav) = cx.resources.remove::<Navigation>() else {
        cx.resources.insert(agents);
        return;
    };

    agents.epoch = agents.epoch.wrapping_add(1);
    let epoch = agents.epoch;
    agents.collect_sorted_rows(cx);

    let mut next_serial = agents.next_serial;
    let row_count = agents.scratch_rows.len();
    for i in 0..row_count {
        let row = agents.scratch_rows[i];
        let Some(slot) = agents.slots.get_mut(&row.bits) else {
            continue;
        };
        slot.seen_epoch = epoch;

        // If NavGoal vanished between nav_agent_requests and nav_follow, cancel cleanly.
        if row.goal.is_none() {
            cancel_slot_action_and_request(slot, &mut nav, &mut agents.outbox);
            slot.clear_path();
            slot.state = FollowerState::Idle;
            slot.stand_still(row.pos.feet);
            continue;
        }

        // If map vanished between systems, cancel cleanly.
        if nav.map_revision(slot.map).is_err() {
            cancel_slot_action_and_request(slot, &mut nav, &mut agents.outbox);
            slot.clear_path();
            slot.state = FollowerState::Failed(NavError::InvalidHandle);
            slot.stand_still(row.pos.feet);
            slot.emit_failed_once(NavError::InvalidHandle, &mut agents.outbox);
            continue;
        }

        // Active action update: timeout & auto_finish. Never move cursor or replan while Acting.
        if let Some(mut active) = slot.active_action {
            active.elapsed_ticks = active.elapsed_ticks.saturating_add(1);
            if !active.left_takeoff && has_left_takeoff(active.mode, &active.action, row.pos) {
                active.left_takeoff = true;
            }
            let auto_done = active.auto_finish
                && active.left_takeoff
                && row.pos.grounded
                && is_auto_finish_kind(active.action.kind)
                && (point_dist_any(row.pos.feet, active.action.landing) <= active.landing_radius
                    || point_dist_any(row.pos.feet, active.expected_landing) <= active.landing_radius);
            let timed_out = active.timeout_ticks > 0 && active.elapsed_ticks >= active.timeout_ticks;
            if auto_done {
                slot.active_action = Some(active);
                let _ = slot.end_action(NavActionResult::Done, &mut agents.outbox);
                slot.cursor = active.after_cursor;
                slot.state = FollowerState::Moving;
            } else if timed_out {
                slot.active_action = Some(active);
                let _ = slot.end_action(NavActionResult::Failed, &mut agents.outbox);
                slot.clear_path();
                slot.state = FollowerState::Waiting;
                slot.force_replan = true;
                slot.blocked_replan_used = false;
                slot.stand_still(row.pos.feet);
                continue;
            } else {
                slot.active_action = Some(active);
                slot.state = FollowerState::Acting;
                let rem = remaining_along_path(row.pos.feet, &slot.path, &slot.suffix_dist, active.takeoff_cursor);
                slot.steering = NavSteering {
                    target: active.action.landing,
                    direction: zero_point_like(row.pos.feet),
                    remaining_distance: rem,
                    action: Some(NextAction { serial: active.serial, action: active.action }),
                };
                continue;
            }
        }

        if slot.state != FollowerState::Moving || !slot.has_path {
            if !slot.has_path {
                slot.stand_still(row.pos.feet);
            }
            continue;
        }

        // Advance cursor (multiple points allowed per tick) until next unreached point or action takeoff.
        let pts = slot.path.points();
        let len = pts.len();
        let mut entered_action = false;
        while slot.cursor < len {
            let pt = pts[slot.cursor];
            if let Some(action_idx) = pt.action {
                let action = slot.path.actions()[action_idx as usize];
                let at_takeoff = reached_takeoff(slot.mode, row.pos.feet, pt.position, &action, row.agent.arrival_radius, slot.cursor, pts);
                if at_takeoff {
                    let requires_ground = matches!(action.kind, ActionKind::Jump | ActionKind::Drop);
                    if requires_ground && !row.pos.grounded {
                        // Stand still at takeoff until grounded before starting jump/drop.
                        let rem = remaining_along_path(row.pos.feet, &slot.path, &slot.suffix_dist, slot.cursor);
                        slot.steering = NavSteering {
                            target: pt.position,
                            direction: zero_point_like(row.pos.feet),
                            remaining_distance: rem,
                            action: None,
                        };
                        entered_action = true;
                        break;
                    }
                    let serial = next_serial;
                    next_serial = next_serial.checked_add(1).unwrap_or(1);
                    let timeout_ticks = match row.agent.action_timeout_ticks {
                        Some(t) => t,
                        // A lift or a door takes as long as the game decides.
                        None if !is_auto_finish_kind(action.kind) && action.duration_ticks == 0 => 0,
                        None => action.duration_ticks.saturating_mul(3).max(MIN_DEFAULT_ACTION_TIMEOUT),
                    };
                    let after_cursor = (slot.cursor + 1).min(len);
                    let expected_landing = match (slot.mode, action.takeoff_interval, row.pos.feet, action.takeoff, action.landing) {
                        (NavMode::Platform2D, Some(_), NavPoint::Two(f), NavPoint::Two(to), NavPoint::Two(land)) => {
                            NavPoint::Two(Vec2::new(land.x + (f.x - to.x), land.y))
                        }
                        _ => action.landing,
                    };
                    let active = ActiveAction {
                        serial,
                        action,
                        expected_landing,
                        takeoff_cursor: slot.cursor,
                        after_cursor,
                        elapsed_ticks: 0,
                        timeout_ticks,
                        left_takeoff: false,
                        auto_finish: row.agent.auto_finish,
                        landing_radius: row.agent.landing_radius,
                        mode: slot.mode,
                    };
                    slot.active_action = Some(active);
                    slot.state = FollowerState::Acting;
                    // A search that started before the action ends at the wrong side of it: repeat it after.
                    if let Some(req) = slot.pending_request.take() {
                        let _ = nav.release(req);
                        slot.replaced_pending = false;
                        slot.force_replan = true;
                    }
                    let rem = remaining_along_path(row.pos.feet, &slot.path, &slot.suffix_dist, slot.cursor);
                    slot.steering = NavSteering {
                        target: action.landing,
                        direction: zero_point_like(row.pos.feet),
                        remaining_distance: rem,
                        action: Some(NextAction { serial, action }),
                    };
                    agents.outbox.push(AgentEvent::ActionStarted(NavActionStarted {
                        entity: row.entity,
                        stable_id: slot.stable_id,
                        action,
                        serial,
                    }));
                    entered_action = true;
                    break;
                }
                break;
            }
            if reached_waypoint(slot.mode, row.pos.feet, slot.cursor, pts, row.agent.arrival_radius) {
                slot.cursor += 1;
                continue;
            }
            break;
        }
        if entered_action {
            continue;
        }

        if slot.cursor >= len {
            // This path may belong to an older goal; the arrival counts only for the current one.
            let goal_changed = row.goal.zip(slot.planned_goal).is_some_and(|(cur, plan)| {
                cur.allow_partial != plan.allow_partial || point_dist_any(cur.position, plan.position) > row.agent.replan_distance
            });
            if goal_changed || slot.pending_request.is_some() || slot.force_replan {
                slot.clear_path();
                slot.state = FollowerState::Waiting;
                slot.stand_still(row.pos.feet);
            } else {
                slot.state = FollowerState::Arrived;
                slot.stand_still(row.pos.feet);
                let partial = matches!(slot.path.outcome, PathOutcome::Partial(_));
                slot.emit_arrived_once(partial, &mut agents.outbox);
            }
        } else {
            let target = pts[slot.cursor].position;
            let direction = unit_dir(row.pos.feet, target);
            let rem = remaining_along_path(row.pos.feet, &slot.path, &slot.suffix_dist, slot.cursor);
            slot.steering = NavSteering { target, direction, remaining_distance: rem, action: None };
        }
    }

    agents.next_serial = next_serial;
    // Handle entities despawned between `nav_agent_requests` and `nav_follow`.
    agents.scratch_removed.clear();
    for (&bits, slot) in &agents.slots {
        if slot.seen_epoch != epoch {
            agents.scratch_removed.push(bits);
        }
    }
    for idx in 0..agents.scratch_removed.len() {
        let bits = agents.scratch_removed[idx];
        if let Some(mut slot) = agents.slots.remove(&bits) {
            cancel_slot_action_and_request(&mut slot, &mut nav, &mut agents.outbox);
        }
    }

    agents.sync_components(cx);
    agents.emit_outbox(cx);
    cx.resources.insert(nav);
    cx.resources.insert(agents);
}
