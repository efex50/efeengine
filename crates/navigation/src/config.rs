//! Agent physical profiles, budget defaults and cooperative work accounting.

use std::f32::consts::FRAC_PI_2;

use crate::error::NavError;
use crate::units::NavMode;

/// Default maximum active request slots.
pub const DEFAULT_MAX_REQUESTS: usize = 1024;
/// Default maximum live requests retained by a single owner (`0` disables the cap).
pub const DEFAULT_MAX_REQUESTS_PER_OWNER: usize = DEFAULT_MAX_REQUESTS;
/// Default number of concurrent searches with pre-allocated scratch buffers.
pub const DEFAULT_CONCURRENT_SEARCHES: usize = 16;
/// Default concurrent search slots reserved exclusively for [`RequestPriority::Urgent`].
pub const DEFAULT_URGENT_RESERVED_SEARCHES: usize = 2;
/// Default search work units allowed per fixed simulation tick.
pub const DEFAULT_TICK_WORK: u64 = 8192;
/// Default maximum search work units allowed per engine frame (8 fixed ticks).
pub const DEFAULT_FRAME_WORK: u64 = 65_536;
/// Default work units granted to a single request per scheduling turn.
pub const DEFAULT_REQUEST_QUANTUM: u64 = 128;
/// Default maximum discovered states per request.
pub const DEFAULT_MAX_STATES: u32 = 8192;
/// Default maximum emitted points per path.
pub const DEFAULT_MAX_PATH_POINTS: usize = 2048;
/// Default maximum corridor transitions per path.
pub const DEFAULT_MAX_CORRIDOR_TRANSITIONS: usize = 4096;
/// Default maximum live dynamic obstacles per runtime.
pub const DEFAULT_MAX_OBSTACLES: usize = 1024;

/// Physical characteristics associated with a navigation map.
///
/// Queries require a matching profile so an agent cannot silently reuse a mesh built for a
/// smaller radius or height. Defaults for [`AgentProfile::ground_default`] match
/// `efeengine-physics3d`'s default character controller dimensions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentProfile {
    /// Agent collision radius in world units (must be finite and `> 0`).
    pub radius: f32,
    /// Agent total height in world units (`>= 2 * radius` for 3D and platformer modes).
    pub height: f32,
    /// Maximum automatic step height in world units (`>= 0`).
    pub max_step: f32,
    /// Minimum horizontal tread width required for a step (`>= 0`).
    pub min_step_width: f32,
    /// Maximum walkable slope angle in radians (`0 <= angle < PI / 2`).
    pub max_slope_radians: f32,
    /// Maximum safe drop height in world units (`>= 0`).
    pub max_drop: f32,
    /// Collision skin margin in world units (`>= 0`).
    pub skin: f32,
}

impl AgentProfile {
    /// Default standing human-scale profile for 3D ground navigation.
    pub fn ground_default() -> Self {
        Self {
            radius: 0.35,
            height: 1.80,
            max_step: 0.35,
            min_step_width: 0.15,
            max_slope_radians: std::f32::consts::FRAC_PI_4,
            max_drop: 1.0,
            skin: 0.01,
        }
    }

    /// Convenience profile for top-down 2D maps where height and slope do not apply.
    pub fn top_down(radius: f32) -> Self {
        Self { radius, height: 0.0, max_step: 0.0, min_step_width: 0.0, max_slope_radians: 0.0, max_drop: 0.0, skin: 0.0 }
    }

    /// Convenience profile for 2D platformer maps.
    pub fn platformer(radius: f32, height: f32, max_drop: f32) -> Self {
        Self { radius, height, max_step: 0.0, min_step_width: 0.0, max_slope_radians: std::f32::consts::FRAC_PI_4, max_drop, skin: 0.01 }
    }

    /// Validate profile values for the given [`NavMode`].
    pub fn validate(self, mode: NavMode) -> Result<(), NavError> {
        let fields = [self.radius, self.height, self.max_step, self.min_step_width, self.max_slope_radians, self.max_drop, self.skin];
        if fields.iter().any(|v| !v.is_finite()) {
            return Err(NavError::InvalidArgument);
        }
        if self.radius <= 0.0 || self.max_step < 0.0 || self.min_step_width < 0.0 || self.max_drop < 0.0 || self.skin < 0.0 {
            return Err(NavError::InvalidArgument);
        }
        if self.max_slope_radians < 0.0 || self.max_slope_radians >= FRAC_PI_2 {
            return Err(NavError::InvalidArgument);
        }
        match mode {
            NavMode::Ground3D | NavMode::Platform2D => {
                if self.height < 2.0 * self.radius {
                    return Err(NavError::InvalidArgument);
                }
            }
            NavMode::TopDown2D => {
                if self.height < 0.0 {
                    return Err(NavError::InvalidArgument);
                }
            }
        }
        Ok(())
    }
}

impl Default for AgentProfile {
    fn default() -> Self {
        Self::ground_default()
    }
}

/// Proposed default limits and budget settings shared across navigation runtime layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavConfig {
    /// Total active request slots.
    pub max_requests: usize,
    /// Maximum live requests retained by a single owner (`0` disables per-owner capping).
    pub max_requests_per_owner: usize,
    /// Number of concurrent searches keeping pre-allocated scratch buffers.
    pub concurrent_searches: usize,
    /// Number of concurrent search slots reserved for [`RequestPriority::Urgent`].
    ///
    /// Automatically clamped to `concurrent_searches.saturating_sub(1)` so single-slot configs
    /// remain usable for non-urgent requests.
    pub urgent_reserved_searches: usize,
    /// Search work units allowed per fixed tick.
    pub work_per_tick: u64,
    /// Maximum search work units allowed per engine frame.
    pub max_work_per_frame: u64,
    /// Work units assigned to a request per scheduling turn.
    pub work_per_request_turn: u64,
    /// Default maximum discovered states per request.
    pub max_states_per_request: u32,
    /// Default maximum emitted points per path.
    pub max_path_points: usize,
    /// Default maximum corridor transitions per path.
    pub max_corridor_transitions: usize,
    /// Optional lifetime in fixed ticks for completed/terminal results before automatic expiry.
    pub result_ttl_ticks: Option<u64>,
    /// Maximum live dynamic obstacles retained across all loaded maps (`0` disables dynamic obstacles).
    pub max_obstacles: usize,
}

impl Default for NavConfig {
    fn default() -> Self {
        Self {
            max_requests: DEFAULT_MAX_REQUESTS,
            max_requests_per_owner: DEFAULT_MAX_REQUESTS_PER_OWNER,
            concurrent_searches: DEFAULT_CONCURRENT_SEARCHES,
            urgent_reserved_searches: DEFAULT_URGENT_RESERVED_SEARCHES,
            work_per_tick: DEFAULT_TICK_WORK,
            max_work_per_frame: DEFAULT_FRAME_WORK,
            work_per_request_turn: DEFAULT_REQUEST_QUANTUM,
            max_states_per_request: DEFAULT_MAX_STATES,
            max_path_points: DEFAULT_MAX_PATH_POINTS,
            max_corridor_transitions: DEFAULT_MAX_CORRIDOR_TRANSITIONS,
            result_ttl_ticks: None,
            max_obstacles: DEFAULT_MAX_OBSTACLES,
        }
    }
}

impl NavConfig {
    /// Validate that all capacities and budgets are positive and internally consistent.
    pub fn validate(self) -> Result<(), NavError> {
        if self.max_requests == 0
            || self.max_requests_per_owner > self.max_requests
            || self.concurrent_searches == 0
            || self.work_per_tick == 0
            || self.max_work_per_frame < self.work_per_tick
            || self.work_per_request_turn == 0
            || self.max_states_per_request == 0
            || self.max_path_points == 0
            || self.max_corridor_transitions == 0
        {
            return Err(NavError::InvalidArgument);
        }
        Ok(())
    }
}

/// Priority category for future scheduled navigation requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RequestPriority {
    /// Low-priority background path requests.
    Low,
    /// Ordinary gameplay requests.
    #[default]
    Normal,
    /// High-priority tactical requests.
    High,
    /// Urgent replans (for example after sudden obstacle invalidation).
    Urgent,
}

/// Deterministic work allowance shared by incremental navigation operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkBudget {
    remaining: u64,
    spent: u64,
}

impl WorkBudget {
    /// Create a budget permitting up to `units` work units.
    pub const fn new(units: u64) -> Self {
        Self { remaining: units, spent: 0 }
    }

    /// Create an effectively unbounded budget (for offline tools and tests).
    pub const fn unlimited() -> Self {
        Self { remaining: u64::MAX, spent: 0 }
    }

    /// Remaining work units available before the caller should yield.
    pub const fn remaining(&self) -> u64 {
        self.remaining
    }

    /// Total work units consumed so far through this budget.
    pub const fn spent(&self) -> u64 {
        self.spent
    }

    /// Returns `true` when no work units remain.
    pub const fn is_exhausted(&self) -> bool {
        self.remaining == 0
    }

    /// Consume `units` if available, returning `true` on success.
    pub const fn consume(&mut self, units: u64) -> bool {
        if self.remaining >= units {
            self.remaining -= units;
            self.spent = self.spent.saturating_add(units);
            true
        } else {
            false
        }
    }
}
