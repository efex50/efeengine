//! Bounded BVH assembly over the rectangle builder's spatially ordered regions.

use crate::bake::ground3d::memory::check_scratch;
use crate::bake::types::{BakeError, BakeLimits};
use crate::graph::region::Region;
use crate::graph::spatial::{BvhNode, LEAF_SIZE, SpatialIndex};

enum Task {
    Visit { start: usize, end: usize, slot: usize, depth: usize },
    Join { slot: usize, left: usize },
}

/// Most pending tasks: three per level of a tree that halves its range.
const MAX_TASKS: usize = 3 * usize::BITS as usize;

/// Split contiguous ranges of regions, whose IDs already follow tile and cell order.
/// Each operation either builds one short leaf, schedules two children, or joins two bounds.
pub(super) struct GroundSpatialJob {
    nodes: Vec<BvhNode>,
    order: Vec<u32>,
    tasks: Vec<Task>,
    depth: usize,
}

/// Nodes of the tree over `n` and over `n + 1` regions, by the split rule of [`GroundSpatialJob`].
fn node_counts(n: usize) -> (usize, usize) {
    let (low, high) = if n == 0 { (1, 1) } else { node_counts(n / 2) };
    // Both sizes split into halves of `n / 2` or `n / 2 + 1`.
    let (this, next) = if n.is_multiple_of(2) { (1 + 2 * low, 1 + low + high) } else { (1 + low + high, 1 + 2 * high) };
    (if n <= LEAF_SIZE { 1 } else { this }, if n < LEAF_SIZE { 1 } else { next })
}

impl GroundSpatialJob {
    /// Allocate the arrays at their exact size. `resident` is the memory in use.
    pub(super) fn new(regions: &[Region], resident: u64, limits: BakeLimits) -> Result<Self, BakeError> {
        let mut job = Self { nodes: Vec::new(), order: Vec::new(), tasks: Vec::new(), depth: 0 };
        let Some(first) = regions.first() else { return Ok(job) };
        let nodes = node_counts(regions.len()).0;
        let bytes = nodes * size_of::<BvhNode>() + regions.len() * size_of::<u32>() + MAX_TASKS * size_of::<Task>();
        let value = resident.saturating_add(bytes as u64);
        check_scratch(value, limits)?;
        let error = |_| BakeError::Limit { what: "scratch_bytes", value, limit: limits.max_scratch_bytes };
        job.nodes.try_reserve_exact(nodes).map_err(error)?;
        job.order.try_reserve_exact(regions.len()).map_err(error)?;
        job.tasks.try_reserve_exact(MAX_TASKS).map_err(error)?;
        job.nodes.push(BvhNode { bounds: first.bounds, left_or_start: 0, count: 0 });
        job.tasks.push(Task::Visit { start: 0, end: regions.len(), slot: 0, depth: 1 });
        Ok(job)
    }

    pub(super) fn step(&mut self, regions: &[Region]) -> bool {
        match self.tasks.pop() {
            Some(Task::Visit { start, end, slot, depth }) => {
                let count = end - start;
                if count <= LEAF_SIZE {
                    let mut bounds = regions[start].bounds;
                    for region in &regions[start..end] {
                        self.order.push(region.id);
                        bounds = bounds.union(region.bounds);
                    }
                    self.nodes[slot] = BvhNode { bounds, left_or_start: start as u32, count: count as u32 };
                    self.depth = self.depth.max(depth);
                } else {
                    let left = self.nodes.len();
                    let placeholder = self.nodes[slot];
                    self.nodes.extend([placeholder, placeholder]);
                    let mid = start + count / 2;
                    self.tasks.push(Task::Join { slot, left });
                    self.tasks.push(Task::Visit { start: mid, end, slot: left + 1, depth: depth + 1 });
                    self.tasks.push(Task::Visit { start, end: mid, slot: left, depth: depth + 1 });
                }
            }
            Some(Task::Join { slot, left }) => {
                let bounds = self.nodes[left].bounds.union(self.nodes[left + 1].bounds);
                self.nodes[slot] = BvhNode { bounds, left_or_start: left as u32, count: 0 };
            }
            None => return true,
        }
        self.tasks.is_empty()
    }

    pub(super) fn memory_bytes_estimate(&self) -> u64 {
        (self.nodes.capacity() * size_of::<BvhNode>()
            + self.order.capacity() * size_of::<u32>()
            + self.tasks.capacity() * size_of::<Task>()) as u64
    }

    pub(super) fn finish(self) -> SpatialIndex {
        SpatialIndex::from_raw(self.nodes.into_boxed_slice(), self.order.into_boxed_slice(), self.depth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_count_follows_the_split_rule() {
        fn count(n: usize) -> usize {
            if n <= LEAF_SIZE { 1 } else { 1 + count(n / 2) + count(n - n / 2) }
        }
        for n in (1..600).chain([4095, 4096, 4097, 250_000]) {
            assert_eq!(node_counts(n), (count(n), count(n + 1)), "{n}");
        }
    }
}
