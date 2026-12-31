//! Shared deterministic navigation graph, weighted A* search and funnel smoothing for `efeengine`.
//!
//! This crate currently provides the low-level runtime contracts (WP0), quantized geometry and
//! graph foundation (WP1), and incremental search and funnel smoothing (WP4):
//!
//! - Author waypoint graphs (`NavMode::Ground3D`, `TopDown2D`, `Platform2D`), convex polygon meshes
//!   (3–8 CCW vertices) and platformer surface intervals through [`NavGraphBuilder`].
//! - Query bounded nearest points through [`nearest_point`] using a deterministic flat BVH.
//! - Run budget-bounded incremental weighted A* with area costs, capability filters, partial paths,
//!   integer-predicate funnel smoothing and corridor validation through [`NavSearch`].
//! - Reuse [`SearchScratch`] and [`NavPath`] across queries for zero per-query heap allocations.
//!
//! All predicates, distances, costs and tie-breaking keys use quantized integer arithmetic so
//! identical inputs yield identical paths on native targets and `wasm32`.
//!
//! Runtime scheduling/plugin integration, `.efnav` assets, automatic baking, Büke scripting and
//! debug drawing live in subsequent work packages and are not part of this crate yet.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod config;
pub mod error;
pub mod geometry;
pub mod graph;
pub mod ids;
pub mod query;
pub mod units;

pub use config::{
    AgentProfile, DEFAULT_CONCURRENT_SEARCHES, DEFAULT_FRAME_WORK, DEFAULT_MAX_CORRIDOR_TRANSITIONS, DEFAULT_MAX_PATH_POINTS,
    DEFAULT_MAX_REQUESTS, DEFAULT_MAX_STATES, DEFAULT_REQUEST_QUANTUM, DEFAULT_TICK_WORK, NavConfig, RequestPriority, WorkBudget,
};
pub use error::{NavError, TopologyError};
pub use graph::{
    ActionKind, ActionRecord, BvhNode, LinkDirection, LinkSpec, NavGraphBuilder, NavMesh, NavSnapshot, PortalEdge, Region, RegionKind,
    SpatialIndex, Transition, TransitionKind, TransitionSpec, validate_mesh,
};
pub use ids::{BakeId, FIRST_GENERATION, FilterId, MapId, ObstacleId, RegionId, RegionRef, RequestId, TransitionId};
pub use query::{
    AREA_COST_ONE_Q8, NavFilter, NavLocation, NavPath, NavSearch, NearestQuery, PartialReason, PathAction, PathOutcome, PathPoint,
    PathQuery, SearchProgress, SearchScratch, find_path_blocking, nearest_point,
};
pub use units::{
    AabbQ, MAX_AREAS, MAX_COORD_Q, MAX_QUANTA_PER_UNIT, MAX_VERTICES_PER_REGION, NavBounds, NavExtent, NavMode, NavPoint, Q2Point, QPoint,
    QUANTUM_METERS, QUANTUM_PIXELS, Quantizer,
};
