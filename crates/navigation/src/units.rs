//! Coordinate conventions, quantized integer points and bounding boxes.

use efeengine_core::math::{Vec2, Vec3};

use crate::error::NavError;

/// Default quanta per world unit for metre-scale maps (`1 / 1024` unit per quantum).
pub const QUANTUM_METERS: u32 = 1024;
/// Default quanta per world unit for pixel-scale maps (`1 / 32` unit per quantum).
pub const QUANTUM_PIXELS: u32 = 32;
/// Maximum allowed `quanta_per_unit` value (`1 << 20`).
pub const MAX_QUANTA_PER_UNIT: u32 = 1 << 20;
/// Maximum absolute coordinate in integer quanta (`±2^28`).
///
/// Chosen so doubled coordinates (`±2^29`), differences (`±2^30`), squared distances and
/// 2D/3D cross products fit in `i128` without overflow.
pub const MAX_COORD_Q: i32 = 1 << 28;
/// Maximum number of vertices in a single convex polygon region.
pub const MAX_VERTICES_PER_REGION: usize = 8;
/// Maximum number of distinct area IDs per map (`0..32`).
pub const MAX_AREAS: usize = 32;

/// Navigation representation and axis convention for a map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavMode {
    /// 3D ground navigation: XZ plane, `+Y` up, positions at agent feet.
    Ground3D,
    /// Top-down 2D navigation: XY plane, `z = 0`, positions at agent center.
    TopDown2D,
    /// 2D platformer navigation: X walking intervals, `+Y` up, `z = 0`, positions at feet.
    Platform2D,
}

impl NavMode {
    /// Returns `true` for 2D modes (`TopDown2D`, `Platform2D`).
    pub const fn is_2d(self) -> bool {
        matches!(self, Self::TopDown2D | Self::Platform2D)
    }

    /// Returns `true` for 3D ground mode (`Ground3D`).
    pub const fn is_3d(self) -> bool {
        matches!(self, Self::Ground3D)
    }
}

/// Public floating-point position at the Rust API boundary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NavPoint {
    /// 2D position interpreted according to the map's [`NavMode`].
    Two(Vec2),
    /// 3D position (`+Y` up) for [`NavMode::Ground3D`].
    Three(Vec3),
}

impl NavPoint {
    /// Returns `true` if every component is finite.
    pub fn is_finite(self) -> bool {
        match self {
            Self::Two(v) => v.is_finite(),
            Self::Three(v) => v.is_finite(),
        }
    }

    /// Returns `true` if this point variant matches `mode`.
    pub const fn matches_mode(self, mode: NavMode) -> bool {
        matches!((mode, self), (NavMode::Ground3D, Self::Three(_)) | (NavMode::TopDown2D | NavMode::Platform2D, Self::Two(_)))
    }

    /// Returns the 2D vector if this is [`NavPoint::Two`].
    pub const fn as_two(self) -> Option<Vec2> {
        match self {
            Self::Two(v) => Some(v),
            Self::Three(_) => None,
        }
    }

    /// Returns the 3D vector if this is [`NavPoint::Three`].
    pub const fn as_three(self) -> Option<Vec3> {
        match self {
            Self::Three(v) => Some(v),
            Self::Two(_) => None,
        }
    }

    /// Euclidean distance between two matching finite points.
    pub fn distance(self, other: Self) -> Option<f32> {
        match (self, other) {
            (Self::Two(a), Self::Two(b)) => Some(a.distance(b)),
            (Self::Three(a), Self::Three(b)) => Some(a.distance(b)),
            _ => None,
        }
    }
}

/// Explicit search extents used when projecting positions onto a navigation mesh.
///
/// For platformers, set `up = 0.0` to perform downward-only ground projection beneath an actor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavExtent {
    /// Maximum horizontal distance (XZ in 3D, XY in top-down 2D, X in platform 2D).
    pub horizontal: f32,
    /// Maximum upward distance above the query point (3D and platform 2D).
    pub up: f32,
    /// Maximum downward distance below the query point (3D and platform 2D).
    pub down: f32,
}

impl NavExtent {
    /// Create a symmetric extent in all active axes.
    pub const fn uniform(radius: f32) -> Self {
        Self { horizontal: radius, up: radius, down: radius }
    }

    /// Create an extent for top-down 2D queries (vertical fields are zero).
    pub const fn top_down(horizontal: f32) -> Self {
        Self { horizontal, up: 0.0, down: 0.0 }
    }

    /// Create a downward-only extent (`up = 0.0`), useful for grounding airborne platformer actors.
    pub const fn downward(horizontal: f32, down: f32) -> Self {
        Self { horizontal, up: 0.0, down }
    }

    /// Validate that all components are finite and non-negative.
    pub fn validate(self) -> Result<(), NavError> {
        if !self.horizontal.is_finite() || !self.up.is_finite() || !self.down.is_finite() {
            return Err(NavError::InvalidArgument);
        }
        if self.horizontal < 0.0 || self.up < 0.0 || self.down < 0.0 {
            return Err(NavError::InvalidArgument);
        }
        Ok(())
    }
}

/// Axis-aligned bounding box of a navigation mesh in world units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavBounds {
    /// Minimum corner.
    pub min: NavPoint,
    /// Maximum corner.
    pub max: NavPoint,
}

/// Quantized integer position (`z == 0` in 2D modes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct QPoint {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl QPoint {
    /// Construct a quantized point directly.
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Check that all coordinates lie inside `[-MAX_COORD_Q, MAX_COORD_Q]` (and `z == 0` in 2D).
    pub const fn is_in_range(self, mode: NavMode) -> bool {
        let in_xy = self.x >= -MAX_COORD_Q && self.x <= MAX_COORD_Q && self.y >= -MAX_COORD_Q && self.y <= MAX_COORD_Q;
        if mode.is_2d() { in_xy && self.z == 0 } else { in_xy && self.z >= -MAX_COORD_Q && self.z <= MAX_COORD_Q }
    }

    /// Coordinates in the mode's 2D navigation plane.
    ///
    /// - `TopDown2D` / `Platform2D`: `(x, y)` (right-handed, `+X` right, `+Y` up).
    /// - `Ground3D`: `(x, -z)` (right-handed viewed down from `+Y`, so CCW matches XY CCW).
    pub const fn plane(self, mode: NavMode) -> (i32, i32) {
        match mode {
            NavMode::Ground3D => (self.x, -self.z),
            NavMode::TopDown2D | NavMode::Platform2D => (self.x, self.y),
        }
    }

    /// Vertical coordinate (`y` in `Ground3D` and `Platform2D`, `0` in `TopDown2D`).
    pub const fn height(self, mode: NavMode) -> i32 {
        match mode {
            NavMode::Ground3D | NavMode::Platform2D => self.y,
            NavMode::TopDown2D => 0,
        }
    }

    /// Reconstruct a [`QPoint`] from plane coordinates `(u, v)` and vertical coordinate `h`.
    pub const fn from_plane_height(mode: NavMode, u: i32, v: i32, h: i32) -> Self {
        match mode {
            NavMode::Ground3D => Self { x: u, y: h, z: -v },
            NavMode::TopDown2D | NavMode::Platform2D => Self { x: u, y: v, z: 0 },
        }
    }

    /// Promote to exact doubled integer coordinates `(2x, 2y, 2z)`.
    pub const fn to_doubled(self) -> Q2Point {
        Q2Point { x: self.x as i64 * 2, y: self.y as i64 * 2, z: self.z as i64 * 2 }
    }

    /// Exact midpoint between two points in doubled integer coordinates `(a + b)`.
    pub const fn midpoint_doubled(a: Self, b: Self) -> Q2Point {
        Q2Point { x: a.x as i64 + b.x as i64, y: a.y as i64 + b.y as i64, z: a.z as i64 + b.z as i64 }
    }
}

/// Doubled-quantum integer coordinate so portal midpoints are represented exactly without rounding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Q2Point {
    pub x: i64,
    pub y: i64,
    pub z: i64,
}

impl Q2Point {
    /// Construct a doubled-quantum point directly.
    pub const fn new(x: i64, y: i64, z: i64) -> Self {
        Self { x, y, z }
    }

    /// Plane coordinates `(u, v)` matching [`QPoint::plane`].
    pub const fn plane(self, mode: NavMode) -> (i64, i64) {
        match mode {
            NavMode::Ground3D => (self.x, -self.z),
            NavMode::TopDown2D | NavMode::Platform2D => (self.x, self.y),
        }
    }

    /// Round a doubled-quantum point back to [`QPoint`] using round-half-away-from-zero.
    pub const fn to_qpoint_rounded(self) -> QPoint {
        const fn div2_round(v: i64) -> i32 {
            if v >= 0 { ((v + 1) / 2) as i32 } else { ((v - 1) / 2) as i32 }
        }
        QPoint { x: div2_round(self.x), y: div2_round(self.y), z: div2_round(self.z) }
    }
}

/// Quantized axis-aligned bounding box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AabbQ {
    pub min: QPoint,
    pub max: QPoint,
}

impl AabbQ {
    /// Build a box tightly enclosing a non-empty slice of points.
    pub fn from_points(points: &[QPoint]) -> Option<Self> {
        let first = *points.first()?;
        let mut min = first;
        let mut max = first;
        for &p in &points[1..] {
            min.x = min.x.min(p.x);
            min.y = min.y.min(p.y);
            min.z = min.z.min(p.z);
            max.x = max.x.max(p.x);
            max.y = max.y.max(p.y);
            max.z = max.z.max(p.z);
        }
        Some(Self { min, max })
    }

    /// Return the union of two boxes.
    pub const fn union(self, other: Self) -> Self {
        Self {
            min: QPoint { x: min_i32(self.min.x, other.min.x), y: min_i32(self.min.y, other.min.y), z: min_i32(self.min.z, other.min.z) },
            max: QPoint { x: max_i32(self.max.x, other.max.x), y: max_i32(self.max.y, other.max.y), z: max_i32(self.max.z, other.max.z) },
        }
    }

    /// Doubled center coordinate `(min + max)` along each axis.
    pub const fn center_doubled(self) -> Q2Point {
        QPoint::midpoint_doubled(self.min, self.max)
    }

    /// Axis-aligned extent along `(x, y, z)` as `u64`.
    pub const fn size(self) -> [u64; 3] {
        [
            (self.max.x as i64 - self.min.x as i64) as u64,
            (self.max.y as i64 - self.min.y as i64) as u64,
            (self.max.z as i64 - self.min.z as i64) as u64,
        ]
    }
}

const fn min_i32(a: i32, b: i32) -> i32 {
    if a < b { a } else { b }
}

const fn max_i32(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

/// Converts between world-unit floating-point positions and integer quantum coordinates.
///
/// The quantum is always `1 / quanta_per_unit`, where `quanta_per_unit` is a power of two.
/// Quantization rounds half away from zero in `f64` for identical results across native and `wasm32`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quantizer {
    origin: Vec3,
    quanta_per_unit: u32,
}

impl Quantizer {
    /// Construct a validated quantizer.
    pub fn new(origin: Vec3, quanta_per_unit: u32) -> Result<Self, NavError> {
        if !origin.is_finite() || quanta_per_unit == 0 || !quanta_per_unit.is_power_of_two() || quanta_per_unit > MAX_QUANTA_PER_UNIT {
            return Err(NavError::InvalidArgument);
        }
        Ok(Self { origin, quanta_per_unit })
    }

    /// Metre-scale quantizer (`1 / 1024` world unit, origin at zero).
    pub const fn meters() -> Self {
        Self { origin: Vec3::ZERO, quanta_per_unit: QUANTUM_METERS }
    }

    /// Pixel-scale quantizer (`1 / 32` world unit, origin at zero).
    pub const fn pixels() -> Self {
        Self { origin: Vec3::ZERO, quanta_per_unit: QUANTUM_PIXELS }
    }

    /// Return a copy with a custom origin (validated to be finite).
    pub fn with_origin(self, origin: Vec3) -> Result<Self, NavError> {
        Self::new(origin, self.quanta_per_unit)
    }

    /// Map origin subtracted before scaling.
    pub const fn origin(self) -> Vec3 {
        self.origin
    }

    /// Power-of-two quanta per world unit.
    pub const fn quanta_per_unit(self) -> u32 {
        self.quanta_per_unit
    }

    /// World-unit size of a single quantum (`1.0 / quanta_per_unit`).
    pub fn quantum(self) -> f32 {
        1.0 / self.quanta_per_unit as f32
    }

    /// Quantize a single scalar coordinate relative to `origin_component`.
    pub fn quantize_coord(self, value: f32, origin_component: f32) -> Result<i32, NavError> {
        if !value.is_finite() {
            return Err(NavError::InvalidArgument);
        }
        let scaled = (f64::from(value) - f64::from(origin_component)) * f64::from(self.quanta_per_unit);
        if !scaled.is_finite() || scaled.abs() > f64::from(MAX_COORD_Q) + 0.5 {
            return Err(NavError::Limit);
        }
        let rounded = scaled.round();
        if rounded < f64::from(-MAX_COORD_Q) || rounded > f64::from(MAX_COORD_Q) {
            return Err(NavError::Limit);
        }
        Ok(rounded as i32)
    }

    /// Quantize a non-negative scalar distance/extent rounding upward.
    pub fn quantize_extent_ceil(self, extent: f32) -> Result<i64, NavError> {
        if !extent.is_finite() || extent < 0.0 {
            return Err(NavError::InvalidArgument);
        }
        let scaled = f64::from(extent) * f64::from(self.quanta_per_unit);
        if !scaled.is_finite() || scaled > f64::from(MAX_COORD_Q) * 2.0 {
            return Err(NavError::Limit);
        }
        Ok(scaled.ceil() as i64)
    }

    /// Quantize a [`NavPoint`] after validating its dimension against `mode`.
    pub fn quantize_point(self, mode: NavMode, point: NavPoint) -> Result<QPoint, NavError> {
        if !point.matches_mode(mode) {
            return Err(NavError::WrongDimension);
        }
        match point {
            NavPoint::Two(v) => {
                let x = self.quantize_coord(v.x, self.origin.x)?;
                let y = self.quantize_coord(v.y, self.origin.y)?;
                Ok(QPoint::new(x, y, 0))
            }
            NavPoint::Three(v) => {
                let x = self.quantize_coord(v.x, self.origin.x)?;
                let y = self.quantize_coord(v.y, self.origin.y)?;
                let z = self.quantize_coord(v.z, self.origin.z)?;
                Ok(QPoint::new(x, y, z))
            }
        }
    }

    /// Convert a quantized point back to world units.
    pub fn dequantize_point(self, mode: NavMode, q: QPoint) -> NavPoint {
        let inv = 1.0 / f64::from(self.quanta_per_unit);
        let x = (f64::from(q.x) * inv + f64::from(self.origin.x)) as f32;
        let y = (f64::from(q.y) * inv + f64::from(self.origin.y)) as f32;
        if mode.is_2d() {
            NavPoint::Two(Vec2::new(x, y))
        } else {
            let z = (f64::from(q.z) * inv + f64::from(self.origin.z)) as f32;
            NavPoint::Three(Vec3::new(x, y, z))
        }
    }

    /// Convert a doubled-quantum point back to world units.
    pub fn dequantize_q2_point(self, mode: NavMode, q2: Q2Point) -> NavPoint {
        let inv = 0.5 / f64::from(self.quanta_per_unit);
        let x = (q2.x as f64 * inv + f64::from(self.origin.x)) as f32;
        let y = (q2.y as f64 * inv + f64::from(self.origin.y)) as f32;
        if mode.is_2d() {
            NavPoint::Two(Vec2::new(x, y))
        } else {
            let z = (q2.z as f64 * inv + f64::from(self.origin.z)) as f32;
            NavPoint::Three(Vec3::new(x, y, z))
        }
    }

    /// Convert a quantized bounding box back to world units.
    pub fn dequantize_bounds(self, mode: NavMode, bounds: AabbQ) -> NavBounds {
        NavBounds { min: self.dequantize_point(mode, bounds.min), max: self.dequantize_point(mode, bounds.max) }
    }

    /// Convert a distance measured in doubled quanta into world units.
    pub fn doubled_distance_to_world(self, doubled_dist: f64) -> f32 {
        (doubled_dist * 0.5 / f64::from(self.quanta_per_unit)) as f32
    }
}
