//! Shared deterministic navigation graph, weighted A* search, funnel smoothing, runtime
//! scheduler plugin and optional Büke scripting bridge for `efeengine`.
//!
//! This crate currently provides:
//!
//! - Low-level contracts (WP0), quantized geometry and authored graph/mesh foundation (WP1).
//! - Incremental weighted A* search, nearest-point queries and funnel smoothing (WP4).
//! - [`Navigation`] runtime resource, generational requests, scratch pool, deterministic
//!   fair-priority fixed-tick scheduler and [`NavigationPlugin`] (WP3).
//! - Top-down 2D outline generation (WP7) and cooperative/worker build jobs with publication (WP8).
//! - `.efnav` v1.0 binary asset format, checked encoder/decoder, steppable untrusted-file
//!   validation and streaming loader integration (WP5).
//! - Dynamic obstacle overlays (`Obstacle`, `ObstacleShape`, `ObstacleEffect`), link switches
//!   and `PathValidity::Blocked`, plus ECS agent following, actions and events (`NavAgents`,
//!   `NavAgent`, `NavSteering`, `NavigationPlugin::with_agents`) (WP12 part 1).
//! - Background whole-map re-baking for resting blocking obstacles (`NavCarving`, `CarveConfig`,
//!   `CarveStatus`, `Obstacle::with_carve`, `NavigationPlugin::with_carving`) (WP12 part 2).
//! - Optional `nav` Büke scripting namespace behind Cargo feature `scripts` (WP11/WP12).
//! - Headless debug extraction (`debug`), plus opt-in `DebugDraw2D` (`draw2d`) and
//!   `DebugLines3D` (`draw3d`) renderer bridges (WP13).
//!
//! All predicates, distances, costs, tie-breaking keys and scheduling decisions are deterministic
//! across native targets and `wasm32`. Crowd local avoidance lives in a subsequent work package.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

#[cfg(any(feature = "physics2d", feature = "physics3d", feature = "scene3d"))]
pub mod adapters;
pub mod agents;
pub mod asset;
pub mod bake;
pub mod carve;
pub mod config;
pub mod debug;
pub mod error;
pub mod geometry;
pub mod graph;
pub mod ids;
pub mod plugin;
pub mod query;
pub mod runtime;
#[cfg(feature = "scripts")]
pub mod scripting;
pub mod units;

pub use agents::{
    AGENT_REQUESTS_SYSTEM, DEFAULT_ARRIVAL_RADIUS, DEFAULT_LANDING_RADIUS, DEFAULT_OFF_CORRIDOR_DISTANCE, DEFAULT_REPLAN_COOLDOWN_TICKS,
    DEFAULT_REPLAN_DISTANCE, FOLLOW_SYSTEM, FollowerState, NavActionFinished, NavActionResult, NavActionStarted, NavAgent, NavAgentError,
    NavAgentErrorKind, NavAgents, NavArrived, NavFollower, NavGoal, NavPathFailed, NavPosition, NavSteering, NextAction,
};
pub use asset::{
    ACTN_FLAG_HAS_VELOCITY, AssetError, AssetHeader, AssetLimits, AssetLoadJob, AssetLoadRequest, DEFAULT_ASSET_CHUNK_BYTES,
    DEFAULT_MAX_ASSET_ACTIONS, DEFAULT_MAX_ASSET_REGIONS, DEFAULT_MAX_ASSET_TRANSITIONS, DEFAULT_MAX_ASSET_VERTICES,
    DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_MEMORY_BYTES, DEFAULT_MAX_OUTGOING_PER_REGION, DEFAULT_MAX_SECTIONS, DEFAULT_MAX_TILES,
    DIR_ENTRY_LEN, EDGE_FLAG_ENABLED, EFNAV_MAGIC, EFNAV_MAJOR_VERSION, EFNAV_MINOR_VERSION, HASH_LEN, HEADER_LEN, INTEGRITY_HASH_OFFSET,
    MAX_QUANTUM_EXP, MIN_QUANTUM_EXP, PLNK_FLAG_HAS_TAKEOFF_INTERVAL, ParsedDirectory, REQUIRED_TAGS, SECTION_ALIGN, SECTION_FLAG_OPTIONAL,
    STRIDE_ACTN, STRIDE_EDGE, STRIDE_PLNK, STRIDE_PROF, STRIDE_PRTL, STRIDE_REGN, STRIDE_TILE, STRIDE_VERT, SectionEntry, TAG_ACTN,
    TAG_EDGE, TAG_PLNK, TAG_PROF, TAG_PRTL, TAG_REGN, TAG_TILE, TAG_VERT, TileRecord, align_up_8, asset_to_bake_err,
    compute_integrity_hash, decode_navmesh, decode_navmesh_checked, decode_navmesh_via_job, decode_profile, encode_navmesh,
    parse_directory, parse_header,
};

pub use bake::{
    ALGORITHM_REVISION, Aabb2Q, BakeBackend, BakeBudget, BakeConfig, BakeDiagnostic, BakeError, BakeInput, BakeJob, BakeKernel, BakeLimits,
    BakeProgress, BakeRequest, BakeSchedulerConfig, BakeStage, BakeStats, BakeTarget, BakedMap, BuildStatus, DEFAULT_GROUND_CELL_HEIGHT,
    DEFAULT_GROUND_CELL_SIZE, DEFAULT_GROUND_DETAIL_MAX_ERROR, DEFAULT_GROUND_MAX_SPANS_PER_COLUMN, DEFAULT_GROUND_TILE_CELLS,
    DEFAULT_PLATFORM_MAX_ARC_TICKS, DEFAULT_PLATFORM_MAX_CANDIDATES, DEFAULT_PLATFORM_MAX_LADDERS, DEFAULT_PLATFORM_MAX_LINKS,
    DEFAULT_PLATFORM_MAX_SOLID_VERTICES, DEFAULT_PLATFORM_MAX_SOLIDS, DEFAULT_PLATFORM_MAX_SURFACES, DEFAULT_PLATFORM_MAX_SWEEP_NODES,
    DEFAULT_PLATFORM_MAX_ZONES, Ground3DJob, GroundBakeSettings, GroundInput, GroundInputError, GroundSettingsQ, INPUT_HASH_DOMAIN,
    InputHasher, MAX_PLATFORM_FIXED_DT, MIN_PLATFORM_FIXED_DT, NavBuilds, NormalizedGround3D, NormalizedLadder, NormalizedLink,
    NormalizedLink3D, NormalizedPlatform2D, NormalizedPlatformLink, NormalizedPolygon, NormalizedRing, NormalizedSolid, NormalizedSurface,
    NormalizedTopDown, NormalizedTri, NormalizedZone, NormalizedZone2D, NormalizedZoneEffect, PLATFORM_MOVEMENT_REVISION,
    PlatformBakeConfig, PlatformBounds, PlatformInput, PlatformInputError, PlatformLadder, PlatformLimits, PlatformLinkSpec,
    PlatformProfile, PlatformSettingsQ, PlatformSolid, PlatformSurfaceInput, PlatformZone, PlatformZoneEffect, PlatformerJob, Polygon2,
    RingKind, SourceFlags, SpatialBuildJob, SurfaceRole, TileCoord, TopDownBakeConfig, TopDownInput, TopDownInputError, TopDownJob,
    TopDownProfile, TopDownSettingsQ, Triangle3, Zone2, encode_normalized_ground3d, encode_normalized_platformer, hash_normalized_ground3d,
    hash_normalized_platformer, hash_normalized_topdown,
};
pub use carve::{CARVE_SYSTEM, CarveConfig, CarveStatus, NavCarving, run_carve_tick};
pub use config::{
    AgentProfile, DEFAULT_CONCURRENT_SEARCHES, DEFAULT_FRAME_WORK, DEFAULT_MAX_CORRIDOR_TRANSITIONS, DEFAULT_MAX_OBSTACLES,
    DEFAULT_MAX_PATH_POINTS, DEFAULT_MAX_REQUESTS, DEFAULT_MAX_REQUESTS_PER_OWNER, DEFAULT_MAX_STATES, DEFAULT_REQUEST_QUANTUM,
    DEFAULT_TICK_WORK, DEFAULT_URGENT_RESERVED_SEARCHES, NavConfig, RequestPriority, WorkBudget,
};
pub use debug::{
    DEFAULT_DEBUG_MAX_SEGMENTS, NavDebugBuffer, NavDebugLayers, NavDebugLine, NavDebugOptions, NavDebugSink, NavDebugStats,
    debug_draw_mesh, debug_draw_path, debug_draw_search, linear_rgba_to_srgb, linear_to_srgb,
};
#[cfg(feature = "draw2d")]
pub use debug::{DebugDraw2DSink, emit_debug_2d, emit_debug_request_2d};
#[cfg(feature = "draw3d")]
pub use debug::{DebugLines3DSink, emit_debug_3d, emit_debug_request_3d};
pub use error::{NavError, TopologyError};
pub use graph::{
    ActionKind, ActionRecord, BvhNode, LinkDirection, LinkSpec, NavGraphBuilder, NavMesh, NavOverlay, NavSnapshot, PortalEdge, Region,
    RegionKind, SpatialIndex, Transition, TransitionKind, TransitionSpec, validate_mesh,
};
pub use ids::{BakeId, FIRST_GENERATION, FilterId, MapId, ObstacleId, RegionId, RegionRef, RequestId, TransitionId};
pub use plugin::NavigationPlugin;
pub use query::{
    AREA_COST_ONE_Q8, NavFilter, NavLocation, NavPath, NavSearch, NearestQuery, NearestSearch, PartialReason, PathAction, PathOutcome,
    PathPoint, PathQuery, SearchProgress, SearchScratch, find_path_blocking, nearest_point, nearest_point_in_snapshot,
};
pub use runtime::{
    MapSourceKey, NavStats, Navigation, Obstacle, ObstacleEffect, ObstacleShape, PathValidity, PublishBatch, PublishDiscardReason,
    PublishOp, PublishOutcome, PublishTarget, RequestKind, RequestStatus,
};
#[cfg(feature = "scripts")]
pub use scripting::NavScripts;
pub use units::{
    AabbQ, MAX_AREAS, MAX_COORD_Q, MAX_QUANTA_PER_UNIT, MAX_VERTICES_PER_REGION, NavBounds, NavExtent, NavMode, NavPoint, Q2Point, QPoint,
    QUANTUM_METERS, QUANTUM_PIXELS, Quantizer,
};
