//! Quantized platformer settings, limit validation and canonical normalized snapshot types.

use crate::bake::input::{NormalizedLink, normalize_f32_bits};
use crate::bake::platformer::types::{
    MAX_PLATFORM_FIXED_DT, MIN_PLATFORM_FIXED_DT, PlatformBakeConfig, PlatformInputError, PlatformLimits, PlatformProfile,
};
use crate::units::{MAX_COORD_Q, QPoint, Quantizer};

/// Validated, canonically quantized platformer settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformSettingsQ {
    /// Quantized upward capsule radius (`>= 1`).
    pub radius_q: i64,
    /// Quantized upward total capsule height (`>= 2 * radius_q`).
    pub height_q: i64,
    /// Quantized upward skin margin (`>= 0`).
    pub skin_q: i64,
    /// Quantized downward max step height (`>= 0`).
    pub max_step_q: i64,
    /// Quantized upward min step tread width (`>= 0`).
    pub min_step_width_q: i64,
    /// Quantized downward nominal jump height (`>= 0`).
    pub jump_height_q: i64,
    /// Quantized downward safe fall distance (`>= 0`).
    pub safe_fall_q: i64,
    /// Normalized IEEE-754 bits of `cos(max_slope_radians)` (`f64`).
    pub cos_max_slope_bits: u64,
    /// Normalized IEEE-754 bits of `max_slope_radians` (`f32`).
    pub max_slope_bits: u32,
    /// Normalized IEEE-754 bits of `max_walk_speed` (`f32`).
    pub max_walk_speed_bits: u32,
    /// Normalized IEEE-754 bits of `max_air_speed` (`f32`).
    pub max_air_speed_bits: u32,
    /// Normalized IEEE-754 bits of `gravity` (`f32`).
    pub gravity_bits: u32,
    /// Normalized IEEE-754 bits of `jump_height` (`f32`).
    pub jump_height_bits: u32,
    /// Normalized IEEE-754 bits of `jump_speed = sqrt(2 * g * H)` (`f32`).
    pub jump_speed_bits: u32,
    /// Normalized IEEE-754 bits of `fixed_dt` (`f32`).
    pub fixed_dt_bits: u32,
    /// Normalized IEEE-754 bits of `ladder_speed` (`f32`).
    pub ladder_speed_bits: u32,
    /// Normalized IEEE-754 bits of `length_unit` (`f32`).
    pub length_unit_bits: u32,
    /// Whether drop-through links may be emitted.
    pub allow_drop_through: bool,
    /// Bounded interior sample count per walkable interval.
    pub samples_per_interval: u32,
    /// Maximum retained links per ordered interval pair.
    pub max_links_per_pair: u32,
    /// Maximum ticks replayed per arc.
    pub max_arc_ticks: u32,
    /// Maximum candidates evaluated per bake.
    pub max_candidates: u32,
    /// Normalized exact radius (`f32` bits) for capsule sweep matching `CharacterController2D`.
    pub radius_bits: u32,
    /// Normalized exact height (`f32` bits) for capsule sweep matching `CharacterController2D`.
    pub height_bits: u32,
    /// Normalized exact skin (`f32` bits) for capsule sweep matching `CharacterController2D`.
    pub skin_bits: u32,
    /// Normalized exact safe_fall (`f32` bits).
    pub safe_fall_bits: u32,
    /// Normalized exact max_step (`f32` bits).
    pub max_step_bits: u32,
    /// Normalized exact min_step_width (`f32` bits).
    pub min_step_width_bits: u32,
}

impl PlatformSettingsQ {
    /// Validate `cfg` and `quantizer` and derive quantized/canonical settings.
    pub fn from_config(cfg: PlatformBakeConfig, quantizer: Quantizer) -> Result<Self, PlatformInputError> {
        let p = cfg.profile;
        if !p.radius.is_finite() || p.radius <= 0.0 {
            return Err(PlatformInputError::InvalidRadius);
        }
        if !p.height.is_finite() || p.height < 2.0 * p.radius {
            return Err(PlatformInputError::InvalidHeight);
        }
        if !p.max_walk_speed.is_finite() || p.max_walk_speed < 0.0 {
            return Err(PlatformInputError::InvalidWalkSpeed);
        }
        if !p.max_air_speed.is_finite() || p.max_air_speed < 0.0 {
            return Err(PlatformInputError::InvalidAirSpeed);
        }
        if !p.jump_height.is_finite() || p.jump_height < 0.0 {
            return Err(PlatformInputError::InvalidJumpHeight);
        }
        if !p.gravity.is_finite() || p.gravity <= 0.0 {
            return Err(PlatformInputError::InvalidGravity);
        }
        if !p.safe_fall.is_finite() || p.safe_fall < 0.0 {
            return Err(PlatformInputError::InvalidSafeFall);
        }
        if !p.max_step.is_finite() || p.max_step < 0.0 {
            return Err(PlatformInputError::InvalidMaxStep);
        }
        if !p.min_step_width.is_finite() || p.min_step_width < 0.0 {
            return Err(PlatformInputError::InvalidMinStepWidth);
        }
        if !p.max_slope_radians.is_finite() || p.max_slope_radians < 0.0 || p.max_slope_radians >= std::f32::consts::FRAC_PI_2 {
            return Err(PlatformInputError::InvalidMaxSlope);
        }
        if !p.skin.is_finite() || p.skin < 0.0 {
            return Err(PlatformInputError::InvalidSkin);
        }
        if !p.fixed_dt.is_finite() || !(MIN_PLATFORM_FIXED_DT..=MAX_PLATFORM_FIXED_DT).contains(&p.fixed_dt) {
            return Err(PlatformInputError::InvalidFixedDt);
        }
        if !p.ladder_speed.is_finite() || p.ladder_speed < 0.0 {
            return Err(PlatformInputError::InvalidLadderSpeed);
        }
        if !cfg.length_unit.is_finite() || cfg.length_unit <= 0.0 {
            return Err(PlatformInputError::InvalidLengthUnit);
        }
        if !(1..=64).contains(&cfg.samples_per_interval) {
            return Err(PlatformInputError::InvalidSampling);
        }
        if !(1..=16).contains(&cfg.max_links_per_pair) {
            return Err(PlatformInputError::InvalidLinksPerPair);
        }
        validate_platform_limits(cfg.limits)?;

        let qpu = f64::from(quantizer.quanta_per_unit());
        let max_q = f64::from(MAX_COORD_Q) * 2.0;
        let check_ceil = |v: f32, what: &'static str| -> Result<i64, PlatformInputError> {
            let scaled = f64::from(v) * qpu;
            if !scaled.is_finite() || scaled > max_q {
                return Err(PlatformInputError::LimitExceeded { what, value: u64::MAX, limit: max_q as u64 });
            }
            Ok(scaled.ceil() as i64)
        };
        let check_floor = |v: f32, what: &'static str| -> Result<i64, PlatformInputError> {
            let scaled = f64::from(v) * qpu;
            if !scaled.is_finite() || scaled > max_q {
                return Err(PlatformInputError::LimitExceeded { what, value: u64::MAX, limit: max_q as u64 });
            }
            Ok(scaled.floor() as i64)
        };

        let radius_q = check_ceil(p.radius, "radius_q")?.max(1);
        let height_q = check_ceil(p.height, "height_q")?.max(radius_q.saturating_mul(2));
        let skin_q = check_ceil(p.skin, "skin_q")?;
        let max_step_q = check_floor(p.max_step, "max_step_q")?;
        let min_step_width_q = check_ceil(p.min_step_width, "min_step_width_q")?;
        let jump_height_q = check_floor(p.jump_height, "jump_height_q")?;
        let safe_fall_q = check_floor(p.safe_fall, "safe_fall_q")?;

        let cos_max = libm::cos(f64::from(p.max_slope_radians));
        let cos_max_slope_bits = if cos_max == 0.0 { 0.0f64.to_bits() } else { cos_max.to_bits() };
        let jump_speed = p.jump_speed();

        Ok(Self {
            radius_q,
            height_q,
            skin_q,
            max_step_q,
            min_step_width_q,
            jump_height_q,
            safe_fall_q,
            cos_max_slope_bits,
            max_slope_bits: normalize_f32_bits(p.max_slope_radians),
            max_walk_speed_bits: normalize_f32_bits(p.max_walk_speed),
            max_air_speed_bits: normalize_f32_bits(p.max_air_speed),
            gravity_bits: normalize_f32_bits(p.gravity),
            jump_height_bits: normalize_f32_bits(p.jump_height),
            jump_speed_bits: normalize_f32_bits(jump_speed),
            fixed_dt_bits: normalize_f32_bits(p.fixed_dt),
            ladder_speed_bits: normalize_f32_bits(p.ladder_speed),
            length_unit_bits: normalize_f32_bits(cfg.length_unit),
            allow_drop_through: p.allow_drop_through,
            samples_per_interval: cfg.samples_per_interval as u32,
            max_links_per_pair: cfg.max_links_per_pair as u32,
            max_arc_ticks: cfg.limits.max_arc_ticks,
            max_candidates: u32::try_from(cfg.limits.max_candidates).unwrap_or(u32::MAX),
            radius_bits: normalize_f32_bits(p.radius),
            height_bits: normalize_f32_bits(p.height),
            skin_bits: normalize_f32_bits(p.skin),
            safe_fall_bits: normalize_f32_bits(p.safe_fall),
            max_step_bits: normalize_f32_bits(p.max_step),
            min_step_width_bits: normalize_f32_bits(p.min_step_width),
        })
    }

    /// Reconstruct the validated [`PlatformProfile`].
    pub fn to_profile(self) -> PlatformProfile {
        PlatformProfile {
            radius: f32::from_bits(self.radius_bits),
            height: f32::from_bits(self.height_bits),
            max_walk_speed: f32::from_bits(self.max_walk_speed_bits),
            max_air_speed: f32::from_bits(self.max_air_speed_bits),
            jump_height: f32::from_bits(self.jump_height_bits),
            gravity: f32::from_bits(self.gravity_bits),
            safe_fall: f32::from_bits(self.safe_fall_bits),
            max_step: f32::from_bits(self.max_step_bits),
            min_step_width: f32::from_bits(self.min_step_width_bits),
            max_slope_radians: f32::from_bits(self.max_slope_bits),
            skin: f32::from_bits(self.skin_bits),
            fixed_dt: f32::from_bits(self.fixed_dt_bits),
            allow_drop_through: self.allow_drop_through,
            ladder_speed: f32::from_bits(self.ladder_speed_bits),
        }
    }

    /// Nominal jump launch speed in world units/s.
    pub fn jump_speed(self) -> f32 {
        f32::from_bits(self.jump_speed_bits)
    }

    /// Cosine of `max_slope_radians` computed in `f64` via `libm`.
    pub fn cos_max_slope(self) -> f64 {
        f64::from_bits(self.cos_max_slope_bits)
    }

    /// Physics length unit scale (`1.0` for metres, `32.0` for pixels).
    pub fn length_unit(self) -> f32 {
        f32::from_bits(self.length_unit_bits)
    }
}

/// Validate that every cap in [`PlatformLimits`] is strictly positive.
pub fn validate_platform_limits(limits: PlatformLimits) -> Result<(), PlatformInputError> {
    if limits.max_surfaces == 0
        || limits.max_solids == 0
        || limits.max_solid_vertices == 0
        || limits.max_ladders == 0
        || limits.max_zones == 0
        || limits.max_links == 0
        || limits.max_candidates == 0
        || limits.max_arc_ticks == 0
        || limits.max_sweep_nodes == 0
    {
        return Err(PlatformInputError::InvalidLimits { reason: "all platformer limits must be > 0" });
    }
    Ok(())
}

/// Quantized candidate surface edge with canonical left-to-right ordering (`a.x <= b.x`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NormalizedSurface {
    /// Left endpoint `(x, y)` in quanta.
    pub a: (i32, i32),
    /// Right endpoint `(x, y)` in quanta.
    pub b: (i32, i32),
    /// Normalized IEEE-754 bits of the unit outward normal `(nx, ny)`.
    pub normal_bits: [u32; 2],
    /// Normalized IEEE-754 bits of the collider's rotated local `+Y` axis.
    pub local_up_bits: [u32; 2],
    /// `true` when this surface is one-way.
    pub one_way: bool,
    /// Area identifier (`0..32`).
    pub area: u8,
    /// Stable support/source identifier.
    pub source_id: u64,
}

/// Quantized solid primitive stored in canonical order (either a convex CCW polygon or a segment).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NormalizedSolid {
    /// Thin zero-thickness solid segment ordered lexicographically (`a <= b`).
    Segment {
        /// First endpoint in quanta.
        a: (i32, i32),
        /// Second endpoint in quanta.
        b: (i32, i32),
        /// Area identifier (`0..32`).
        area: u8,
        /// Stable source identifier.
        source_id: u64,
    },
    /// Strictly convex CCW polygon (min-vertex rotated).
    Convex {
        /// Vertices in CCW order rotated so the smallest `(x, y)` is first.
        vertices: Box<[(i32, i32)]>,
        /// Area identifier (`0..32`).
        area: u8,
        /// Stable source identifier.
        source_id: u64,
    },
}

impl NormalizedSolid {
    /// Stable source identifier of this solid.
    pub const fn source_id(&self) -> u64 {
        match self {
            Self::Segment { source_id, .. } | Self::Convex { source_id, .. } => *source_id,
        }
    }

    /// Quantized axis-aligned bounds `(min_x, min_y, max_x, max_y)`.
    pub fn bounds_q(&self) -> (i32, i32, i32, i32) {
        match self {
            Self::Segment { a, b, .. } => (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)),
            Self::Convex { vertices, .. } => {
                let (mut min_x, mut min_y) = vertices[0];
                let (mut max_x, mut max_y) = (min_x, min_y);
                for &(x, y) in &vertices[1..] {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
                (min_x, min_y, max_x, max_y)
            }
        }
    }
}

/// Quantized ladder zone record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NormalizedLadder {
    /// Stable ladder ID.
    pub id: u64,
    /// Bottom anchor in quanta.
    pub bottom: (i32, i32),
    /// Top anchor in quanta.
    pub top: (i32, i32),
    /// Quantized upward half-width.
    pub half_width_q: i64,
    /// Canonical direction (`0 = Forward`, `1 = Both`).
    pub direction: u8,
    /// Required capability bitmask.
    pub required_capabilities: u32,
}

/// Canonical zone effect encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NormalizedZoneEffect {
    Area(u8),
    Block,
    RequireCapabilities(u32),
    PreferredTakeoff,
    ForbiddenTakeoff,
    PreferredLanding,
    ForbiddenLanding,
    NoDrop,
    Ladder(NormalizedLadder),
    Custom(u32),
}

/// Quantized explicit zone sorted in ascending precedence `(priority, id, geometry)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NormalizedZone2D {
    /// Overlap priority (higher wins).
    pub priority: i32,
    /// Stable zone ID (higher wins ties).
    pub id: u64,
    /// Minimum `(x, y)` corner in quanta.
    pub min: (i32, i32),
    /// Maximum `(x, y)` corner in quanta.
    pub max: (i32, i32),
    /// Effect applied to covered intervals.
    pub effect: NormalizedZoneEffect,
}

/// Quantized authored platformer link.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NormalizedPlatformLink {
    /// Normalized shared link fields.
    pub link: NormalizedLink,
    /// `true` when fixed-step physics validation is required before emission.
    pub validated_physics: bool,
}

/// Immutable, validated, canonically ordered and hashed platformer bake snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct NormalizedPlatform2D {
    pub(crate) quantizer: Quantizer,
    pub(crate) settings: PlatformSettingsQ,
    pub(crate) limits: PlatformLimits,
    pub(crate) surfaces: Box<[NormalizedSurface]>,
    pub(crate) solids: Box<[NormalizedSolid]>,
    pub(crate) ladders: Box<[NormalizedLadder]>,
    pub(crate) zones: Box<[NormalizedZone2D]>,
    pub(crate) links: Box<[NormalizedPlatformLink]>,
    pub(crate) bounds: Option<((i32, i32), (i32, i32))>,
    pub(crate) input_hash: [u8; 32],
}

impl NormalizedPlatform2D {
    /// Coordinate quantizer used during normalization.
    pub const fn quantizer(&self) -> Quantizer {
        self.quantizer
    }

    /// Validated quantized settings.
    pub const fn settings(&self) -> PlatformSettingsQ {
        self.settings
    }

    /// Limits captured with this snapshot.
    pub const fn limits(&self) -> PlatformLimits {
        self.limits
    }

    /// Domain-separated BLAKE3 canonical input hash.
    pub const fn input_hash(&self) -> [u8; 32] {
        self.input_hash
    }

    /// Canonically sorted candidate surfaces.
    pub fn surfaces(&self) -> &[NormalizedSurface] {
        &self.surfaces
    }

    /// Canonically sorted solid obstacles (convex polygons and segments).
    pub fn solids(&self) -> &[NormalizedSolid] {
        &self.solids
    }

    /// Canonically sorted ladders (including ladders originating inside zones).
    pub fn ladders(&self) -> &[NormalizedLadder] {
        &self.ladders
    }

    /// Canonically sorted zones (ascending priority then ID).
    pub fn zones(&self) -> &[NormalizedZone2D] {
        &self.zones
    }

    /// Canonically sorted authored links.
    pub fn links(&self) -> &[NormalizedPlatformLink] {
        &self.links
    }

    /// Optional quantized clipping bounds `(min, max)`.
    pub const fn bounds(&self) -> Option<((i32, i32), (i32, i32))> {
        self.bounds
    }

    /// Approximate heap footprint in bytes for scratch-limit accounting.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let mut bytes = (self.surfaces.len() * std::mem::size_of::<NormalizedSurface>()) as u64;
        for s in &self.solids {
            bytes += std::mem::size_of::<NormalizedSolid>() as u64;
            if let NormalizedSolid::Convex { vertices, .. } = s {
                bytes += (vertices.len() * 8) as u64;
            }
        }
        bytes += (self.ladders.len() * std::mem::size_of::<NormalizedLadder>()) as u64;
        bytes += (self.zones.len() * std::mem::size_of::<NormalizedZone2D>()) as u64;
        bytes += (self.links.len() * std::mem::size_of::<NormalizedPlatformLink>()) as u64;
        bytes
    }

    /// Helper returning the quantized surface endpoints as `QPoint`s (`z = 0`).
    pub const fn qpoint(p: (i32, i32)) -> QPoint {
        QPoint::new(p.0, p.1, 0)
    }
}
