//! Input types, movement profile, limits, errors and normalized records for 2D platformer
//! navigation map generation (design section 11).

use std::f32::consts::FRAC_PI_4;

use efeengine_core::math::Vec2;
use thiserror::Error;

use crate::config::AgentProfile;
use crate::graph::region::{LinkDirection, LinkSpec};

/// Revision of the platformer movement/integration model included in every canonical input hash.
pub const PLATFORM_MOVEMENT_REVISION: u32 = 1;

/// Minimum allowed `fixed_dt` in seconds (1000 Hz).
pub const MIN_PLATFORM_FIXED_DT: f32 = 1.0 / 1000.0;
/// Maximum allowed `fixed_dt` in seconds (4 Hz).
pub const MAX_PLATFORM_FIXED_DT: f32 = 0.25;

/// Default maximum input candidate surfaces.
pub const DEFAULT_PLATFORM_MAX_SURFACES: usize = 16_384;
/// Default maximum input solid obstacles.
pub const DEFAULT_PLATFORM_MAX_SOLIDS: usize = 16_384;
/// Default maximum total vertices across all solid polygons.
pub const DEFAULT_PLATFORM_MAX_SOLID_VERTICES: usize = 65_536;
/// Default maximum input ladders.
pub const DEFAULT_PLATFORM_MAX_LADDERS: usize = 2_048;
/// Default maximum input explicit zones.
pub const DEFAULT_PLATFORM_MAX_ZONES: usize = 4_096;
/// Default maximum authored links.
pub const DEFAULT_PLATFORM_MAX_LINKS: usize = 4_096;
/// Default maximum jump/drop candidate evaluations per bake.
pub const DEFAULT_PLATFORM_MAX_CANDIDATES: usize = 250_000;
/// Default maximum fixed ticks simulated for a single arc.
pub const DEFAULT_PLATFORM_MAX_ARC_TICKS: u32 = 240;
/// Default maximum BVH nodes for the sweep acceleration structure.
pub const DEFAULT_PLATFORM_MAX_SWEEP_NODES: usize = 65_536;

/// Platformer agent movement profile matching design section 11.1.
///
/// Assumes `+Y` is up, `gravity` is a positive downward magnitude, horizontal air velocity is
/// chosen within `[-max_air_speed, max_air_speed]`, jump speed is fixed at `sqrt(2 * g * H)`,
/// and the controller applies gravity before position integration (`fixed_dt`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformProfile {
    /// Capsule collision radius in world units (finite, `> 0`).
    pub radius: f32,
    /// Total standing capsule height in world units (finite, `>= 2 * radius`).
    pub height: f32,
    /// Maximum horizontal walk speed in world units/s (finite, `>= 0`).
    pub max_walk_speed: f32,
    /// Maximum horizontal airborne speed in world units/s (finite, `>= 0`).
    pub max_air_speed: f32,
    /// Nominal full-jump height in world units (finite, `>= 0`; `0` disables jumps).
    pub jump_height: f32,
    /// Positive downward gravity magnitude in world units/s² (finite, `> 0`).
    pub gravity: f32,
    /// Maximum safe vertical drop distance in world units (finite, `>= 0`; `0` disables drops).
    pub safe_fall: f32,
    /// Maximum automatic step-up height in world units (finite, `>= 0`).
    pub max_step: f32,
    /// Minimum horizontal tread width required for a step-up in world units (finite, `>= 0`).
    pub min_step_width: f32,
    /// Maximum walkable slope angle in radians (finite, `0 <= angle < PI / 2`).
    pub max_slope_radians: f32,
    /// Collision skin margin in world units (finite, `>= 0`).
    pub skin: f32,
    /// Fixed simulation tick duration in seconds (`1/1000..=0.25`).
    pub fixed_dt: f32,
    /// Whether directed `DropThrough` links may be emitted from one-way platforms.
    pub allow_drop_through: bool,
    /// Vertical climb speed on ladders in world units/s (finite, `>= 0`).
    pub ladder_speed: f32,
}

impl PlatformProfile {
    /// Metre-scale profile matching design section 18.5 fixtures (`r=0.20, h=1.00, H=2.50, g=20`).
    pub const fn default_meters() -> Self {
        Self {
            radius: 0.20,
            height: 1.00,
            max_walk_speed: 4.00,
            max_air_speed: 4.00,
            jump_height: 2.50,
            gravity: 20.00,
            safe_fall: 4.00,
            max_step: 0.20,
            min_step_width: 0.085,
            max_slope_radians: FRAC_PI_4,
            skin: 0.0056,
            fixed_dt: 1.0 / 60.0,
            allow_drop_through: false,
            ladder_speed: 3.00,
        }
    }

    /// Scale all length, speed, and gravity fields by `scale` (e.g. `32.0` for pixel worlds).
    pub fn scaled(self, scale: f32) -> Self {
        Self {
            radius: self.radius * scale,
            height: self.height * scale,
            max_walk_speed: self.max_walk_speed * scale,
            max_air_speed: self.max_air_speed * scale,
            jump_height: self.jump_height * scale,
            gravity: self.gravity * scale,
            safe_fall: self.safe_fall * scale,
            max_step: self.max_step * scale,
            min_step_width: self.min_step_width * scale,
            skin: self.skin * scale,
            ladder_speed: self.ladder_speed * scale,
            ..self
        }
    }

    /// Nominal jump launch speed `sqrt(2 * gravity * jump_height)` computed deterministically via `libm`.
    pub fn jump_speed(self) -> f32 {
        if self.jump_height <= 0.0 || self.gravity <= 0.0 {
            0.0
        } else {
            libm::sqrt(2.0 * f64::from(self.gravity) * f64::from(self.jump_height)) as f32
        }
    }

    /// Convert to the shared [`AgentProfile`] stored on the resulting [`NavMesh`](crate::NavMesh).
    pub const fn to_agent_profile(self) -> AgentProfile {
        AgentProfile {
            radius: self.radius,
            height: self.height,
            max_step: self.max_step,
            min_step_width: self.min_step_width,
            max_slope_radians: self.max_slope_radians,
            max_drop: self.safe_fall,
            skin: self.skin,
        }
    }
}

impl Default for PlatformProfile {
    fn default() -> Self {
        Self::default_meters()
    }
}

/// Resource caps enforced during platformer normalization, sweeping and link generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformLimits {
    /// Maximum candidate support surfaces.
    pub max_surfaces: usize,
    /// Maximum solid obstacle records.
    pub max_solids: usize,
    /// Maximum total vertices across all solid polygons.
    pub max_solid_vertices: usize,
    /// Maximum ladder zones.
    pub max_ladders: usize,
    /// Maximum explicit zones.
    pub max_zones: usize,
    /// Maximum authored links.
    pub max_links: usize,
    /// Maximum jump/drop candidate evaluations per bake.
    pub max_candidates: usize,
    /// Maximum fixed simulation ticks replayed per jump/drop arc.
    pub max_arc_ticks: u32,
    /// Maximum nodes in the sweep BVH.
    pub max_sweep_nodes: usize,
}

impl Default for PlatformLimits {
    fn default() -> Self {
        Self {
            max_surfaces: DEFAULT_PLATFORM_MAX_SURFACES,
            max_solids: DEFAULT_PLATFORM_MAX_SOLIDS,
            max_solid_vertices: DEFAULT_PLATFORM_MAX_SOLID_VERTICES,
            max_ladders: DEFAULT_PLATFORM_MAX_LADDERS,
            max_zones: DEFAULT_PLATFORM_MAX_ZONES,
            max_links: DEFAULT_PLATFORM_MAX_LINKS,
            max_candidates: DEFAULT_PLATFORM_MAX_CANDIDATES,
            max_arc_ticks: DEFAULT_PLATFORM_MAX_ARC_TICKS,
            max_sweep_nodes: DEFAULT_PLATFORM_MAX_SWEEP_NODES,
        }
    }
}

/// Platformer baking settings embedded in [`BakeConfig`](crate::BakeConfig).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformBakeConfig {
    /// Movement and capsule profile.
    pub profile: PlatformProfile,
    /// Bounded interior sample count per walkable interval for candidate generation (`1..=64`).
    pub samples_per_interval: usize,
    /// Maximum retained validated links per ordered `(from_interval, to_interval)` pair (`1..=16`).
    pub max_links_per_pair: usize,
    /// Physics scale matching `Physics2DConfig::length_unit` (`1.0` for metres, `32.0` for pixels).
    pub length_unit: f32,
    /// Resource limits enforced before and during generation.
    pub limits: PlatformLimits,
}

impl PlatformBakeConfig {
    /// Create conservative defaults for `profile` with metre scale (`length_unit = 1.0`).
    pub fn new(profile: PlatformProfile) -> Self {
        Self { profile, samples_per_interval: 4, max_links_per_pair: 2, length_unit: 1.0, limits: PlatformLimits::default() }
    }

    /// Override `length_unit` (use `32.0` for pixel-scale physics worlds).
    pub fn with_length_unit(mut self, length_unit: f32) -> Self {
        self.length_unit = length_unit;
        self
    }

    /// Override interior sample density per interval (`1..=64`).
    pub fn with_samples_per_interval(mut self, samples: usize) -> Self {
        self.samples_per_interval = samples;
        self
    }

    /// Override maximum retained links per ordered `(from, to)` interval pair (`1..=16`).
    pub fn with_max_links_per_pair(mut self, max_links: usize) -> Self {
        self.max_links_per_pair = max_links;
        self
    }

    /// Override platformer resource limits.
    pub fn with_limits(mut self, limits: PlatformLimits) -> Self {
        self.limits = limits;
        self
    }
}

impl Default for PlatformBakeConfig {
    fn default() -> Self {
        Self::new(PlatformProfile::default_meters())
    }
}

/// Candidate supporting surface edge supplied to the platformer baker.
///
/// The baker clips away portions buried inside solids or lacking capsule/head clearance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformSurfaceInput {
    /// First endpoint in world coordinates.
    pub a: Vec2,
    /// Second endpoint in world coordinates.
    pub b: Vec2,
    /// Unit outward normal pointing toward the standing side.
    pub normal: Vec2,
    /// `true` when this edge belongs to a one-way platform.
    pub one_way: bool,
    /// Collider's rotated local `+Y` axis (used for one-way semantics matching `physics2d`).
    pub local_up: Vec2,
    /// Area identifier (`0..32`).
    pub area: u8,
    /// Stable source / platform support identifier.
    pub source_id: u64,
}

impl PlatformSurfaceInput {
    /// Build a solid candidate surface with normal computed perpendicular to `a -> b` pointing upward.
    pub fn solid(a: Vec2, b: Vec2, area: u8, source_id: u64) -> Self {
        let (left, right) = if a.x <= b.x { (a, b) } else { (b, a) };
        let d = right - left;
        let len = libm::sqrt(f64::from(d.x) * f64::from(d.x) + f64::from(d.y) * f64::from(d.y));
        let normal = if len > 0.0 { Vec2::new((-f64::from(d.y) / len) as f32, (f64::from(d.x) / len) as f32) } else { Vec2::ZERO };
        Self { a: left, b: right, normal, one_way: false, local_up: normal, area, source_id }
    }

    /// Build a one-way candidate surface with `local_up` defaulting to the upward edge normal.
    pub fn one_way(a: Vec2, b: Vec2, area: u8, source_id: u64) -> Self {
        let mut s = Self::solid(a, b, area, source_id);
        s.one_way = true;
        s
    }

    /// Override the rotated local `+Y` axis for a one-way surface.
    pub const fn with_local_up(mut self, local_up: Vec2) -> Self {
        self.local_up = local_up;
        self
    }
}

/// Solid obstacle geometry that blocks standing, stepping, jumping and dropping.
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformSolid {
    /// Solid polygon (convex polygons are used directly; simple concave polygons are triangulated).
    Polygon {
        /// Boundary vertices in any winding (optional repeated closing vertex is stripped).
        vertices: Vec<Vec2>,
        /// Area identifier (`0..32`).
        area: u8,
        /// Stable source identifier.
        source_id: u64,
    },
    /// Zero-thickness solid line segment (thin wall, thin ceiling or exposed edge).
    Segment {
        /// First endpoint in world coordinates.
        a: Vec2,
        /// Second endpoint in world coordinates.
        b: Vec2,
        /// Area identifier (`0..32`).
        area: u8,
        /// Stable source identifier.
        source_id: u64,
    },
}

impl PlatformSolid {
    /// Build an axis-aligned rectangular solid polygon `(x0, y0) -> (x1, y1)`.
    pub fn rect(x0: f32, y0: f32, x1: f32, y1: f32, area: u8, source_id: u64) -> Self {
        Self::Polygon { vertices: vec![Vec2::new(x0, y0), Vec2::new(x1, y0), Vec2::new(x1, y1), Vec2::new(x0, y1)], area, source_id }
    }

    /// Build a zero-thickness solid segment between `a` and `b`.
    pub const fn segment(a: Vec2, b: Vec2, area: u8, source_id: u64) -> Self {
        Self::Segment { a, b, area, source_id }
    }
}

/// Author-defined ladder zone matching design section 11.10.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformLadder {
    /// Stable ladder identifier (non-zero IDs must be unique).
    pub id: u64,
    /// Bottom anchor in world coordinates.
    pub bottom: Vec2,
    /// Top anchor in world coordinates (`top.y > bottom.y`).
    pub top: Vec2,
    /// Half-width of the climbing capsule clearance corridor (`>= 0`).
    pub half_width: f32,
    /// Allowed climb direction (`Forward` = bottom->top only, `Both` = up and down).
    pub direction: LinkDirection,
    /// Capability bits required to use this ladder.
    pub required_capabilities: u32,
}

/// Effect applied by an explicit [`PlatformZone`] matching design section 11.11.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlatformZoneEffect {
    /// Override area ID (`0..32`) for intervals inside this zone.
    Area(u8),
    /// Remove standing intervals inside this zone (always beats `Area`).
    Block,
    /// Require all listed capability bits on transitions entering or leaving the interval.
    RequireCapabilities(u32),
    /// Prefer taking off from intervals inside this zone.
    PreferredTakeoff,
    /// Forbid generated jumps and drop-throughs originating inside this zone.
    ForbiddenTakeoff,
    /// Prefer landing on intervals inside this zone.
    PreferredLanding,
    /// Forbid generated jumps and drops landing inside this zone.
    ForbiddenLanding,
    /// Forbid generated walk-off drops and drop-throughs originating inside this zone.
    NoDrop,
    /// Embed a ladder zone.
    Ladder(PlatformLadder),
    /// Opaque game-defined zone tag preserved in canonical input hashing.
    Custom(u32),
}

/// Axis-aligned author zone controlling platformer interval splitting, flags and rules.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformZone {
    /// Stable zone identifier (used as secondary tie-breaker after `priority`).
    pub id: u64,
    /// Minimum `(x, y)` corner in world coordinates.
    pub min: Vec2,
    /// Maximum `(x, y)` corner in world coordinates.
    pub max: Vec2,
    /// Overlap priority (higher wins; ties break by higher `id`).
    pub priority: i32,
    /// Effect applied to covered intervals.
    pub effect: PlatformZoneEffect,
}

/// Authored off-mesh link for platformer maps (jump pads, wall jumps, double jumps, teleports, etc.).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformLinkSpec {
    /// Shared link specification (`from`, `to`, `kind`, `initial_velocity`, `duration_ticks`, ...).
    pub spec: LinkSpec,
    /// When `true`, the baker validates the trajectory by fixed-step capsule replay;
    /// when `false`, the link is treated as game-controlled and emitted without physics checks.
    pub validated_physics: bool,
}

/// Optional world bounds clipping candidate surfaces and rejecting out-of-bounds intervals.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformBounds {
    /// Minimum `(x, y)` corner in world coordinates.
    pub min: Vec2,
    /// Maximum `(x, y)` corner in world coordinates.
    pub max: Vec2,
}

/// Raw authored or adapter-captured input for 2D platformer navigation generation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlatformInput {
    /// Candidate supporting edges (may be buried inside solids or blocked by ceilings).
    pub surfaces: Vec<PlatformSurfaceInput>,
    /// Solid obstacle polygons and zero-thickness segments.
    pub solids: Vec<PlatformSolid>,
    /// Explicit ladders.
    pub ladders: Vec<PlatformLadder>,
    /// Explicit zones controlling areas, blocking, capabilities and jump/drop rules.
    pub zones: Vec<PlatformZone>,
    /// Explicit author links (physical or game-controlled).
    pub links: Vec<PlatformLinkSpec>,
    /// Optional clipping rectangle enclosing valid standing positions.
    pub bounds: Option<PlatformBounds>,
}

/// Detailed validation error returned for malformed platformer profile, settings or input data.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PlatformInputError {
    /// `radius` is non-finite or `<= 0`.
    #[error("platformer radius must be finite and > 0")]
    InvalidRadius,
    /// `height` is non-finite or `< 2 * radius`.
    #[error("platformer height must be finite and >= 2 * radius")]
    InvalidHeight,
    /// `max_walk_speed` is non-finite or `< 0`.
    #[error("platformer max_walk_speed must be finite and >= 0")]
    InvalidWalkSpeed,
    /// `max_air_speed` is non-finite or `< 0`.
    #[error("platformer max_air_speed must be finite and >= 0")]
    InvalidAirSpeed,
    /// `jump_height` is non-finite or `< 0`.
    #[error("platformer jump_height must be finite and >= 0")]
    InvalidJumpHeight,
    /// `gravity` is non-finite or `<= 0`.
    #[error("platformer gravity must be finite and > 0")]
    InvalidGravity,
    /// `safe_fall` is non-finite or `< 0`.
    #[error("platformer safe_fall must be finite and >= 0")]
    InvalidSafeFall,
    /// `max_step` is non-finite or `< 0`.
    #[error("platformer max_step must be finite and >= 0")]
    InvalidMaxStep,
    /// `min_step_width` is non-finite or `< 0`.
    #[error("platformer min_step_width must be finite and >= 0")]
    InvalidMinStepWidth,
    /// `max_slope_radians` is non-finite or outside `[0, PI / 2)`.
    #[error("platformer max_slope_radians must be finite and in [0, PI/2)")]
    InvalidMaxSlope,
    /// `skin` is non-finite or `< 0`.
    #[error("platformer skin must be finite and >= 0")]
    InvalidSkin,
    /// `fixed_dt` is non-finite or outside `[1/1000, 0.25]`.
    #[error("platformer fixed_dt must be finite and in [0.001, 0.25]")]
    InvalidFixedDt,
    /// `ladder_speed` is non-finite or `< 0`.
    #[error("platformer ladder_speed must be finite and >= 0")]
    InvalidLadderSpeed,
    /// `length_unit` is non-finite or `<= 0`.
    #[error("platformer length_unit must be finite and > 0")]
    InvalidLengthUnit,
    /// `samples_per_interval` is outside `1..=64`.
    #[error("platformer samples_per_interval must be in 1..=64")]
    InvalidSampling,
    /// `max_links_per_pair` is outside `1..=16`.
    #[error("platformer max_links_per_pair must be in 1..=16")]
    InvalidLinksPerPair,
    /// One or more [`PlatformLimits`] entries are zero.
    #[error("invalid platformer limits: {reason}")]
    InvalidLimits { reason: &'static str },
    /// A coordinate or vector field is `NaN` or infinite.
    #[error("non-finite coordinate in {kind} #{index}")]
    NonFiniteCoord { kind: &'static str, index: usize },
    /// A coordinate falls outside `[-MAX_COORD_Q, MAX_COORD_Q]` after quantization.
    #[error("coordinate out of quantized range in {kind} #{index}")]
    CoordOutOfRange { kind: &'static str, index: usize },
    /// A surface has identical endpoints or zero length.
    #[error("degenerate platform surface #{index}")]
    DegenerateSurface { index: usize },
    /// A surface normal or `local_up` vector is zero-length or non-finite.
    #[error("invalid normal or local_up in platform surface #{index}")]
    InvalidNormal { index: usize },
    /// A solid polygon/segment collapsed, has fewer than 3 distinct vertices, or has zero area.
    #[error("degenerate solid #{index}")]
    DegenerateSolid { index: usize },
    /// A solid polygon self-intersects.
    #[error("self-intersecting solid polygon #{index}")]
    SelfIntersectingSolid { index: usize },
    /// A ladder definition is malformed.
    #[error("invalid ladder #{index}: {reason}")]
    InvalidLadder { index: usize, reason: &'static str },
    /// A zone definition is malformed.
    #[error("invalid zone #{index}: {reason}")]
    InvalidZone { index: usize, reason: &'static str },
    /// `bounds` has non-finite coordinates or `min >= max`.
    #[error("invalid platformer bounds")]
    InvalidBounds,
    /// An area ID lies outside `0..32`.
    #[error("invalid area id {area} (expected 0..32)")]
    InvalidArea { area: u8 },
    /// An authored link is malformed.
    #[error("invalid authored platform link #{index}: {reason}")]
    InvalidLink { index: usize, reason: &'static str },
    /// Two records share the same non-zero persistent ID.
    #[error("duplicate non-zero {kind} id {id}")]
    DuplicateId { kind: &'static str, id: u64 },
    /// A count, candidate, tick or vertex cap was exceeded.
    #[error("platformer limit exceeded ({what}: {value} > {limit})")]
    LimitExceeded { what: &'static str, value: u64, limit: u64 },
    /// Checked integer arithmetic overflowed.
    #[error("integer overflow while processing platformer input ({what})")]
    Overflow { what: &'static str },
}
