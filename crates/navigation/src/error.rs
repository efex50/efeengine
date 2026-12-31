//! Error types returned by navigation construction, validation and queries.

use thiserror::Error;

/// Public error contract shared across navigation builders, queries and future runtime layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Error)]
pub enum NavError {
    /// An argument, coordinate, profile, filter or graph specification is invalid.
    #[error("invalid navigation argument")]
    InvalidArgument,
    /// A generational handle is invalid, zeroed or retired.
    #[error("invalid navigation handle")]
    InvalidHandle,
    /// A 2D point was supplied to a 3D map, or vice versa.
    #[error("navigation point dimension does not match map mode")]
    WrongDimension,
    /// The queried agent profile does not match the map's profile.
    #[error("agent profile does not match navigation map")]
    ProfileMismatch,
    /// The start position could not be projected onto any valid region within the search extent.
    #[error("start position is outside navigation bounds")]
    StartOutside,
    /// The goal position could not be projected onto any valid region within the search extent.
    #[error("goal position is outside navigation bounds")]
    GoalOutside,
    /// No valid path connects start and goal (and no eligible partial path could be returned).
    #[error("no navigation path found")]
    NoPath,
    /// The request exhausted its state limit before finding a path.
    #[error("navigation search limit reached")]
    SearchLimit,
    /// The bounded admission queue is full.
    #[error("navigation queue is full")]
    QueueFull,
    /// The requested navigation data is not ready yet.
    #[error("navigation data is not ready")]
    NotReady,
    /// The operation was cancelled.
    #[error("navigation operation cancelled")]
    Cancelled,
    /// The referenced map or tile revision is stale.
    #[error("navigation reference is stale")]
    Stale,
    /// Access was denied by policy or permissions.
    #[error("navigation access denied")]
    Denied,
    /// A configured capacity, count or arithmetic limit was exceeded.
    #[error("navigation limit exceeded")]
    Limit,
    /// Serialized navigation data failed structural validation.
    #[error("invalid navigation asset")]
    InvalidAsset,
    /// Serialized navigation asset version is unsupported.
    #[error("unsupported navigation asset version")]
    UnsupportedVersion,
    /// Source hash verification failed.
    #[error("navigation input hash mismatch")]
    InputHashMismatch,
    /// Geometry is unsupported or degenerate for the active navigation mode.
    #[error("unsupported or degenerate navigation geometry")]
    UnsupportedGeometry,
}

/// Specific reason a navigation graph failed topology or geometry validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Error)]
pub enum TopologyError {
    /// A region references an area index outside `0..32`.
    #[error("region {region} has invalid area id {area}")]
    InvalidArea { region: u32, area: u8 },
    /// A region's vertex range is out of bounds or does not match its region kind.
    #[error("region {region} has invalid vertex count {count}")]
    InvalidVertexCount { region: u32, count: usize },
    /// A region's vertex indices exceed the vertex array.
    #[error("region {region} vertex slice is out of bounds")]
    VertexOutOfBounds { region: u32 },
    /// A convex polygon has duplicate consecutive vertices, zero area, CW winding or reflex angle.
    #[error("polygon region {region} is not strictly convex CCW")]
    NonConvexPolygon { region: u32 },
    /// A polygon has self-intersecting edges (such as a bow-tie).
    #[error("polygon region {region} is self-intersecting")]
    SelfIntersectingPolygon { region: u32 },
    /// A surface interval has zero or negative horizontal span.
    #[error("surface region {region} is degenerate")]
    DegenerateSurface { region: u32 },
    /// A coordinate lies outside the representable quantized range.
    #[error("coordinate in region {region} exceeds quantized range")]
    CoordinateOutOfRange { region: u32 },
    /// A transition references a region index outside the mesh.
    #[error("transition {transition} references missing region {region}")]
    RegionOutOfBounds { transition: u32, region: u32 },
    /// A region's outgoing transition slice is out of bounds or unsorted.
    #[error("region {region} has invalid outgoing transition range")]
    InvalidTransitionRange { region: u32 },
    /// A transition uses a region kind incompatible with its transition kind.
    #[error("transition {transition} is incompatible with its endpoint region kinds")]
    IncompatibleTransitionKind { transition: u32 },
    /// A portal transition references an invalid or missing portal edge.
    #[error("portal transition {transition} has invalid portal index")]
    InvalidPortalIndex { transition: u32 },
    /// A portal segment has zero width in the navigation plane.
    #[error("portal transition {transition} is degenerate (zero width)")]
    DegeneratePortal { transition: u32 },
    /// A portal does not lie collinearly on its source and destination edges or has wrong winding.
    #[error("portal transition {transition} has inconsistent winding or edge alignment")]
    InconsistentPortalWinding { transition: u32 },
    /// A reciprocal portal's left/right endpoints do not match the reversed forward portal.
    #[error("portal transition {transition} disagrees with its reciprocal portal")]
    ReciprocalPortalMismatch { transition: u32 },
    /// A link transition references a missing action record.
    #[error("link transition {transition} has invalid action index")]
    InvalidActionIndex { transition: u32 },
    /// Two authored links share the same non-zero persistent link ID (within the same direction rule).
    #[error("duplicate authored link id {link_id}")]
    DuplicateLinkId { link_id: u64 },
    /// A transition connects a region to itself via a portal or waypoint edge.
    #[error("transition {transition} is a self-loop")]
    SelfLoop { transition: u32 },
    /// A region's stored AABB disagrees with its vertices.
    #[error("region {region} bounds do not match its vertices")]
    InvalidBounds { region: u32 },
    /// The spatial index references invalid region indices or corrupt node ranges.
    #[error("spatial index is invalid")]
    InvalidSpatialIndex,
}

impl From<TopologyError> for NavError {
    fn from(value: TopologyError) -> Self {
        match value {
            TopologyError::NonConvexPolygon { .. }
            | TopologyError::SelfIntersectingPolygon { .. }
            | TopologyError::DegenerateSurface { .. }
            | TopologyError::DegeneratePortal { .. } => Self::UnsupportedGeometry,
            _ => Self::InvalidArgument,
        }
    }
}
