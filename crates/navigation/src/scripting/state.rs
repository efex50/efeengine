//! Handle encoding, status codes, per-module limits, shared state and [`NavScripts`] resource.

use std::collections::{BTreeMap, HashMap};
use std::mem::size_of_val;
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use efeengine_core::efevm::{Caller, Trap};
use efeengine_core::scripting::{LogLevel, ScriptHost};

use crate::error::NavError;
use crate::graph::builder::NavGraphBuilder;
use crate::graph::region::{ActionKind, RegionKind};
use crate::ids::{FilterId, MapId, ObstacleId, RequestId};
use crate::query::nearest::NavLocation;
use crate::query::path::{NavPath, PartialReason};
use crate::runtime::stats::RequestStatus;
use crate::units::{NavExtent, NavMode, NavPoint};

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
const LEASE_MASK: u64 = (1u64 << LEASE_BITS) - 1;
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

#[derive(Clone, Copy, Debug)]
pub(crate) struct GameMapInfo {
    pub(crate) id: MapId,
    pub(crate) mode: NavMode,
}

/// Immutable result view published to scripts after completion.
#[derive(Clone, Debug)]
pub(crate) enum PublishedPayload {
    Path(NavPath),
    Nearest(Option<NavLocation>),
}

/// Immutable read-only snapshot of one navigation agent exposed during `Stage::Update`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AgentReadSnap {
    pub(crate) state: crate::agents::FollowerState,
    pub(crate) steering: crate::agents::NavSteering,
}

/// Immutable published state of one script request handle.
#[derive(Clone, Debug)]
pub(crate) struct PublishedRequest {
    pub(crate) status: i32,
    pub(crate) reason: i32,
    pub(crate) mode: NavMode,
    pub(crate) map: MapId,
    pub(crate) map_revision: u64,
    pub(crate) payload: Option<PublishedPayload>,
}

impl PublishedRequest {
    pub(crate) fn pending(mode: NavMode, map: MapId) -> Self {
        Self { status: STATUS_PENDING, reason: 0, mode, map, map_revision: 0, payload: None }
    }

    pub(crate) fn failed(mode: NavMode, map: MapId, status: i32, reason: i32) -> Self {
        Self { status, reason, mode, map, map_revision: 0, payload: None }
    }
}

/// Immutable read snapshot exposed to parallel script lanes during `Stage::Update`.
#[derive(Clone, Debug, Default)]
pub(crate) struct ReadSnapshot {
    pub(crate) active: bool,
    pub(crate) game_maps: BTreeMap<String, GameMapInfo>,
    pub(crate) game_filters: BTreeMap<String, FilterId>,
    pub(crate) agents_active: bool,
    pub(crate) live_revisions: BTreeMap<MapId, u64>,
    pub(crate) live_snapshots: BTreeMap<MapId, crate::graph::mesh::NavSnapshot>,
    pub(crate) agents: BTreeMap<u64, AgentReadSnap>,
    pub(crate) requests: BTreeMap<(u32, u32, u32), Arc<PublishedRequest>>,
    pub(crate) mod_map_revisions: BTreeMap<(u32, u32, u32), (NavMode, u64, i32)>,
    pub(crate) carve_statuses: BTreeMap<MapId, i32>,
}

/// Queued deterministic command drained by `pump` in `(module_id, generation, local_seq)` order.
#[derive(Clone, Debug)]
pub(crate) struct QueuedCmd {
    pub(crate) module_id: u32,
    pub(crate) generation: u64,
    pub(crate) local_seq: u64,
    pub(crate) op: NavCmd,
}

#[derive(Clone, Debug)]
pub(crate) enum NavCmd {
    CreateGraph {
        slot: u32,
        hgen: u32,
        mode: NavMode,
        radius: f32,
    },
    AddWaypoint {
        slot: u32,
        hgen: u32,
        pos: NavPoint,
        area: u8,
    },
    AddPolygon {
        slot: u32,
        hgen: u32,
        verts: Vec<NavPoint>,
        area: u8,
    },
    AddSurface {
        slot: u32,
        hgen: u32,
        a: efeengine_core::math::Vec2,
        b: efeengine_core::math::Vec2,
        support: u64,
        area: u8,
    },
    Connect {
        slot: u32,
        hgen: u32,
        from: u32,
        to: u32,
        both: bool,
        cost: u64,
        kind: RegionKind,
    },
    ConnectSharedEdges {
        slot: u32,
        hgen: u32,
    },
    AddLink {
        slot: u32,
        hgen: u32,
        mode: NavMode,
        from: NavPoint,
        to: NavPoint,
        kind: ActionKind,
        both: bool,
        cost: u64,
        link_id: u64,
        tag: u32,
        duration_ticks: u32,
    },
    BuildMap {
        slot: u32,
        hgen: u32,
    },
    DropMap {
        slot: u32,
        hgen: u32,
    },
    RequestPath {
        req_slot: u32,
        req_gen: u32,
        target: MapTarget,
        start: NavPoint,
        goal: NavPoint,
        filter: Option<FilterId>,
        partial: bool,
        max_states: u32,
        owner: u64,
    },
    RequestNearest {
        req_slot: u32,
        req_gen: u32,
        target: MapTarget,
        point: NavPoint,
        extent: NavExtent,
        filter: Option<FilterId>,
        owner: u64,
    },
    CancelRequest {
        req_slot: u32,
        req_gen: u32,
    },
    ReleaseRequest {
        req_slot: u32,
        req_gen: u32,
    },
    AddObstacle {
        slot: u32,
        hgen: u32,
        target: MapTarget,
        obstacle: crate::runtime::overlay_geom::Obstacle,
    },
    MoveObstacle {
        slot: u32,
        hgen: u32,
        shape: crate::runtime::overlay_geom::ObstacleShape,
    },
    SetObstacleCarve {
        slot: u32,
        hgen: u32,
        carve: bool,
    },
    SetLinkEnabled {
        target: MapTarget,
        link_id: u64,
        enabled: bool,
    },
    FinishAction {
        entity_bits: u64,
        serial: u64,
    },
    FailAction {
        entity_bits: u64,
        serial: u64,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum MapTarget {
    Game(MapId),
    ModOwned { module_id: u32, slot: u32, hgen: u32 },
}

pub(crate) struct GameMapRef {
    pub(crate) generation: u32,
    pub(crate) id: MapId,
    pub(crate) mode: NavMode,
}

pub(crate) struct FilterRef {
    pub(crate) generation: u32,
    pub(crate) id: FilterId,
}

pub(crate) struct ModMapSlot {
    pub(crate) generation: u32,
    pub(crate) retired: bool,
    pub(crate) mode: NavMode,
    pub(crate) built: bool,
    pub(crate) dropped: bool,
    pub(crate) failed: bool,
    pub(crate) build_err: i32,
    pub(crate) runtime_id: Option<MapId>,
    pub(crate) revision: u64,
    pub(crate) region_kinds: Vec<RegionKind>,
    pub(crate) vertex_count: usize,
    pub(crate) transition_count: usize,
    pub(crate) approx_bytes: usize,
}

pub(crate) struct ObstacleSlot {
    pub(crate) generation: u32,
    pub(crate) retired: bool,
    pub(crate) alive: bool,
    pub(crate) mode: NavMode,
    pub(crate) is_game_map: bool,
    pub(crate) effect: crate::runtime::overlay_geom::ObstacleEffect,
    pub(crate) runtime_id: Option<ObstacleId>,
}

pub(crate) struct RequestSlot {
    pub(crate) generation: u32,
    pub(crate) retired: bool,
    pub(crate) alive: bool,
    pub(crate) cancelled: bool,
    pub(crate) releasing: bool,
    pub(crate) mode: NavMode,
    pub(crate) runtime_id: Option<RequestId>,
    pub(crate) published: Arc<PublishedRequest>,
    pub(crate) retained_bytes: usize,
}

pub(crate) struct ModState {
    pub(crate) generation: u64,
    pub(crate) lease: u32,
    pub(crate) trusted: bool,
    pub(crate) next_local_seq: u64,
    pub(crate) searches_this_frame: usize,
    pub(crate) reads_this_frame: usize,
    pub(crate) cmds_this_frame: usize,
    pub(crate) outstanding_requests: usize,
    pub(crate) live_mod_maps: usize,
    pub(crate) live_obstacles: usize,
    pub(crate) retained_bytes: usize,
    pub(crate) game_map_refs: Vec<Option<GameMapRef>>,
    pub(crate) filter_refs: Vec<Option<FilterRef>>,
    pub(crate) mod_maps: Vec<ModMapSlot>,
    pub(crate) requests: Vec<RequestSlot>,
    pub(crate) obstacles: Vec<ObstacleSlot>,
    pub(crate) logged: Vec<(&'static str, i32)>,
}

impl ModState {
    pub(crate) fn new(generation: u64, lease: u32, trusted: bool) -> Self {
        Self {
            generation,
            lease,
            trusted,
            next_local_seq: 0,
            searches_this_frame: 0,
            reads_this_frame: 0,
            cmds_this_frame: 0,
            outstanding_requests: 0,
            live_mod_maps: 0,
            live_obstacles: 0,
            retained_bytes: 0,
            game_map_refs: Vec::new(),
            filter_refs: Vec::new(),
            mod_maps: Vec::new(),
            requests: Vec::new(),
            obstacles: Vec::new(),
            logged: Vec::new(),
        }
    }

    pub(crate) fn next_seq(&mut self) -> u64 {
        self.next_local_seq += 1;
        self.next_local_seq
    }
}

pub(crate) struct Inner {
    pub(crate) mods: HashMap<u32, ModState>,
    pub(crate) next_lease: u32,
    pub(crate) cmds: Vec<QueuedCmd>,
    pub(crate) violations: Vec<NavViolation>,
    pub(crate) pending_logs: Vec<String>,
    pub(crate) max_mod_horizontal: f32,
    pub(crate) max_mod_up: f32,
    pub(crate) max_mod_down: f32,
    pub(crate) default_ground_extent: NavExtent,
    pub(crate) default_top_down_extent: NavExtent,
    pub(crate) default_platform_extent: NavExtent,
    pub(crate) pending_drop_maps: Vec<MapId>,
    pub(crate) pending_release_requests: Vec<RequestId>,
    pub(crate) pending_remove_obstacles: Vec<ObstacleId>,
    pub(crate) draft_builders: HashMap<(u32, u32, u32), NavGraphBuilder>,
    pub(crate) snapshot_dirty: bool,
}

impl Inner {
    pub(crate) fn new() -> Self {
        Self {
            mods: HashMap::new(),
            next_lease: 1,
            cmds: Vec::new(),
            violations: Vec::new(),
            pending_logs: Vec::new(),
            max_mod_horizontal: DEFAULT_MOD_MAX_HORIZONTAL,
            max_mod_up: DEFAULT_MOD_MAX_UP,
            max_mod_down: DEFAULT_MOD_MAX_DOWN,
            default_ground_extent: NavExtent::uniform(1.0),
            default_top_down_extent: NavExtent::top_down(1.0),
            default_platform_extent: NavExtent { horizontal: 1.0, up: 1.0, down: 2.0 },
            pending_drop_maps: Vec::new(),
            pending_release_requests: Vec::new(),
            pending_remove_obstacles: Vec::new(),
            draft_builders: HashMap::new(),
            snapshot_dirty: false,
        }
    }

    fn alloc_lease(&mut self) -> Option<u32> {
        if u64::from(self.next_lease) > LEASE_MASK {
            return None;
        }
        let lease = self.next_lease;
        self.next_lease += 1;
        Some(lease)
    }

    pub(crate) fn ensure_mod(&mut self, w: &Who) -> Result<&mut ModState, i32> {
        let needs_reset = self.mods.get(&w.id).is_some_and(|st| st.generation != w.generation);
        if needs_reset {
            self.reset_module_for_generation(w.id, w.generation, w.trusted);
        }
        if !self.mods.contains_key(&w.id) {
            let lease = self.alloc_lease().ok_or(ERR_LIMIT)?;
            self.mods.insert(w.id, ModState::new(w.generation, lease, w.trusted));
        }
        let st = self.mods.get_mut(&w.id).ok_or(ERR_LIMIT)?;
        st.trusted = w.trusted;
        Ok(st)
    }

    pub(crate) fn begin_frame(&mut self) {
        for st in self.mods.values_mut() {
            st.searches_this_frame = 0;
            st.reads_this_frame = 0;
            st.cmds_this_frame = 0;
        }
    }

    pub(crate) fn drop_module(&mut self, module_id: u32) {
        if let Some(st) = self.mods.remove(&module_id) {
            for m in st.mod_maps {
                if let Some(id) = m.runtime_id {
                    self.pending_drop_maps.push(id);
                }
            }
            for r in st.requests {
                if let Some(id) = r.runtime_id {
                    self.pending_release_requests.push(id);
                }
            }
            for o in st.obstacles {
                if let Some(id) = o.runtime_id {
                    self.pending_remove_obstacles.push(id);
                }
            }
            self.snapshot_dirty = true;
        }
        self.draft_builders.retain(|&(mid, _, _), _| mid != module_id);
        self.cmds.retain(|c| c.module_id != module_id);
    }

    pub(crate) fn reset_module_for_generation(&mut self, module_id: u32, generation: u64, trusted: bool) {
        if let Some(old) = self.mods.remove(&module_id) {
            for m in old.mod_maps {
                if let Some(id) = m.runtime_id {
                    self.pending_drop_maps.push(id);
                }
            }
            for r in old.requests {
                if let Some(id) = r.runtime_id {
                    self.pending_release_requests.push(id);
                }
            }
            for o in old.obstacles {
                if let Some(id) = o.runtime_id {
                    self.pending_remove_obstacles.push(id);
                }
            }
            self.snapshot_dirty = true;
        }
        self.draft_builders.retain(|&(mid, _, _), _| mid != module_id);
        self.cmds.retain(|c| c.module_id != module_id || c.generation == generation);
        if let Some(lease) = self.alloc_lease() {
            self.mods.insert(module_id, ModState::new(generation, lease, trusted));
        }
    }

    pub(crate) fn deny(&mut self, w: &Who, function: &'static str, code: i32) -> i32 {
        if self.violations.len() >= MAX_DIAGNOSTICS {
            self.violations.remove(0);
        }
        self.violations.push(NavViolation { module: w.name.clone(), function, code });
        if let Ok(st) = self.ensure_mod(w)
            && !st.logged.contains(&(function, code))
        {
            st.logged.push((function, code));
            self.pending_logs
                .push(format!("[{}] {NS}.{function} refused (code {code}); further identical refusals are not logged", w.name));
        }
        code
    }

    pub(crate) fn reserve_read(&mut self, w: &Who, function: &'static str) -> Result<(), i32> {
        let st = self.ensure_mod(w)?;
        if !w.trusted {
            if st.reads_this_frame >= MAX_MOD_READS_PER_FRAME {
                return Err(self.deny(w, function, ERR_LIMIT));
            }
            st.reads_this_frame += 1;
        }
        Ok(())
    }

    pub(crate) fn reserve_cmd(&mut self, w: &Who, function: &'static str) -> Result<(), i32> {
        if self.cmds.len() >= MAX_QUEUED_COMMANDS_GLOBAL {
            return Err(self.deny(w, function, ERR_LIMIT));
        }
        let st = self.ensure_mod(w)?;
        if !w.trusted {
            if st.cmds_this_frame >= MAX_MOD_COMMANDS_PER_FRAME {
                return Err(self.deny(w, function, ERR_LIMIT));
            }
            st.cmds_this_frame += 1;
        }
        Ok(())
    }

    pub(crate) fn push_cmd(&mut self, w: &Who, op: NavCmd) -> Result<(), i32> {
        let st = self.ensure_mod(w)?;
        let local_seq = st.next_seq();
        self.cmds.push(QueuedCmd { module_id: w.id, generation: w.generation, local_seq, op });
        Ok(())
    }

    pub(crate) fn account_retained_add(&mut self, w: &Who, delta: usize, function: &'static str) -> Result<(), i32> {
        let st = self.ensure_mod(w)?;
        let next = st.retained_bytes.saturating_add(delta);
        if !w.trusted && next > MAX_MOD_RETAINED_BYTES {
            return Err(self.deny(w, function, ERR_LIMIT));
        }
        st.retained_bytes = next;
        Ok(())
    }

    pub(crate) fn validate_owner_handle(&self, w: &Who, raw: i64, expected_kind: u8) -> Option<DecodedHandle> {
        let h = decode_handle(raw)?;
        if h.kind != expected_kind {
            return None;
        }
        let st = self.mods.get(&w.id)?;
        if st.generation != w.generation || st.lease != h.lease {
            return None;
        }
        Some(h)
    }

    pub(crate) fn validate_map_handle(&self, w: &Who, raw: i64) -> Option<(MapTarget, NavMode)> {
        let h = decode_handle(raw)?;
        let st = self.mods.get(&w.id)?;
        if st.generation != w.generation || st.lease != h.lease {
            return None;
        }
        match h.kind {
            KIND_GAME_MAP => {
                let entry = st.game_map_refs.get(h.slot as usize)?.as_ref()?;
                if entry.generation != h.generation {
                    return None;
                }
                Some((MapTarget::Game(entry.id), entry.mode))
            }
            KIND_MOD_MAP => {
                let slot = st.mod_maps.get(h.slot as usize)?;
                if slot.retired || slot.dropped || slot.generation != h.generation {
                    return None;
                }
                Some((MapTarget::ModOwned { module_id: w.id, slot: h.slot, hgen: h.generation }, slot.mode))
            }
            _ => None,
        }
    }

    pub(crate) fn resolve_filter_handle(&self, w: &Who, raw: i64) -> Result<Option<FilterId>, i32> {
        if raw == 0 {
            return Ok(None);
        }
        let Some(h) = self.validate_owner_handle(w, raw, KIND_FILTER) else {
            return Err(ERR_INVALID_HANDLE);
        };
        let Some(st) = self.mods.get(&w.id) else {
            return Err(ERR_INVALID_HANDLE);
        };
        let Some(Some(entry)) = st.filter_refs.get(h.slot as usize) else {
            return Err(ERR_INVALID_HANDLE);
        };
        if entry.generation != h.generation {
            return Err(ERR_INVALID_HANDLE);
        }
        Ok(Some(entry.id))
    }
}

pub(crate) struct Who {
    pub(crate) id: u32,
    pub(crate) generation: u64,
    pub(crate) name: String,
    pub(crate) trusted: bool,
}

/// Engine resource configuring and tracking script and mod access to the `nav` namespace.
#[derive(Clone)]
pub struct NavScripts {
    pub(crate) shared: Arc<Mutex<Inner>>,
    pub(crate) snapshot: Arc<RwLock<ReadSnapshot>>,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<NavScripts>();
};

impl Default for NavScripts {
    fn default() -> Self {
        Self::new()
    }
}

impl NavScripts {
    /// Create a fresh script bridge state with an empty read snapshot.
    pub fn new() -> Self {
        Self { shared: Arc::new(Mutex::new(Inner::new())), snapshot: Arc::new(RwLock::new(ReadSnapshot::default())) }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn snap_read(&self) -> RwLockReadGuard<'_, ReadSnapshot> {
        self.snapshot.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn snap_write(&self) -> RwLockWriteGuard<'_, ReadSnapshot> {
        self.snapshot.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Configure the maximum nearest-query search extents allowed for mods on game maps.
    pub fn set_mod_extent_limit(&self, horizontal: f32, up: f32, down: f32) -> Result<(), NavError> {
        NavExtent { horizontal, up, down }.validate()?;
        let mut g = self.lock();
        g.max_mod_horizontal = horizontal;
        g.max_mod_up = up;
        g.max_mod_down = down;
        Ok(())
    }

    /// Configure the default projection extents used by `nav.path2` and `nav.path3`.
    pub fn set_default_extents(&self, ground: NavExtent, top_down: NavExtent, platform: NavExtent) -> Result<(), NavError> {
        ground.validate()?;
        top_down.validate()?;
        platform.validate()?;
        let mut g = self.lock();
        g.default_ground_extent = ground;
        g.default_top_down_extent = top_down;
        g.default_platform_extent = platform;
        Ok(())
    }

    /// Recent violations recorded for diagnostics and tests (up to 64, oldest first).
    pub fn violations(&self) -> Vec<NavViolation> {
        self.lock().violations.clone()
    }

    /// Clears recorded violations.
    pub fn clear_violations(&self) {
        self.lock().violations.clear();
    }

    /// Approximate bytes retained for `module_id` (0 if unloaded or idle).
    pub fn retained_bytes(&self, module_id: u32) -> usize {
        self.lock().mods.get(&module_id).map_or(0, |m| m.retained_bytes)
    }

    /// Number of currently live mod-owned maps across all modules.
    pub fn mod_map_count(&self) -> usize {
        self.lock().mods.values().map(|m| m.live_mod_maps).sum()
    }

    /// Number of currently unreleased script requests across all modules.
    pub fn outstanding_request_count(&self) -> usize {
        self.lock().mods.values().map(|m| m.outstanding_requests).sum()
    }

    /// Number of modules currently tracked by the navigation script bridge.
    pub fn tracked_module_count(&self) -> usize {
        self.lock().mods.len()
    }
}

pub(crate) fn who(c: &mut Caller<'_, ScriptHost>) -> Result<Who, Trap> {
    let h = c.host();
    let id = h.current_module().ok_or_else(|| Trap::Host("nav: called outside a module".into()))?;
    let name = h.module_name(id).unwrap_or("?").to_string();
    let generation = h.module_generation(id).unwrap_or(0);
    Ok(Who { id: id.0, generation, name, trusted: !h.is_mod(id) })
}

pub(crate) fn run<R>(c: &mut Caller<'_, ScriptHost>, shared: &Arc<Mutex<Inner>>, f: impl FnOnce(&mut Inner, &Who) -> R) -> Result<R, Trap> {
    let w = who(c)?;
    let (res, logs) = {
        let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
        let res = f(&mut g, &w);
        (res, std::mem::take(&mut g.pending_logs))
    };
    for line in logs {
        c.host().log(LogLevel::Warn, line);
    }
    Ok(res)
}

/// Deterministic owner key packed from `(module_id, generation)` for fairness accounting.
pub(crate) fn script_owner_key(module_id: u32, generation: u64) -> u64 {
    // High bit distinguishes script owners from typical small Rust game owner IDs.
    (1u64 << 63) | (u64::from(module_id) << 31) | (generation & 0x7FFF_FFFF)
}
