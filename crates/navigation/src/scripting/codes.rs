//! Constants, handle encoding, error/status codes, per-module limits and [`NavViolation`] for `nav`.

use crate::error::NavError;
use crate::query::path::{NavPath, PartialReason};
use crate::runtime::stats::RequestStatus;
use crate::units::NavMode;

/// Host namespace name (`import nav`).
pub const NS: &str = "nav";
/// Owner recorded in the API index.
pub const OWNER: &str = "efeengine-navigation";
/// Trailing parameter name recognized by Büke's copy ABI as a hidden struct return value.
pub(crate) const OUT_STRUCT_PARAM: &str = "__buke_out_struct";

// ---------------------------------------------------------------------------
// Handle bit layout (section 15.3): 63 bits used, strictly positive when valid.
// ---------------------------------------------------------------------------
const GEN_BITS: u32 = 28;
const SLOT_BITS: u32 = 12;
const LEASE_BITS: u32 = 20;
const GEN_MASK: u64 = (1u64 << GEN_BITS) - 1;
const SLOT_MASK: u64 = (1u64 << SLOT_BITS) - 1;
pub(super) const LEASE_MASK: u64 = (1u64 << LEASE_BITS) - 1;
const KIND_MASK: u64 = 0b111;
const SLOT_SHIFT: u32 = GEN_BITS;
const LEASE_SHIFT: u32 = GEN_BITS + SLOT_BITS;
const KIND_SHIFT: u32 = GEN_BITS + SLOT_BITS + LEASE_BITS;
pub(crate) const MAX_HANDLE_SLOTS: usize = 1 << SLOT_BITS;

/// Handle kind: read-only reference to a game-registered map.
pub(crate) const KIND_GAME_MAP: u8 = 1;
/// Handle kind: reference to a game-registered query filter.
pub(crate) const KIND_FILTER: u8 = 2;
/// Handle kind: path or nearest-point request owned by the caller.
pub(crate) const KIND_REQUEST: u8 = 3;
/// Handle kind: waypoint graph or polygon map owned by the caller.
pub(crate) const KIND_MOD_MAP: u8 = 4;
/// Handle kind: dynamic obstacle owned by the caller.
pub(crate) const KIND_OBSTACLE: u8 = 5;

// ---------------------------------------------------------------------------
// Status & error codes (section 15.4).
// ---------------------------------------------------------------------------
/// Operation succeeded.
pub const ERR_OK: i32 = 0;
/// Invalid, released, stale, forged or cross-module handle.
pub const ERR_INVALID_HANDLE: i32 = -1;
/// Requested index is outside the result array.
pub const ERR_INDEX_OUT_OF_RANGE: i32 = -2;
/// Per-module quota or configured resource cap reached.
pub const ERR_LIMIT: i32 = -3;
/// Operation denied by host policy.
pub const ERR_DENIED: i32 = -4;
/// Invalid argument value (non-finite coordinate, bad mode, bad area, etc.).
pub const ERR_INVALID_ARG: i32 = -5;
/// Navigation runtime snapshot is unavailable.
pub const ERR_UNAVAILABLE: i32 = -6;
/// 2D call used on a 3D map, or 3D call used on a 2D map.
pub const ERR_WRONG_DIMENSION: i32 = -7;
/// Start position lay outside the projection extent.
pub const ERR_START_OUTSIDE: i32 = -8;
/// Goal position lay outside the projection extent.
pub const ERR_GOAL_OUTSIDE: i32 = -9;
/// Search exceeded its state limit.
pub const ERR_SEARCH_LIMIT: i32 = -10;
/// Map or request is not ready yet.
pub const ERR_NOT_READY: i32 = -11;
/// Agent profile does not match the map.
pub const ERR_PROFILE_MISMATCH: i32 = -12;

/// `nav.status`: request is queued or running.
pub const STATUS_PENDING: i32 = 0;
/// `nav.status`: request finished with a complete path or nearest result.
pub const STATUS_COMPLETE: i32 = 1;
/// `nav.status`: request finished with a partial path.
pub const STATUS_PARTIAL: i32 = 2;
/// `nav.status`: no permitted path connects start and goal.
pub const STATUS_NO_PATH: i32 = 3;
/// `nav.status`: request was cancelled.
pub const STATUS_CANCELLED: i32 = 4;
/// `nav.status`: target map was removed or unloaded.
pub const STATUS_STALE: i32 = 5;
/// `nav.status`: request failed with an error (check `nav.reason`).
pub const STATUS_FAILED: i32 = 6;

/// `nav.reason` for partial paths: unreachable goal.
pub const REASON_UNREACHABLE: i32 = 1;
/// `nav.reason` for partial paths: goal outside projection extent.
pub const REASON_GOAL_OUTSIDE: i32 = 2;
/// `nav.reason` for partial paths: search state limit hit.
pub const REASON_SEARCH_LIMIT: i32 = 3;

/// `nav.valid`: path revision matches and cursor is in range.
pub const VALID_OK: i32 = 0;
/// `nav.valid`: a newer revision of the map has been published.
pub const VALID_STALE: i32 = 1;
/// `nav.valid`: the map was removed or unloaded.
pub const VALID_MAP_REMOVED: i32 = 2;
/// `nav.valid`: cursor index is outside the path points.
pub const VALID_CURSOR_OUT_OF_RANGE: i32 = 3;
/// `nav.valid`: map revision matches, but a region or link ahead of `cursor` is blocked or disabled.
pub const VALID_BLOCKED: i32 = 4;

/// `nav.carve_status`: no source is registered, or the live map matches all settled carve obstacles.
pub const CARVE_IDLE: i32 = 0;
/// `nav.carve_status`: carve obstacles or stale carved holes are waiting for `settle_ticks`.
pub const CARVE_SETTLING: i32 = 1;
/// `nav.carve_status`: a background carve bake is queued, running or awaiting publication.
pub const CARVE_BAKING: i32 = 2;
/// `nav.carve_status`: the latest carve attempt failed until the obstacle set changes.
pub const CARVE_FAILED: i32 = 3;

// ---------------------------------------------------------------------------
// Per-module limits (section 15.7 + mod map authoring limits).
// ---------------------------------------------------------------------------
/// Maximum outstanding (live unreleased) requests per untrusted mod.
pub const MAX_MOD_OUTSTANDING_REQUESTS: usize = 32;
/// Maximum new path or nearest searches submitted per frame per untrusted mod.
pub const MAX_MOD_SEARCHES_PER_FRAME: usize = 16;
/// Maximum result/status/point/action reads per frame per untrusted mod.
pub const MAX_MOD_READS_PER_FRAME: usize = 1024;
/// Maximum retained path + map bytes accounted to an untrusted mod.
pub const MAX_MOD_RETAINED_BYTES: usize = 256 * 1024;
/// Maximum search states permitted per request issued by an untrusted mod.
pub const MAX_MOD_SEARCH_STATES: u32 = 4096;
/// Maximum recorded violation entries retained for diagnostics.
pub const MAX_DIAGNOSTICS: usize = 64;
/// Maximum mod-owned maps simultaneously held by an untrusted mod.
pub const MAX_MOD_MAPS: usize = 8;
/// Maximum regions allowed in one mod-owned map.
pub const MAX_MOD_REGIONS_PER_MAP: usize = 256;
/// Maximum vertices allowed in one mod-owned map.
pub const MAX_MOD_VERTICES_PER_MAP: usize = 2048;
/// Maximum transitions allowed in one mod-owned map.
pub const MAX_MOD_TRANSITIONS_PER_MAP: usize = 1024;
/// Maximum queued builder/query commands per frame per untrusted mod.
pub const MAX_MOD_COMMANDS_PER_FRAME: usize = 1024;
/// Maximum simultaneous dynamic obstacles created by one untrusted mod.
pub const MAX_MOD_OBSTACLES: usize = 64;
/// Maximum simultaneous dynamic obstacles created by a trusted game script.
pub(crate) const MAX_TRUSTED_OBSTACLES: usize = 1024;
/// Hard ceiling on total queued commands in one frame across all modules.
pub(crate) const MAX_QUEUED_COMMANDS_GLOBAL: usize = 65_536;
/// Default maximum horizontal nearest-query extent for mods on game maps.
pub const DEFAULT_MOD_MAX_HORIZONTAL: f32 = 16.0;
/// Default maximum upward nearest-query extent for mods on game maps.
pub const DEFAULT_MOD_MAX_UP: f32 = 8.0;
/// Default maximum downward nearest-query extent for mods on game maps.
pub const DEFAULT_MOD_MAX_DOWN: f32 = 8.0;
/// Maximum nearest-query extent allowed on a mod's own map.
pub(crate) const MAX_MOD_OWN_MAP_EXTENT: f32 = 1024.0;
/// Maximum regions allowed for a trusted game script building a map via `nav`.
pub(crate) const MAX_TRUSTED_REGIONS_PER_MAP: usize = 4096;
/// Maximum vertices allowed for a trusted game script building a map via `nav`.
pub(crate) const MAX_TRUSTED_VERTICES_PER_MAP: usize = 32_768;
/// Maximum transitions allowed for a trusted game script building a map via `nav`.
pub(crate) const MAX_TRUSTED_TRANSITIONS_PER_MAP: usize = 16_384;
/// Maximum maps allowed for a trusted game script via `nav`.
pub(crate) const MAX_TRUSTED_MAPS: usize = 64;
/// Maximum outstanding requests allowed for a trusted game script via `nav`.
pub(crate) const MAX_TRUSTED_REQUESTS: usize = 1024;

/// Decoded opaque script handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DecodedHandle {
    pub(crate) kind: u8,
    pub(crate) lease: u32,
    pub(crate) slot: u32,
    pub(crate) generation: u32,
}

/// Encode a positive 63-bit opaque handle.
pub(crate) fn encode_handle(kind: u8, lease: u32, slot: u32, generation: u32) -> Option<i64> {
    if kind == 0 || kind > 7 || lease == 0 || generation == 0 {
        return None;
    }
    if u64::from(lease) > LEASE_MASK || u64::from(slot) > SLOT_MASK || u64::from(generation) > GEN_MASK {
        return None;
    }
    let raw = (u64::from(kind) << KIND_SHIFT) | (u64::from(lease) << LEASE_SHIFT) | (u64::from(slot) << SLOT_SHIFT) | u64::from(generation);
    i64::try_from(raw).ok().filter(|&v| v > 0)
}

/// Decode a positive opaque handle, rejecting zero, negative or zero-field values.
pub(crate) fn decode_handle(raw: i64) -> Option<DecodedHandle> {
    if raw <= 0 {
        return None;
    }
    let bits = raw as u64;
    let kind = ((bits >> KIND_SHIFT) & KIND_MASK) as u8;
    let lease = ((bits >> LEASE_SHIFT) & LEASE_MASK) as u32;
    let slot = ((bits >> SLOT_SHIFT) & SLOT_MASK) as u32;
    let generation = (bits & GEN_MASK) as u32;
    if kind == 0 || lease == 0 || generation == 0 {
        return None;
    }
    Some(DecodedHandle { kind, lease, slot, generation })
}

/// Map a [`NavMode`] to its script integer constant (`0=Ground3D`, `1=TopDown2D`, `2=Platform2D`).
pub(crate) const fn mode_to_i32(mode: NavMode) -> i32 {
    match mode {
        NavMode::Ground3D => 0,
        NavMode::TopDown2D => 1,
        NavMode::Platform2D => 2,
    }
}

/// Map a script integer constant back to [`NavMode`].
pub(crate) const fn mode_from_i32(raw: i32) -> Option<NavMode> {
    match raw {
        0 => Some(NavMode::Ground3D),
        1 => Some(NavMode::TopDown2D),
        2 => Some(NavMode::Platform2D),
        _ => None,
    }
}

/// Convert a [`NavError`] to its section 15.4 negative script code.
pub(crate) const fn nav_error_to_code(err: NavError) -> i32 {
    match err {
        NavError::InvalidHandle | NavError::Stale => ERR_INVALID_HANDLE,
        NavError::Limit | NavError::QueueFull => ERR_LIMIT,
        NavError::Denied => ERR_DENIED,
        NavError::InvalidArgument | NavError::InvalidAsset | NavError::UnsupportedVersion | NavError::InputHashMismatch => ERR_INVALID_ARG,
        NavError::UnsupportedGeometry => ERR_INVALID_ARG,
        NavError::WrongDimension => ERR_WRONG_DIMENSION,
        NavError::ProfileMismatch => ERR_PROFILE_MISMATCH,
        NavError::StartOutside => ERR_START_OUTSIDE,
        NavError::GoalOutside => ERR_GOAL_OUTSIDE,
        NavError::SearchLimit => ERR_SEARCH_LIMIT,
        NavError::NotReady => ERR_NOT_READY,
        NavError::NoPath | NavError::Cancelled => ERR_INVALID_ARG,
    }
}

/// Convert a runtime [`RequestStatus`] into `(nav.status, nav.reason)`.
pub(crate) const fn status_and_reason(status: RequestStatus) -> (i32, i32) {
    match status {
        RequestStatus::Queued | RequestStatus::Running => (STATUS_PENDING, 0),
        RequestStatus::Complete => (STATUS_COMPLETE, 0),
        RequestStatus::Partial(PartialReason::Unreachable) => (STATUS_PARTIAL, REASON_UNREACHABLE),
        RequestStatus::Partial(PartialReason::GoalOutside) => (STATUS_PARTIAL, REASON_GOAL_OUTSIDE),
        RequestStatus::Partial(PartialReason::SearchLimit) => (STATUS_PARTIAL, REASON_SEARCH_LIMIT),
        RequestStatus::NoPath => (STATUS_NO_PATH, 0),
        RequestStatus::Cancelled => (STATUS_CANCELLED, 0),
        RequestStatus::Stale => (STATUS_STALE, 0),
        RequestStatus::Failed(err) => (STATUS_FAILED, nav_error_to_code(err)),
    }
}

/// Approximate retained bytes for a published path result.
pub(crate) fn path_retained_bytes(path: &NavPath) -> usize {
    size_of_val(path.points())
        + size_of_val(path.corridor())
        + size_of_val(path.actions())
        + size_of_val(path.traversed_tiles())
        + size_of_val(path.traversed_links())
}

/// A refusal recorded for diagnostics and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavViolation {
    /// Module name that triggered the refusal.
    pub module: String,
    /// Host function name inside `nav`.
    pub function: &'static str,
    /// Negative error code returned.
    pub code: i32,
}
