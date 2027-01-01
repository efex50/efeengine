//! Input, settings, normalized triangle records and deterministic integer math helpers for
//! 3D ground navigation baking (WP6).

use std::sync::Arc;

use efeengine_core::math::Vec3;

use crate::bake::ground3d::math::deterministic_slope_thresholds;
use crate::bake::types::{BakeError, BakeLimits, GroundInputError, action_kind_code, action_kind_from_code, normalize_f32_bits};
use crate::config::AgentProfile;
use crate::graph::region::{LinkDirection, LinkSpec};
use crate::units::{AabbQ, MAX_COORD_Q, NavBounds, NavExtent, NavMode, NavPoint, QPoint, Quantizer};

/// Default horizontal cell size in world units (matches design section 8.1).
pub const DEFAULT_GROUND_CELL_SIZE: f32 = 0.125;
/// Default vertical cell height in world units (matches design section 8.1).
pub const DEFAULT_GROUND_CELL_HEIGHT: f32 = 0.03125;
/// Default tile interior side length in cells (matches design section 8.1).
pub const DEFAULT_GROUND_TILE_CELLS: u16 = 64;
/// Default maximum merged solid spans allowed per column.
pub const DEFAULT_GROUND_MAX_SPANS_PER_COLUMN: u16 = 64;
/// Default maximum surface height deviation when merging sloped/curved cells (in world units).
pub const DEFAULT_GROUND_DETAIL_MAX_ERROR: f32 = 0.0625;

/// Semantic role controlling whether a source triangle can support an agent or only block space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SurfaceRole {
    /// Classify walkability from the true triangle normal and `max_slope_radians`.
    #[default]
    Automatic,
    /// Explicitly eligible for walking when normal and slope checks pass.
    Walkable,
    /// Always non-walkable solid geometry (still blocks headroom, walls and step clearance).
    Obstacle,
    /// Completely ignored during baking (does not support or block).
    Excluded,
}

impl SurfaceRole {
    /// Stable byte representation used for canonical sorting and hashing.
    pub const fn code(self) -> u8 {
        match self {
            Self::Automatic => 0,
            Self::Walkable => 1,
            Self::Obstacle => 2,
            Self::Excluded => 3,
        }
    }
}

/// Per-triangle source flags controlling winding interpretation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceFlags(pub u8);

impl SourceFlags {
    /// Standard single-sided CCW outward winding (`+Y` up is walkable).
    pub const NONE: Self = Self(0);
    /// Treat both sides of the triangle as solid / potentially upward-facing.
    pub const TWO_SIDED: Self = Self(1);

    /// Returns `true` when all bits in `other` are set.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

/// Renderer-independent 3D source triangle in right-handed `+Y`-up world coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Triangle3 {
    /// First vertex position.
    pub a: Vec3,
    /// Second vertex position.
    pub b: Vec3,
    /// Third vertex position.
    pub c: Vec3,
    /// Navigation area ID (`0..32`).
    pub area: u8,
    /// Walkability role of this triangle.
    pub role: SurfaceRole,
    /// Additional flags (e.g. [`SourceFlags::TWO_SIDED`]).
    pub flags: SourceFlags,
    /// Stable source identifier included in canonical hashing.
    pub source_id: u64,
}

impl Triangle3 {
    /// Construct an automatic single-sided CCW triangle.
    pub const fn new(a: Vec3, b: Vec3, c: Vec3, area: u8, source_id: u64) -> Self {
        Self { a, b, c, area, role: SurfaceRole::Automatic, flags: SourceFlags::NONE, source_id }
    }

    /// Override the [`SurfaceRole`].
    pub const fn with_role(mut self, role: SurfaceRole) -> Self {
        self.role = role;
        self
    }

    /// Override [`SourceFlags`].
    pub const fn with_flags(mut self, flags: SourceFlags) -> Self {
        self.flags = flags;
        self
    }

    /// Mark this triangle as two-sided.
    pub const fn two_sided(mut self) -> Self {
        self.flags = SourceFlags(self.flags.0 | SourceFlags::TWO_SIDED.0);
        self
    }
}

/// Physical profile and voxelization settings for 3D ground generation (design section 8.1).
///
/// What the baked mesh promises for every point of every polygon (cell = `cell_size`):
///
/// - Height: a walkable source surface lies within one cell sideways and within
///   `detail_max_error + cell_height` up or down.
/// - Body clearance: somewhere between that height and the lift below, a capsule of `radius + skin`
///   and `height + 2 * skin` stands there without touching the source geometry. Moving between two
///   neighboring cells is swept clear too.
/// - Lift: on stairs the capsule rests at most `max_step + cell_size` above the polygon (on slopes
///   additionally what the slope makes a capsule rise).
/// - Ledges: there is no ledge closer than `radius + skin`; a crack of at most one `radius` is not a
///   ledge. The other way round, ground closer than `radius + skin + 2 * sqrt(2) * cell_size` to a
///   wall or ledge may be missing (see [`BakedMap::max_clearance_loss`](crate::BakedMap)).
/// - Ceilings: a place is kept when the free height is at least `height + 2 * skin + cell_height`
///   plus what floor and ceiling rise inside their cells (top and bottom capsule skin).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundBakeSettings {
    /// Physical agent dimensions, step limits, slope limit and collision skin.
    pub profile: AgentProfile,
    /// Horizontal voxel side length in world units (`> 0`).
    pub cell_size: f32,
    /// Vertical quantization step in world units (`> 0`).
    pub cell_height: f32,
    /// Interior tile side length in cells (`0` for single untiled mesh, else `>= 1`).
    pub tile_cells: u16,
    /// Maximum merged solid spans allowed in a single column (`1..=64`).
    pub max_spans_per_column: u16,
    /// Minimum connected walkable cell count required to keep an island (`0` keeps all platforms).
    pub min_region_cells: u32,
    /// Maximum corners permitted per emitted convex polygon (`3..=8`).
    pub max_vertices_per_region: u8,
    /// Filter enclosed walkable islands trapped inside closed outward-facing solid boxes.
    pub filter_hollow_islands: bool,
    /// Maximum allowed vertical deviation when merging adjacent cells on slopes/stairs (`>= 0`).
    pub detail_max_error: f32,
}

impl GroundBakeSettings {
    /// Create settings for `profile` using the design defaults (`cs = 0.125`, `ch = 0.03125`, `tile_cells = 64`).
    pub const fn new(profile: AgentProfile) -> Self {
        Self {
            profile,
            cell_size: DEFAULT_GROUND_CELL_SIZE,
            cell_height: DEFAULT_GROUND_CELL_HEIGHT,
            tile_cells: DEFAULT_GROUND_TILE_CELLS,
            max_spans_per_column: DEFAULT_GROUND_MAX_SPANS_PER_COLUMN,
            min_region_cells: 0,
            max_vertices_per_region: 8,
            filter_hollow_islands: true,
            detail_max_error: DEFAULT_GROUND_DETAIL_MAX_ERROR,
        }
    }

    /// Create settings using [`AgentProfile::ground_default`].
    pub fn indoor_default() -> Self {
        Self::new(AgentProfile::ground_default())
    }

    /// Set horizontal cell size and vertical cell height.
    pub const fn with_cell_sizes(mut self, cell_size: f32, cell_height: f32) -> Self {
        self.cell_size = cell_size;
        self.cell_height = cell_height;
        self
    }

    /// Set interior tile size in cells (`0` disables tiling).
    pub const fn with_tile_cells(mut self, tile_cells: u16) -> Self {
        self.tile_cells = tile_cells;
        self
    }

    /// Set minimum island size in cells (`0` keeps small platforms).
    pub const fn with_min_region_cells(mut self, min_region_cells: u32) -> Self {
        self.min_region_cells = min_region_cells;
        self
    }

    /// Set maximum allowed vertical height deviation when merging sloped/stepped cells.
    pub const fn with_detail_max_error(mut self, detail_max_error: f32) -> Self {
        self.detail_max_error = detail_max_error;
        self
    }

    /// Enable or disable filtering of islands trapped inside closed outward-facing solids.
    pub const fn with_filter_hollow_islands(mut self, filter: bool) -> Self {
        self.filter_hollow_islands = filter;
        self
    }

    /// Set maximum vertices per emitted convex polygon (`3..=8`).
    pub const fn with_max_vertices_per_region(mut self, max_verts: u8) -> Self {
        self.max_vertices_per_region = max_verts;
        self
    }
}

impl Default for GroundBakeSettings {
    fn default() -> Self {
        Self::indoor_default()
    }
}

/// Raw authored input for 3D ground navigation map generation.
///
/// See [`GroundBakeSettings`] for what the baked mesh guarantees about these triangles. A closed
/// solid with outward faces keeps no floor inside: a floor area is removed when all of it is inside,
/// every side of it meets solid matter and some side meets a wall from behind. Faces outside
/// `bounds` are not part of the input.
#[derive(Clone, Debug, PartialEq)]
pub struct GroundInput {
    /// Source triangles with area IDs, roles and winding flags.
    pub triangles: Vec<Triangle3>,
    /// Optional explicit world-space bounding box limiting the baked domain.
    pub bounds: Option<NavBounds>,
    /// Physical agent profile and voxelization settings.
    pub settings: GroundBakeSettings,
    /// Optional explicit off-mesh links snapped onto the generated 3D regions.
    pub links: Vec<LinkSpec>,
}

impl GroundInput {
    /// Construct a ground input from triangles and settings.
    pub fn new(triangles: Vec<Triangle3>, settings: GroundBakeSettings) -> Self {
        Self { triangles, bounds: None, settings, links: Vec::new() }
    }

    /// Restrict the baked domain to explicit world-space `bounds`.
    pub fn with_bounds(mut self, bounds: NavBounds) -> Self {
        self.bounds = Some(bounds);
        self
    }

    /// Attach authored off-mesh links to snap onto the baked mesh.
    pub fn with_links(mut self, links: Vec<LinkSpec>) -> Self {
        self.links = links;
        self
    }
}

/// Normalized integer baking settings derived strictly once from [`GroundBakeSettings`] and [`Quantizer`].
///
/// After this step, all generation uses integer arithmetic only so native and `wasm32` emit
/// identical bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroundSettingsQ {
    /// Quantized upward agent radius in quanta.
    pub radius_q: i64,
    /// Quantized upward skin margin in quanta.
    pub skin_q: i64,
    /// Total conservative horizontal radius `ceil((radius + skin) * qpu)` in quanta.
    pub total_radius_q: i64,
    /// Quantized upward agent height in quanta.
    pub height_q: i64,
    /// Total conservative vertical clearance `ceil((height + 2 * skin) / cell_height) * cell_height_q`.
    pub clearance_q: i64,
    /// Effective step climb height `floor(max_step / cell_height) * cell_height_q`.
    pub climb_q: i64,
    /// Quantized upward minimum step tread depth in quanta.
    pub min_step_width_q: i64,
    /// Effective maximum drop height `floor(max_drop / cell_height) * cell_height_q`.
    pub drop_q: i64,
    /// Horizontal voxel side length in quanta (`>= 1`).
    pub cell_size_q: i32,
    /// Vertical quantization step in quanta (`>= 1`).
    pub cell_height_q: i32,
    /// Effective radius erosion distance in cells (`ceil((radius + skin) / cell_size)`).
    pub radius_cells: u32,
    /// Effective clearance height in vertical cells (`ceil((height + 2 * skin) / cell_height)`).
    pub clearance_cells: u32,
    /// Effective climb height in vertical cells (`floor(max_step / cell_height)`).
    pub climb_cells: u32,
    /// Effective minimum step tread width in horizontal cells (`ceil(min_step_width / cell_size)`).
    pub step_width_cells: u32,
    /// `floor(cos(max_slope_radians)^2 * 2^60)` computed without platform libm.
    pub cos_max_slope_sq_q60: u64,
    /// `floor(tan(max_slope_radians) * 2^30)` computed without platform libm.
    pub tan_max_slope_q30: u64,
    /// Normalized IEEE-754 bits of `max_slope_radians` (for profile round-tripping and hashing).
    pub max_slope_radians_bits: u32,
    /// Interior tile side length in cells (`0` for untiled single-tile mode).
    pub tile_cells: u16,
    /// Maximum merged solid spans allowed per column.
    pub max_spans_per_column: u16,
    /// Minimum connected walkable cell count required to keep an island (`0` keeps all).
    pub min_region_cells: u32,
    /// Maximum corners permitted per emitted convex polygon (`3..=8`).
    pub max_vertices_per_region: u8,
    /// Whether enclosed outward-facing solid-box interior islands are removed.
    pub filter_hollow_islands: bool,
    /// Maximum allowed vertical deviation in quanta when merging cells into quads.
    pub detail_max_error_q: i32,
    /// Normalized IEEE-754 bits of the documented conservative horizontal clearance-loss bound.
    pub max_clearance_loss_bits: u32,
}

impl GroundSettingsQ {
    /// Validate and quantize 3D ground settings conservatively without platform-dependent math.
    pub fn from_settings(cfg: GroundBakeSettings, quantizer: Quantizer) -> Result<Self, BakeError> {
        cfg.profile.validate(NavMode::Ground3D).map_err(|_| BakeError::InvalidConfig { reason: "invalid ground3d agent profile" })?;
        if !cfg.cell_size.is_finite() || cfg.cell_size <= 0.0 {
            return Err(BakeError::InvalidConfig { reason: "cell_size must be finite and > 0" });
        }
        if !cfg.cell_height.is_finite() || cfg.cell_height <= 0.0 {
            return Err(BakeError::InvalidConfig { reason: "cell_height must be finite and > 0" });
        }
        if !(1..=DEFAULT_GROUND_MAX_SPANS_PER_COLUMN).contains(&cfg.max_spans_per_column) {
            return Err(BakeError::InvalidConfig { reason: "max_spans_per_column must be in 1..=64" });
        }
        if !(3..=8).contains(&cfg.max_vertices_per_region) {
            return Err(BakeError::InvalidConfig { reason: "max_vertices_per_region must be in 3..=8" });
        }
        if !cfg.detail_max_error.is_finite() || cfg.detail_max_error < 0.0 {
            return Err(BakeError::InvalidConfig { reason: "detail_max_error must be finite and >= 0" });
        }

        let qpu = f64::from(quantizer.quanta_per_unit());
        let max_q_f = f64::from(MAX_COORD_Q);

        let raw_cs = (f64::from(cfg.cell_size) * qpu).floor();
        if !raw_cs.is_finite() || raw_cs < 1.0 {
            return Err(BakeError::InvalidConfig { reason: "cell_size is smaller than one quantum" });
        }
        if raw_cs > max_q_f {
            return Err(BakeError::InvalidConfig { reason: "cell_size exceeds quantized coordinate range" });
        }
        // Offsets inside a cell are stored as `u16`.
        if raw_cs > f64::from(u16::MAX) {
            return Err(BakeError::InvalidConfig { reason: "cell_size exceeds 65535 quanta" });
        }
        let cell_size_q = raw_cs as i32;

        let raw_ch = (f64::from(cfg.cell_height) * qpu).floor();
        if !raw_ch.is_finite() || raw_ch < 1.0 {
            return Err(BakeError::InvalidConfig { reason: "cell_height is smaller than one quantum" });
        }
        if raw_ch > max_q_f {
            return Err(BakeError::InvalidConfig { reason: "cell_height exceeds quantized coordinate range" });
        }
        let cell_height_q = raw_ch as i32;

        let p = cfg.profile;
        let max_span_f = max_q_f * 2.0;
        let check_q = |val: f64, what: &'static str, round_up: bool| -> Result<i64, BakeError> {
            let scaled = val * qpu;
            if !scaled.is_finite() || scaled < 0.0 || scaled > max_span_f {
                return Err(BakeError::Limit { what, value: u64::MAX, limit: max_span_f as u64 });
            }
            let r = if round_up { scaled.ceil() } else { scaled.floor() };
            Ok(r as i64)
        };

        let radius_q = check_q(f64::from(p.radius), "radius_q", true)?;
        let skin_q = check_q(f64::from(p.skin), "skin_q", true)?;
        let total_radius_q = radius_q + skin_q;
        let height_q = check_q(f64::from(p.height), "height_q", true)?.max(2 * radius_q);
        // Skin applies both under the feet and above the head in `KinematicCharacterController`.
        let height_plus_skin_q = height_q + 2 * skin_q;
        for (what, value) in [("total_radius_q", total_radius_q), ("height_plus_skin_q", height_plus_skin_q)] {
            let limit = i64::from(MAX_COORD_Q) * 2;
            if value > limit {
                return Err(BakeError::Limit { what, value: value as u64, limit: limit as u64 });
            }
        }
        let max_step_q = check_q(f64::from(p.max_step), "max_step_q", false)?;
        let min_step_width_q = check_q(f64::from(p.min_step_width), "min_step_width_q", true)?;
        let max_drop_q = check_q(f64::from(p.max_drop), "max_drop_q", false)?;

        let cs_i64 = i64::from(cell_size_q);
        let ch_i64 = i64::from(cell_height_q);
        let clearance_cells_i64 = ceil_div_i64(height_plus_skin_q, ch_i64);
        let radius_cells_i64 = ceil_div_i64(total_radius_q, cs_i64);
        let climb_cells_i64 = max_step_q / ch_i64;
        let drop_cells_i64 = max_drop_q / ch_i64;
        let step_width_cells_i64 = if min_step_width_q == 0 { 0 } else { ceil_div_i64(min_step_width_q, cs_i64) };

        let to_u32 = |v: i64, what: &'static str| -> Result<u32, BakeError> {
            u32::try_from(v).map_err(|_| BakeError::Limit { what, value: v.max(0) as u64, limit: u64::from(u32::MAX) })
        };
        let clearance_cells = to_u32(clearance_cells_i64, "clearance_cells")?;
        let radius_cells = to_u32(radius_cells_i64, "radius_cells")?;
        let climb_cells = to_u32(climb_cells_i64, "climb_cells")?;
        let step_width_cells = to_u32(step_width_cells_i64, "step_width_cells")?;

        let clearance_q = clearance_cells_i64.checked_mul(ch_i64).ok_or(GroundInputError::Overflow { what: "clearance_q" })?;
        let climb_q = climb_cells_i64.checked_mul(ch_i64).ok_or(GroundInputError::Overflow { what: "climb_q" })?;
        let drop_q = drop_cells_i64.checked_mul(ch_i64).ok_or(GroundInputError::Overflow { what: "drop_q" })?;

        let raw_detail = (f64::from(cfg.detail_max_error) * qpu).floor();
        let detail_max_error_q = if raw_detail > max_q_f { MAX_COORD_Q } else { raw_detail as i32 };

        let (cos_max_slope_sq_q60, tan_max_slope_q30) = deterministic_slope_thresholds(f64::from(p.max_slope_radians));

        let loss = ((cell_size_q as f64) * (2.0 * std::f64::consts::SQRT_2) + 1.0) / qpu;
        let max_clearance_loss_bits = normalize_f32_bits(loss as f32);

        Ok(Self {
            radius_q,
            skin_q,
            total_radius_q,
            height_q,
            clearance_q,
            climb_q,
            min_step_width_q,
            drop_q,
            cell_size_q,
            cell_height_q,
            radius_cells,
            clearance_cells,
            climb_cells,
            step_width_cells,
            cos_max_slope_sq_q60,
            tan_max_slope_q30,
            max_slope_radians_bits: normalize_f32_bits(p.max_slope_radians),
            tile_cells: cfg.tile_cells,
            max_spans_per_column: cfg.max_spans_per_column,
            min_region_cells: cfg.min_region_cells,
            max_vertices_per_region: cfg.max_vertices_per_region,
            filter_hollow_islands: cfg.filter_hollow_islands,
            detail_max_error_q,
            max_clearance_loss_bits,
        })
    }

    /// Reconstruct the effective [`AgentProfile`] stored on the emitted [`NavMesh`](crate::NavMesh).
    pub fn to_profile(self, quantizer: Quantizer) -> AgentProfile {
        let inv = 1.0 / f64::from(quantizer.quanta_per_unit());
        AgentProfile {
            radius: (self.radius_q as f64 * inv) as f32,
            height: (self.height_q as f64 * inv) as f32,
            max_step: (self.climb_q as f64 * inv) as f32,
            min_step_width: (self.min_step_width_q as f64 * inv) as f32,
            max_slope_radians: f32::from_bits(self.max_slope_radians_bits),
            max_drop: (self.drop_q as f64 * inv) as f32,
            skin: (self.skin_q as f64 * inv) as f32,
        }
    }

    /// Conservative upper bound on lost horizontal clearance beyond `radius + skin` in world units:
    /// `2 * sqrt(2) * cell_size` (the diagonals of the agent's cell and of the obstacle's cell) plus
    /// one quantum.
    pub fn max_clearance_loss(self) -> f32 {
        f32::from_bits(self.max_clearance_loss_bits)
    }

    /// Maximum horizontal cell-to-cell vertical change allowed along a continuous walkable slope.
    pub const fn max_slope_dy_per_cell_q(self) -> i64 {
        ((self.cell_size_q as i128 * self.tan_max_slope_q30 as i128) >> 30) as i64
    }
}

/// Validated, quantized triangle ordered canonically for deterministic rasterization and hashing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NormalizedTri {
    /// First quantized vertex (lexicographically ordered for vertex-rotation invariance).
    pub a: QPoint,
    /// Second quantized vertex (preserving original winding with `a`, `c`).
    pub b: QPoint,
    /// Third quantized vertex (preserving original winding with `a`, `b`).
    pub c: QPoint,
    /// Area identifier (`0..32`).
    pub area: u8,
    /// Surface role byte code.
    pub role: u8,
    /// Source flags bitmask.
    pub flags: u8,
    /// Whether this triangle is eligible to generate walkable spans after slope and role checks.
    pub walkable: bool,
    /// Stable source identifier.
    pub source_id: u64,
}

impl NormalizedTri {
    /// Exact integer cross product `(b - a) × (c - a)` in `i128` (zero overflow for `±2^28`).
    pub const fn normal_i128(self) -> (i128, i128, i128) {
        let e1x = self.b.x as i128 - self.a.x as i128;
        let e1y = self.b.y as i128 - self.a.y as i128;
        let e1z = self.b.z as i128 - self.a.z as i128;
        let e2x = self.c.x as i128 - self.a.x as i128;
        let e2y = self.c.y as i128 - self.a.y as i128;
        let e2z = self.c.z as i128 - self.a.z as i128;
        (e1y * e2z - e1z * e2y, e1z * e2x - e1x * e2z, e1x * e2y - e1y * e2x)
    }

    /// Returns `true` when this triangle has the [`SourceFlags::TWO_SIDED`] bit set.
    pub const fn is_two_sided(self) -> bool {
        (self.flags & SourceFlags::TWO_SIDED.0) != 0
    }

    /// Quantized axis-aligned bounds of the triangle.
    pub fn bounds(self) -> AabbQ {
        AabbQ {
            min: QPoint::new(
                self.a.x.min(self.b.x).min(self.c.x),
                self.a.y.min(self.b.y).min(self.c.y),
                self.a.z.min(self.b.z).min(self.c.z),
            ),
            max: QPoint::new(
                self.a.x.max(self.b.x).max(self.c.x),
                self.a.y.max(self.b.y).max(self.c.y),
                self.a.z.max(self.b.z).max(self.c.z),
            ),
        }
    }
}

/// Immutable normalized 3D off-mesh link record supporting full 3D initial velocity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NormalizedLink3D {
    /// Persistent authored link identifier (`0` if unassigned).
    pub id: u64,
    /// Quantized 3D takeoff point.
    pub from: QPoint,
    /// Quantized 3D landing point.
    pub to: QPoint,
    /// Canonical direction byte (`0 = Forward`, `1 = Both`).
    pub direction: u8,
    /// Canonical action kind byte (`0..=8`).
    pub kind_code: u8,
    /// Area ID (`0..32`).
    pub area: u8,
    /// Explicit traversal cost.
    pub traversal_cost: u64,
    /// Required capability bitmask.
    pub required_capabilities: u32,
    /// Normalized IEEE-754 bits of optional initial 3D velocity.
    pub initial_velocity_bits: Option<[u32; 3]>,
    /// Expected duration in fixed simulation ticks.
    pub duration_ticks: u32,
    /// Opaque game tag.
    pub user_tag: u32,
    /// Quantized upward horizontal snap extent.
    pub snap_horizontal_q: i64,
    /// Quantized upward vertical `up` snap extent.
    pub snap_up_q: i64,
    /// Quantized upward vertical `down` snap extent.
    pub snap_down_q: i64,
    /// Whether this link starts enabled.
    pub enabled: bool,
}

impl NormalizedLink3D {
    /// Convert back to a [`LinkSpec`] using `quantizer`.
    pub fn to_link_spec(&self, quantizer: Quantizer) -> LinkSpec {
        let direction = if self.direction == 0 { LinkDirection::Forward } else { LinkDirection::Both };
        let initial_velocity =
            self.initial_velocity_bits.map(|[x, y, z]| NavPoint::Three(Vec3::new(f32::from_bits(x), f32::from_bits(y), f32::from_bits(z))));
        let inv = 1.0 / f64::from(quantizer.quanta_per_unit());
        let snap_extent = NavExtent {
            horizontal: (self.snap_horizontal_q as f64 * inv) as f32,
            up: (self.snap_up_q as f64 * inv) as f32,
            down: (self.snap_down_q as f64 * inv) as f32,
        };
        LinkSpec {
            id: self.id,
            from: quantizer.dequantize_point(NavMode::Ground3D, self.from),
            to: quantizer.dequantize_point(NavMode::Ground3D, self.to),
            snap_extent,
            direction,
            kind: action_kind_from_code(self.kind_code),
            required_capabilities: self.required_capabilities,
            area: self.area,
            traversal_cost: self.traversal_cost,
            user_tag: self.user_tag,
            enabled: self.enabled,
            initial_velocity,
            duration_ticks: self.duration_ticks,
        }
    }

    /// Normalize a 3D [`LinkSpec`], validating finiteness, mode, area and quantized range.
    pub fn from_link_spec(link_index: usize, link: &LinkSpec, quantizer: Quantizer) -> Result<Self, BakeError> {
        let err = |reason| BakeError::InvalidGroundInput(GroundInputError::InvalidLink { link_index, reason });
        if !link.from.matches_mode(NavMode::Ground3D) || !link.to.matches_mode(NavMode::Ground3D) {
            return Err(err("link endpoints must be 3D positions"));
        }
        if !link.from.is_finite() || !link.to.is_finite() {
            return Err(err("link endpoints must be finite"));
        }
        if usize::from(link.area) >= crate::units::MAX_AREAS {
            return Err(err("link area id out of range 0..32"));
        }
        if link.snap_extent.validate().is_err() {
            return Err(err("invalid link snap extent"));
        }
        let from = quantizer.quantize_point(NavMode::Ground3D, link.from).map_err(|_| err("link start out of quantized range"))?;
        let to = quantizer.quantize_point(NavMode::Ground3D, link.to).map_err(|_| err("link end out of quantized range"))?;
        let initial_velocity_bits = match link.initial_velocity {
            None => None,
            Some(NavPoint::Three(v)) if v.is_finite() => Some([normalize_f32_bits(v.x), normalize_f32_bits(v.y), normalize_f32_bits(v.z)]),
            Some(_) => return Err(err("link initial velocity must be finite 3D vector")),
        };
        let qpu = f64::from(quantizer.quanta_per_unit());
        let max_q = f64::from(MAX_COORD_Q) * 2.0;
        let q_ext = |v: f32| -> Result<i64, BakeError> {
            let s = (f64::from(v) * qpu).ceil();
            if !s.is_finite() || s < 0.0 || s > max_q {
                return Err(err("link snap extent exceeds quantized range"));
            }
            Ok(s as i64)
        };
        Ok(Self {
            id: link.id,
            from,
            to,
            direction: u8::from(matches!(link.direction, LinkDirection::Both)),
            kind_code: action_kind_code(link.kind),
            area: link.area,
            traversal_cost: link.traversal_cost,
            required_capabilities: link.required_capabilities,
            initial_velocity_bits,
            duration_ticks: link.duration_ticks,
            user_tag: link.user_tag,
            snap_horizontal_q: q_ext(link.snap_extent.horizontal)?,
            snap_up_q: q_ext(link.snap_extent.up)?,
            snap_down_q: q_ext(link.snap_extent.down)?,
            enabled: link.enabled,
        })
    }
}

/// Immutable, validated, canonically ordered and hashed 3D ground source snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct NormalizedGround3D {
    pub(crate) quantizer: Quantizer,
    pub(crate) settings: GroundSettingsQ,
    pub(crate) explicit_bounds: Option<AabbQ>,
    pub(crate) triangles: Vec<NormalizedTri>,
    pub(crate) links: Vec<NormalizedLink3D>,
    pub(crate) degenerate_dropped: u64,
    pub(crate) excluded_dropped: u64,
    pub(crate) bounds_clipped_dropped: u64,
    pub(crate) input_hash: [u8; 32],
}

impl NormalizedGround3D {
    /// Validate, normalize and canonically hash a [`GroundInput`] synchronously using the same
    /// validation state machine as cooperative [`BakeJob`](crate::BakeJob) execution.
    pub fn new(input: &GroundInput, quantizer: Quantizer, limits: BakeLimits) -> Result<Arc<Self>, BakeError> {
        let mut normalized = crate::bake::ground3d::validate::normalize_ground3d_blocking(input, quantizer, limits)?;
        normalized.input_hash = crate::bake::ground3d::hash::hash_normalized_ground3d(&normalized);
        Ok(Arc::new(normalized))
    }

    /// Coordinate quantizer used during normalization.
    pub const fn quantizer(&self) -> Quantizer {
        self.quantizer
    }

    /// Normalized integer baking settings.
    pub const fn settings(&self) -> GroundSettingsQ {
        self.settings
    }

    /// Optional explicit quantized domain bounds.
    pub const fn explicit_bounds(&self) -> Option<AabbQ> {
        self.explicit_bounds
    }

    /// Canonically sorted non-degenerate included triangles.
    pub fn triangles(&self) -> &[NormalizedTri] {
        &self.triangles
    }

    /// Canonically sorted authored off-mesh links.
    pub fn links(&self) -> &[NormalizedLink3D] {
        &self.links
    }

    /// Count of degenerate triangles removed during normalization.
    pub const fn degenerate_dropped(&self) -> u64 {
        self.degenerate_dropped
    }

    /// Count of triangles excluded via [`SurfaceRole::Excluded`].
    pub const fn excluded_dropped(&self) -> u64 {
        self.excluded_dropped
    }

    /// Count of triangles wholly outside explicit `bounds`.
    pub const fn bounds_clipped_dropped(&self) -> u64 {
        self.bounds_clipped_dropped
    }

    /// Domain-separated BLAKE3 hash of the canonical input and settings.
    pub const fn input_hash(&self) -> [u8; 32] {
        self.input_hash
    }

    /// Approximate heap footprint in bytes for scratch-limit accounting.
    pub fn memory_bytes_estimate(&self) -> u64 {
        (self.triangles.capacity() as u64).saturating_mul(std::mem::size_of::<NormalizedTri>() as u64)
            + (self.links.capacity() as u64).saturating_mul(std::mem::size_of::<NormalizedLink3D>() as u64)
    }
}

pub use crate::bake::ground3d::math::{ceil_div_i64, div_ceil_i128, div_floor_i128, mul_u128_wide, normal_passes_slope};
