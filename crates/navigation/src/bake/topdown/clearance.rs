//! Exact integer edge-distance predicates, whole-cell clearance checks and deterministic flat
//! edge BVH for top-down 2D radius erosion.

use crate::bake::input::{Aabb2Q, NormalizedTopDown};
use crate::bake::topdown::rings::{PointInRing, point_in_ring_i32};
use crate::bake::types::BakeError;
use crate::geometry::predicates::segments_intersect_closed_i64;

const EDGE_LEAF_SIZE: usize = 4;

/// Axis-aligned closed square/rectangular cell in integer quanta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellBox {
    /// Minimum X coordinate in quanta.
    pub x0: i32,
    /// Minimum Y coordinate in quanta.
    pub y0: i32,
    /// Maximum X coordinate in quanta.
    pub x1: i32,
    /// Maximum Y coordinate in quanta.
    pub y1: i32,
}

impl CellBox {
    /// Construct a cell box from corner coordinates.
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    /// Cell side length along X (equals side length along Y for quadtree squares).
    pub const fn width(self) -> i32 {
        self.x1 - self.x0
    }

    /// Exact doubled center `(x0 + x1, y0 + y1)` in `i64` quanta.
    pub const fn center_doubled(self) -> (i64, i64) {
        (self.x0 as i64 + self.x1 as i64, self.y0 as i64 + self.y1 as i64)
    }

    /// The 4 corners of the cell in CCW order.
    pub const fn corners(self) -> [(i32, i32); 4] {
        [(self.x0, self.y0), (self.x1, self.y0), (self.x1, self.y1), (self.x0, self.y1)]
    }

    /// Return `true` when `p` lies inside or on the closed cell boundary.
    pub const fn contains_point(self, p: (i32, i32)) -> bool {
        p.0 >= self.x0 && p.0 <= self.x1 && p.1 >= self.y0 && p.1 <= self.y1
    }

    /// Return `true` when this cell intersects `box_q` when expanded by `margin` in `i64` math.
    pub const fn intersects_expanded(self, box_q: Aabb2Q, margin: i64) -> bool {
        let min_x = self.x0 as i64 - margin;
        let max_x = self.x1 as i64 + margin;
        let min_y = self.y0 as i64 - margin;
        let max_y = self.y1 as i64 + margin;
        min_x <= box_q.max.0 as i64 && max_x >= box_q.min.0 as i64 && min_y <= box_q.max.1 as i64 && max_y >= box_q.min.1 as i64
    }
}

/// Boundary segment contributing to agent-radius exclusion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdgeSeg {
    /// Start vertex in quanta.
    pub a: (i32, i32),
    /// End vertex in quanta.
    pub b: (i32, i32),
    /// Tight quantized bounds of `[a, b]`.
    pub bounds: Aabb2Q,
}

impl EdgeSeg {
    /// Create a segment record and precompute its tight box.
    pub const fn new(a: (i32, i32), b: (i32, i32)) -> Self {
        let min_x = if a.0 < b.0 { a.0 } else { b.0 };
        let max_x = if a.0 > b.0 { a.0 } else { b.0 };
        let min_y = if a.1 < b.1 { a.1 } else { b.1 };
        let max_y = if a.1 > b.1 { a.1 } else { b.1 };
        Self { a, b, bounds: Aabb2Q { min: (min_x, min_y), max: (max_x, max_y) } }
    }
}

/// Exact distance relationship between a whole cell and one excluded boundary segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeRelation {
    /// Every point in the cell lies at Euclidean distance `>= clearance_q` from the segment.
    Clear,
    /// By convexity of distance-to-segment, every point in the cell is strictly closer than `clearance_q`.
    Pruned,
    /// Part of the cell is closer than `clearance_q` (or crosses the edge), so subdivision may succeed.
    Ambiguous,
}

/// Exact integer test for `dist_sq(p, [a, b]) >= r_sq` (zero floats, zero rounding).
pub fn point_to_segment_at_least_r(p: (i32, i32), a: (i32, i32), b: (i32, i32), r_sq: u128) -> bool {
    let abx = b.0 as i128 - a.0 as i128;
    let aby = b.1 as i128 - a.1 as i128;
    let apx = p.0 as i128 - a.0 as i128;
    let apy = p.1 as i128 - a.1 as i128;
    let len_sq_i = abx * abx + aby * aby;
    if len_sq_i == 0 {
        return (apx * apx + apy * apy) as u128 >= r_sq;
    }
    let dot = apx * abx + apy * aby;
    if dot <= 0 {
        return (apx * apx + apy * apy) as u128 >= r_sq;
    }
    if dot >= len_sq_i {
        let bpx = p.0 as i128 - b.0 as i128;
        let bpy = p.1 as i128 - b.1 as i128;
        return (bpx * bpx + bpy * bpy) as u128 >= r_sq;
    }
    let cross = abx * apy - aby * apx;
    let cross_sq = (cross * cross) as u128;
    let len_sq = len_sq_i as u128;
    match r_sq.checked_mul(len_sq) {
        Some(rhs) => cross_sq >= rhs,
        None => false, // rhs exceeds u128::MAX while cross_sq <= 2^118.
    }
}

/// Minimum squared distance from `p` to closed box `cell`.
pub const fn point_to_cell_dist_sq(p: (i32, i32), cell: CellBox) -> u128 {
    let dx = if p.0 < cell.x0 {
        cell.x0 as i128 - p.0 as i128
    } else if p.0 > cell.x1 {
        p.0 as i128 - cell.x1 as i128
    } else {
        0
    };
    let dy = if p.1 < cell.y0 {
        cell.y0 as i128 - p.1 as i128
    } else if p.1 > cell.y1 {
        p.1 as i128 - cell.y1 as i128
    } else {
        0
    };
    (dx * dx + dy * dy) as u128
}

/// Return `true` when segment `[a, b]` shares any point with closed box `cell`.
pub fn segment_intersects_cell(a: (i32, i32), b: (i32, i32), cell: CellBox) -> bool {
    let seg_min_x = a.0.min(b.0);
    let seg_max_x = a.0.max(b.0);
    let seg_min_y = a.1.min(b.1);
    let seg_max_y = a.1.max(b.1);
    if seg_max_x < cell.x0 || seg_min_x > cell.x1 || seg_max_y < cell.y0 || seg_min_y > cell.y1 {
        return false;
    }
    if cell.contains_point(a) || cell.contains_point(b) {
        return true;
    }
    let a64 = (a.0 as i64, a.1 as i64);
    let b64 = (b.0 as i64, b.1 as i64);
    let c0 = (cell.x0 as i64, cell.y0 as i64);
    let c1 = (cell.x1 as i64, cell.y0 as i64);
    let c2 = (cell.x1 as i64, cell.y1 as i64);
    let c3 = (cell.x0 as i64, cell.y1 as i64);
    segments_intersect_closed_i64(a64, b64, c0, c1)
        || segments_intersect_closed_i64(a64, b64, c1, c2)
        || segments_intersect_closed_i64(a64, b64, c2, c3)
        || segments_intersect_closed_i64(a64, b64, c3, c0)
}

/// Exact whole-cell vs excluded-edge distance classification for required clearance `r_q`.
///
/// Safe against floating-point rounding and `i128` overflow for all coordinates in `[-MAX_COORD_Q, MAX_COORD_Q]`.
pub fn cell_edge_relation(cell: CellBox, seg: &EdgeSeg, r_q: i64) -> EdgeRelation {
    if !cell.intersects_expanded(seg.bounds, r_q) {
        return EdgeRelation::Clear;
    }
    let Some(r_sq) = (r_q as u128).checked_mul(r_q as u128) else {
        return EdgeRelation::Pruned;
    };
    let intersects = segment_intersects_cell(seg.a, seg.b, cell);
    let mut all_corners_blocked = true;
    let mut all_corners_clear = !intersects;
    for corner in cell.corners() {
        let ok = point_to_segment_at_least_r(corner, seg.a, seg.b, r_sq);
        if ok {
            all_corners_blocked = false;
        } else {
            all_corners_clear = false;
        }
    }
    if all_corners_blocked {
        return EdgeRelation::Pruned;
    }
    if all_corners_clear && point_to_cell_dist_sq(seg.a, cell) >= r_sq && point_to_cell_dist_sq(seg.b, cell) >= r_sq {
        EdgeRelation::Clear
    } else {
        EdgeRelation::Ambiguous
    }
}

/// Flat node inside [`EdgeIndex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdgeBvhNode {
    /// Bounding box enclosing all segments in this subtree.
    pub bounds: Aabb2Q,
    /// Left child index (`right = left + 1`) when `count == 0`, else start inside `order`.
    pub left_or_start: u32,
    /// Segment count for leaf nodes (`0` for internal nodes).
    pub count: u32,
}

impl EdgeBvhNode {
    /// Returns `true` for leaf nodes.
    pub const fn is_leaf(self) -> bool {
        self.count > 0
    }
}

/// Deterministic flat BVH accelerating whole-cell edge-clearance queries.
#[derive(Clone, Debug)]
pub struct EdgeIndex {
    edges: Box<[EdgeSeg]>,
    nodes: Box<[EdgeBvhNode]>,
    order: Box<[u32]>,
}

impl EdgeIndex {
    /// Excluded boundary segments stored in canonical order.
    pub fn edges(&self) -> &[EdgeSeg] {
        &self.edges
    }

    /// Flat BVH nodes (`0` is the root when non-empty).
    pub fn nodes(&self) -> &[EdgeBvhNode] {
        &self.nodes
    }

    /// Segment indices referenced by leaf nodes.
    pub fn order(&self) -> &[u32] {
        &self.order
    }

    /// Returns `true` when there are no boundary edges.
    pub const fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Estimated heap footprint in bytes.
    pub fn memory_bytes_estimate(&self) -> u64 {
        (self.edges.len() * std::mem::size_of::<EdgeSeg>() + self.nodes.len() * std::mem::size_of::<EdgeBvhNode>() + self.order.len() * 4)
            as u64
    }
}

struct EdgeBuildFrame {
    start: usize,
    end: usize,
    slot: usize,
}

/// Steppable builder for [`EdgeIndex`] over every excluded boundary ring of a [`NormalizedTopDown`].
pub struct EdgeIndexBuildJob {
    edges: Vec<EdgeSeg>,
    order: Vec<u32>,
    nodes: Vec<EdgeBvhNode>,
    stack: Vec<EdgeBuildFrame>,
    done_nodes: u64,
    estimated_total: u64,
}

impl EdgeIndexBuildJob {
    /// Collect all excluded boundary edges (walkable outers + holes, obstacle outers + holes).
    pub fn new(normalized: &NormalizedTopDown) -> Self {
        let mut edges = Vec::new();
        for poly in normalized.walkable().iter().chain(normalized.obstacles().iter()) {
            push_ring_edges(&mut edges, &poly.outer.vertices);
            for hole in &poly.holes {
                push_ring_edges(&mut edges, &hole.vertices);
            }
        }
        let count = edges.len();
        if count == 0 {
            return Self { edges, order: Vec::new(), nodes: Vec::new(), stack: Vec::new(), done_nodes: 0, estimated_total: 0 };
        }
        let order: Vec<u32> = (0..count).map(|i| i as u32).collect();
        let mut nodes = Vec::with_capacity(count * 2);
        nodes.push(EdgeBvhNode { bounds: edges[0].bounds, left_or_start: 0, count: 0 });
        let stack = vec![EdgeBuildFrame { start: 0, end: count, slot: 0 }];
        let estimated_total = ((count / EDGE_LEAF_SIZE) * 2 + 1) as u64;
        Self { edges, order, nodes, stack, done_nodes: 0, estimated_total }
    }

    /// Nodes finalized so far.
    pub const fn done_nodes(&self) -> u64 {
        self.done_nodes
    }

    /// Estimated total nodes.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate scratch bytes currently allocated.
    pub fn memory_bytes_estimate(&self) -> u64 {
        (self.edges.capacity() * std::mem::size_of::<EdgeSeg>()
            + self.nodes.capacity() * std::mem::size_of::<EdgeBvhNode>()
            + self.order.capacity() * 4
            + self.stack.capacity() * std::mem::size_of::<EdgeBuildFrame>()) as u64
    }

    /// Finalize one BVH node. Returns `true` when construction finishes.
    pub fn step_one(&mut self) -> Result<bool, BakeError> {
        let Some(frame) = self.stack.pop() else {
            return Ok(true);
        };
        let slice = &mut self.order[frame.start..frame.end];
        let mut min_x = self.edges[slice[0] as usize].bounds.min.0;
        let mut min_y = self.edges[slice[0] as usize].bounds.min.1;
        let mut max_x = self.edges[slice[0] as usize].bounds.max.0;
        let mut max_y = self.edges[slice[0] as usize].bounds.max.1;
        let (fcx, fcy) = edge_center_q2(self.edges[slice[0] as usize].bounds);
        let (mut cmin_x, mut cmax_x) = (fcx, fcx);
        let (mut cmin_y, mut cmax_y) = (fcy, fcy);
        for &eid in &slice[1..] {
            let b = self.edges[eid as usize].bounds;
            min_x = min_x.min(b.min.0);
            min_y = min_y.min(b.min.1);
            max_x = max_x.max(b.max.0);
            max_y = max_y.max(b.max.1);
            let (cx, cy) = edge_center_q2(b);
            cmin_x = cmin_x.min(cx);
            cmax_x = cmax_x.max(cx);
            cmin_y = cmin_y.min(cy);
            cmax_y = cmax_y.max(cy);
        }
        let bounds = Aabb2Q { min: (min_x, min_y), max: (max_x, max_y) };
        let count = slice.len();
        self.done_nodes += 1;
        if count <= EDGE_LEAF_SIZE {
            let left_or_start = u32::try_from(frame.start).map_err(|_| BakeError::Limit {
                what: "edge_bvh_offset",
                value: frame.start as u64,
                limit: u64::from(u32::MAX),
            })?;
            self.nodes[frame.slot] = EdgeBvhNode { bounds, left_or_start, count: count as u32 };
            return Ok(self.stack.is_empty());
        }
        let span_x = (cmax_x as i128 - cmin_x as i128) as u128;
        let span_y = (cmax_y as i128 - cmin_y as i128) as u128;
        let use_x = span_x >= span_y;
        slice.sort_by_key(|&eid| {
            let (cx, cy) = edge_center_q2(self.edges[eid as usize].bounds);
            (if use_x { cx } else { cy }, eid)
        });
        let left_idx = u32::try_from(self.nodes.len()).map_err(|_| BakeError::Limit {
            what: "edge_bvh_nodes",
            value: self.nodes.len() as u64,
            limit: u64::from(u32::MAX),
        })?;
        self.nodes.push(EdgeBvhNode { bounds, left_or_start: 0, count: 0 });
        self.nodes.push(EdgeBvhNode { bounds, left_or_start: 0, count: 0 });
        self.nodes[frame.slot] = EdgeBvhNode { bounds, left_or_start: left_idx, count: 0 };
        let mid = frame.start + count / 2;
        self.stack.push(EdgeBuildFrame { start: mid, end: frame.end, slot: left_idx as usize + 1 });
        self.stack.push(EdgeBuildFrame { start: frame.start, end: mid, slot: left_idx as usize });
        Ok(false)
    }

    /// Consume the completed builder into an [`EdgeIndex`].
    pub fn finish(self) -> EdgeIndex {
        EdgeIndex { edges: self.edges.into_boxed_slice(), nodes: self.nodes.into_boxed_slice(), order: self.order.into_boxed_slice() }
    }
}

/// Exact integer orientation test indicating whether `cell` is fully covered by a simple ring
/// (no edge of the ring intersects `cell` and `(x0, y0)` lies strictly inside).
pub fn cell_ring_relation(
    cell: CellBox,
    ring_bounds: Aabb2Q,
    ring_verts: &[(i32, i32)],
    holes: &[crate::bake::input::NormalizedRing],
) -> RingOverlap {
    if !cell.intersects_expanded(ring_bounds, 0) {
        return RingOverlap::Disjoint;
    }
    for i in 0..ring_verts.len() {
        let a = ring_verts[i];
        let b = ring_verts[(i + 1) % ring_verts.len()];
        if segment_intersects_cell(a, b, cell) {
            return RingOverlap::Partial;
        }
    }
    // No outer edge intersects the cell: check whether cell lies inside outer.
    let p = (cell.x0, cell.y0);
    if point_in_ring_i32(ring_verts, p) != PointInRing::Inside {
        return RingOverlap::Disjoint;
    }
    for hole in holes {
        if !cell.intersects_expanded(hole.bounds, 0) {
            continue;
        }
        for i in 0..hole.vertices.len() {
            let a = hole.vertices[i];
            let b = hole.vertices[(i + 1) % hole.vertices.len()];
            if segment_intersects_cell(a, b, cell) {
                return RingOverlap::Partial;
            }
        }
        if point_in_ring_i32(&hole.vertices, p) == PointInRing::Inside {
            return RingOverlap::Disjoint;
        }
    }
    RingOverlap::Covers
}

/// Relationship between a cell box and a zone (or polygon) with holes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingOverlap {
    /// Cell lies strictly outside the region.
    Disjoint,
    /// Cell boundary crosses an outer or hole edge.
    Partial,
    /// Entire cell lies strictly inside the region (and outside all holes).
    Covers,
}

fn push_ring_edges(out: &mut Vec<EdgeSeg>, verts: &[(i32, i32)]) {
    let n = verts.len();
    for i in 0..n {
        out.push(EdgeSeg::new(verts[i], verts[(i + 1) % n]));
    }
}

const fn edge_center_q2(b: Aabb2Q) -> (i64, i64) {
    (b.min.0 as i64 + b.max.0 as i64, b.min.1 as i64 + b.max.1 as i64)
}
