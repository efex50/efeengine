//! [`NavAgents`] runtime resource and the fixed-tick `nav_agent_requests` / `nav_follow` systems.
//!
//! Navigation never moves a character or plays an animation: it emits [`NavSteering`] and action
//! events in deterministic `(stable_id, entity_bits)` order.

use std::collections::BTreeMap;

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::Entity;
use efeengine_core::prelude::Ctx;

use crate::error::NavError;

use super::components::{FollowerState, NavAgent, NavFollower, NavGoal, NavPosition, NavSteering};
use super::events::{AgentEvent, NavActionResult, NavAgentError, NavAgentErrorKind};
use super::slot::AgentSlot;

/// Owner key prefix separating ECS agent requests from game (`0..`) and script (`1<<63`) owners.
pub(super) const AGENT_OWNER_TAG: u64 = 1u64 << 62;
/// Minimum default timeout in fixed ticks for any active action when `action_timeout_ticks` is `None`.
pub(super) const MIN_DEFAULT_ACTION_TIMEOUT: u32 = 120;

#[inline]
pub(super) const fn agent_owner_key(stable_id: u64) -> u64 {
    AGENT_OWNER_TAG | (stable_id & 0x3FFF_FFFF_FFFF_FFFF)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct AgentRow {
    pub(super) entity: Entity,
    pub(super) bits: u64,
    pub(super) agent: NavAgent,
    pub(super) pos: NavPosition,
    pub(super) goal: Option<NavGoal>,
}

pub struct NavAgents {
    pub(super) slots: BTreeMap<u64, AgentSlot>,
    pub(super) next_serial: u64,
    pub(super) epoch: u64,
    pub(super) outbox: Vec<AgentEvent>,
    pub(super) scratch_rows: Vec<AgentRow>,
    pub(super) scratch_removed: Vec<u64>,
    #[cfg(feature = "scripts")]
    pub(super) pending_script_events: Vec<AgentEvent>,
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

    pub(super) fn collect_sorted_rows(&mut self, cx: &Ctx<'_>) {
        self.scratch_rows.clear();
        for (entity, agent, pos) in &mut cx.world.query::<(Entity, &NavAgent, &NavPosition)>() {
            let goal = cx.world.get::<&NavGoal>(entity).ok().map(|g| *g);
            self.scratch_rows.push(AgentRow { entity, bits: entity_to_bits(entity), agent: *agent, pos: *pos, goal });
        }
        self.scratch_rows.sort_unstable_by_key(|r| (r.agent.stable_id, r.bits));
    }

    pub(super) fn emit_outbox(&mut self, cx: &mut Ctx<'_>) {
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

    pub(super) fn sync_components(&self, cx: &mut Ctx<'_>) {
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

pub use super::systems::{run_agent_requests, run_follow};
