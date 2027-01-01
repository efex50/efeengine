//! ECS agent following, replanning, action lifecycle and events (WP12 part 1).
//!
//! Navigation never moves a character and never plays an animation. The game supplies
//! [`NavPosition`] and [`NavGoal`], reads [`NavSteering`], and acknowledges actions via
//! [`NavAgents::finish_action`] or [`NavAgents::fail_action`] (or lets `auto_finish` complete
//! `Step`, `Jump`, `Drop`, `DropThrough` and `Ladder`).
//!
//! # Follower state transition table
//!
//! | Current state | Event / condition | Next state | Side effects |
//! |---|---|---|---|
//! | `Idle` | Valid `NavGoal` added | `Waiting` | Submit path request |
//! | `Idle` | `stable_id == 0` or duplicate `stable_id` | `Failed(InvalidArgument)` | Emit `NavAgentError` once per conflict |
//! | `Idle` | Invalid `MapId` or dimension mismatch | `Failed(reason)` | Emit `NavPathFailed` once per goal |
//! | `Waiting` | Path request completes (`Complete` / `Partial`) | `Moving` | Install path, continue at its second point |
//! | `Waiting` | Path request returns `NoPath` | `Blocked` | Emit `NavPathFailed(NoPath)` once per goal |
//! | `Waiting` | Path request fails (`StartOutside`, `GoalOutside`, `SearchLimit`, ...) | `Failed(reason)` | Emit `NavPathFailed(reason)` once per goal |
//! | `Waiting` | Goal moves `> replan_distance` (after cooldown) | `Waiting` | Replace the waiting request, at most once until one finishes |
//! | `Waiting` | No free request slot (`QueueFull`, `Limit`) | `Waiting` | Try again after the cooldown, no event |
//! | `Waiting` | `NavGoal` removed | `Idle` | Cancel pending request |
//! | `Moving` | Reaches action takeoff (`grounded` required for `Jump`/`Drop`) | `Acting` | Emit `NavActionStarted`, zero direction, expose `NavSteering::action` |
//! | `Moving` | Reaches final point while a newer search runs | `Waiting` | No event: the path belongs to the older goal |
//! | `Moving` | Reaches final point (`cursor >= len`) | `Arrived` | Emit `NavArrived { partial }` once per goal |
//! | `Moving` | Path validity becomes `Blocked` | `Waiting` | Clear path, zero steering, immediate first replan |
//! | `Moving` | Path validity becomes `Stale` | `Waiting` | Clear path, zero steering, immediate replan |
//! | `Moving` | Path validity becomes `MapRemoved` | `Failed(InvalidHandle)` | Clear path, zero steering, emit `NavPathFailed` |
//! | `Moving` | Goal moves `> replan_distance`, off-corridor, or `report_stuck` (after cooldown) | `Moving` | Keep following valid old path while replacement request searches |
//! | `Moving` | `NavGoal` removed | `Idle` | Cancel pending request, clear path, zero steering |
//! | `Acting` | `finish_action(serial)` or `auto_finish` (grounded near landing after leaving takeoff) | `Moving` | Emit `NavActionFinished(Done)`, advance cursor past takeoff |
//! | `Acting` | `fail_action(serial)` or `action_timeout_ticks` reached | `Waiting` | Emit `NavActionFinished(Failed)`, clear path, immediate replan |
//! | `Acting` | Entity despawned, or `NavAgent` / `NavGoal` / map removed | `Idle` / removed | Emit `NavActionFinished(Cancelled)` exactly once |
//! | `Arrived` | Goal moves `> replan_distance` (after cooldown) | `Waiting` | Submit new path request |
//! | `Arrived` | `NavGoal` removed | `Idle` | Clear path, zero steering |
//! | `Arrived` (partial) | Overlay changes | `Waiting` / `Arrived` | Search again; a second `NavArrived` only when the goal itself is reached |
//! | `Blocked` | Goal or agent moves `> replan_distance`, overlay changes, or `report_stuck` | `Waiting` | Retry path request |
//! | `Blocked` | `NavGoal` removed | `Idle` | Clear state, zero steering |
//! | `Failed(_)` | Goal or agent moves, map recovered, or `report_stuck` (after cooldown) | `Waiting` | Retry path request |
//! | `Failed(_)` | `NavGoal` removed | `Idle` | Clear state, zero steering |

pub mod components;
pub mod events;
pub mod follow;
mod geometry;
mod slot;
mod systems;

pub use components::{
    DEFAULT_ARRIVAL_RADIUS, DEFAULT_LANDING_RADIUS, DEFAULT_OFF_CORRIDOR_DISTANCE, DEFAULT_REPLAN_COOLDOWN_TICKS, DEFAULT_REPLAN_DISTANCE,
    FollowerState, NavAgent, NavFollower, NavGoal, NavPosition, NavSteering, NextAction,
};
pub use events::{NavActionFinished, NavActionResult, NavActionStarted, NavAgentError, NavAgentErrorKind, NavArrived, NavPathFailed};
pub use follow::NavAgents;
pub use systems::{run_agent_requests, run_follow};

/// Registered name of the `FixedUpdate` agent request collection system (`order::EARLY + 20`).
pub const AGENT_REQUESTS_SYSTEM: &str = "nav_agent_requests";
/// Registered name of the `FixedUpdate` agent follower/steering system (`order::EARLY + 40`).
pub const FOLLOW_SYSTEM: &str = "nav_follow";
