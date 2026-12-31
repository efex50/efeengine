//! Generational request storage, owner accounting and lazily warmed scratch/path pools.

use std::collections::BTreeMap;

use crate::config::{NavConfig, RequestPriority};
use crate::error::NavError;
use crate::graph::mesh::NavSnapshot;
use crate::ids::{FIRST_GENERATION, MapId, RequestId};
use crate::query::astar::{NavSearch, PathQuery};
use crate::query::filter::NavFilter;
use crate::query::nearest::{NavLocation, NearestQuery, NearestSearch};
use crate::query::path::NavPath;
use crate::query::scratch::SearchScratch;
use crate::runtime::stats::{RequestKind, RequestStatus};

const DEFAULT_BVH_STACK_CAP: usize = 128;

/// Lazily warmed pool of reusable [`SearchScratch`] buffers bounded by `concurrent_searches`.
pub(crate) struct ScratchPool {
    free: Vec<SearchScratch>,
    allocated: usize,
    in_use: usize,
}

impl ScratchPool {
    pub(crate) fn new() -> Self {
        Self { free: Vec::new(), allocated: 0, in_use: 0 }
    }

    pub(crate) fn allocated(&self) -> usize {
        self.allocated
    }

    pub(crate) fn available(&self) -> usize {
        self.free.len()
    }

    pub(crate) fn in_use(&self) -> usize {
        self.in_use
    }

    pub(crate) fn prewarm(&mut self, count: usize, config: &NavConfig) -> Result<(), NavError> {
        let target = count.min(config.concurrent_searches);
        while self.allocated < target {
            let s = alloc_scratch(config)?;
            self.free.push(s);
            self.allocated += 1;
        }
        Ok(())
    }

    pub(crate) fn acquire(&mut self, config: &NavConfig) -> Result<SearchScratch, NavError> {
        if let Some(s) = self.free.pop() {
            self.in_use += 1;
            return Ok(s);
        }
        if self.allocated >= config.concurrent_searches {
            return Err(NavError::Limit);
        }
        let s = alloc_scratch(config)?;
        self.allocated += 1;
        self.in_use += 1;
        Ok(s)
    }

    pub(crate) fn release(&mut self, scratch: SearchScratch) {
        debug_assert!(self.in_use > 0, "scratch pool release without matching acquire");
        self.in_use = self.in_use.saturating_sub(1);
        self.free.push(scratch);
    }
}

fn alloc_scratch(config: &NavConfig) -> Result<SearchScratch, NavError> {
    let states = config.max_states_per_request as usize;
    let points = config.max_path_points;
    let corridor = config.max_corridor_transitions;
    SearchScratch::with_full_capacity(states, points, corridor, corridor, DEFAULT_BVH_STACK_CAP)
}

/// Lazily warmed pool of reusable [`NavPath`] containers.
pub(crate) struct PathPool {
    free: Vec<NavPath>,
}

impl PathPool {
    pub(crate) fn new() -> Self {
        Self { free: Vec::new() }
    }

    pub(crate) fn prewarm(&mut self, count: usize, config: &NavConfig) {
        while self.free.len() < count {
            self.free.push(alloc_path(config));
        }
    }

    pub(crate) fn acquire(&mut self, config: &NavConfig) -> NavPath {
        self.free.pop().unwrap_or_else(|| alloc_path(config))
    }

    pub(crate) fn release(&mut self, mut path: NavPath) {
        path.clear();
        self.free.push(path);
    }
}

fn alloc_path(config: &NavConfig) -> NavPath {
    NavPath::with_capacity(config.max_path_points, config.max_corridor_transitions, config.max_corridor_transitions)
}

#[allow(clippy::large_enum_variant)] // Stored inline in request slots to avoid per-request heap allocation.
pub(crate) enum RequestJob {
    QueuedPath { snapshot: NavSnapshot, query: PathQuery, filter: NavFilter },
    QueuedNearest { snapshot: NavSnapshot, query: NearestQuery, filter: NavFilter },
    RunningPath(NavSearch),
    RunningNearest(NearestSearch),
}

impl RequestJob {
    pub(crate) fn take_scratch(self) -> Option<SearchScratch> {
        match self {
            Self::RunningPath(s) => Some(s.cancel()),
            Self::RunningNearest(s) => Some(s.cancel()),
            Self::QueuedPath { .. } | Self::QueuedNearest { .. } => None,
        }
    }
}

pub(crate) struct RequestEntry {
    pub(crate) map: MapId,
    pub(crate) map_revision: u64,
    pub(crate) owner: u64,
    pub(crate) priority: RequestPriority,
    pub(crate) completed_tick: Option<u64>,
    pub(crate) kind: RequestKind,
    pub(crate) status: RequestStatus,
    pub(crate) job: Option<RequestJob>,
    pub(crate) path_result: Option<NavPath>,
    pub(crate) nearest_result: Option<Option<NavLocation>>,
}

struct RequestSlot {
    generation: u32,
    retired: bool,
    entry: Option<RequestEntry>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct OwnerCounts {
    pub(crate) live: usize,
    pub(crate) active: usize,
    pub(crate) last_admit_seq: u64,
}

/// Generational table of navigation requests with bounded owner tracking.
pub(crate) struct RequestTable {
    slots: Vec<RequestSlot>,
    free_list: Vec<u32>,
    owners: BTreeMap<u64, OwnerCounts>,
    live_count: usize,
    retired_slots: usize,
    next_seq: u64,
}

impl RequestTable {
    pub(crate) fn new() -> Self {
        Self { slots: Vec::new(), free_list: Vec::new(), owners: BTreeMap::new(), live_count: 0, retired_slots: 0, next_seq: 0 }
    }

    pub(crate) fn live_count(&self) -> usize {
        self.live_count
    }

    pub(crate) fn retired_slots(&self) -> usize {
        self.retired_slots
    }

    pub(crate) fn owner_counts(&self, owner: u64) -> OwnerCounts {
        self.owners.get(&owner).copied().unwrap_or_default()
    }

    pub(crate) fn mark_owner_admitted(&mut self, owner: u64, admit_seq: u64) {
        let entry = self.owners.entry(owner).or_default();
        entry.active += 1;
        entry.last_admit_seq = admit_seq;
    }

    pub(crate) fn mark_owner_finished(&mut self, owner: u64) {
        if let Some(entry) = self.owners.get_mut(&owner) {
            entry.active = entry.active.saturating_sub(1);
        }
    }

    pub(crate) fn prewarm(&mut self, count: usize, config: &NavConfig) {
        let target = count.min(config.max_requests);
        if self.slots.capacity() < target {
            self.slots.reserve(target - self.slots.capacity());
        }
        if self.free_list.capacity() < target {
            self.free_list.reserve(target - self.free_list.capacity());
        }
    }

    pub(crate) fn insert(
        &mut self,
        config: &NavConfig,
        map: MapId,
        map_revision: u64,
        owner: u64,
        priority: RequestPriority,
        kind: RequestKind,
        job: RequestJob,
    ) -> Result<(RequestId, u64), InsertReject> {
        if self.live_count >= config.max_requests {
            return Err(InsertReject::QueueFull);
        }
        if config.max_requests_per_owner > 0 {
            let live = self.owners.get(&owner).map_or(0, |o| o.live);
            if live >= config.max_requests_per_owner {
                return Err(InsertReject::OwnerQuota);
            }
        }
        let id = self.alloc_slot().ok_or(InsertReject::QueueFull)?;
        self.next_seq += 1;
        let submit_seq = self.next_seq;
        self.slots[id.slot() as usize].entry = Some(RequestEntry {
            map,
            map_revision,
            owner,
            priority,
            completed_tick: None,
            kind,
            status: RequestStatus::Queued,
            job: Some(job),
            path_result: None,
            nearest_result: None,
        });
        self.live_count += 1;
        self.owners.entry(owner).or_default().live += 1;
        Ok((id, submit_seq))
    }

    fn alloc_slot(&mut self) -> Option<RequestId> {
        if let Some(slot_idx) = self.free_list.pop() {
            let slot = &self.slots[slot_idx as usize];
            return RequestId::from_parts(slot_idx, slot.generation);
        }
        let slot_idx = u32::try_from(self.slots.len()).ok()?;
        self.slots.push(RequestSlot { generation: FIRST_GENERATION, retired: false, entry: None });
        RequestId::from_parts(slot_idx, FIRST_GENERATION)
    }

    pub(crate) fn get(&self, id: RequestId) -> Option<&RequestEntry> {
        if !id.is_valid() {
            return None;
        }
        let slot = self.slots.get(id.slot() as usize)?;
        if slot.retired || slot.generation != id.generation() {
            return None;
        }
        slot.entry.as_ref()
    }

    pub(crate) fn get_mut(&mut self, id: RequestId) -> Option<&mut RequestEntry> {
        if !id.is_valid() {
            return None;
        }
        let slot = self.slots.get_mut(id.slot() as usize)?;
        if slot.retired || slot.generation != id.generation() {
            return None;
        }
        slot.entry.as_mut()
    }

    pub(crate) fn remove(&mut self, id: RequestId, max_requests: usize) -> Option<RequestEntry> {
        if !id.is_valid() {
            return None;
        }
        let slot = self.slots.get_mut(id.slot() as usize)?;
        if slot.retired || slot.generation != id.generation() {
            return None;
        }
        let entry = slot.entry.take()?;
        self.live_count -= 1;
        if let Some(counts) = self.owners.get_mut(&entry.owner) {
            counts.live = counts.live.saturating_sub(1);
        }
        // Keep steady-owner entries warm to avoid BTreeMap churn; prune only if unbounded owners accumulate.
        if self.owners.len() > max_requests.saturating_mul(2) {
            self.owners.retain(|_, c| c.live > 0 || c.active > 0);
        }
        if let Some(next_id) = id.next_generation() {
            slot.generation = next_id.generation();
            self.free_list.push(id.slot());
        } else {
            slot.retired = true;
            self.retired_slots += 1;
        }
        Some(entry)
    }

    /// Return IDs of live pending requests referencing `map`.
    pub(crate) fn pending_for_map(&self, map: MapId) -> Vec<RequestId> {
        let mut out = Vec::new();
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(entry) = slot.entry.as_ref()
                && entry.map == map
                && entry.status.is_pending()
                && let Some(id) = RequestId::from_parts(idx as u32, slot.generation)
            {
                out.push(id);
            }
        }
        out
    }

    /// Return IDs of live requests owned by `owner`.
    pub(crate) fn all_for_owner(&self, owner: u64) -> Vec<RequestId> {
        let mut out = Vec::new();
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(entry) = slot.entry.as_ref()
                && entry.owner == owner
                && let Some(id) = RequestId::from_parts(idx as u32, slot.generation)
            {
                out.push(id);
            }
        }
        out
    }
}

pub(crate) enum InsertReject {
    QueueFull,
    OwnerQuota,
}
