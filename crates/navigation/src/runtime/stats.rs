//! Runtime status enums, path validity results and diagnostic statistics.

use crate::error::NavError;
use crate::query::PartialReason;

/// Kind of scheduled navigation query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RequestKind {
    /// Shortest-path query producing a [`NavPath`](crate::NavPath).
    Path,
    /// Bounded nearest-point query producing an `Option<NavLocation>`.
    Nearest,
}

/// Lifecycle state of a scheduled navigation request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RequestStatus {
    /// Waiting in the priority/fairness admission queue for a scratch slot.
    Queued,
    /// Currently advancing incrementally with a pooled [`SearchScratch`](crate::SearchScratch).
    Running,
    /// Completed successfully (for nearest queries, check `location()` for `Some`/`None`).
    Complete,
    /// Completed with a partial path reaching the closest discovered endpoint.
    Partial(PartialReason),
    /// No permitted path connects start and goal.
    NoPath,
    /// Explicitly cancelled before completion.
    Cancelled,
    /// Invalidated because the target map was removed or its owning scene unloaded.
    Stale,
    /// Failed with an explicit navigation error.
    Failed(NavError),
}

impl RequestStatus {
    /// Returns `true` when the request is still queued or running.
    pub const fn is_pending(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    /// Returns `true` when the request has reached a terminal state.
    pub const fn is_terminal(self) -> bool {
        !self.is_pending()
    }
}

/// Result of checking a retained [`NavPath`](crate::NavPath) against the current map state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PathValidity {
    /// Map exists at the same revision and `cursor` is within `path.points()`.
    Valid,
    /// Map still exists, but a newer mesh revision has been published.
    Stale,
    /// Map handle is no longer loaded (removed or scene unloaded).
    MapRemoved,
    /// Map revision matches, but `cursor >= path.points().len()`.
    CursorOutOfRange,
    /// Map revision matches, but a region or link in the rest of the path from `cursor` is blocked or disabled.
    Blocked,
}

impl PathValidity {
    /// Returns `true` when the path and cursor are valid against the live map.
    pub const fn is_valid(self) -> bool {
        matches!(self, Self::Valid)
    }
}

/// Cumulative and instantaneous telemetry for [`Navigation`](crate::Navigation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NavStats {
    /// Currently loaded live maps (including anonymous mod-scoped maps).
    pub maps: usize,
    /// Currently running incremental searches holding a scratch buffer.
    pub active_searches: usize,
    /// Currently queued requests waiting for admission.
    pub queued_requests: usize,
    /// Live request slots holding retained results or terminal states.
    pub retained_results: usize,
    /// Map slots permanently retired because their generation reached `u32::MAX`.
    pub retired_map_slots: usize,
    /// Request slots permanently retired because their generation reached `u32::MAX`.
    pub retired_request_slots: usize,
    /// Total scratch buffers lazily allocated into the pool so far.
    pub scratch_allocated: usize,
    /// Scratch buffers currently idle inside the pool.
    pub scratch_available: usize,
    /// Scratch buffers currently checked out to running searches.
    pub scratch_in_use: usize,
    /// Total accepted path and nearest requests.
    pub submitted_total: u64,
    /// Total requests that finished with [`RequestStatus::Complete`].
    pub completed_total: u64,
    /// Total requests that finished with [`RequestStatus::Partial`].
    pub partial_total: u64,
    /// Total requests that finished with [`RequestStatus::NoPath`] or [`RequestStatus::Failed`].
    pub failed_total: u64,
    /// Total requests cancelled before completion.
    pub cancelled_total: u64,
    /// Total pending requests marked [`RequestStatus::Stale`] due to map removal/unload.
    pub stale_total: u64,
    /// Total terminal results automatically expired by `result_ttl_ticks`.
    pub expired_total: u64,
    /// Requests rejected because `max_requests` was full.
    pub rejected_queue_full: u64,
    /// Requests rejected because `max_requests_per_owner` was reached.
    pub rejected_owner_quota: u64,
    /// Work units consumed during the most recent fixed simulation tick.
    pub last_tick_work: u64,
    /// Work units accumulated during the current engine frame.
    pub last_frame_work: u64,
    /// Total work units consumed since creation.
    pub total_work: u64,
    /// Monotonic count of fixed navigation ticks executed.
    pub current_tick: u64,
}
