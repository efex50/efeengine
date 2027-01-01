//! ECS components and state types for navigation agents.
//!
//! Navigation never moves an entity and never plays an animation. The game supplies
//! [`NavPosition`] and [`NavGoal`] and reads [`NavSteering`] and action events.

use efeengine_core::math::Vec2;

use crate::config::RequestPriority;
use crate::error::NavError;
use crate::ids::{FilterId, MapId, RequestId};
use crate::query::path::PathAction;
use crate::units::{NavExtent, NavPoint};

/// Default arrival distance in world units.
pub const DEFAULT_ARRIVAL_RADIUS: f32 = 0.35;
/// Default goal-change distance triggering a replan in world units.
pub const DEFAULT_REPLAN_DISTANCE: f32 = 0.5;
/// Default minimum cooldown between consecutive replans in fixed ticks.
pub const DEFAULT_REPLAN_COOLDOWN_TICKS: u32 = 15;
/// Default maximum distance from the active path segment before replanning in world units.
pub const DEFAULT_OFF_CORRIDOR_DISTANCE: f32 = 1.5;
/// Default distance from an action's landing point for `auto_finish` in world units.
pub const DEFAULT_LANDING_RADIUS: f32 = 0.5;

/// Agent configuration component (Rust ECS component).
///
/// Spawn together with [`NavPosition`] and (optionally) [`NavGoal`]. The agent systems insert
/// and update [`NavFollower`] and [`NavSteering`] automatically.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavAgent {
    /// Non-zero unique deterministic identifier for this agent (default `0`, which is invalid
    /// and emits [`NavAgentError`](super::events::NavAgentError)).
    pub stable_id: u64,
    /// Map handle the agent navigates on (default `MapId::INVALID`).
    pub map: MapId,
    /// Query filter handle (`FilterId::INVALID` permits all areas and links; default `FilterId::INVALID`).
    pub filter: FilterId,
    /// Distance in world units within which a waypoint or goal counts as reached (default `0.35`).
    pub arrival_radius: f32,
    /// Minimum goal displacement in world units required to trigger a replan (default `0.5`).
    pub replan_distance: f32,
    /// Minimum fixed simulation ticks between consecutive replans (default `15`).
    /// The first replan after a path becomes blocked or an action fails bypasses this cooldown.
    pub replan_cooldown_ticks: u32,
    /// Maximum distance in world units from the active path segment before triggering a replan (default `1.5`).
    pub off_corridor_distance: f32,
    /// Automatically finish `Step`, `Jump`, `Drop`, `DropThrough` and `Ladder` actions as `Done`
    /// once grounded within `landing_radius` of `landing` after leaving the takeoff (default `true`).
    /// `Door`, `Lift`, `Teleport` and `Custom` always wait for `finish_action` / `fail_action`.
    pub auto_finish: bool,
    /// Fixed-tick timeout for an active action. `None` uses `max(3 * duration_ticks, 120)`, and no
    /// timeout for `Door`, `Lift`, `Teleport` and `Custom` links without a duration;
    /// `Some(0)` disables timeouts; `Some(n)` times out after `n` ticks (default `None`).
    pub action_timeout_ticks: Option<u32>,
    /// Distance in world units from `action.landing` accepted by `auto_finish` (default `0.5`).
    pub landing_radius: f32,
    /// Projection extent used when submitting path queries (default `NavExtent::uniform(2.0)`).
    pub query_extent: NavExtent,
    /// Scheduling priority assigned to this agent's path requests (default `RequestPriority::Normal`).
    pub priority: RequestPriority,
}

impl Default for NavAgent {
    fn default() -> Self {
        Self {
            stable_id: 0,
            map: MapId::INVALID,
            filter: FilterId::INVALID,
            arrival_radius: DEFAULT_ARRIVAL_RADIUS,
            replan_distance: DEFAULT_REPLAN_DISTANCE,
            replan_cooldown_ticks: DEFAULT_REPLAN_COOLDOWN_TICKS,
            off_corridor_distance: DEFAULT_OFF_CORRIDOR_DISTANCE,
            auto_finish: true,
            action_timeout_ticks: None,
            landing_radius: DEFAULT_LANDING_RADIUS,
            query_extent: NavExtent::uniform(2.0),
            priority: RequestPriority::Normal,
        }
    }
}

impl NavAgent {
    /// Convenience constructor with the required non-zero `stable_id` and target `map`.
    pub fn new(stable_id: u64, map: MapId) -> Self {
        Self { stable_id, map, ..Self::default() }
    }
}

/// Game-written current position of a navigation agent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavPosition {
    /// Current agent position in world units (feet for `Ground3D`/`Platform2D`, center for `TopDown2D`;
    /// default `NavPoint::Two(Vec2::ZERO)`).
    pub feet: NavPoint,
    /// Whether the character is currently supported by ground (default `true`).
    pub grounded: bool,
}

impl Default for NavPosition {
    fn default() -> Self {
        Self { feet: NavPoint::Two(Vec2::ZERO), grounded: true }
    }
}

/// Game-written navigation destination for an agent.
///
/// Removing this component clears the path, cancels pending requests, and cancels any active
/// action with [`NavActionResult::Cancelled`](super::events::NavActionResult::Cancelled).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavGoal {
    /// Desired destination in world units (default `NavPoint::Two(Vec2::ZERO)`).
    pub position: NavPoint,
    /// Allow returning the closest reachable partial path when the goal cannot be reached (default `false`).
    pub allow_partial: bool,
}

impl Default for NavGoal {
    fn default() -> Self {
        Self { position: NavPoint::Two(Vec2::ZERO), allow_partial: false }
    }
}

/// High-level lifecycle state of a navigation agent follower.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FollowerState {
    /// No active goal.
    #[default]
    Idle,
    /// Waiting for a path request with no valid path currently being followed.
    Waiting,
    /// Following a valid path toward the goal (a replacement search may run in the background).
    Moving,
    /// Stopped at a link action's takeoff until the game finishes/fails it, `auto_finish` completes it, or it times out.
    Acting,
    /// Reached the end of the current complete or partial path.
    Arrived,
    /// Last path search returned `NoPath`.
    Blocked,
    /// Invalid configuration, missing map or failed search.
    Failed(NavError),
}

/// System-owned read-only follower snapshot mirrored onto each agent entity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NavFollower {
    /// Pending path request handle, if any.
    pub request: Option<RequestId>,
    /// Current point index inside the agent's retained path.
    pub cursor: u32,
    /// Current lifecycle state.
    pub state: FollowerState,
}

/// Active traversal action exposed through [`NavSteering::action`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NextAction {
    /// Non-zero action serial matching [`NavActionStarted::serial`](super::events::NavActionStarted::serial).
    pub serial: u64,
    /// Action parameters (kind, takeoff, landing, velocity, duration, tag, support ID).
    pub action: PathAction,
}

/// System-written movement and action instruction read by the game's character controller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavSteering {
    /// World-space target position the agent should move toward (landing position while `Acting`).
    pub target: NavPoint,
    /// Unit direction vector pointing toward `target`, or the zero vector when standing still
    /// (`Idle`, `Waiting`, `Acting`, `Arrived`, `Blocked`, `Failed`).
    pub direction: NavPoint,
    /// Remaining distance in world units measured along the path corridor (not straight-line).
    pub remaining_distance: f32,
    /// Currently active action requiring execution / completion while in [`FollowerState::Acting`].
    pub action: Option<NextAction>,
}

impl NavSteering {
    /// Zeroed steering instruction for an agent matching `mode`'s dimension.
    pub const fn standing(at: NavPoint) -> Self {
        let zero = match at {
            NavPoint::Two(_) => NavPoint::Two(Vec2::ZERO),
            NavPoint::Three(_) => NavPoint::Three(efeengine_core::math::Vec3::ZERO),
        };
        Self { target: at, direction: zero, remaining_distance: 0.0, action: None }
    }
}

impl Default for NavSteering {
    fn default() -> Self {
        Self::standing(NavPoint::Two(Vec2::ZERO))
    }
}
