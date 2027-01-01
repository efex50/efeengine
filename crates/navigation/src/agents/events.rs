//! Events emitted by the navigation agent follower systems.

use efeengine_core::hecs::Entity;

use crate::error::NavError;
use crate::graph::region::ActionKind;
use crate::query::path::PathAction;

/// Outcome reported when an active traversal action ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavActionResult {
    /// Action completed successfully (by game acknowledgement or `auto_finish`).
    Done,
    /// Action failed (by game `fail_action` or timeout); a replan follows.
    Failed,
    /// Action was cancelled (entity despawned, or `NavAgent`/`NavGoal`/map removed while acting).
    Cancelled,
}

/// Emitted once when an agent reaches an action's takeoff and enters [`FollowerState::Acting`](super::FollowerState::Acting).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavActionStarted {
    /// Entity owning the agent.
    pub entity: Entity,
    /// Agent's `stable_id`.
    pub stable_id: u64,
    /// Traversal action parameters (kind, takeoff, landing, velocity, duration, tag, support ID).
    pub action: PathAction,
    /// Non-zero unique serial to pass back to `finish_action` or `fail_action`.
    pub serial: u64,
}

/// Emitted exactly once for every [`NavActionStarted`] when that action ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NavActionFinished {
    /// Entity owning the agent.
    pub entity: Entity,
    /// Agent's `stable_id`.
    pub stable_id: u64,
    /// Serial matching the corresponding [`NavActionStarted`].
    pub serial: u64,
    /// Category of the finished action.
    pub kind: ActionKind,
    /// Persistent authored link ID (`0` if unassigned).
    pub link_id: u64,
    /// Opaque game-defined tag copied from the link.
    pub user_tag: u32,
    /// Completion outcome.
    pub result: NavActionResult,
}

/// Emitted once per goal when an agent reaches the end of its complete or partial path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NavArrived {
    /// Entity owning the agent.
    pub entity: Entity,
    /// Agent's `stable_id`.
    pub stable_id: u64,
    /// `true` when the completed path was partial (`PathOutcome::Partial`).
    pub partial: bool,
}

/// Emitted once per goal when an agent's path request fails or its map is removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NavPathFailed {
    /// Entity owning the agent.
    pub entity: Entity,
    /// Agent's `stable_id`.
    pub stable_id: u64,
    /// Failure reason.
    pub reason: NavError,
}

/// Category of an agent configuration or API misuse error event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavAgentErrorKind {
    /// `NavAgent::stable_id` was `0`.
    ZeroStableId,
    /// Two or more live agents shared the same non-zero `stable_id`.
    DuplicateStableId,
    /// `finish_action` or `fail_action` was called with an unknown, old or mismatched `serial`.
    InvalidActionSerial,
}

/// Diagnostic error event emitted for invalid agent configuration or stale action serials.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NavAgentError {
    /// Entity involved in the error.
    pub entity: Entity,
    /// Agent's `stable_id` (`0` for [`NavAgentErrorKind::ZeroStableId`]).
    pub stable_id: u64,
    /// Specific error kind.
    pub kind: NavAgentErrorKind,
}

/// Internal union queued by [`NavAgents`](super::NavAgents) and drained into typed ECS events
/// (and optional script events) with zero allocations when empty.
#[derive(Clone, Copy, Debug)]
pub(crate) enum AgentEvent {
    ActionStarted(NavActionStarted),
    ActionFinished(NavActionFinished),
    Arrived(NavArrived),
    PathFailed(NavPathFailed),
    Error(NavAgentError),
}
