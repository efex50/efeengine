//! Output path representation retaining reusable storage across queries.

use efeengine_core::math::Vec2;

use crate::error::NavError;
use crate::graph::region::ActionKind;
use crate::ids::{MapId, RegionRef};
use crate::units::NavPoint;

/// Completion status of a finished path query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PathOutcome {
    /// Path reached the projected goal region and endpoint.
    Complete,
    /// Path stopped at the best reachable endpoint for the given reason.
    Partial(PartialReason),
}

/// Reason a query returned a partial path instead of reaching the requested goal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PartialReason {
    /// No permitted route connects the start component to the goal region.
    Unreachable,
    /// The requested goal lay outside its projection extent.
    GoalOutside,
    /// The search reached its `max_states` limit before popping the goal.
    SearchLimit,
}

/// Single smoothed waypoint or corner along a [`NavPath`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathPoint {
    /// World-space position of this path point.
    pub position: NavPoint,
    /// Area identifier of the segment beginning at (or residing on) this point.
    pub area: u8,
    /// Optional index into [`NavPath::actions`] when an explicit action starts at this point.
    pub action: Option<u32>,
}

/// Explicit traversal action embedded along a [`NavPath`].
///
/// The takeoff position is carried by the [`PathPoint`] referencing this action index, and the
/// landing position also appears as a subsequent [`PathPoint`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathAction {
    /// Action category (`Step`, `Jump`, `Drop`, `DropThrough`, `Ladder`, `Door`, `Lift`, `Teleport`, `Custom`).
    pub kind: ActionKind,
    /// Persistent authored link ID (`0` if unassigned).
    pub link_id: u64,
    /// World-space takeoff position.
    pub takeoff: NavPoint,
    /// World-space landing position.
    pub landing: NavPoint,
    /// Optional initial velocity for physical trajectories.
    pub initial_velocity: Option<NavPoint>,
    /// Optional duration in fixed simulation ticks (`0` if unspecified).
    pub duration_ticks: u32,
    /// Opaque game-defined tag copied from the link record.
    pub user_tag: u32,
    /// Stable platform support ID (`0` if unused; set on platformer jumps, drops, drop-throughs and ladders).
    pub support_id: u64,
    /// Optional valid takeoff interval `(min, max)` in world coordinates when valid over a range.
    pub takeoff_interval: Option<(NavPoint, NavPoint)>,
}

/// Resulting navigation path with reusable private buffers to avoid per-query heap allocation.
#[derive(Debug)]
pub struct NavPath {
    /// Map handle the path belongs to (`MapId::INVALID` for standalone mesh queries).
    pub map: MapId,
    /// Mesh revision against which this path was computed.
    pub revision: u64,
    /// Complete or partial outcome.
    pub outcome: PathOutcome,
    /// Original goal position requested by the caller.
    pub requested_goal: NavPoint,
    /// Actual reached endpoint on valid geometry (never an unreachable requested goal).
    pub reached_goal: NavPoint,
    /// Total discrete integer cost in the graph's doubled-quantum Q8 cost model.
    pub graph_cost: u64,
    /// Continuous geometric length of the smoothed path in world units.
    pub length: f32,
    pub(crate) points: Vec<PathPoint>,
    pub(crate) corridor: Vec<RegionRef>,
    pub(crate) actions: Vec<PathAction>,
    pub(crate) traversed_tiles: Vec<u32>,
    pub(crate) traversed_links: Vec<u64>,
    pub(crate) corridor_tids: Vec<u32>,
    pub(crate) point_corridor_idx: Vec<u32>,
}

impl Clone for NavPath {
    fn clone(&self) -> Self {
        fn clone_cap<T: Copy>(src: &[T], cap: usize) -> Vec<T> {
            let mut v = Vec::with_capacity(cap);
            v.extend_from_slice(src);
            v
        }
        Self {
            map: self.map,
            revision: self.revision,
            outcome: self.outcome,
            requested_goal: self.requested_goal,
            reached_goal: self.reached_goal,
            graph_cost: self.graph_cost,
            length: self.length,
            points: clone_cap(&self.points, self.points.capacity()),
            corridor: clone_cap(&self.corridor, self.corridor.capacity()),
            actions: clone_cap(&self.actions, self.actions.capacity()),
            traversed_tiles: clone_cap(&self.traversed_tiles, self.traversed_tiles.capacity()),
            traversed_links: clone_cap(&self.traversed_links, self.traversed_links.capacity()),
            corridor_tids: clone_cap(&self.corridor_tids, self.corridor_tids.capacity()),
            point_corridor_idx: clone_cap(&self.point_corridor_idx, self.point_corridor_idx.capacity()),
        }
    }
}

impl Default for NavPath {
    fn default() -> Self {
        Self::new()
    }
}

impl NavPath {
    /// Create an empty path container without pre-allocated capacity.
    pub fn new() -> Self {
        Self {
            map: MapId::INVALID,
            revision: 0,
            outcome: PathOutcome::Complete,
            requested_goal: NavPoint::Two(Vec2::ZERO),
            reached_goal: NavPoint::Two(Vec2::ZERO),
            graph_cost: 0,
            length: 0.0,
            points: Vec::new(),
            corridor: Vec::new(),
            actions: Vec::new(),
            traversed_tiles: Vec::new(),
            traversed_links: Vec::new(),
            corridor_tids: Vec::new(),
            point_corridor_idx: Vec::new(),
        }
    }

    /// Pre-allocate reusable storage so repeated `finish_into` calls allocate zero heap memory.
    pub fn with_capacity(points: usize, corridor: usize, actions: usize) -> Self {
        let mut p = Self::new();
        p.points.reserve_exact(points);
        p.corridor.reserve_exact(corridor);
        p.actions.reserve_exact(actions);
        p.traversed_tiles.reserve_exact(corridor);
        p.traversed_links.reserve_exact(actions);
        p.corridor_tids.reserve_exact(corridor);
        p.point_corridor_idx.reserve_exact(points);
        p
    }

    /// Smoothed sequence of path points from start to reached goal.
    pub fn points(&self) -> &[PathPoint] {
        &self.points
    }

    /// Ordered sequence of traversed regions retained for validation and selective invalidation.
    pub fn corridor(&self) -> &[RegionRef] {
        &self.corridor
    }

    /// Explicit traversal actions referenced by [`PathPoint::action`].
    pub fn actions(&self) -> &[PathAction] {
        &self.actions
    }

    /// Deduplicated sorted tile indices crossed by this path (for selective invalidation).
    pub fn traversed_tiles(&self) -> &[u32] {
        &self.traversed_tiles
    }

    /// Non-zero authored link IDs crossed by this path (for selective invalidation).
    pub fn traversed_links(&self) -> &[u64] {
        &self.traversed_links
    }

    /// Clear all slices while retaining allocated capacities for reuse.
    pub fn clear(&mut self) {
        self.points.clear();
        self.corridor.clear();
        self.actions.clear();
        self.traversed_tiles.clear();
        self.traversed_links.clear();
        self.corridor_tids.clear();
        self.point_corridor_idx.clear();
        self.graph_cost = 0;
        self.length = 0.0;
    }

    /// Copy contents of `other` into `self` reusing existing buffer capacities.
    pub fn copy_from(&mut self, other: &Self) {
        self.map = other.map;
        self.revision = other.revision;
        self.outcome = other.outcome;
        self.requested_goal = other.requested_goal;
        self.reached_goal = other.reached_goal;
        self.graph_cost = other.graph_cost;
        self.length = other.length;
        self.points.clear();
        self.points.extend_from_slice(&other.points);
        self.corridor.clear();
        self.corridor.extend_from_slice(&other.corridor);
        self.actions.clear();
        self.actions.extend_from_slice(&other.actions);
        self.traversed_tiles.clear();
        self.traversed_tiles.extend_from_slice(&other.traversed_tiles);
        self.traversed_links.clear();
        self.traversed_links.extend_from_slice(&other.traversed_links);
        self.corridor_tids.clear();
        self.corridor_tids.extend_from_slice(&other.corridor_tids);
        self.point_corridor_idx.clear();
        self.point_corridor_idx.extend_from_slice(&other.point_corridor_idx);
    }

    /// Borrow corridor step indices aligned with `points()` (empty when not populated).
    #[allow(dead_code)]
    pub(crate) fn point_corridor_idx(&self) -> &[u32] {
        &self.point_corridor_idx
    }

    pub(crate) fn push_corridor_tid_checked(&mut self, tid: u32, allow_grow: bool) -> Result<(), NavError> {
        if !allow_grow && self.corridor_tids.len() == self.corridor_tids.capacity() {
            return Err(NavError::Limit);
        }
        self.corridor_tids.push(tid);
        Ok(())
    }

    pub(crate) fn push_point_corridor_idx_checked(&mut self, idx: u32, allow_grow: bool) -> Result<(), NavError> {
        if !allow_grow && self.point_corridor_idx.len() == self.point_corridor_idx.capacity() {
            return Err(NavError::Limit);
        }
        self.point_corridor_idx.push(idx);
        Ok(())
    }

    pub(crate) fn push_point_checked(&mut self, pt: PathPoint, allow_grow: bool) -> Result<(), NavError> {
        if !allow_grow && self.points.len() == self.points.capacity() {
            return Err(NavError::Limit);
        }
        self.points.push(pt);
        Ok(())
    }

    pub(crate) fn push_corridor_checked(&mut self, r: RegionRef, allow_grow: bool) -> Result<(), NavError> {
        if !allow_grow && self.corridor.len() == self.corridor.capacity() {
            return Err(NavError::Limit);
        }
        self.corridor.push(r);
        Ok(())
    }

    pub(crate) fn push_action_checked(&mut self, a: PathAction, allow_grow: bool) -> Result<(), NavError> {
        if !allow_grow && self.actions.len() == self.actions.capacity() {
            return Err(NavError::Limit);
        }
        self.actions.push(a);
        Ok(())
    }

    pub(crate) fn push_tile_checked(&mut self, tile: u32, allow_grow: bool) -> Result<(), NavError> {
        if self.traversed_tiles.last().copied() == Some(tile) {
            return Ok(());
        }
        if !allow_grow && self.traversed_tiles.len() == self.traversed_tiles.capacity() {
            return Err(NavError::Limit);
        }
        self.traversed_tiles.push(tile);
        Ok(())
    }

    pub(crate) fn push_link_checked(&mut self, link_id: u64, allow_grow: bool) -> Result<(), NavError> {
        if link_id == 0 {
            return Ok(());
        }
        if !allow_grow && self.traversed_links.len() == self.traversed_links.capacity() {
            return Err(NavError::Limit);
        }
        self.traversed_links.push(link_id);
        Ok(())
    }

    pub(crate) fn recompute_length(&mut self) {
        let mut total = 0.0f64;
        for pair in self.points.windows(2) {
            let d = match (pair[0].position, pair[1].position) {
                (NavPoint::Two(a), NavPoint::Two(b)) => {
                    let dx = f64::from(b.x) - f64::from(a.x);
                    let dy = f64::from(b.y) - f64::from(a.y);
                    (dx * dx + dy * dy).sqrt()
                }
                (NavPoint::Three(a), NavPoint::Three(b)) => {
                    let dx = f64::from(b.x) - f64::from(a.x);
                    let dy = f64::from(b.y) - f64::from(a.y);
                    let dz = f64::from(b.z) - f64::from(a.z);
                    (dx * dx + dy * dy + dz * dz).sqrt()
                }
                _ => 0.0,
            };
            total += d;
        }
        self.length = total as f32;
    }
}
