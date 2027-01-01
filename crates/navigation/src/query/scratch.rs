//! Reusable pre-allocated search, reconstruction, BVH traversal and funnel smoothing scratch memory.

use crate::error::NavError;
use crate::graph::region::ActionKind;
use crate::ids::RegionRef;
use crate::query::heap::{IndexedMinHeap, NOT_IN_HEAP};
use crate::query::path::PathAction;
use crate::units::{NavPoint, Q2Point, QPoint};

/// Sentinel `parent_slot` for the start state.
pub const NO_PARENT: u32 = u32::MAX;
/// Sentinel `incoming_tid` for the synthetic start state.
pub const START_TID: u32 = u32::MAX - 1;
/// Sentinel `incoming_tid` for the synthetic goal state.
pub const GOAL_TID: u32 = u32::MAX;

/// Default stack capacity for iterative BVH traversal (covers balanced trees up to `2^128` regions).
const DEFAULT_BVH_STACK_CAP: usize = 128;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SearchNode {
    pub state_key: u32,
    pub region: u32,
    pub entry: Q2Point,
    pub g_cost: u64,
    pub h_cost: u64,
    pub f_cost: u64,
    pub parent_slot: u32,
    pub incoming_tid: u32,
    pub closed: bool,
}

#[derive(Clone, Copy, Debug)]
struct HashBucket {
    key: u32,
    slot: u32,
    stamp: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CorridorStep {
    pub region: u32,
    pub incoming_tid: u32,
    pub arrival: Q2Point,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FunnelPortal {
    pub right: QPoint,
    pub left: QPoint,
    pub from_region: u32,
    pub to_region: u32,
    pub from_area: u8,
    pub to_area: u8,
    pub to_step: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RawPathPoint {
    pub pos: QPoint,
    pub area: u8,
    pub action: Option<u32>,
    pub corridor_idx: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingAction {
    pub kind: ActionKind,
    pub link_id: u64,
    pub takeoff: QPoint,
    pub landing: QPoint,
    pub initial_velocity: Option<NavPoint>,
    pub duration_ticks: u32,
    pub user_tag: u32,
    pub support_id: u64,
    pub takeoff_interval: Option<(QPoint, QPoint)>,
}

impl PendingAction {
    pub(crate) fn to_path_action(self, mode: crate::units::NavMode, q: crate::units::Quantizer) -> PathAction {
        PathAction {
            kind: self.kind,
            link_id: self.link_id,
            takeoff: q.dequantize_point(mode, self.takeoff),
            landing: q.dequantize_point(mode, self.landing),
            initial_velocity: self.initial_velocity,
            duration_ticks: self.duration_ticks,
            user_tag: self.user_tag,
            support_id: self.support_id,
            takeoff_interval: self.takeoff_interval.map(|(a, b)| (q.dequantize_point(mode, a), q.dequantize_point(mode, b))),
        }
    }
}

/// Reusable scratch buffers shared across sequential queries with zero heap allocations after warm-up.
///
/// The internal open-addressed hash table is used exclusively for O(1) `state_key -> slot` lookup;
/// it is never iterated, so search ordering is completely independent of hash layout.
#[derive(Debug)]
pub struct SearchScratch {
    pub(crate) state_capacity: usize,
    pub(crate) point_capacity: usize,
    pub(crate) heap: IndexedMinHeap,
    pub(crate) nodes: Vec<SearchNode>,
    pub(crate) heap_pos: Vec<u32>,
    buckets: Vec<HashBucket>,
    bucket_mask: usize,
    stamp: u32,
    pub(crate) bvh_stack: Vec<u32>,
    pub(crate) corridor_steps: Vec<CorridorStep>,
    pub(crate) corridor_refs: Vec<RegionRef>,
    pub(crate) portals: Vec<FunnelPortal>,
    pub(crate) raw_points: Vec<RawPathPoint>,
    pub(crate) run_points: Vec<RawPathPoint>,
    pub(crate) fallback_points: Vec<RawPathPoint>,
    pub(crate) pending_actions: Vec<PendingAction>,
    pub(crate) traversed_tiles: Vec<u32>,
    pub(crate) traversed_links: Vec<u64>,
}

impl SearchScratch {
    /// Allocate scratch storage sized for up to `states` discovered search states and `points` path points.
    pub fn with_capacity(states: usize, points: usize) -> Result<Self, NavError> {
        Self::with_full_capacity(states, points, states.max(points), states.max(points), DEFAULT_BVH_STACK_CAP)
    }

    /// Allocate scratch storage with explicit capacities for every internal buffer.
    pub fn with_full_capacity(states: usize, points: usize, corridor: usize, actions: usize, bvh_depth: usize) -> Result<Self, NavError> {
        if states == 0 || points == 0 || corridor == 0 {
            return Err(NavError::InvalidArgument);
        }
        let table_len = states.checked_mul(2).and_then(usize::checked_next_power_of_two).ok_or(NavError::Limit)?;
        let stack_cap = bvh_depth.max(DEFAULT_BVH_STACK_CAP);
        let action_cap = actions.max(1);
        Ok(Self {
            state_capacity: states,
            point_capacity: points,
            heap: IndexedMinHeap::with_capacity(states),
            nodes: Vec::with_capacity(states),
            heap_pos: Vec::with_capacity(states),
            buckets: vec![HashBucket { key: 0, slot: 0, stamp: 0 }; table_len],
            bucket_mask: table_len - 1,
            stamp: 1,
            bvh_stack: Vec::with_capacity(stack_cap),
            corridor_steps: Vec::with_capacity(corridor),
            corridor_refs: Vec::with_capacity(corridor),
            portals: Vec::with_capacity(corridor),
            raw_points: Vec::with_capacity(points),
            run_points: Vec::with_capacity(points),
            fallback_points: Vec::with_capacity(points),
            pending_actions: Vec::with_capacity(action_cap),
            traversed_tiles: Vec::with_capacity(corridor),
            traversed_links: Vec::with_capacity(action_cap),
        })
    }

    /// Maximum number of discovered search states supported without reallocation.
    pub const fn state_capacity(&self) -> usize {
        self.state_capacity
    }

    /// Maximum number of output path points supported without reallocation.
    pub const fn point_capacity(&self) -> usize {
        self.point_capacity
    }

    /// Reset all search buffers in O(1) time (amortized across `u32::MAX` queries) without freeing memory.
    pub fn clear(&mut self) {
        self.heap.clear();
        self.nodes.clear();
        self.heap_pos.clear();
        self.bvh_stack.clear();
        self.corridor_steps.clear();
        self.corridor_refs.clear();
        self.portals.clear();
        self.raw_points.clear();
        self.run_points.clear();
        self.fallback_points.clear();
        self.pending_actions.clear();
        self.traversed_tiles.clear();
        self.traversed_links.clear();
        if self.stamp == u32::MAX {
            for b in &mut self.buckets {
                b.stamp = 0;
            }
            self.stamp = 1;
        } else {
            self.stamp += 1;
        }
    }

    #[inline]
    fn hash_key(key: u32) -> usize {
        // Fibonacci/Murmur3-style avalanche mixer (deterministic across architectures).
        let mut x = key;
        x ^= x >> 16;
        x = x.wrapping_mul(0x7feb_352d);
        x ^= x >> 15;
        x = x.wrapping_mul(0x846c_a68b);
        x ^= x >> 16;
        x as usize
    }

    /// Look up an existing state slot by `state_key` for the current query stamp.
    pub(crate) fn lookup_state(&self, state_key: u32) -> Option<u32> {
        let mut idx = Self::hash_key(state_key) & self.bucket_mask;
        loop {
            let bucket = self.buckets[idx];
            if bucket.stamp != self.stamp {
                return None;
            }
            if bucket.key == state_key {
                return Some(bucket.slot);
            }
            idx = (idx + 1) & self.bucket_mask;
        }
    }

    /// Allocate a new state slot and register it in the stamped lookup table.
    pub(crate) fn alloc_state(&mut self, node: SearchNode) -> Result<u32, NavError> {
        if self.nodes.len() >= self.state_capacity {
            return Err(NavError::SearchLimit);
        }
        let slot = self.nodes.len() as u32;
        self.nodes.push(node);
        self.heap_pos.push(NOT_IN_HEAP);
        let mut idx = Self::hash_key(node.state_key) & self.bucket_mask;
        loop {
            let bucket = &mut self.buckets[idx];
            if bucket.stamp != self.stamp {
                bucket.key = node.state_key;
                bucket.slot = slot;
                bucket.stamp = self.stamp;
                return Ok(slot);
            }
            idx = (idx + 1) & self.bucket_mask;
        }
    }

    pub(crate) fn push_portal(&mut self, p: FunnelPortal) -> Result<(), NavError> {
        if self.portals.len() == self.portals.capacity() {
            return Err(NavError::Limit);
        }
        self.portals.push(p);
        Ok(())
    }

    pub(crate) fn push_pending_action(&mut self, a: PendingAction) -> Result<u32, NavError> {
        if self.pending_actions.len() == self.pending_actions.capacity() {
            return Err(NavError::Limit);
        }
        let idx = self.pending_actions.len() as u32;
        self.pending_actions.push(a);
        Ok(idx)
    }

    pub(crate) fn push_corridor_step(&mut self, s: CorridorStep) -> Result<(), NavError> {
        if self.corridor_steps.len() == self.corridor_steps.capacity() {
            return Err(NavError::Limit);
        }
        self.corridor_steps.push(s);
        Ok(())
    }

    pub(crate) fn push_link(&mut self, link_id: u64) -> Result<(), NavError> {
        if link_id == 0 {
            return Ok(());
        }
        if self.traversed_links.len() == self.traversed_links.capacity() {
            return Err(NavError::Limit);
        }
        self.traversed_links.push(link_id);
        Ok(())
    }
}

fn clone_vec_preserve_cap<T: Copy>(src: &[T], cap: usize) -> Vec<T> {
    let mut dst = Vec::with_capacity(cap);
    dst.extend_from_slice(src);
    dst
}

impl Clone for SearchScratch {
    fn clone(&self) -> Self {
        Self {
            state_capacity: self.state_capacity,
            point_capacity: self.point_capacity,
            heap: self.heap.clone(),
            nodes: clone_vec_preserve_cap(&self.nodes, self.nodes.capacity()),
            heap_pos: clone_vec_preserve_cap(&self.heap_pos, self.heap_pos.capacity()),
            buckets: self.buckets.clone(),
            bucket_mask: self.bucket_mask,
            stamp: self.stamp,
            bvh_stack: clone_vec_preserve_cap(&self.bvh_stack, self.bvh_stack.capacity()),
            corridor_steps: clone_vec_preserve_cap(&self.corridor_steps, self.corridor_steps.capacity()),
            corridor_refs: clone_vec_preserve_cap(&self.corridor_refs, self.corridor_refs.capacity()),
            portals: clone_vec_preserve_cap(&self.portals, self.portals.capacity()),
            raw_points: clone_vec_preserve_cap(&self.raw_points, self.raw_points.capacity()),
            run_points: clone_vec_preserve_cap(&self.run_points, self.run_points.capacity()),
            fallback_points: clone_vec_preserve_cap(&self.fallback_points, self.fallback_points.capacity()),
            pending_actions: clone_vec_preserve_cap(&self.pending_actions, self.pending_actions.capacity()),
            traversed_tiles: clone_vec_preserve_cap(&self.traversed_tiles, self.traversed_tiles.capacity()),
            traversed_links: clone_vec_preserve_cap(&self.traversed_links, self.traversed_links.capacity()),
        }
    }
}
