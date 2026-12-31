//! Mathematical floor-division tiling math and an iterative steppable BVH builder matching
//! [`SpatialIndex::build`] bit-for-bit.

use crate::bake::types::BakeError;
use crate::graph::region::Region;
use crate::graph::spatial::{BvhNode, LEAF_SIZE, SpatialIndex};
use crate::units::NavMode;

/// Mathematical floor division `floor(a / b)` for `b > 0` (safe for negative coordinates).
pub const fn div_floor_i64(a: i64, b: i64) -> i64 {
    debug_assert!(b > 0);
    let q = a / b;
    let r = a % b;
    if r < 0 { q - 1 } else { q }
}

/// Mathematical floor division `floor(a / b)` for `b > 0` (safe for negative coordinates).
pub const fn div_floor_i32(a: i32, b: i32) -> i32 {
    debug_assert!(b > 0);
    let q = a / b;
    let r = a % b;
    if r < 0 { q - 1 } else { q }
}

/// Canonical integer tile coordinate ordered row-major by `(ty, tx)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TileCoord {
    /// Vertical tile index (`floor(y / tile_size_q)`).
    pub ty: i32,
    /// Horizontal tile index (`floor(x / tile_size_q)`).
    pub tx: i32,
}

impl TileCoord {
    /// Map a quantized point `(x, y)` to its containing tile using floor division.
    pub const fn from_point(x: i32, y: i32, tile_size_q: i32) -> Self {
        Self { ty: div_floor_i32(y, tile_size_q), tx: div_floor_i32(x, tile_size_q) }
    }

    /// Return the closed tile bounds `[x0, x1] x [y0, y1]` in `i64` quanta.
    pub const fn bounds_i64(self, tile_size_q: i32) -> (i64, i64, i64, i64) {
        let s = tile_size_q as i64;
        let x0 = self.tx as i64 * s;
        let y0 = self.ty as i64 * s;
        (x0, y0, x0 + s, y0 + s)
    }
}

struct BuildFrame {
    start: usize,
    end: usize,
    slot: usize,
    depth: usize,
}

/// Iterative, resumable flat BVH builder producing the exact same node layout as [`SpatialIndex::build`].
pub struct SpatialBuildJob {
    mode: NavMode,
    order: Vec<u32>,
    nodes: Vec<BvhNode>,
    stack: Vec<BuildFrame>,
    max_depth: usize,
    done_nodes: u64,
    estimated_total: u64,
}

impl SpatialBuildJob {
    /// Create a new builder over `regions`.
    pub fn new(regions: &[Region], mode: NavMode) -> Self {
        let count = regions.len();
        if count == 0 {
            return Self { mode, order: Vec::new(), nodes: Vec::new(), stack: Vec::new(), max_depth: 0, done_nodes: 0, estimated_total: 0 };
        }
        let order: Vec<u32> = (0..count).map(|i| i as u32).collect();
        let mut nodes = Vec::with_capacity(count * 2);
        nodes.push(BvhNode { bounds: regions[0].bounds, left_or_start: 0, count: 0 });
        let stack = vec![BuildFrame { start: 0, end: count, slot: 0, depth: 1 }];
        let estimated_total = ((count / LEAF_SIZE) * 2 + 1) as u64;
        Self { mode, order, nodes, stack, max_depth: 0, done_nodes: 0, estimated_total }
    }

    /// Number of BVH nodes finalized so far.
    pub const fn done_nodes(&self) -> u64 {
        self.done_nodes
    }

    /// Estimated total BVH nodes to finalize.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate scratch memory currently held in bytes.
    pub fn memory_bytes_estimate(&self) -> u64 {
        (self.order.capacity() * 4
            + self.nodes.capacity() * std::mem::size_of::<BvhNode>()
            + self.stack.capacity() * std::mem::size_of::<BuildFrame>()) as u64
    }

    /// Process one BVH node (leaf finalization or internal split). Returns `true` when finished.
    pub fn step_one(&mut self, regions: &[Region]) -> Result<bool, BakeError> {
        let Some(frame) = self.stack.pop() else {
            return Ok(true);
        };
        let slice = &mut self.order[frame.start..frame.end];
        let mut bounds = regions[slice[0] as usize].bounds;
        let first_c = bounds.center_doubled();
        let mut c_min = first_c;
        let mut c_max = first_c;
        for &rid in &slice[1..] {
            let b = regions[rid as usize].bounds;
            bounds = bounds.union(b);
            let c = b.center_doubled();
            c_min.x = c_min.x.min(c.x);
            c_min.y = c_min.y.min(c.y);
            c_min.z = c_min.z.min(c.z);
            c_max.x = c_max.x.max(c.x);
            c_max.y = c_max.y.max(c.y);
            c_max.z = c_max.z.max(c.z);
        }

        let count = slice.len();
        self.done_nodes += 1;
        if count <= LEAF_SIZE {
            let left_or_start = u32::try_from(frame.start).map_err(|_| BakeError::Limit {
                what: "bvh_region_offset",
                value: frame.start as u64,
                limit: u64::from(u32::MAX),
            })?;
            let count_u32 = u32::try_from(count).map_err(|_| BakeError::Limit {
                what: "bvh_leaf_count",
                value: count as u64,
                limit: u64::from(u32::MAX),
            })?;
            self.nodes[frame.slot] = BvhNode { bounds, left_or_start, count: count_u32 };
            self.max_depth = self.max_depth.max(frame.depth);
            return Ok(self.stack.is_empty());
        }

        let span_x = (c_max.x as i128 - c_min.x as i128) as u128;
        let span_y = (c_max.y as i128 - c_min.y as i128) as u128;
        let span_z = if self.mode.is_3d() { (c_max.z as i128 - c_min.z as i128) as u128 } else { 0 };
        let axis = if span_x >= span_y && span_x >= span_z {
            0
        } else if span_y >= span_z {
            1
        } else {
            2
        };

        slice.sort_by_key(|&rid| {
            let c = regions[rid as usize].bounds.center_doubled();
            let coord = match axis {
                0 => c.x,
                1 => c.y,
                _ => c.z,
            };
            (coord, rid)
        });

        let left_idx = u32::try_from(self.nodes.len()).map_err(|_| BakeError::Limit {
            what: "bvh_node_count",
            value: self.nodes.len() as u64,
            limit: u64::from(u32::MAX),
        })?;
        self.nodes.push(BvhNode { bounds, left_or_start: 0, count: 0 });
        self.nodes.push(BvhNode { bounds, left_or_start: 0, count: 0 });
        self.nodes[frame.slot] = BvhNode { bounds, left_or_start: left_idx, count: 0 };

        let mid = frame.start + count / 2;
        // Push right first so left is popped next (matching recursive preorder).
        self.stack.push(BuildFrame { start: mid, end: frame.end, slot: left_idx as usize + 1, depth: frame.depth + 1 });
        self.stack.push(BuildFrame { start: frame.start, end: mid, slot: left_idx as usize, depth: frame.depth + 1 });
        Ok(false)
    }

    /// Consume the completed builder into a [`SpatialIndex`].
    pub fn finish(self) -> SpatialIndex {
        SpatialIndex::from_raw(self.nodes.into_boxed_slice(), self.order.into_boxed_slice(), self.max_depth)
    }
}
