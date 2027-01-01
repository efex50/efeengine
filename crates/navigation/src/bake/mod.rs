//! Navigation map generation, canonical input hashing, steppable build jobs and runtime
//! background/cooperative scheduling (WP6 3D ground, WP7 top-down 2D and WP8 build jobs).

pub mod canonical;
pub mod ground3d;
pub mod input;
pub mod job_types;
pub mod jobs;
pub mod platformer;
pub mod tiles;
pub mod topdown;
pub mod types;

pub use canonical::{INPUT_HASH_DOMAIN, InputHasher, encode_normalized_topdown, hash_normalized_topdown};
pub use ground3d::Ground3DJob;
pub use ground3d::hash::{encode_normalized_ground3d, hash_normalized_ground3d};
pub use ground3d::types::{
    DEFAULT_GROUND_CELL_HEIGHT, DEFAULT_GROUND_CELL_SIZE, DEFAULT_GROUND_DETAIL_MAX_ERROR, DEFAULT_GROUND_MAX_SPANS_PER_COLUMN,
    DEFAULT_GROUND_TILE_CELLS, GroundBakeSettings, GroundInput, GroundSettingsQ, NormalizedGround3D, NormalizedLink3D, NormalizedTri,
    SourceFlags, SurfaceRole, Triangle3,
};
pub use input::{
    Aabb2Q, BakeInput, NormalizedLink, NormalizedPolygon, NormalizedRing, NormalizedTopDown, NormalizedZone, Polygon2, TopDownInput,
    TopDownProfile, Zone2,
};
pub use job_types::{BakeBackend, BakeJob, BakeRequest, BakeSchedulerConfig, BakeTarget, BuildStatus};
pub use jobs::NavBuilds;
pub use platformer::{
    DEFAULT_PLATFORM_MAX_ARC_TICKS, DEFAULT_PLATFORM_MAX_CANDIDATES, DEFAULT_PLATFORM_MAX_LADDERS, DEFAULT_PLATFORM_MAX_LINKS,
    DEFAULT_PLATFORM_MAX_SOLID_VERTICES, DEFAULT_PLATFORM_MAX_SOLIDS, DEFAULT_PLATFORM_MAX_SURFACES, DEFAULT_PLATFORM_MAX_SWEEP_NODES,
    DEFAULT_PLATFORM_MAX_ZONES, MAX_PLATFORM_FIXED_DT, MIN_PLATFORM_FIXED_DT, NormalizedLadder, NormalizedPlatform2D,
    NormalizedPlatformLink, NormalizedSolid, NormalizedSurface, NormalizedZone2D, NormalizedZoneEffect, PLATFORM_MOVEMENT_REVISION,
    PlatformBakeConfig, PlatformBounds, PlatformInput, PlatformInputError, PlatformLadder, PlatformLimits, PlatformLinkSpec,
    PlatformProfile, PlatformSettingsQ, PlatformSolid, PlatformSurfaceInput, PlatformZone, PlatformZoneEffect, PlatformerJob,
    encode_normalized_platformer, hash_normalized_platformer,
};
pub use tiles::{SpatialBuildJob, TileCoord, div_floor_i32, div_floor_i64};
pub use topdown::TopDownJob;
pub use types::{
    ALGORITHM_REVISION, BakeBudget, BakeConfig, BakeDiagnostic, BakeError, BakeKernel, BakeLimits, BakeProgress, BakeStage, BakeStats,
    BakedMap, DEFAULT_BAKE_COOPERATIVE_DURATION, DEFAULT_BAKE_COOPERATIVE_WORK, DEFAULT_HASH_CHUNK_BYTES, DEFAULT_MAX_BAKE_REGIONS,
    DEFAULT_MAX_BAKE_SCRATCH_BYTES, DEFAULT_MAX_BAKE_TRANSITIONS, DEFAULT_MAX_BAKE_VERTICES, DEFAULT_MAX_CELLS,
    DEFAULT_MAX_CONCURRENT_BAKES, DEFAULT_MAX_INPUT_POINTS, DEFAULT_MAX_INPUT_RINGS, DEFAULT_MAX_QUEUED_BAKES, DEFAULT_WORKER_STEP_WORK,
    GroundInputError, RingKind, TopDownBakeConfig, TopDownInputError, TopDownSettingsQ,
};
