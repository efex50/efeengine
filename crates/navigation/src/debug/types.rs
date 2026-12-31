//! Core debug-line records, sink trait, layer flags, options, colors and statistics.

use crate::ids::{RegionId, RequestId};
use crate::units::{NavBounds, NavPoint};

/// Default per-call segment budget, leaving room in `DebugLines3D` for physics and game lines.
pub const DEFAULT_DEBUG_MAX_SEGMENTS: usize = 10_000;

/// Linear RGBA color for walkable polygon outlines, surface intervals and waypoints (green).
pub const COLOR_OUTLINE: [f32; 4] = [0.10, 0.78, 0.22, 1.0];
/// Linear RGBA color for shared portal edges between convex polygons (cyan).
pub const COLOR_PORTAL: [f32; 4] = [0.05, 0.80, 0.88, 1.0];
/// Linear RGBA color for directed/undirected waypoint graph edges (soft cyan).
pub const COLOR_WAYPOINT_EDGE: [f32; 4] = [0.15, 0.65, 0.75, 1.0];
/// Linear RGBA color for uncovered (blocked) polygon boundary segments (red).
pub const COLOR_BLOCKED: [f32; 4] = [0.90, 0.14, 0.12, 1.0];
/// Linear RGBA color for the caller-selected region highlight (yellow).
pub const COLOR_SELECTED: [f32; 4] = [0.98, 0.88, 0.08, 1.0];
/// Linear RGBA color for open frontier states during a live search (blue).
pub const COLOR_FRONTIER: [f32; 4] = [0.12, 0.42, 0.98, 1.0];
/// Linear RGBA color for closed states during a live search (muted blue).
pub const COLOR_CLOSED: [f32; 4] = [0.14, 0.22, 0.48, 1.0];
/// Linear RGBA color for the raw region corridor centerline (orange).
pub const COLOR_CORRIDOR: [f32; 4] = [0.95, 0.45, 0.05, 1.0];
/// Linear RGBA color for the smoothed navigation path (white).
pub const COLOR_PATH: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// Linear RGBA color for a partial-path reached endpoint marker (amber).
pub const COLOR_PARTIAL: [f32; 4] = [0.98, 0.66, 0.04, 1.0];
/// Linear RGBA color for jump links and jump arcs (magenta).
pub const COLOR_JUMP: [f32; 4] = [0.88, 0.12, 0.82, 1.0];
/// Linear RGBA color for drop and drop-through links (orange).
pub const COLOR_DROP: [f32; 4] = [0.92, 0.42, 0.06, 1.0];
/// Linear RGBA color for ladder links (cyan).
pub const COLOR_LADDER: [f32; 4] = [0.08, 0.88, 0.92, 1.0];
/// Linear RGBA color for step, door, lift, teleport and custom links (violet).
pub const COLOR_OTHER_LINK: [f32; 4] = [0.55, 0.32, 0.92, 1.0];

const AREA_PALETTE: [[f32; 4]; 8] = [
    [0.10, 0.78, 0.22, 1.0], // area 0: green
    [0.95, 0.52, 0.06, 1.0], // area 1: amber-orange
    [0.72, 0.22, 0.92, 1.0], // area 2: violet
    [0.94, 0.82, 0.10, 1.0], // area 3: yellow
    [0.12, 0.72, 0.95, 1.0], // area 4: sky blue
    [0.92, 0.24, 0.52, 1.0], // area 5: rose
    [0.52, 0.90, 0.14, 1.0], // area 6: lime
    [0.96, 0.42, 0.36, 1.0], // area 7: coral
];

/// Return a deterministic linear RGBA color for an area identifier (`0..32`).
pub const fn area_color(area: u8) -> [f32; 4] {
    AREA_PALETTE[(area as usize) % AREA_PALETTE.len()]
}

/// Convert a single linear channel (`0.0..=1.0`) to sRGB encoding.
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0 {
        0.0
    } else if c >= 1.0 {
        1.0
    } else if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Convert linear RGBA (`0.0..=1.0`) to straight sRGB RGBA (alpha stays linear).
pub fn linear_rgba_to_srgb(color: [f32; 4]) -> [f32; 4] {
    [linear_to_srgb(color[0]), linear_to_srgb(color[1]), linear_to_srgb(color[2]), color[3].clamp(0.0, 1.0)]
}

/// A single world-space debug line segment produced by headless extraction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavDebugLine {
    /// Segment start position in world space.
    pub start: NavPoint,
    /// Segment end position in world space.
    pub end: NavPoint,
    /// Straight linear RGBA color (`0.0..=1.0`).
    pub color: [f32; 4],
}

/// Receiver for extracted navigation debug segments (used by render bridges, tools and tests).
pub trait NavDebugSink {
    /// Accept one extracted segment.
    fn line(&mut self, line: NavDebugLine);
}

/// Simple in-memory [`NavDebugSink`] storing segments in a `Vec`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NavDebugBuffer {
    /// Collected segments in deterministic extraction order.
    pub lines: Vec<NavDebugLine>,
}

impl NavDebugBuffer {
    /// Create an empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty buffer with pre-allocated capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self { lines: Vec::with_capacity(capacity) }
    }

    /// Remove all stored segments while keeping allocated memory.
    pub fn clear(&mut self) {
        self.lines.clear();
    }

    /// Number of stored segments.
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// Whether no segments are stored.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

impl NavDebugSink for NavDebugBuffer {
    fn line(&mut self, line: NavDebugLine) {
        self.lines.push(line);
    }
}

/// Bitmask selecting which existing navigation debug layers to emit.
///
/// Layers whose runtime data does not exist yet (tile bounds, dynamic blockers, dirty tiles,
/// rejected links) are intentionally absent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NavDebugLayers(u32);

impl Default for NavDebugLayers {
    fn default() -> Self {
        Self::ALL
    }
}

impl NavDebugLayers {
    /// Emit no layers.
    pub const NONE: Self = Self(0);
    /// Walkable polygon outlines, platformer surface intervals and waypoint markers (green).
    pub const OUTLINES: Self = Self(1 << 0);
    /// Edges between regions of different areas, and non-zero area markers (area palette).
    pub const AREA_BOUNDARIES: Self = Self(1 << 1);
    /// Shared walkable portal edges between convex polygons (cyan).
    pub const PORTALS: Self = Self(1 << 2);
    /// Edges connecting authored waypoints (soft cyan).
    pub const WAYPOINT_EDGES: Self = Self(1 << 3);
    /// Uncovered polygon boundary segments with no enabled portal (red).
    pub const BLOCKED_BOUNDARIES: Self = Self(1 << 4);
    /// Highlight outline for [`NavDebugOptions::selected_region`] (yellow).
    pub const SELECTED_REGION: Self = Self(1 << 5);
    /// Open frontier states of a live search (blue).
    pub const FRONTIER: Self = Self(1 << 6);
    /// Closed states of a live search (muted blue).
    pub const CLOSED_STATES: Self = Self(1 << 7);
    /// Raw region corridor connecting region centers (orange).
    pub const CORRIDOR: Self = Self(1 << 8);
    /// Final smoothed navigation path polyline (white).
    pub const PATH: Self = Self(1 << 9);
    /// Reached endpoint marker for partial paths (amber).
    pub const PARTIAL_ENDPOINT: Self = Self(1 << 10);
    /// Jump links drawn as parabolic arcs (magenta).
    pub const JUMP_LINKS: Self = Self(1 << 11);
    /// Drop and drop-through links (orange).
    pub const DROPS: Self = Self(1 << 12);
    /// Ladder climb links (cyan).
    pub const LADDERS: Self = Self(1 << 13);
    /// Step, door, lift, teleport and custom links (violet).
    pub const OTHER_LINKS: Self = Self(1 << 14);

    /// All explicit traversal link layers combined.
    pub const LINKS: Self = Self(Self::JUMP_LINKS.0 | Self::DROPS.0 | Self::LADDERS.0 | Self::OTHER_LINKS.0);
    /// Live search frontier and closed-state layers combined.
    pub const SEARCH: Self = Self(Self::FRONTIER.0 | Self::CLOSED_STATES.0);
    /// Static map topology layers combined.
    pub const MAP: Self = Self(
        Self::OUTLINES.0
            | Self::AREA_BOUNDARIES.0
            | Self::PORTALS.0
            | Self::WAYPOINT_EDGES.0
            | Self::BLOCKED_BOUNDARIES.0
            | Self::SELECTED_REGION.0
            | Self::LINKS.0,
    );
    /// Every layer supported by the current crate.
    pub const ALL: Self = Self(Self::MAP.0 | Self::SEARCH.0 | Self::CORRIDOR.0 | Self::PATH.0 | Self::PARTIAL_ENDPOINT.0);

    /// Raw bit representation.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Construct from raw bits, masking away unknown flags.
    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::ALL.0)
    }

    /// Returns `true` when no layer bit is set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` when all bits in `other` are enabled in `self`.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Combine two layer sets.
    pub const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Enable the bits in `other`.
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Disable the bits in `other`.
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Flip the bits in `other` (enables them if any bit is off, disables them if all are on).
    pub const fn toggle(self, other: Self) -> Self {
        if self.contains(other) { self.without(other) } else { self.with(other) }
    }
}

/// Layer flags, segment budget and optional filters for navigation debug extraction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavDebugOptions {
    /// Enabled debug layers.
    pub layers: NavDebugLayers,
    /// Hard maximum number of segments written to the sink per extraction call.
    pub max_segments: usize,
    /// Vertical lift (`+Y`) applied only in `NavMode::Ground3D` to reduce depth fighting.
    pub surface_offset: f32,
    /// Half-size of point markers (waypoints, single-point paths, partial endpoints).
    pub marker_radius: f32,
    /// Optional region highlighted by [`NavDebugLayers::SELECTED_REGION`].
    pub selected_region: Option<RegionId>,
    /// Optional request whose live search or completed path is drawn alongside a map.
    pub request: Option<RequestId>,
    /// Optional owner filter applied when drawing `request`.
    pub owner: Option<u64>,
    /// Optional world-space bounding box culling regions and segments outside the view.
    pub bounds: Option<NavBounds>,
}

impl Default for NavDebugOptions {
    fn default() -> Self {
        Self {
            layers: NavDebugLayers::ALL,
            max_segments: DEFAULT_DEBUG_MAX_SEGMENTS,
            surface_offset: 0.0,
            marker_radius: 0.25,
            selected_region: None,
            request: None,
            owner: None,
            bounds: None,
        }
    }
}

impl NavDebugOptions {
    /// Create default options suited for 3D rendering (small `+Y` lift to avoid z-fighting).
    pub fn for_3d() -> Self {
        Self { surface_offset: 0.03, ..Self::default() }
    }

    /// Override enabled layers.
    pub const fn with_layers(mut self, layers: NavDebugLayers) -> Self {
        self.layers = layers;
        self
    }

    /// Override the segment budget.
    pub const fn with_max_segments(mut self, max_segments: usize) -> Self {
        self.max_segments = max_segments;
        self
    }

    /// Override the `Ground3D` vertical surface offset.
    pub const fn with_surface_offset(mut self, surface_offset: f32) -> Self {
        self.surface_offset = surface_offset;
        self
    }

    /// Override the point marker half-size.
    pub const fn with_marker_radius(mut self, marker_radius: f32) -> Self {
        self.marker_radius = marker_radius;
        self
    }
}

/// Counts returned by a debug extraction call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NavDebugStats {
    /// Number of segments delivered to the sink.
    pub emitted: usize,
    /// Number of segments skipped because `max_segments` was reached.
    pub omitted: usize,
    /// `true` when at least one segment was omitted due to the segment limit.
    pub truncated: bool,
    /// Regions inspected after optional bounds filtering.
    pub regions_visited: usize,
    /// Outgoing transitions inspected (portals, waypoint edges and links).
    pub transitions_visited: usize,
    /// Open frontier search nodes inspected during live-search extraction.
    pub frontier_states: usize,
    /// Closed search nodes inspected during live-search extraction.
    pub closed_states: usize,
    /// Path points inspected during path extraction.
    pub path_points: usize,
}

impl NavDebugStats {
    /// Accumulate counts from `other` into `self`.
    pub fn merge(&mut self, other: Self) {
        self.emitted += other.emitted;
        self.omitted += other.omitted;
        self.truncated |= other.truncated;
        self.regions_visited += other.regions_visited;
        self.transitions_visited += other.transitions_visited;
        self.frontier_states += other.frontier_states;
        self.closed_states += other.closed_states;
        self.path_points += other.path_points;
    }
}
