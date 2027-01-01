//! Region, portal, transition, link and action data types.

use crate::units::{AabbQ, NavExtent, NavPoint, Q2Point, QPoint};

/// Representation of a single navigable region.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegionKind {
    /// Planar convex polygon with `3..=8` vertices in CCW order.
    ConvexPolygon,
    /// Platformer walking interval `[a, b]` with `a.x < b.x` and `z == 0`.
    SurfaceInterval,
    /// Single authored waypoint node.
    Waypoint,
}

/// Compact immutable region record stored in [`NavMesh`](crate::NavMesh).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// Stable region index equal to its position in `regions`.
    pub id: u32,
    /// Tile index (`0` for single-tile authored graphs).
    pub tile: u32,
    /// Geometry kind of this region.
    pub kind: RegionKind,
    /// Area identifier in `0..32`.
    pub area: u8,
    /// Start index inside the mesh's contiguous vertex array.
    pub vertex_start: u32,
    /// Number of vertices (`1` for waypoint, `2` for surface interval, `3..=8` for polygon).
    pub vertex_count: u8,
    /// Start index inside the mesh's contiguous outgoing transition array.
    pub transition_start: u32,
    /// Number of outgoing transitions from this region.
    pub transition_count: u32,
    /// Platform support identifier (`0` when unused).
    pub support: u64,
    /// Quantized axis-aligned bounding box enclosing the region's vertices.
    pub bounds: AabbQ,
}

/// Category of an explicit traversal action attached to a path or link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionKind {
    /// Step up or down between neighboring surfaces.
    Step,
    /// Airborne jump from takeoff to landing.
    Jump,
    /// Controlled walk-off drop.
    Drop,
    /// Drop through a one-way platform.
    DropThrough,
    /// Ladder climb.
    Ladder,
    /// Door interaction or toggleable doorway traversal.
    Door,
    /// Lift boarding or exit.
    Lift,
    /// Instantaneous or low-cost teleport link.
    Teleport,
    /// Game-defined custom action.
    Custom,
}

/// Directionality of an authored off-mesh link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkDirection {
    /// Only `from -> to` is traversable.
    Forward,
    /// Both `from -> to` and `to -> from` are created as separate directed transitions.
    Both,
}

/// Kind of directed graph transition between two regions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TransitionKind {
    /// Shared walkable edge between two convex polygons.
    Portal,
    /// Directed edge between two authored waypoints.
    WaypointEdge,
    /// Explicit directed traversal link carrying an [`ActionRecord`].
    Link,
}

/// Directed portal edge metadata normalized relative to the owning transition (`from -> to`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortalEdge {
    /// Edge index `e` (`v[e] -> v[(e + 1) % n]`) on the `from` polygon.
    pub edge_index: u8,
    /// Endpoint on the right when facing from `from` into `to`.
    pub right: QPoint,
    /// Endpoint on the left when facing from `from` into `to`.
    pub left: QPoint,
    /// Index of the reciprocal portal transition in `transitions`, or `u32::MAX` if one-way.
    pub reciprocal: u32,
}

/// Immutable action data referenced by a [`TransitionKind::Link`] transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActionRecord {
    /// Action category.
    pub kind: ActionKind,
    /// Persistent authored link identifier (`0` if unassigned).
    pub link_id: u64,
    /// Quantized takeoff position.
    pub takeoff: QPoint,
    /// Quantized landing position.
    pub landing: QPoint,
    /// Optional launch velocity in world units/s (for jump trajectories).
    pub initial_velocity: Option<NavPoint>,
    /// Expected traversal duration in fixed simulation ticks (`0` if unspecified).
    pub duration_ticks: u32,
    /// Opaque game-defined tag passed through to [`PathAction`](crate::PathAction).
    pub user_tag: u32,
    /// Stable platform support ID (e.g. one-way platform collider for `DropThrough`; `0` if unused).
    pub support_id: u64,
    /// Optional valid takeoff interval `(min, max)` on the source surface when an action works over a range.
    pub takeoff_interval: Option<(QPoint, QPoint)>,
}

/// Compact directed transition stored in canonical order per source region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    /// Index equal to its position in `transitions`.
    pub id: u32,
    /// Source region index.
    pub from: u32,
    /// Destination region index.
    pub to: u32,
    /// Transition kind.
    pub kind: TransitionKind,
    /// Index into `portals` (`Portal`), `actions` (`Link`), or `u32::MAX` (`WaypointEdge`).
    pub portal_or_action: u32,
    /// Doubled-quantum point where traversal leaves `from`.
    pub exit_point: Q2Point,
    /// Doubled-quantum point where traversal enters `to`.
    pub arrival_point: Q2Point,
    /// Area ID checked against `NavFilter::allowed_areas`.
    pub area: u8,
    /// Required capability bitmask checked against `NavFilter::capabilities`.
    pub required_capabilities: u32,
    /// Explicit transition cost added on top of intra-region travel (and checked against `max_link_cost` for links).
    pub traversal_cost: u64,
    /// Persistent authored link ID (`0` if unassigned).
    pub link_id: u64,
    /// Whether this transition is currently enabled.
    pub enabled: bool,
}

/// Specification passed to [`NavGraphBuilder::connect`](crate::NavGraphBuilder::connect).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransitionSpec {
    /// Explicit portal segment shared by two convex polygons (`right` and `left` relative to `from -> to`).
    Portal {
        /// Right endpoint when looking from `from` into `to`.
        right: NavPoint,
        /// Left endpoint when looking from `from` into `to`.
        left: NavPoint,
        /// Optional additional traversal cost (usually `0`).
        traversal_cost: u64,
        /// Required capability bitmask (usually `0`).
        required_capabilities: u32,
        /// Optional persistent link ID (`0` if none).
        link_id: u64,
    },
    /// Automatically compute the overlapping collinear shared edge between two convex polygons.
    SharedEdge {
        /// Optional additional traversal cost (usually `0`).
        traversal_cost: u64,
        /// Required capability bitmask (usually `0`).
        required_capabilities: u32,
        /// Optional persistent link ID (`0` if none).
        link_id: u64,
    },
    /// Ordinary directed edge between two authored waypoints.
    WaypointEdge {
        /// Optional additional traversal cost (usually `0`).
        traversal_cost: u64,
        /// Required capability bitmask (usually `0`).
        required_capabilities: u32,
        /// Optional persistent link ID (`0` if none).
        link_id: u64,
    },
    /// Explicit directed traversal link connecting two specific regions.
    Link {
        /// Action type emitted into the resulting path.
        kind: ActionKind,
        /// Takeoff point inside or on `from`.
        takeoff: NavPoint,
        /// Landing point inside or on `to`.
        landing: NavPoint,
        /// Area ID checked against the query filter.
        area: u8,
        /// Traversal cost in raw graph units.
        traversal_cost: u64,
        /// Required capability bitmask.
        required_capabilities: u32,
        /// Persistent authored link ID (`0` if unassigned).
        link_id: u64,
        /// Optional initial launch velocity.
        initial_velocity: Option<NavPoint>,
        /// Optional duration in fixed ticks.
        duration_ticks: u32,
        /// Opaque game tag.
        user_tag: u32,
        /// Initial enabled state.
        enabled: bool,
    },
}

impl TransitionSpec {
    /// Ordinary zero-overhead shared portal edge between two adjacent convex polygons.
    pub const fn shared_edge() -> Self {
        Self::SharedEdge { traversal_cost: 0, required_capabilities: 0, link_id: 0 }
    }

    /// Ordinary directed edge between two waypoints.
    pub const fn waypoint_edge() -> Self {
        Self::WaypointEdge { traversal_cost: 0, required_capabilities: 0, link_id: 0 }
    }
}

/// Specification for an off-mesh link resolved onto regions by bounded nearest-point lookup.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkSpec {
    /// Persistent authored link ID (`0` if unassigned; non-zero IDs must be unique per link).
    pub id: u64,
    /// Approximate takeoff/start position.
    pub from: NavPoint,
    /// Approximate landing/end position.
    pub to: NavPoint,
    /// Search extent used to snap `from` and `to` onto regions.
    pub snap_extent: NavExtent,
    /// Forward-only or bidirectional link.
    pub direction: LinkDirection,
    /// Action category emitted when crossing the link.
    pub kind: ActionKind,
    /// Capability bits required to traverse this link.
    pub required_capabilities: u32,
    /// Area ID checked against `NavFilter::allowed_areas`.
    pub area: u8,
    /// Traversal cost in raw graph units.
    pub traversal_cost: u64,
    /// Opaque user tag forwarded to [`PathAction`](crate::PathAction).
    pub user_tag: u32,
    /// Initial enabled state.
    pub enabled: bool,
    /// Optional launch velocity for physical traversal actions.
    pub initial_velocity: Option<NavPoint>,
    /// Optional duration in fixed ticks.
    pub duration_ticks: u32,
}
