//! Shared contracts, configuration, limits, progress stats, errors and kernel trait for
//! navigation map baking across modes (top-down 2D today; future 3D ground and platformer builders).

use std::time::Duration;

use efeengine_platform::time::Instant;
use thiserror::Error;

use crate::bake::platformer::types::{PlatformBakeConfig, PlatformInputError};
use crate::error::{NavError, TopologyError};
use crate::graph::mesh::NavMesh;
use crate::graph::region::ActionKind;
use crate::units::{NavMode, Quantizer};

/// Monotonic revision of the deterministic baking algorithm included in every input hash.
pub const ALGORITHM_REVISION: u32 = 1;

/// Default maximum input vertices across all rings in a single top-down bake.
pub const DEFAULT_MAX_INPUT_POINTS: usize = 32_768;
/// Default maximum total rings (walkable outers, obstacles, zones and all holes).
pub const DEFAULT_MAX_INPUT_RINGS: usize = 4_096;
/// Default maximum adaptive grid cells visited during top-down subdivision.
pub const DEFAULT_MAX_CELLS: usize = 262_144;
/// Default maximum regions emitted by a single bake job (matches design section 13.6).
pub const DEFAULT_MAX_BAKE_REGIONS: usize = 250_000;
/// Default maximum vertices emitted by a single bake job (matches design section 13.6).
pub const DEFAULT_MAX_BAKE_VERTICES: usize = 1_000_000;
/// Default maximum directed transitions emitted by a single bake job (matches design section 13.6).
pub const DEFAULT_MAX_BAKE_TRANSITIONS: usize = 1_000_000;
/// Default maximum estimated scratch bytes allowed per bake job (32 MiB, design section 13.6).
pub const DEFAULT_MAX_BAKE_SCRATCH_BYTES: u64 = 32 * 1024 * 1024;
/// Default maximum concurrent bake jobs (matches design section 7.2).
pub const DEFAULT_MAX_CONCURRENT_BAKES: usize = 2;
/// Default maximum queued bake jobs (matches design section 7.2).
pub const DEFAULT_MAX_QUEUED_BAKES: usize = 16;
/// Default cooperative frame budget work units.
pub const DEFAULT_BAKE_COOPERATIVE_WORK: u64 = 256;
/// Default cooperative frame budget duration (1 ms, design section 7.2).
pub const DEFAULT_BAKE_COOPERATIVE_DURATION: Duration = Duration::from_millis(1);
/// Default worker step quantum so cancellation flags are polled frequently.
pub const DEFAULT_WORKER_STEP_WORK: u64 = 256;
/// Default chunk size in bytes for incremental canonical input hashing.
pub const DEFAULT_HASH_CHUNK_BYTES: usize = 4096;

/// High-level phase reported by any navigation builder implementing [`BakeKernel`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BakeStage {
    /// Quantizing, deduplicating, checking topology and canonically sorting source input.
    Normalize,
    /// Streaming the canonical input representation through BLAKE3.
    Hash,
    /// Building source acceleration structures (edge BVH, tile index, etc.).
    SpatialIndex,
    /// Generating conservative walkable cells / spans from source geometry.
    Generate,
    /// Merging adjacent walkable units into larger convex regions.
    Merge,
    /// Constructing portals, zones, off-mesh links and the mesh BVH.
    Assemble,
    /// Checking structural, convexity, winding and reciprocal portal invariants.
    Validate,
    /// Finished producing a validated [`BakedMap`].
    Done,
    /// Terminated early because [`BakeKernel::cancel`] was called.
    Cancelled,
}

/// Non-fatal diagnostic note emitted during a bake (for example when erosion empties a room).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BakeDiagnostic {
    /// Stage where the diagnostic originated.
    pub stage: BakeStage,
    /// Human-readable description.
    pub message: String,
}

impl BakeDiagnostic {
    /// Create a diagnostic attached to `stage`.
    pub fn new(stage: BakeStage, message: impl Into<String>) -> Self {
        Self { stage, message: message.into() }
    }
}

/// Cooperative budget limiting a single [`BakeJob::step`](crate::BakeJob::step) call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BakeBudget {
    /// Maximum discrete atomic work units executed in this step (`0` performs no work).
    pub max_work: u64,
    /// Optional monotonic elapsed time limit checked via `efeengine_platform::time::Instant`.
    pub max_duration: Option<Duration>,
}

impl BakeBudget {
    /// Create a budget bounded only by discrete work units.
    pub const fn work(max_work: u64) -> Self {
        Self { max_work, max_duration: None }
    }

    /// Create a budget bounded by both work units and monotonic elapsed duration.
    pub const fn new(max_work: u64, max_duration: Option<Duration>) -> Self {
        Self { max_work, max_duration }
    }

    /// Default cooperative allowance for single-threaded frames (256 units, 1 ms).
    pub const fn cooperative_default() -> Self {
        Self { max_work: DEFAULT_BAKE_COOPERATIVE_WORK, max_duration: Some(DEFAULT_BAKE_COOPERATIVE_DURATION) }
    }

    /// Effectively unbounded budget for offline tools and tests.
    pub const fn unlimited() -> Self {
        Self { max_work: u64::MAX, max_duration: None }
    }

    /// Convert `max_duration` into an absolute monotonic deadline if set.
    pub(crate) fn deadline(self) -> Option<Instant> {
        self.max_duration.map(|d| Instant::now() + d)
    }
}

impl Default for BakeBudget {
    fn default() -> Self {
        Self::cooperative_default()
    }
}

/// Progress snapshot reported by [`BakeJob::stats`](crate::BakeJob::stats) and [`BakeProgress::Pending`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BakeStats {
    /// Currently active (or terminal) stage.
    pub stage: BakeStage,
    /// Work completed in the current stage.
    pub stage_done: u64,
    /// Estimated total work for the current stage (`0` if not yet known).
    pub stage_total: u64,
    /// Cumulative work units consumed across all stages so far.
    pub total_work: u64,
    /// Number of `step` invocations performed so far.
    pub steps: u64,
    /// Overall monotonic progress estimate in basis points (`0..=10_000`).
    pub progress_bps: u16,
    /// Count of non-fatal diagnostics recorded so far.
    pub diagnostic_count: usize,
    /// Estimated peak scratch memory currently allocated in bytes.
    pub scratch_bytes_estimate: u64,
    /// `true` when baking finished with zero walkable regions (e.g. radius larger than room).
    pub empty_result: bool,
    /// Number of authored links (or ladders in platformer mode) dropped because an endpoint
    /// could not snap onto the generated mesh.
    pub dropped_links: u32,
}

impl BakeStats {
    /// Initial statistics before the first step runs.
    pub const fn initial(stage: BakeStage) -> Self {
        Self {
            stage,
            stage_done: 0,
            stage_total: 0,
            total_work: 0,
            steps: 0,
            progress_bps: 0,
            diagnostic_count: 0,
            scratch_bytes_estimate: 0,
            empty_result: false,
            dropped_links: 0,
        }
    }
}

impl Default for BakeStats {
    fn default() -> Self {
        Self::initial(BakeStage::Normalize)
    }
}

/// Completed immutable output produced by a bake job.
#[derive(Clone, Debug)]
pub struct BakedMap {
    /// Navigation mode of `mesh`.
    pub mode: NavMode,
    /// Domain-separated BLAKE3 hash of the canonical normalized input and settings.
    pub input_hash: [u8; 32],
    /// Caller-supplied monotonic source revision captured when the job was submitted.
    pub input_revision: u64,
    /// Baker algorithm revision that produced this mesh.
    pub algorithm_revision: u32,
    /// Validated immutable navigation mesh ready for publication.
    pub mesh: NavMesh,
    /// Non-fatal warnings recorded during generation.
    pub diagnostics: Vec<BakeDiagnostic>,
    /// Conservative upper bound on lost free-space clearance beyond `radius + skin` in world units.
    ///
    /// For top-down 2D generation with finest cell size `min_cell` and quantizer `1 / qpu`:
    /// `sqrt(2) * min_cell + (1 + sqrt(2) / 2) / qpu` (cell diagonal + ceil clearance rounding +
    /// vertex quantization).
    pub max_clearance_loss: f32,
}

/// Result returned by each call to [`BakeJob::step`](crate::BakeJob::step).
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum BakeProgress {
    /// Job is still in progress; call `step` again.
    Pending(BakeStats),
    /// Job finished and produced a validated immutable [`BakedMap`].
    Complete(BakedMap),
}

/// Hard resource caps enforced throughout validation, generation and mesh assembly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BakeLimits {
    /// Maximum total vertices across all input rings (outers, holes, obstacles, zones).
    pub max_input_points: usize,
    /// Maximum total input rings (walkable outers, obstacles, zones and all holes).
    pub max_input_rings: usize,
    /// Maximum adaptive grid cells visited during generation.
    pub max_cells: usize,
    /// Maximum output regions allowed in the resulting [`NavMesh`].
    pub max_regions: usize,
    /// Maximum output vertices allowed in the resulting [`NavMesh`].
    pub max_vertices: usize,
    /// Maximum output directed transitions allowed in the resulting [`NavMesh`].
    pub max_transitions: usize,
    /// Maximum estimated scratch memory in bytes.
    pub max_scratch_bytes: u64,
}

impl Default for BakeLimits {
    fn default() -> Self {
        Self {
            max_input_points: DEFAULT_MAX_INPUT_POINTS,
            max_input_rings: DEFAULT_MAX_INPUT_RINGS,
            max_cells: DEFAULT_MAX_CELLS,
            max_regions: DEFAULT_MAX_BAKE_REGIONS,
            max_vertices: DEFAULT_MAX_BAKE_VERTICES,
            max_transitions: DEFAULT_MAX_BAKE_TRANSITIONS,
            max_scratch_bytes: DEFAULT_MAX_BAKE_SCRATCH_BYTES,
        }
    }
}

impl BakeLimits {
    /// Validate that every configured limit is strictly positive.
    pub fn validate(self) -> Result<(), BakeError> {
        if self.max_input_points == 0
            || self.max_input_rings == 0
            || self.max_cells == 0
            || self.max_regions == 0
            || self.max_vertices == 0
            || self.max_transitions == 0
            || self.max_scratch_bytes == 0
        {
            return Err(BakeError::InvalidConfig { reason: "all bake limits must be > 0" });
        }
        Ok(())
    }
}

/// Top-down 2D adaptive cell baking settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TopDownBakeConfig {
    /// Agent collision radius in world units (must be finite and `> 0`).
    pub radius: f32,
    /// Extra safety skin margin added to `radius` in world units (must be finite and `>= 0`).
    pub skin: f32,
    /// Finest adaptive cell side length in world units (`> 0`). Rounded down to a power-of-two quantum.
    pub min_cell_size: f32,
    /// Coarsest tile / root cell side length in world units (`>= min_cell_size`).
    /// Rounded down to a power-of-two multiple of `min_cell_q`.
    pub max_cell_size: f32,
    /// Whether to merge compatible accepted cells into larger convex rectangles.
    pub merge_regions: bool,
}

impl TopDownBakeConfig {
    /// Construct conservative defaults for `radius` (`skin = 0`, `min_cell = 0.25`, `max_cell = 4.0`).
    pub fn new(radius: f32) -> Self {
        Self { radius, skin: 0.0, min_cell_size: 0.25, max_cell_size: 4.0, merge_regions: true }
    }

    /// Set the extra safety skin margin.
    pub fn with_skin(mut self, skin: f32) -> Self {
        self.skin = skin;
        self
    }

    /// Set the finest and coarsest adaptive cell sizes in world units.
    pub fn with_cell_sizes(mut self, min_cell_size: f32, max_cell_size: f32) -> Self {
        self.min_cell_size = min_cell_size;
        self.max_cell_size = max_cell_size;
        self
    }
}

/// Normalized integer top-down bake settings derived from [`TopDownBakeConfig`] and [`Quantizer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopDownSettingsQ {
    /// Quantized upward agent radius in quanta.
    pub radius_q: i64,
    /// Quantized upward skin margin in quanta.
    pub skin_q: i64,
    /// Total conservative clearance `ceil((radius + skin) * quanta_per_unit)` in quanta.
    pub clearance_q: i64,
    /// Finest cell side length in quanta (power of two `>= 1`).
    pub min_cell_q: i32,
    /// Coarsest root tile side length in quanta (power-of-two multiple of `min_cell_q`, `<= MAX_COORD_Q`).
    pub tile_size_q: i32,
    /// Whether compatible adjacent cells are merged into larger convex quads.
    pub merge_regions: bool,
    /// Conservative upper bound on lost free-space clearance in world units.
    pub max_clearance_loss_bits: u32,
}

impl TopDownSettingsQ {
    /// Validate and quantize top-down settings conservatively (rounding clearance up and cell size down).
    pub fn from_config(cfg: TopDownBakeConfig, quantizer: Quantizer) -> Result<Self, BakeError> {
        if !cfg.radius.is_finite() || cfg.radius <= 0.0 {
            return Err(BakeError::InvalidConfig { reason: "radius must be finite and > 0" });
        }
        if !cfg.skin.is_finite() || cfg.skin < 0.0 {
            return Err(BakeError::InvalidConfig { reason: "skin must be finite and >= 0" });
        }
        if !cfg.min_cell_size.is_finite() || cfg.min_cell_size <= 0.0 {
            return Err(BakeError::InvalidConfig { reason: "min_cell_size must be finite and > 0" });
        }
        if !cfg.max_cell_size.is_finite() || cfg.max_cell_size < cfg.min_cell_size {
            return Err(BakeError::InvalidConfig { reason: "max_cell_size must be finite and >= min_cell_size" });
        }

        let qpu = f64::from(quantizer.quanta_per_unit());
        let radius_f = f64::from(cfg.radius);
        let skin_f = f64::from(cfg.skin);
        let total_f = radius_f + skin_f;
        let max_q = f64::from(crate::units::MAX_COORD_Q) * 2.0;
        if !total_f.is_finite() || total_f * qpu > max_q {
            return Err(BakeError::Limit { what: "clearance_q", value: u64::MAX, limit: max_q as u64 });
        }

        let radius_q = (radius_f * qpu).ceil() as i64;
        let skin_q = (skin_f * qpu).ceil() as i64;
        let clearance_q = (total_f * qpu).ceil().max(1.0) as i64;

        let raw_min = (f64::from(cfg.min_cell_size) * qpu).floor();
        if !raw_min.is_finite() || raw_min < 1.0 {
            return Err(BakeError::InvalidConfig { reason: "min_cell_size is smaller than one quantum" });
        }
        let max_allowed_cell = crate::units::MAX_COORD_Q as u32;
        let min_clamped = raw_min.min(f64::from(max_allowed_cell)) as u32;
        let min_cell_q = prev_pow2_u32(min_clamped) as i32;

        let raw_max = (f64::from(cfg.max_cell_size) * qpu).floor();
        let max_clamped = raw_max.clamp(f64::from(min_cell_q as u32), f64::from(max_allowed_cell)) as u32;
        let tile_size_q = prev_pow2_u32(max_clamped).max(min_cell_q as u32) as i32;

        let loss = ((min_cell_q as f64) * std::f64::consts::SQRT_2 + 1.0 + std::f64::consts::FRAC_1_SQRT_2) / qpu;
        let max_clearance_loss_bits = (loss as f32).to_bits();

        Ok(Self { radius_q, skin_q, clearance_q, min_cell_q, tile_size_q, merge_regions: cfg.merge_regions, max_clearance_loss_bits })
    }

    /// Conservative upper bound on lost free-space clearance in world units.
    pub fn max_clearance_loss(self) -> f32 {
        f32::from_bits(self.max_clearance_loss_bits)
    }
}

const fn prev_pow2_u32(n: u32) -> u32 {
    if n <= 1 { 1 } else { 1u32 << n.ilog2() }
}

/// Shared bake configuration passed to [`BakeJob::new`](crate::BakeJob::new).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeConfig {
    /// Coordinate quantizer (must have power-of-two `quanta_per_unit` and finite origin).
    pub quantizer: Quantizer,
    /// Caller-supplied monotonic source revision stamped onto the resulting [`BakedMap`].
    pub input_revision: u64,
    /// Settings used for top-down 2D generation.
    pub top_down: TopDownBakeConfig,
    /// Settings used for platformer 2D generation.
    pub platformer: PlatformBakeConfig,
}

impl BakeConfig {
    /// Create a top-down 2D bake configuration with metre quantization (`1 / 1024`).
    pub fn top_down(radius: f32) -> Self {
        Self {
            quantizer: Quantizer::meters(),
            input_revision: 1,
            top_down: TopDownBakeConfig::new(radius),
            platformer: PlatformBakeConfig::default(),
        }
    }

    /// Create a platformer 2D bake configuration with metre quantization (`1 / 1024`).
    pub fn platformer(platformer: PlatformBakeConfig) -> Self {
        Self {
            quantizer: Quantizer::meters(),
            input_revision: 1,
            top_down: TopDownBakeConfig::new(platformer.profile.radius.max(0.01)),
            platformer,
        }
    }

    /// Override platformer baking settings.
    pub fn with_platformer(mut self, platformer: PlatformBakeConfig) -> Self {
        self.platformer = platformer;
        self
    }

    /// Override the coordinate quantizer.
    pub fn with_quantizer(mut self, quantizer: Quantizer) -> Self {
        self.quantizer = quantizer;
        self
    }

    /// Set the caller-tracked source revision.
    pub fn with_input_revision(mut self, input_revision: u64) -> Self {
        self.input_revision = input_revision;
        self
    }

    /// Override top-down baking settings.
    pub fn with_top_down(mut self, top_down: TopDownBakeConfig) -> Self {
        self.top_down = top_down;
        self
    }
}

/// Category of polygon ring reported in [`TopDownInputError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RingKind {
    /// Walkable outer boundary ring.
    WalkableOuter,
    /// Hole carved out of a walkable polygon.
    WalkableHole,
    /// Solid obstacle outer boundary ring.
    ObstacleOuter,
    /// Hole carved inside an obstacle polygon (walkable if not excluded elsewhere).
    ObstacleHole,
    /// Area overlay zone outer ring.
    ZoneOuter,
    /// Hole excluded from an area overlay zone.
    ZoneHole,
}

/// Detailed validation error returned for malformed top-down 2D inputs.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TopDownInputError {
    /// At least one walkable polygon is required.
    #[error("top-down input contains no walkable polygons")]
    EmptyWalkable,
    /// A coordinate is `NaN` or infinite.
    #[error("non-finite coordinate in {ring_kind:?} #{ring_index} vertex {vertex_index}")]
    NonFiniteCoord { ring_kind: RingKind, ring_index: usize, vertex_index: usize },
    /// A coordinate overflows or exceeds `[-MAX_COORD_Q, MAX_COORD_Q]` after quantization.
    #[error("coordinate out of quantized range in {ring_kind:?} #{ring_index} vertex {vertex_index}")]
    CoordOutOfRange { ring_kind: RingKind, ring_index: usize, vertex_index: usize },
    /// Integer arithmetic overflowed safe bounds.
    #[error("integer overflow while validating top-down input ({what})")]
    Overflow { what: &'static str },
    /// A ring has fewer than three distinct vertices after deduplication/quantization or zero area.
    #[error("{ring_kind:?} #{ring_index} collapsed or has fewer than 3 distinct vertices ({count})")]
    TooFewVertices { ring_kind: RingKind, ring_index: usize, count: usize },
    /// Two edges of the same ring intersect, touch, overlap or fold back on each other.
    #[error("{ring_kind:?} #{ring_index} self-intersects between edges {edge_a} and {edge_b}")]
    SelfIntersection { ring_kind: RingKind, ring_index: usize, edge_a: usize, edge_b: usize },
    /// A hole lies outside its enclosing outer ring.
    #[error("hole #{hole_index} of {parent_kind:?} #{parent_index} lies outside its outer ring")]
    HoleOutsideOuter { parent_kind: RingKind, parent_index: usize, hole_index: usize },
    /// A hole boundary touches or crosses its enclosing outer ring.
    #[error("hole #{hole_index} of {parent_kind:?} #{parent_index} touches or intersects its outer ring")]
    HoleIntersectsOrTouchesOuter { parent_kind: RingKind, parent_index: usize, hole_index: usize },
    /// Two holes in the same polygon touch or intersect each other.
    #[error("holes #{hole_a} and #{hole_b} of {parent_kind:?} #{parent_index} touch or intersect")]
    HolesIntersectOrTouch { parent_kind: RingKind, parent_index: usize, hole_a: usize, hole_b: usize },
    /// One hole is nested inside another hole of the same polygon.
    #[error("hole #{inner_hole} is nested inside hole #{outer_hole} of {parent_kind:?} #{parent_index}")]
    HoleNestedInHole { parent_kind: RingKind, parent_index: usize, outer_hole: usize, inner_hole: usize },
    /// Two primary walkable polygons overlap or touch boundaries.
    #[error("walkable polygons #{ring_a} and #{ring_b} overlap or touch")]
    WalkableRingsOverlapOrTouch { ring_a: usize, ring_b: usize },
    /// An area ID lies outside `0..32`.
    #[error("invalid area id {area} (expected 0..32)")]
    InvalidArea { area: u8 },
    /// An authored link is malformed, duplicate or cannot snap onto the generated mesh.
    #[error("invalid authored link #{link_index}: {reason}")]
    InvalidLink { link_index: usize, reason: &'static str },
}

/// Detailed validation error returned for malformed 3D ground geometry inputs.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum GroundInputError {
    /// At least one source triangle is required.
    #[error("ground3d input contains no triangles")]
    EmptyTriangles,
    /// A triangle vertex coordinate is `NaN` or infinite.
    #[error("non-finite coordinate in triangle #{tri_index} vertex {vertex_index}")]
    NonFiniteCoord { tri_index: usize, vertex_index: usize },
    /// A triangle vertex coordinate exceeds `[-MAX_COORD_Q, MAX_COORD_Q]` after quantization.
    #[error("coordinate out of quantized range in triangle #{tri_index} vertex {vertex_index}")]
    CoordOutOfRange { tri_index: usize, vertex_index: usize },
    /// A triangle area ID lies outside `0..32`.
    #[error("invalid area id {area} in triangle #{tri_index} (expected 0..32)")]
    InvalidArea { tri_index: usize, area: u8 },
    /// A triangle uses a flag that this baker does not recognize.
    #[error("unknown source flag bits {bits:#04x} in triangle #{tri_index}")]
    InvalidFlags { tri_index: usize, bits: u8 },
    /// Explicit baking bounds are non-finite, inverted or out of quantized range.
    #[error("invalid ground3d bounds: {reason}")]
    InvalidBounds { reason: &'static str },
    /// An authored link is malformed, duplicate or cannot snap onto the generated mesh.
    #[error("invalid authored link #{link_index}: {reason}")]
    InvalidLink { link_index: usize, reason: &'static str },
    /// Integer arithmetic overflowed safe bounds while validating or quantizing geometry.
    #[error("integer overflow while validating ground3d input ({what})")]
    Overflow { what: &'static str },
}

/// Canonical action kind byte used in hashing, sorting and `.efnav` encoding.
pub const fn action_kind_code(kind: ActionKind) -> u8 {
    match kind {
        ActionKind::Step => 0,
        ActionKind::Jump => 1,
        ActionKind::Drop => 2,
        ActionKind::DropThrough => 3,
        ActionKind::Ladder => 4,
        ActionKind::Door => 5,
        ActionKind::Lift => 6,
        ActionKind::Teleport => 7,
        ActionKind::Custom => 8,
    }
}

/// Recover [`ActionKind`] from its canonical byte code.
pub const fn action_kind_from_code(code: u8) -> ActionKind {
    match code {
        0 => ActionKind::Step,
        1 => ActionKind::Jump,
        2 => ActionKind::Drop,
        3 => ActionKind::DropThrough,
        4 => ActionKind::Ladder,
        5 => ActionKind::Door,
        6 => ActionKind::Lift,
        7 => ActionKind::Teleport,
        _ => ActionKind::Custom,
    }
}

/// Normalize `-0.0` to `+0.0` so IEEE-754 signed zeros hash identically.
pub fn normalize_f32_bits(v: f32) -> u32 {
    if v == 0.0 { 0.0f32.to_bits() } else { v.to_bits() }
}

/// Public error type for baking, input validation, job scheduling and publication.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum BakeError {
    /// Invalid bake configuration, quantizer or profile.
    #[error("invalid bake configuration: {reason}")]
    InvalidConfig { reason: &'static str },
    /// Malformed top-down 2D polygon input.
    #[error("invalid top-down input: {0}")]
    InvalidInput(#[from] TopDownInputError),
    /// Malformed 3D ground triangle input.
    #[error("invalid ground3d input: {0}")]
    InvalidGroundInput(#[from] GroundInputError),
    /// Malformed platformer 2D profile, settings or input data.
    #[error("invalid platformer input: {0}")]
    InvalidPlatformInput(#[from] PlatformInputError),
    /// A resource, cell, point, ring, memory or coordinate limit was exceeded.
    #[error("bake limit exceeded ({what}: {value} > {limit})")]
    Limit { what: &'static str, value: u64, limit: u64 },
    /// The job was cancelled before completion.
    #[error("bake job cancelled")]
    Cancelled,
    /// The job was discarded because its source input revision was superseded.
    #[error("bake job superseded by a newer input revision")]
    Superseded,
    /// A [`BakeId`](crate::BakeId) handle is invalid, zeroed or already released.
    #[error("invalid bake handle")]
    InvalidHandle,
    /// The build queue reached `max_queued_jobs`.
    #[error("bake job queue is full")]
    QueueFull,
    /// Requested navigation mode does not have a baker implementation in this crate version.
    #[error("bake mode {mode:?} is not supported yet")]
    UnsupportedMode { mode: NavMode },
    /// Error propagated from navigation graph construction or validation.
    #[error("navigation error: {0}")]
    Nav(#[from] NavError),
    /// Structural error detected while validating the produced [`NavMesh`].
    #[error("topology error: {0}")]
    Topology(#[from] TopologyError),
    /// Error reading, verifying, decoding or validating an `.efnav` navigation asset.
    #[error("navigation asset error: {message}")]
    Asset { code: NavError, message: String },
    /// A background worker panicked or disconnected before returning a result.
    #[error("bake worker failed: {message}")]
    WorkerFailed { message: String },
}

/// Shared steppable builder state-machine contract implemented by each mode's generator.
///
/// Future 3D ground (WP6) and platformer (WP10) builders plug directly into [`BakeJob`](crate::BakeJob)
/// and [`NavBuilds`](crate::NavBuilds) by implementing this trait.
pub trait BakeKernel: Send {
    /// Navigation mode produced by this kernel.
    fn mode(&self) -> NavMode;
    /// Canonical input hash once the normalization/hash stages have completed.
    fn input_hash(&self) -> Option<[u8; 32]>;
    /// Current progress and diagnostic statistics.
    fn stats(&self) -> BakeStats;
    /// Execute up to `max_work` atomic operations (stopping early if `deadline` is reached).
    ///
    /// Returns `Ok(None)` while work remains, `Ok(Some(map))` on completion, or `Err(err)` on failure.
    fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<BakedMap>, BakeError>;
    /// Mark this job cancelled so subsequent steps abort promptly and free scratch state.
    fn cancel(&mut self);
}
