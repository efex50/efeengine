//! Platformer `.navsrc` schema types and conversion into `efeengine_navigation::PlatformInput`.

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    BakeConfig, BakeLimits, DEFAULT_PLATFORM_MAX_ARC_TICKS, DEFAULT_PLATFORM_MAX_CANDIDATES, DEFAULT_PLATFORM_MAX_LADDERS,
    DEFAULT_PLATFORM_MAX_LINKS, DEFAULT_PLATFORM_MAX_SOLID_VERTICES, DEFAULT_PLATFORM_MAX_SOLIDS, DEFAULT_PLATFORM_MAX_SURFACES,
    DEFAULT_PLATFORM_MAX_SWEEP_NODES, DEFAULT_PLATFORM_MAX_ZONES, LinkDirection, PlatformBakeConfig, PlatformBounds, PlatformInput,
    PlatformLadder, PlatformLimits, PlatformLinkSpec, PlatformProfile, PlatformSolid, PlatformSurfaceInput, PlatformZone,
    PlatformZoneEffect, Quantizer, hash_normalized_platformer,
};
use serde::{Deserialize, Serialize};

use crate::{LinkDirectionSource, LinkSource, NavBakeError, NavSource, convert_link};

const fn default_length_unit() -> f32 {
    1.0
}
const fn default_samples() -> usize {
    4
}
const fn default_links_per_pair() -> usize {
    2
}
const fn default_max_surfaces() -> usize {
    DEFAULT_PLATFORM_MAX_SURFACES
}
const fn default_max_solids() -> usize {
    DEFAULT_PLATFORM_MAX_SOLIDS
}
const fn default_max_solid_vertices() -> usize {
    DEFAULT_PLATFORM_MAX_SOLID_VERTICES
}
const fn default_max_ladders() -> usize {
    DEFAULT_PLATFORM_MAX_LADDERS
}
const fn default_max_zones() -> usize {
    DEFAULT_PLATFORM_MAX_ZONES
}
const fn default_max_links() -> usize {
    DEFAULT_PLATFORM_MAX_LINKS
}
const fn default_max_candidates() -> usize {
    DEFAULT_PLATFORM_MAX_CANDIDATES
}
const fn default_max_arc_ticks() -> u32 {
    DEFAULT_PLATFORM_MAX_ARC_TICKS
}
const fn default_max_sweep_nodes() -> usize {
    DEFAULT_PLATFORM_MAX_SWEEP_NODES
}

/// Platformer movement profile and bake settings stored in `.navsrc`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformSourceConfig {
    /// Capsule radius in world units (`> 0`).
    pub radius: f32,
    /// Total capsule height in world units (`>= 2 * radius`).
    pub height: f32,
    /// Max horizontal walk speed in world units/s (`>= 0`).
    pub max_walk_speed: f32,
    /// Max horizontal airborne speed in world units/s (`>= 0`).
    pub max_air_speed: f32,
    /// Nominal full-jump height in world units (`>= 0`).
    pub jump_height: f32,
    /// Downward gravity magnitude in world units/s² (`> 0`).
    pub gravity: f32,
    /// Max safe vertical drop distance in world units (`>= 0`).
    pub safe_fall: f32,
    /// Max automatic step-up height in world units (`>= 0`).
    pub max_step: f32,
    /// Min horizontal step tread width in world units (`>= 0`).
    pub min_step_width: f32,
    /// Max walkable slope angle in radians (`0 <= angle < PI/2`).
    pub max_slope_radians: f32,
    /// Controller collision skin margin in world units (`>= 0`).
    pub skin: f32,
    /// Fixed simulation tick duration in seconds (`1/1000..=0.25`).
    pub fixed_dt: f32,
    /// Allow directed `DropThrough` links from one-way platforms.
    #[serde(default)]
    pub allow_drop_through: bool,
    /// Ladder vertical climb speed in world units/s (`>= 0`).
    pub ladder_speed: f32,
    /// Physics length-unit scale (`1.0` metres, `32.0` pixels).
    #[serde(default = "default_length_unit")]
    pub length_unit: f32,
    /// Bounded interior sample count per walkable interval (`1..=64`).
    #[serde(default = "default_samples")]
    pub samples_per_interval: usize,
    /// Maximum links kept per ordered interval pair (`1..=16`).
    #[serde(default = "default_links_per_pair")]
    pub max_links_per_pair: usize,
    /// Optional resource limit overrides.
    #[serde(default)]
    pub limits: PlatformLimitsSource,
    /// Candidate walkable surfaces.
    #[serde(default)]
    pub surfaces: Vec<PlatformSurfaceSource>,
    /// Solid obstacle polygons and thin segments.
    #[serde(default)]
    pub solids: Vec<PlatformSolidSource>,
    /// Explicit ladders.
    #[serde(default)]
    pub ladders: Vec<PlatformLadderSource>,
    /// Explicit zones.
    #[serde(default)]
    pub zones: Vec<PlatformZoneSource>,
    /// Explicit authored platform links.
    #[serde(default)]
    pub links: Vec<PlatformLinkSource>,
    /// Optional clipping bounds `(min, max)`.
    #[serde(default)]
    pub bounds: Option<PlatformBoundsSource>,
}

/// Optional platformer baker limit overrides in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformLimitsSource {
    #[serde(default = "default_max_surfaces")]
    pub max_surfaces: usize,
    #[serde(default = "default_max_solids")]
    pub max_solids: usize,
    #[serde(default = "default_max_solid_vertices")]
    pub max_solid_vertices: usize,
    #[serde(default = "default_max_ladders")]
    pub max_ladders: usize,
    #[serde(default = "default_max_zones")]
    pub max_zones: usize,
    #[serde(default = "default_max_links")]
    pub max_links: usize,
    #[serde(default = "default_max_candidates")]
    pub max_candidates: usize,
    #[serde(default = "default_max_arc_ticks")]
    pub max_arc_ticks: u32,
    #[serde(default = "default_max_sweep_nodes")]
    pub max_sweep_nodes: usize,
}

impl Default for PlatformLimitsSource {
    fn default() -> Self {
        Self {
            max_surfaces: default_max_surfaces(),
            max_solids: default_max_solids(),
            max_solid_vertices: default_max_solid_vertices(),
            max_ladders: default_max_ladders(),
            max_zones: default_max_zones(),
            max_links: default_max_links(),
            max_candidates: default_max_candidates(),
            max_arc_ticks: default_max_arc_ticks(),
            max_sweep_nodes: default_max_sweep_nodes(),
        }
    }
}

/// Candidate supporting edge stored in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformSurfaceSource {
    pub a: (f32, f32),
    pub b: (f32, f32),
    pub normal: (f32, f32),
    #[serde(default)]
    pub one_way: bool,
    #[serde(default)]
    pub local_up: Option<(f32, f32)>,
    #[serde(default)]
    pub area: u8,
    #[serde(default)]
    pub source_id: u64,
}

/// Solid obstacle polygon or thin segment stored in `.navsrc`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlatformSolidSource {
    Polygon {
        vertices: Vec<(f32, f32)>,
        #[serde(default)]
        area: u8,
        #[serde(default)]
        source_id: u64,
    },
    Segment {
        a: (f32, f32),
        b: (f32, f32),
        #[serde(default)]
        area: u8,
        #[serde(default)]
        source_id: u64,
    },
}

/// Ladder zone stored in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformLadderSource {
    #[serde(default)]
    pub id: u64,
    pub bottom: (f32, f32),
    pub top: (f32, f32),
    pub half_width: f32,
    pub direction: LinkDirectionSource,
    #[serde(default)]
    pub required_capabilities: u32,
}

/// Zone effect stored in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlatformZoneEffectSource {
    Area(u8),
    Block,
    RequireCapabilities(u32),
    PreferredTakeoff,
    ForbiddenTakeoff,
    PreferredLanding,
    ForbiddenLanding,
    NoDrop,
    Ladder(PlatformLadderSource),
    Custom(u32),
}

/// Author zone stored in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformZoneSource {
    #[serde(default)]
    pub id: u64,
    pub min: (f32, f32),
    pub max: (f32, f32),
    #[serde(default)]
    pub priority: i32,
    pub effect: PlatformZoneEffectSource,
}

/// Authored platformer link stored in `.navsrc`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformLinkSource {
    pub spec: LinkSource,
    #[serde(default)]
    pub validated_physics: bool,
}

/// Clipping rectangle stored in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformBoundsSource {
    pub min: (f32, f32),
    pub max: (f32, f32),
}

fn convert_ladder(l: &PlatformLadderSource) -> PlatformLadder {
    PlatformLadder {
        id: l.id,
        bottom: Vec2::new(l.bottom.0, l.bottom.1),
        top: Vec2::new(l.top.0, l.top.1),
        half_width: l.half_width,
        direction: match l.direction {
            LinkDirectionSource::Forward => LinkDirection::Forward,
            LinkDirectionSource::Both => LinkDirection::Both,
        },
        required_capabilities: l.required_capabilities,
    }
}

impl NavSource {
    /// Convert a `Platform2D` manifest into [`PlatformInput`] and [`BakeConfig`].
    pub fn into_platformer(&self) -> Result<(PlatformInput, BakeConfig), NavBakeError> {
        let p = self
            .platformer
            .as_ref()
            .ok_or_else(|| NavBakeError::Parse("platformer settings are required when mode is Platform2D".to_owned()))?;
        let origin = Vec3::new(self.quantizer.origin.0, self.quantizer.origin.1, self.quantizer.origin.2);
        let quantizer = Quantizer::new(origin, self.quantizer.quanta_per_unit).map_err(|e| NavBakeError::Bake(e.into()))?;
        let profile = PlatformProfile {
            radius: p.radius,
            height: p.height,
            max_walk_speed: p.max_walk_speed,
            max_air_speed: p.max_air_speed,
            jump_height: p.jump_height,
            gravity: p.gravity,
            safe_fall: p.safe_fall,
            max_step: p.max_step,
            min_step_width: p.min_step_width,
            max_slope_radians: p.max_slope_radians,
            skin: p.skin,
            fixed_dt: p.fixed_dt,
            allow_drop_through: p.allow_drop_through,
            ladder_speed: p.ladder_speed,
        };
        let limits = PlatformLimits {
            max_surfaces: p.limits.max_surfaces,
            max_solids: p.limits.max_solids,
            max_solid_vertices: p.limits.max_solid_vertices,
            max_ladders: p.limits.max_ladders,
            max_zones: p.limits.max_zones,
            max_links: p.limits.max_links,
            max_candidates: p.limits.max_candidates,
            max_arc_ticks: p.limits.max_arc_ticks,
            max_sweep_nodes: p.limits.max_sweep_nodes,
        };
        let pb_cfg = PlatformBakeConfig {
            profile,
            length_unit: p.length_unit,
            samples_per_interval: p.samples_per_interval,
            max_links_per_pair: p.max_links_per_pair,
            limits,
        };
        let config = BakeConfig::platformer(pb_cfg).with_quantizer(quantizer);
        let surfaces = p
            .surfaces
            .iter()
            .map(|s| {
                let n = Vec2::new(s.normal.0, s.normal.1);
                let up = s.local_up.map_or(n, |(x, y)| Vec2::new(x, y));
                PlatformSurfaceInput {
                    a: Vec2::new(s.a.0, s.a.1),
                    b: Vec2::new(s.b.0, s.b.1),
                    normal: n,
                    one_way: s.one_way,
                    local_up: up,
                    area: s.area,
                    source_id: s.source_id,
                }
            })
            .collect();
        let solids = p
            .solids
            .iter()
            .map(|s| match s {
                PlatformSolidSource::Polygon { vertices, area, source_id } => PlatformSolid::Polygon {
                    vertices: vertices.iter().map(|&(x, y)| Vec2::new(x, y)).collect(),
                    area: *area,
                    source_id: *source_id,
                },
                PlatformSolidSource::Segment { a, b, area, source_id } => {
                    PlatformSolid::Segment { a: Vec2::new(a.0, a.1), b: Vec2::new(b.0, b.1), area: *area, source_id: *source_id }
                }
            })
            .collect();
        let ladders = p.ladders.iter().map(convert_ladder).collect();
        let zones = p
            .zones
            .iter()
            .map(|z| PlatformZone {
                id: z.id,
                min: Vec2::new(z.min.0, z.min.1),
                max: Vec2::new(z.max.0, z.max.1),
                priority: z.priority,
                effect: match z.effect {
                    PlatformZoneEffectSource::Area(a) => PlatformZoneEffect::Area(a),
                    PlatformZoneEffectSource::Block => PlatformZoneEffect::Block,
                    PlatformZoneEffectSource::RequireCapabilities(m) => PlatformZoneEffect::RequireCapabilities(m),
                    PlatformZoneEffectSource::PreferredTakeoff => PlatformZoneEffect::PreferredTakeoff,
                    PlatformZoneEffectSource::ForbiddenTakeoff => PlatformZoneEffect::ForbiddenTakeoff,
                    PlatformZoneEffectSource::PreferredLanding => PlatformZoneEffect::PreferredLanding,
                    PlatformZoneEffectSource::ForbiddenLanding => PlatformZoneEffect::ForbiddenLanding,
                    PlatformZoneEffectSource::NoDrop => PlatformZoneEffect::NoDrop,
                    PlatformZoneEffectSource::Ladder(l) => PlatformZoneEffect::Ladder(convert_ladder(&l)),
                    PlatformZoneEffectSource::Custom(t) => PlatformZoneEffect::Custom(t),
                },
            })
            .collect();
        let links =
            p.links.iter().map(|l| PlatformLinkSpec { spec: convert_link(&l.spec), validated_physics: l.validated_physics }).collect();
        let bounds = p.bounds.map(|b| PlatformBounds { min: Vec2::new(b.min.0, b.min.1), max: Vec2::new(b.max.0, b.max.1) });
        Ok((PlatformInput { surfaces, solids, ladders, zones, links, bounds }, config))
    }
}

pub(crate) fn hash_platformer_source(input: PlatformInput, config: BakeConfig, limits: BakeLimits) -> Result<[u8; 32], NavBakeError> {
    let mut job =
        efeengine_navigation::bake::platformer::validate::NormalizePlatformJob::new(input, config.quantizer, config.platformer, limits)?;
    loop {
        if let Some(norm) = job.step(u64::MAX, None)? {
            return Ok(hash_normalized_platformer(&norm));
        }
    }
}
