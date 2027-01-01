//! Bounded BVH assembly over the rectangle builder's spatially ordered regions.

use crate::bake::ground3d::memory::reserve_growth;
use crate::bake::types::{BakeError, BakeLimits};
use crate::graph::region::Region;
use crate::graph::spatial::{BvhNode, LEAF_SIZE, SpatialIndex};

enum Task {
    Visit { start: usize, end: usize, slot: usize, depth: usize },
    Join { slot: usize, left: usize },
}

/// Split contiguous ranges of regions, whose IDs already follow tile and cell order.
/// Each operation either builds one short leaf, schedules two children, or joins two bounds.
pub(super) struct GroundSpatialJob {
    nodes: Vec<BvhNode>,
    order: Vec<u32>,
    tasks: Vec<Task>,
    depth: usize,
}

impl GroundSpatialJob {
    pub(super) fn new(regions: &[Region]) -> Self {
        let mut job = Self { nodes: Vec::new(), order: Vec::new(), tasks: Vec::new(), depth: 0 };
        if let Some(first) = regions.first() {
            job.nodes.push(BvhNode { bounds: first.bounds, left_or_start: 0, count: 0 });
            job.tasks.push(Task::Visit { start: 0, end: regions.len(), slot: 0, depth: 1 });
        }
        job
    }

    pub(super) fn step(&mut self, regions: &[Region], resident: u64, limits: BakeLimits) -> Result<bool, BakeError> {
        let bytes = resident + self.memory_bytes_estimate();
        match self.tasks.pop() {
            Some(Task::Visit { start, end, slot, depth }) => {
                let count = end - start;
                if count <= LEAF_SIZE {
                    reserve_growth(&mut self.order, count, bytes, limits)?;
                    let mut bounds = regions[start].bounds;
                    for region in &regions[start..end] {
                        self.order.push(region.id);
                        bounds = bounds.union(region.bounds);
                    }
                    self.nodes[slot] = BvhNode { bounds, left_or_start: start as u32, count: count as u32 };
                    self.depth = self.depth.max(depth);
                } else {
                    reserve_growth(&mut self.nodes, 2, bytes, limits)?;
                    let bytes = resident + self.memory_bytes_estimate();
                    reserve_growth(&mut self.tasks, 3, bytes, limits)?;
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
            None => return Ok(true),
        }
        Ok(self.tasks.is_empty())
    }

    pub(super) fn memory_bytes_estimate(&self) -> u64 {
        (self.nodes.capacity() * std::mem::size_of::<BvhNode>()
            + self.order.capacity() * std::mem::size_of::<u32>()
            + self.tasks.capacity() * std::mem::size_of::<Task>()) as u64
    }

    pub(super) fn finish(self) -> SpatialIndex {
        SpatialIndex::from_raw(self.nodes.into_boxed_slice(), self.order.into_boxed_slice(), self.depth)
    }
}
