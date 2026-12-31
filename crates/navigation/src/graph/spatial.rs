//! Deterministic flat bounding-volume hierarchy (BVH) over regions.

use crate::error::NavError;
use crate::graph::region::Region;
use crate::units::{AabbQ, NavMode};

pub(crate) const LEAF_SIZE: usize = 4;

/// A single node in the flat [`SpatialIndex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BvhNode {
    /// Quantized bounding box covering all regions in this subtree.
    pub bounds: AabbQ,
    /// If `count == 0`, index of the left child (`right = left + 1`).
    /// Otherwise, starting offset inside `SpatialIndex::region_order`.
    pub left_or_start: u32,
    /// Number of leaf regions (`0` marks an internal node).
    pub count: u32,
}

impl BvhNode {
    /// Returns `true` for leaf nodes.
    pub const fn is_leaf(self) -> bool {
        self.count > 0
    }
}

/// Deterministic flat BVH accelerating bounded nearest-point queries with zero per-query allocation.
#[derive(Clone, Debug)]
pub struct SpatialIndex {
    nodes: Box<[BvhNode]>,
    region_order: Box<[u32]>,
    max_depth: usize,
}

impl SpatialIndex {
    /// Build a flat BVH over `regions` deterministically.
    pub fn build(regions: &[Region], mode: NavMode) -> Result<Self, NavError> {
        let count = regions.len();
        if count == 0 {
            return Ok(Self { nodes: Box::new([]), region_order: Box::new([]), max_depth: 0 });
        }
        let mut order: Vec<u32> = (0..count).map(|i| i as u32).collect();
        let mut nodes = Vec::with_capacity(count * 2);
        nodes.push(BvhNode { bounds: regions[0].bounds, left_or_start: 0, count: 0 });
        let max_depth = build_subtree_into(regions, mode, &mut order, 0, count, &mut nodes, 0, 1)?;
        Ok(Self { nodes: nodes.into_boxed_slice(), region_order: order.into_boxed_slice(), max_depth })
    }

    /// Construct a [`SpatialIndex`] from pre-built flat buffers (used by incremental bake jobs).
    pub(crate) fn from_raw(nodes: Box<[BvhNode]>, region_order: Box<[u32]>, max_depth: usize) -> Self {
        Self { nodes, region_order, max_depth }
    }

    /// Flat slice of BVH nodes (`0` is the root when non-empty).
    pub fn nodes(&self) -> &[BvhNode] {
        &self.nodes
    }

    /// Region indices referenced by leaf nodes.
    pub fn region_order(&self) -> &[u32] {
        &self.region_order
    }

    /// Maximum depth of the built tree (used to size reusable traversal stacks).
    pub const fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// Returns `true` when the index contains no nodes.
    pub const fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

fn build_subtree_into(
    regions: &[Region],
    mode: NavMode,
    order: &mut [u32],
    start: usize,
    end: usize,
    nodes: &mut Vec<BvhNode>,
    slot: usize,
    depth: usize,
) -> Result<usize, NavError> {
    let slice = &mut order[start..end];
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
    if count <= LEAF_SIZE {
        let left_or_start = u32::try_from(start).map_err(|_| NavError::Limit)?;
        let count_u32 = u32::try_from(count).map_err(|_| NavError::Limit)?;
        nodes[slot] = BvhNode { bounds, left_or_start, count: count_u32 };
        return Ok(depth);
    }

    let span_x = (c_max.x as i128 - c_min.x as i128) as u128;
    let span_y = (c_max.y as i128 - c_min.y as i128) as u128;
    let span_z = if mode.is_3d() { (c_max.z as i128 - c_min.z as i128) as u128 } else { 0 };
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

    let left_idx = u32::try_from(nodes.len()).map_err(|_| NavError::Limit)?;
    nodes.push(BvhNode { bounds, left_or_start: 0, count: 0 });
    nodes.push(BvhNode { bounds, left_or_start: 0, count: 0 });
    let mid = start + count / 2;
    let left_depth = build_subtree_into(regions, mode, order, start, mid, nodes, left_idx as usize, depth + 1)?;
    let right_depth = build_subtree_into(regions, mode, order, mid, end, nodes, left_idx as usize + 1, depth + 1)?;
    nodes[slot] = BvhNode { bounds, left_or_start: left_idx, count: 0 };
    Ok(left_depth.max(right_depth))
}
