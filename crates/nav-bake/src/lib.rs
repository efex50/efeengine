//! Library backing the `efe-nav-bake` offline CLI tool (section 13.8).
//!
//! Reads versioned human-readable `.navsrc` RON outline manifests, runs the exact same
//! [`BakeJob`] state machine as the runtime, encodes canonical `.efnav` v1.0 files, inspects
//! metadata, validates untrusted binaries and checks canonical source hashes.

mod platformer;

pub use platformer::{
    PlatformBoundsSource, PlatformLadderSource, PlatformLimitsSource, PlatformLinkSource, PlatformSolidSource, PlatformSourceConfig,
    PlatformSurfaceSource, PlatformZoneEffectSource, PlatformZoneSource,
};

use std::fmt;

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    ActionKind, AssetError, AssetLimits, BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeLimits, BakeProgress, LinkDirection,
    LinkSpec, NavExtent, NavMode, NavPoint, NormalizedTopDown, Polygon2, Quantizer, TopDownBakeConfig, TopDownInput, Zone2,
    compute_integrity_hash, decode_navmesh, encode_navmesh, parse_directory, parse_header,
};
use serde::{Deserialize, Serialize};

/// Supported `.navsrc` manifest format version.
pub const NAVSRC_FORMAT_VERSION: u32 = 1;

/// Error returned by `efe-nav-bake` manifest parsing, baking, inspection or checking.
#[derive(Debug)]
pub enum NavBakeError {
    /// Failed to parse a `.navsrc` RON file.
    Parse(String),
    /// Unsupported `.navsrc` format version or mode.
    Unsupported(String),
    /// Invalid configuration or input geometry.
    Bake(BakeError),
    /// Failed to encode, verify, decode or validate an `.efnav` file.
    Asset(AssetError),
    /// Source hash does not match the existing `.efnav` asset (regeneration required).
    StaleAsset { expected: [u8; 32], actual: [u8; 32] },
    /// Host file I/O error.
    Io(String),
    /// Invalid command-line arguments.
    Usage(String),
}

impl fmt::Display for NavBakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(m) => write!(f, "failed to parse .navsrc manifest: {m}"),
            Self::Unsupported(m) => write!(f, "unsupported .navsrc manifest: {m}"),
            Self::Bake(e) => write!(f, "bake failed: {e}"),
            Self::Asset(e) => write!(f, "asset error: {e}"),
            Self::StaleAsset { expected, actual } => {
                write!(f, "stale asset: source input hash {} does not match asset input hash {}", hex32(expected), hex32(actual))
            }
            Self::Io(m) => write!(f, "I/O error: {m}"),
            Self::Usage(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for NavBakeError {}

impl From<BakeError> for NavBakeError {
    fn from(value: BakeError) -> Self {
        Self::Bake(value)
    }
}

impl From<AssetError> for NavBakeError {
    fn from(value: AssetError) -> Self {
        Self::Asset(value)
    }
}

/// Top-level versioned `.navsrc` RON manifest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NavSource {
    /// Manifest format version (must be `1`).
    pub format_version: u32,
    /// Target navigation mode (currently `TopDown2D` is supported).
    pub mode: SourceMode,
    /// Coordinate quantization settings.
    pub quantizer: QuantizerSource,
    /// Top-down 2D generation settings (required when `mode == TopDown2D`).
    pub top_down: Option<TopDownSourceConfig>,
    /// Platformer 2D generation settings and geometry (required when `mode == Platform2D`).
    #[serde(default)]
    pub platformer: Option<PlatformSourceConfig>,
    /// Disjoint walkable polygons.
    #[serde(default)]
    pub walkable: Vec<PolygonSource>,
    /// Solid excluded obstacle polygons.
    #[serde(default)]
    pub obstacles: Vec<PolygonSource>,
    /// Weighted area overlay zones.
    #[serde(default)]
    pub zones: Vec<ZoneSource>,
    /// Optional explicit off-mesh links.
    #[serde(default)]
    pub links: Vec<LinkSource>,
}

/// Navigation mode stored in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceMode {
    Ground3D,
    TopDown2D,
    Platform2D,
}

/// Coordinate quantizer settings stored in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuantizerSource {
    /// World origin subtracted before scaling.
    #[serde(default)]
    pub origin: (f32, f32, f32),
    /// Power-of-two quanta per world unit.
    pub quanta_per_unit: u32,
}

/// Top-down generation settings stored in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TopDownSourceConfig {
    /// Agent collision radius in world units (`> 0`).
    pub radius: f32,
    /// Extra safety skin margin (`>= 0`).
    #[serde(default)]
    pub skin: f32,
    /// Finest adaptive cell side length in world units.
    pub min_cell_size: f32,
    /// Coarsest tile/root cell side length in world units.
    pub max_cell_size: f32,
    /// Whether compatible adjacent cells are merged into larger convex rectangles.
    #[serde(default = "default_true")]
    pub merge_regions: bool,
}

const fn default_true() -> bool {
    true
}

/// 2D polygon with optional holes stored in `.navsrc`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PolygonSource {
    pub outer: Vec<(f32, f32)>,
    #[serde(default)]
    pub holes: Vec<Vec<(f32, f32)>>,
    #[serde(default)]
    pub area: u8,
    pub source_id: u64,
}

/// Weighted 2D area overlay zone stored in `.navsrc`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ZoneSource {
    pub outer: Vec<(f32, f32)>,
    #[serde(default)]
    pub holes: Vec<Vec<(f32, f32)>>,
    pub area: u8,
    #[serde(default)]
    pub priority: i32,
    pub source_id: u64,
}

/// Search extent used to snap off-mesh link endpoints onto generated regions.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtentSource {
    pub horizontal: f32,
    #[serde(default)]
    pub up: f32,
    #[serde(default)]
    pub down: f32,
}

/// Directionality of an authored link in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkDirectionSource {
    Forward,
    Both,
}

/// Action kind of an authored link in `.navsrc`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionKindSource {
    Step,
    Jump,
    Drop,
    DropThrough,
    Ladder,
    Door,
    Lift,
    Teleport,
    Custom,
}

/// Off-mesh link descriptor stored in `.navsrc`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkSource {
    #[serde(default)]
    pub id: u64,
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub snap_extent: ExtentSource,
    #[serde(default = "default_both")]
    pub direction: LinkDirectionSource,
    pub kind: ActionKindSource,
    #[serde(default)]
    pub required_capabilities: u32,
    #[serde(default)]
    pub area: u8,
    #[serde(default)]
    pub traversal_cost: u64,
    #[serde(default)]
    pub user_tag: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub initial_velocity: Option<(f32, f32)>,
    #[serde(default)]
    pub duration_ticks: u32,
}

const fn default_both() -> LinkDirectionSource {
    LinkDirectionSource::Both
}

/// Parse a `.navsrc` RON document into a validated [`NavSource`].
pub fn parse_source_ron(text: &str) -> Result<NavSource, NavBakeError> {
    let source: NavSource = ron::from_str(text).map_err(|e| NavBakeError::Parse(e.to_string()))?;
    if source.format_version != NAVSRC_FORMAT_VERSION {
        return Err(NavBakeError::Unsupported(format!("format_version {} (expected {NAVSRC_FORMAT_VERSION})", source.format_version)));
    }
    Ok(source)
}

impl NavSource {
    /// Convert a `TopDown2D` manifest into [`TopDownInput`] and [`BakeConfig`].
    pub fn into_top_down(&self) -> Result<(TopDownInput, BakeConfig), NavBakeError> {
        if self.mode != SourceMode::TopDown2D {
            return Err(NavBakeError::Unsupported(format!(
                "mode {:?} does not have a baker in this version (only TopDown2D is implemented)",
                self.mode
            )));
        }
        let td_cfg =
            self.top_down.ok_or_else(|| NavBakeError::Parse("top_down settings are required when mode is TopDown2D".to_owned()))?;
        let origin = Vec3::new(self.quantizer.origin.0, self.quantizer.origin.1, self.quantizer.origin.2);
        let quantizer = Quantizer::new(origin, self.quantizer.quanta_per_unit).map_err(|e| NavBakeError::Bake(e.into()))?;
        let top_down = TopDownBakeConfig {
            radius: td_cfg.radius,
            skin: td_cfg.skin,
            min_cell_size: td_cfg.min_cell_size,
            max_cell_size: td_cfg.max_cell_size,
            merge_regions: td_cfg.merge_regions,
        };
        let config = BakeConfig::top_down(td_cfg.radius).with_quantizer(quantizer).with_top_down(top_down);

        let walkable = self.walkable.iter().map(convert_polygon).collect();
        let obstacles = self.obstacles.iter().map(convert_polygon).collect();
        let zones = self.zones.iter().map(convert_zone).collect();
        let links = self.links.iter().map(convert_link).collect();
        Ok((TopDownInput { walkable, obstacles, zones, links }, config))
    }
}

fn convert_polygon(p: &PolygonSource) -> Polygon2 {
    Polygon2 {
        outer: p.outer.iter().map(|&(x, y)| Vec2::new(x, y)).collect(),
        holes: p.holes.iter().map(|h| h.iter().map(|&(x, y)| Vec2::new(x, y)).collect()).collect(),
        area: p.area,
        source_id: p.source_id,
    }
}

fn convert_zone(z: &ZoneSource) -> Zone2 {
    Zone2 {
        outer: z.outer.iter().map(|&(x, y)| Vec2::new(x, y)).collect(),
        holes: z.holes.iter().map(|h| h.iter().map(|&(x, y)| Vec2::new(x, y)).collect()).collect(),
        area: z.area,
        priority: z.priority,
        source_id: z.source_id,
    }
}

fn convert_link(l: &LinkSource) -> LinkSpec {
    let direction = match l.direction {
        LinkDirectionSource::Forward => LinkDirection::Forward,
        LinkDirectionSource::Both => LinkDirection::Both,
    };
    let kind = match l.kind {
        ActionKindSource::Step => ActionKind::Step,
        ActionKindSource::Jump => ActionKind::Jump,
        ActionKindSource::Drop => ActionKind::Drop,
        ActionKindSource::DropThrough => ActionKind::DropThrough,
        ActionKindSource::Ladder => ActionKind::Ladder,
        ActionKindSource::Door => ActionKind::Door,
        ActionKindSource::Lift => ActionKind::Lift,
        ActionKindSource::Teleport => ActionKind::Teleport,
        ActionKindSource::Custom => ActionKind::Custom,
    };
    LinkSpec {
        id: l.id,
        from: NavPoint::Two(Vec2::new(l.from.0, l.from.1)),
        to: NavPoint::Two(Vec2::new(l.to.0, l.to.1)),
        snap_extent: NavExtent { horizontal: l.snap_extent.horizontal, up: l.snap_extent.up, down: l.snap_extent.down },
        direction,
        kind,
        required_capabilities: l.required_capabilities,
        area: l.area,
        traversal_cost: l.traversal_cost,
        user_tag: l.user_tag,
        enabled: l.enabled,
        initial_velocity: l.initial_velocity.map(|(x, y)| NavPoint::Two(Vec2::new(x, y))),
        duration_ticks: l.duration_ticks,
    }
}

/// Normalize and hash `source` without running full mesh generation.
pub fn hash_source(source: &NavSource, limits: BakeLimits) -> Result<[u8; 32], NavBakeError> {
    match source.mode {
        SourceMode::TopDown2D => {
            let (input, config) = source.into_top_down()?;
            let normalized = NormalizedTopDown::new(&input, config.quantizer, config.top_down, limits)?;
            Ok(normalized.input_hash())
        }
        SourceMode::Platform2D => {
            let (input, config) = source.into_platformer()?;
            platformer::hash_platformer_source(input, config, limits)
        }
        SourceMode::Ground3D => Err(NavBakeError::Unsupported("mode Ground3D is not supported by efe-nav-bake yet".to_owned())),
    }
}

/// Bake `source` through [`BakeJob`] and encode canonical `.efnav` v1.0 bytes.
pub fn bake_source(source: &NavSource, bake_limits: BakeLimits, asset_limits: &AssetLimits) -> Result<Vec<u8>, NavBakeError> {
    let (bake_input, config) = match source.mode {
        SourceMode::TopDown2D => {
            let (input, config) = source.into_top_down()?;
            (BakeInput::TopDown2D(input), config)
        }
        SourceMode::Platform2D => {
            let (input, config) = source.into_platformer()?;
            (BakeInput::Platform2D(input), config)
        }
        SourceMode::Ground3D => return Err(NavBakeError::Unsupported("mode Ground3D is not supported by efe-nav-bake yet".to_owned())),
    };
    let mut job = BakeJob::new(bake_input, config, bake_limits)?;
    let baked = loop {
        match job.step(BakeBudget::unlimited())? {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(map) => break map,
        }
    };
    Ok(encode_navmesh(&baked, asset_limits)?)
}

/// Validate an untrusted `.efnav` byte buffer and return a human-readable summary.
pub fn validate_asset(bytes: &[u8], limits: &AssetLimits) -> Result<String, NavBakeError> {
    let baked = decode_navmesh(bytes, limits)?;
    Ok(format!(
        "valid .efnav: mode={:?} algo_rev={} regions={} vertices={} transitions={} portals={} actions={} input_hash={}",
        baked.mode,
        baked.algorithm_revision,
        baked.mesh.region_count(),
        baked.mesh.vertices().len(),
        baked.mesh.transition_count(),
        baked.mesh.portal_count(),
        baked.mesh.action_count(),
        hex32(&baked.input_hash),
    ))
}

/// Verify, decode and format detailed metadata and section table for an `.efnav` file.
pub fn inspect_asset(bytes: &[u8], limits: &AssetLimits) -> Result<String, NavBakeError> {
    let header = parse_header(bytes, limits)?;
    if bytes.len() as u64 != header.file_length {
        return Err(AssetError::LengthMismatch { header: header.file_length, actual: bytes.len() as u64 }.into());
    }
    let computed = compute_integrity_hash(bytes);
    if computed != header.integrity_hash {
        return Err(AssetError::IntegrityHashMismatch { expected: header.integrity_hash, actual: computed }.into());
    }
    let dir = parse_directory(bytes, &header, limits)?;
    let baked = decode_navmesh(bytes, limits)?;
    let q = header.quantizer()?;
    let p = baked.mesh.profile();

    let mut out = String::new();
    out.push_str(&format!("format: .efnav v{}.{}\n", header.major, header.minor));
    out.push_str(&format!("flags: {:#010x}\n", header.flags));
    out.push_str(&format!("mode: {:?}\n", header.mode));
    out.push_str(&format!("algorithm_revision: {}\n", header.algorithm_revision));
    out.push_str(&format!("file_length: {} bytes\n", header.file_length));
    out.push_str(&format!(
        "quantum: 2^{} (1/{} world unit), origin=({}, {}, {})\n",
        header.quantum_exp,
        q.quanta_per_unit(),
        q.origin().x,
        q.origin().y,
        q.origin().z
    ));
    out.push_str(&format!("tile_side_q: {}\n", header.tile_side_q));
    out.push_str(&format!("input_hash: {}\n", hex32(&header.input_hash)));
    out.push_str(&format!("integrity_hash: {}\n", hex32(&header.integrity_hash)));
    out.push_str(&format!(
        "profile: radius={} height={} max_step={} min_step_width={} max_slope={} max_drop={} skin={} max_clearance_loss={}\n",
        p.radius, p.height, p.max_step, p.min_step_width, p.max_slope_radians, p.max_drop, p.skin, baked.max_clearance_loss
    ));
    out.push_str(&format!(
        "summary: regions={} vertices={} transitions={} portals={} actions={} shortcuts={} areas_mask={:#010x}\n",
        baked.mesh.region_count(),
        baked.mesh.vertices().len(),
        baked.mesh.transition_count(),
        baked.mesh.portal_count(),
        baked.mesh.action_count(),
        baked.mesh.shortcut_links().len(),
        baked.mesh.present_areas_mask()
    ));
    out.push_str(&format!("sections ({}):\n", dir.entries.len()));
    for e in &dir.entries {
        let tag = std::str::from_utf8(&e.tag).unwrap_or("????");
        out.push_str(&format!(
            "  {tag} count={} stride={} flags={:#x} offset={} length={}\n",
            e.record_count, e.record_stride, e.flags, e.offset, e.length
        ));
    }
    Ok(out)
}

/// Compare the canonical source hash of `source` against a validated `.efnav` asset.
pub fn check_source_against_asset(
    source: &NavSource,
    asset_bytes: &[u8],
    bake_limits: BakeLimits,
    asset_limits: &AssetLimits,
) -> Result<(), NavBakeError> {
    let expected = hash_source(source, bake_limits)?;
    let baked = decode_navmesh(asset_bytes, asset_limits)?;
    if baked.input_hash != expected {
        return Err(NavBakeError::StaleAsset { expected, actual: baked.input_hash });
    }
    Ok(())
}

/// Format a 32-byte digest as lowercase hexadecimal.
pub fn hex32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        use fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Convenience helper checking that a mode matches [`NavMode`].
pub const fn source_mode_to_nav(mode: SourceMode) -> NavMode {
    match mode {
        SourceMode::Ground3D => NavMode::Ground3D,
        SourceMode::TopDown2D => NavMode::TopDown2D,
        SourceMode::Platform2D => NavMode::Platform2D,
    }
}
