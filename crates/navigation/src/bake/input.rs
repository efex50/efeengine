//! Source inputs and immutable normalized representations for navigation baking.

use std::sync::Arc;

use efeengine_core::math::Vec2;

use crate::bake::platformer::{NormalizedPlatform2D, PlatformInput};
use crate::bake::types::{BakeError, BakeLimits, TopDownBakeConfig, TopDownSettingsQ};
use crate::graph::region::{ActionKind, LinkDirection, LinkSpec};
use crate::units::{NavExtent, NavMode, NavPoint, QPoint, Quantizer};

/// Authored 2D polygon with an outer ring, optional holes, area ID and stable source ID.
#[derive(Clone, Debug, PartialEq)]
pub struct Polygon2 {
    /// Outer boundary vertices (any winding; optional repeated closing vertex is stripped).
    pub outer: Vec<Vec2>,
    /// Excluded interior hole rings (must lie strictly inside `outer` and stay disjoint).
    pub holes: Vec<Vec<Vec2>>,
    /// Area identifier in `0..32`.
    pub area: u8,
    /// Stable source identifier (included in canonical input hashing; excluded from geometry order).
    pub source_id: u64,
}

impl Polygon2 {
    /// Construct a polygon without holes.
    pub fn simple(outer: Vec<Vec2>, area: u8, source_id: u64) -> Self {
        Self { outer, holes: Vec::new(), area, source_id }
    }

    /// Construct an axis-aligned rectangle polygon `(x0, y0) -> (x1, y1)`.
    pub fn rect(x0: f32, y0: f32, x1: f32, y1: f32, area: u8, source_id: u64) -> Self {
        Self::simple(vec![Vec2::new(x0, y0), Vec2::new(x1, y0), Vec2::new(x1, y1), Vec2::new(x0, y1)], area, source_id)
    }
}

/// Area cost overlay zone applied on top of walkable space with deterministic precedence.
///
/// Higher `priority` wins; ties break by higher `source_id`, then canonical geometry key.
#[derive(Clone, Debug, PartialEq)]
pub struct Zone2 {
    /// Outer boundary vertices (any winding; optional repeated closing vertex is stripped).
    pub outer: Vec<Vec2>,
    /// Excluded holes within this zone.
    pub holes: Vec<Vec<Vec2>>,
    /// Area identifier assigned where this zone wins (`0..32`).
    pub area: u8,
    /// Explicit precedence; larger values override smaller ones.
    pub priority: i32,
    /// Stable source identifier used as secondary tie-breaker and included in the input hash.
    pub source_id: u64,
}

impl Zone2 {
    /// Construct a zone without holes.
    pub fn simple(outer: Vec<Vec2>, area: u8, priority: i32, source_id: u64) -> Self {
        Self { outer, holes: Vec::new(), area, priority, source_id }
    }

    /// Construct an axis-aligned rectangular overlay zone `(x0, y0) -> (x1, y1)`.
    pub fn rect(x0: f32, y0: f32, x1: f32, y1: f32, area: u8, priority: i32, source_id: u64) -> Self {
        Self::simple(vec![Vec2::new(x0, y0), Vec2::new(x1, y0), Vec2::new(x1, y1), Vec2::new(x0, y1)], area, priority, source_id)
    }
}

/// Physical top-down agent profile (radius and extra safety skin).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TopDownProfile {
    /// Agent collision radius in world units (`> 0`).
    pub radius: f32,
    /// Extra safety skin margin added to `radius` (`>= 0`).
    pub skin: f32,
}

impl TopDownProfile {
    /// Create a profile with zero skin margin.
    pub const fn new(radius: f32) -> Self {
        Self { radius, skin: 0.0 }
    }

    /// Create a profile with explicit radius and skin margin.
    pub const fn with_skin(radius: f32, skin: f32) -> Self {
        Self { radius, skin }
    }
}

/// Raw authored input for top-down 2D navigation map generation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TopDownInput {
    /// Disjoint walkable polygons (holes carve out walls, pillars or lakes).
    pub walkable: Vec<Polygon2>,
    /// Solid excluded obstacle polygons (expanded by `radius + skin` and subtracted from walkable space).
    pub obstacles: Vec<Polygon2>,
    /// Weighted area overlay zones (may overlap walkable space and each other).
    pub zones: Vec<Zone2>,
    /// Optional explicit off-mesh links snapped onto the generated regions.
    pub links: Vec<LinkSpec>,
}

/// Mode-tagged bake source input accepted by [`BakeJob`](crate::BakeJob).
///
/// Future work packages add `Ground3D` and `Platform2D` variants without altering the job contract.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum BakeInput {
    /// Raw top-down 2D polygon input (normalized and hashed incrementally in early job stages).
    TopDown2D(TopDownInput),
    /// Pre-validated, immutable, canonically hashed top-down 2D input ready to share with workers.
    NormalizedTopDown(Arc<NormalizedTopDown>),
    /// Raw platformer 2D input (normalized and hashed incrementally in early job stages).
    Platform2D(PlatformInput),
    /// Pre-validated, immutable, canonically hashed platformer 2D input ready to share with workers.
    NormalizedPlatform2D(Arc<NormalizedPlatform2D>),
}

/// Quantized axis-aligned 2D bounding box in integer quanta.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Aabb2Q {
    /// Minimum `(x, y)` corner in quanta.
    pub min: (i32, i32),
    /// Maximum `(x, y)` corner in quanta.
    pub max: (i32, i32),
}

impl Aabb2Q {
    /// Compute tight bounding box of a non-empty ring.
    pub fn from_points(pts: &[(i32, i32)]) -> Option<Self> {
        let &(mut min_x, mut min_y) = pts.first()?;
        let (mut max_x, mut max_y) = (min_x, min_y);
        for &(x, y) in &pts[1..] {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        Some(Self { min: (min_x, min_y), max: (max_x, max_y) })
    }

    /// Return `true` when closed boxes share at least one point.
    pub const fn intersects_closed(self, other: Self) -> bool {
        self.min.0 <= other.max.0 && self.max.0 >= other.min.0 && self.min.1 <= other.max.1 && self.max.1 >= other.min.1
    }

    /// Return `true` when `p` lies inside or on the boundary of this box.
    pub const fn contains_point(self, p: (i32, i32)) -> bool {
        p.0 >= self.min.0 && p.0 <= self.max.0 && p.1 >= self.min.1 && p.1 <= self.max.1
    }

    /// Return `true` when `other` lies completely inside or on this box.
    pub const fn contains_box(self, other: Self) -> bool {
        other.min.0 >= self.min.0 && other.max.0 <= self.max.0 && other.min.1 >= self.min.1 && other.max.1 <= self.max.1
    }
}

/// Validated, CCW-wound, min-vertex-rotated quantized 2D ring.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NormalizedRing {
    /// Vertices in CCW order rotated so the lexicographically smallest `(x, y)` is first.
    pub vertices: Box<[(i32, i32)]>,
    /// Precomputed quantized 2D bounds.
    pub bounds: Aabb2Q,
    /// Exact twice-signed area (`> 0`).
    pub twice_area: i128,
}

/// Immutable validated polygon with canonically sorted holes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedPolygon {
    /// Outer boundary ring (CCW, min-vertex rotated).
    pub outer: NormalizedRing,
    /// Disjoint interior holes (each CCW, min-vertex rotated), sorted canonically by geometry.
    pub holes: Box<[NormalizedRing]>,
    /// Area identifier (`0..32`).
    pub area: u8,
    /// Stable source identifier.
    pub source_id: u64,
}

/// Immutable validated overlay zone with canonically sorted holes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedZone {
    /// Outer boundary ring (CCW, min-vertex rotated).
    pub outer: NormalizedRing,
    /// Disjoint interior holes (each CCW, min-vertex rotated), sorted canonically by geometry.
    pub holes: Box<[NormalizedRing]>,
    /// Area identifier assigned where this zone wins (`0..32`).
    pub area: u8,
    /// Explicit precedence; larger values override smaller ones.
    pub priority: i32,
    /// Stable source identifier.
    pub source_id: u64,
}

/// Immutable normalized off-mesh link record with canonical field encoding.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NormalizedLink {
    /// Persistent authored link identifier (`0` if unassigned).
    pub id: u64,
    /// Quantized takeoff point.
    pub from: QPoint,
    /// Quantized landing point.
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
    /// Normalized IEEE-754 bits of optional initial 2D velocity (`-0.0` normalized to `+0.0`).
    pub initial_velocity_bits: Option<[u32; 2]>,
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

impl NormalizedLink {
    /// Convert back to a [`LinkSpec`] using `quantizer` (preserves normalized quantized endpoints).
    pub fn to_link_spec(&self, quantizer: Quantizer) -> LinkSpec {
        let direction = if self.direction == 0 { LinkDirection::Forward } else { LinkDirection::Both };
        let kind = action_kind_from_code(self.kind_code);
        let initial_velocity = self.initial_velocity_bits.map(|[x, y]| NavPoint::Two(Vec2::new(f32::from_bits(x), f32::from_bits(y))));
        let inv = 1.0 / f64::from(quantizer.quanta_per_unit());
        let snap_extent = NavExtent {
            horizontal: (self.snap_horizontal_q as f64 * inv) as f32,
            up: (self.snap_up_q as f64 * inv) as f32,
            down: (self.snap_down_q as f64 * inv) as f32,
        };
        LinkSpec {
            from: quantizer.dequantize_point(NavMode::TopDown2D, self.from),
            to: quantizer.dequantize_point(NavMode::TopDown2D, self.to),
            direction,
            kind,
            area: self.area,
            traversal_cost: self.traversal_cost,
            required_capabilities: self.required_capabilities,
            id: self.id,
            initial_velocity,
            duration_ticks: self.duration_ticks,
            user_tag: self.user_tag,
            snap_extent,
            enabled: self.enabled,
        }
    }
}

/// Canonical action kind byte used in hashing and sorting.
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

/// Immutable, validated, canonically ordered and hashed top-down 2D input snapshot.
///
/// Safe to share across threads via `Arc<NormalizedTopDown>` without copying geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct NormalizedTopDown {
    pub(crate) quantizer: Quantizer,
    pub(crate) settings: TopDownSettingsQ,
    pub(crate) walkable: Box<[NormalizedPolygon]>,
    pub(crate) obstacles: Box<[NormalizedPolygon]>,
    pub(crate) zones: Box<[NormalizedZone]>,
    pub(crate) links: Box<[NormalizedLink]>,
    pub(crate) walkable_bounds: Aabb2Q,
    pub(crate) input_hash: [u8; 32],
}

impl NormalizedTopDown {
    /// Validate, normalize and canonically hash a [`TopDownInput`] synchronously using the same
    /// validation state machine as cooperative [`BakeJob`](crate::BakeJob) execution.
    pub fn new(
        input: &TopDownInput,
        quantizer: Quantizer,
        top_down: TopDownBakeConfig,
        limits: BakeLimits,
    ) -> Result<Arc<Self>, BakeError> {
        let mut normalized = crate::bake::topdown::validate::normalize_topdown_blocking(input, quantizer, top_down, limits)?;
        normalized.input_hash = crate::bake::canonical::hash_normalized_topdown(&normalized);
        Ok(Arc::new(normalized))
    }

    /// Coordinate quantizer used during normalization.
    pub const fn quantizer(&self) -> Quantizer {
        self.quantizer
    }

    /// Normalized integer baking settings.
    pub const fn settings(&self) -> TopDownSettingsQ {
        self.settings
    }

    /// Domain-separated BLAKE3 hash of the canonical input and settings.
    pub const fn input_hash(&self) -> [u8; 32] {
        self.input_hash
    }

    /// Canonically sorted walkable polygons.
    pub fn walkable(&self) -> &[NormalizedPolygon] {
        &self.walkable
    }

    /// Canonically sorted solid obstacle polygons.
    pub fn obstacles(&self) -> &[NormalizedPolygon] {
        &self.obstacles
    }

    /// Canonically sorted area overlay zones (ascending precedence; later entries override earlier ones).
    pub fn zones(&self) -> &[NormalizedZone] {
        &self.zones
    }

    /// Canonically sorted authored off-mesh links.
    pub fn links(&self) -> &[NormalizedLink] {
        &self.links
    }

    /// Quantized bounding box covering all walkable outer rings.
    pub const fn walkable_bounds(&self) -> Aabb2Q {
        self.walkable_bounds
    }

    /// Approximate heap footprint in bytes for scratch-limit accounting.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let mut bytes = 0u64;
        for p in self.walkable.iter().chain(self.obstacles.iter()) {
            bytes += (p.outer.vertices.len() as u64) * 8;
            for h in &p.holes {
                bytes += (h.vertices.len() as u64) * 8;
            }
        }
        for z in &self.zones {
            bytes += (z.outer.vertices.len() as u64) * 8;
            for h in &z.holes {
                bytes += (h.vertices.len() as u64) * 8;
            }
        }
        bytes += (self.links.len() as u64) * (std::mem::size_of::<NormalizedLink>() as u64);
        bytes
    }
}
