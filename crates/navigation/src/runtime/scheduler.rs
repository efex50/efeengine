//! Deterministic fixed-tick navigation scheduler and the [`Navigation`] engine resource.

use std::collections::VecDeque;

use crate::config::{NavConfig, RequestPriority, WorkBudget};
use crate::error::NavError;
use crate::graph::mesh::{NavMesh, NavSnapshot};
use crate::ids::{FilterId, MapId, ObstacleId, RequestId};
use crate::query::filter::NavFilter;
use crate::query::nearest::{NavLocation, NearestQuery, nearest_point_stack};
use crate::query::path::NavPath;
use crate::runtime::changes::{PublishBatch, PublishOp};
use crate::runtime::maps::{FilterTable, MapTable, PendingMapOp};
use crate::runtime::overlay::OverlayState;
use crate::runtime::overlay_geom::{Obstacle, ObstacleShape};
use crate::runtime::requests::{PathPool, RequestTable, ScratchPool};
use crate::runtime::stats::{NavStats, PathValidity, RequestStatus};
use crate::units::{NavExtent, NavMode, NavPoint};

/// Number of ticks a queued request waits before gaining one effective priority tier (anti-starvation).
pub(super) const AGING_TICKS_PER_TIER: u64 = 64;

#[derive(Clone, Copy, Debug)]
pub(super) struct QueuedItem {
    pub(super) request: RequestId,
    pub(super) priority: RequestPriority,
    pub(super) submit_seq: u64,
    pub(super) submit_tick: u64,
    pub(super) owner: u64,
}

/// Runtime navigation resource owning loaded maps, named filters, generational requests, pooled
/// scratch buffers and the deterministic fixed-tick scheduler.
///
/// A freshly created `Navigation` with no maps or requests allocates no scratch buffers or path
/// storage and performs no per-tick iteration.
pub struct Navigation {
    pub(super) config: NavConfig,
    pub(super) maps: MapTable,
    pub(super) overlays: OverlayState,
    pub(super) filters: FilterTable,
    pub(super) requests: RequestTable,
    pub(super) scratch_pool: ScratchPool,
    pub(super) path_pool: PathPool,
    pub(super) queued: Vec<QueuedItem>,
    pub(super) active: VecDeque<RequestId>,
    pub(super) terminal_fifo: VecDeque<(u64, RequestId)>,
    pub(super) admit_seq: u64,
    pub(super) stats: NavStats,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<Navigation>();
};

impl Default for Navigation {
    fn default() -> Self {
        Self::new(NavConfig::default())
    }
}

impl Navigation {
    /// Construct a new runtime using `config`.
    ///
    /// Panics if `config` fails [`NavConfig::validate`]; use [`try_new`](Self::try_new) to handle
    /// invalid configuration explicitly.
    pub fn new(config: NavConfig) -> Self {
        Self::try_new(config).expect("Navigation config must satisfy NavConfig::validate")
    }

    /// Construct a new runtime, validating `config` without panicking.
    pub fn try_new(config: NavConfig) -> Result<Self, NavError> {
        config.validate()?;
        Ok(Self {
            config,
            maps: MapTable::new(),
            overlays: OverlayState::new(),
            filters: FilterTable::new(),
            requests: RequestTable::new(),
            scratch_pool: ScratchPool::new(),
            path_pool: PathPool::new(),
            queued: Vec::new(),
            active: VecDeque::new(),
            terminal_fifo: VecDeque::new(),
            admit_seq: 0,
            stats: NavStats::default(),
        })
    }

    /// Active runtime configuration.
    pub const fn config(&self) -> &NavConfig {
        &self.config
    }

    /// Current runtime telemetry.
    pub fn stats(&self) -> &NavStats {
        &self.stats
    }

    /// Pre-allocate scratch, path and queue storage so steady-state bursts allocate zero memory.
    pub fn prewarm(&mut self, scratch_count: usize, request_slots: usize) -> Result<(), NavError> {
        self.scratch_pool.prewarm(scratch_count, &self.config)?;
        self.path_pool.prewarm(request_slots, &self.config);
        self.requests.prewarm(request_slots, &self.config);
        if self.queued.capacity() < request_slots {
            self.queued.reserve(request_slots - self.queued.capacity());
        }
        let active_cap = scratch_count.min(self.config.concurrent_searches);
        if self.active.capacity() < active_cap {
            self.active.reserve(active_cap - self.active.capacity());
        }
        if self.config.result_ttl_ticks.is_some() && self.terminal_fifo.capacity() < request_slots {
            self.terminal_fifo.reserve(request_slots - self.terminal_fifo.capacity());
        }
        self.sync_stats_counts();
        Ok(())
    }

    /// Insert a named navigation map immediately and stamp its assigned [`MapId`] and revision `1`.
    pub fn insert_map(&mut self, name: &str, mesh: NavMesh) -> Result<MapId, NavError> {
        let id = self.maps.insert_inner(Some(name), mesh, None)?;
        self.sync_stats_counts();
        Ok(id)
    }

    /// Insert a named navigation map bound to `scene_id` so scene unload removes it automatically.
    pub fn insert_map_for_scene(&mut self, name: &str, mesh: NavMesh, scene_id: u32) -> Result<MapId, NavError> {
        let id = self.maps.insert_inner(Some(name), mesh, Some(scene_id))?;
        self.sync_stats_counts();
        Ok(id)
    }

    /// Insert an unnamed map (used for module-scoped maps so they cannot collide with game names).
    #[cfg(feature = "scripts")]
    pub(crate) fn insert_scoped_map(&mut self, mesh: NavMesh) -> Result<MapId, NavError> {
        let id = self.maps.insert_inner(None, mesh, None)?;
        self.sync_stats_counts();
        Ok(id)
    }

    /// Replace an existing live map immediately, incrementing its revision.
    ///
    /// Already-submitted requests keep running cleanly against their captured old [`NavSnapshot`].
    pub fn replace_map(&mut self, map: MapId, mesh: NavMesh) -> Result<u64, NavError> {
        let rev = self.maps.replace_immediate(map, mesh)?;
        if let Some(entry) = self.maps.get(map) {
            let mesh_arc = entry.snapshot.mesh_arc();
            let overlay = self.overlays.rebuild_for_replaced_map(map, &mesh_arc, None);
            if overlay.is_some() {
                self.maps.set_overlay(map, overlay);
            }
        }
        Ok(rev)
    }

    /// Stage a map replacement to take effect at the next [`publish_pending`](Self::publish_pending)
    /// boundary (called in `FixedUpdate` at `order::EARLY + 10` by `NavigationPlugin`).
    pub fn queue_replace_map(&mut self, map: MapId, mesh: NavMesh) -> Result<(), NavError> {
        self.maps.queue_replace(map, mesh)
    }

    /// Stage a transactional publication op for the next [`publish_pending`](Self::publish_pending) boundary.
    pub fn queue_publish(&mut self, op: PublishOp) {
        let mut batch = PublishBatch::new();
        batch.push(op);
        self.maps.queue_publish_batch(batch);
    }

    /// Stage an atomic batch of publication ops applied together at the next publication boundary.
    pub fn queue_publish_batch(&mut self, batch: PublishBatch) {
        self.maps.queue_publish_batch(batch);
    }

    /// Return the last published source revision recorded on `map` (`0` for unversioned inserts).
    pub fn map_source_revision(&self, map: MapId) -> Result<u64, NavError> {
        Ok(self.maps.get(map).ok_or(NavError::InvalidHandle)?.source_revision)
    }

    /// Stage removal of `map` for the next [`publish_pending`](Self::publish_pending) boundary.
    pub fn queue_remove_map(&mut self, map: MapId) -> Result<(), NavError> {
        self.maps.queue_remove(map)
    }

    /// Remove a map immediately and mark all pending requests referencing it as [`RequestStatus::Stale`].
    pub fn remove_map(&mut self, map: MapId) -> Result<(), NavError> {
        self.maps.remove_immediate(map)?;
        self.overlays.remove_map(map);
        self.stale_requests_for_map(map);
        self.sync_stats_counts();
        Ok(())
    }

    /// Stage unloading of all maps bound to `scene_id` for the next publication boundary.
    pub(crate) fn queue_scene_unload(&mut self, scene_id: u32) {
        self.maps.queue_scene_unload(scene_id);
    }

    /// Immediately unload all maps bound to `scene_id` and stale their pending requests.
    pub fn handle_scene_unloaded(&mut self, scene_id: u32) {
        let removed = self.maps.remove_scene_maps(scene_id);
        for map in removed {
            self.overlays.remove_map(map);
            self.stale_requests_for_map(map);
        }
        self.sync_stats_counts();
    }

    pub(crate) fn has_scene_maps(&self) -> bool {
        self.maps.has_scene_maps()
    }

    pub(crate) fn last_scene_seq(&self) -> u64 {
        self.maps.last_scene_seq()
    }

    pub(crate) fn advance_scene_seq(&mut self, seq: u64) {
        self.maps.advance_scene_seq(seq);
    }

    /// Apply all staged map replacements, removals, scene unloads, obstacle edits and link switches
    /// in submission order, rebuilding each affected map's immutable [`NavOverlay`] once.
    pub fn publish_pending(&mut self) {
        if !self.maps.has_pending() && !self.overlays.has_pending() {
            return;
        }
        let mut replaced_maps: Vec<crate::runtime::maps::CarveMapUpdate> = Vec::new();
        if self.maps.has_pending() {
            let ops = self.maps.take_pending();
            for op in ops {
                match op {
                    PendingMapOp::Replace { map, mesh, expected_scene_id } => {
                        if let Some(entry) = self.maps.get(map)
                            && entry.scene_id == expected_scene_id
                            && self.maps.replace_immediate(map, mesh).is_ok()
                        {
                            replaced_maps.push((map, None));
                        }
                    }
                    PendingMapOp::Publish(batch) => self.maps.apply_publish_batch(batch, &mut replaced_maps),
                    PendingMapOp::Remove { map } => {
                        if self.maps.remove_immediate(map).is_ok() {
                            self.overlays.remove_map(map);
                            self.stale_requests_for_map(map);
                        }
                    }
                    PendingMapOp::UnloadScene { scene_id } => {
                        let removed = self.maps.remove_scene_maps(scene_id);
                        for map in removed {
                            self.overlays.remove_map(map);
                            self.stale_requests_for_map(map);
                        }
                    }
                }
            }
        }
        // Keep the latest winning replace per map in deterministic MapId order.
        if !replaced_maps.is_empty() {
            let mut latest = std::collections::BTreeMap::new();
            for (map, carved) in replaced_maps {
                latest.insert(map, carved);
            }
            for (map, carved) in latest {
                if let Some(mesh_arc) = self.maps.get(map).map(|e| e.snapshot.mesh_arc()) {
                    let overlay = self.overlays.rebuild_for_replaced_map(map, &mesh_arc, carved.as_deref());
                    self.maps.set_overlay(map, overlay);
                }
            }
        }
        // Apply all queued obstacle and link-switch changes in submission order.
        let maps = &self.maps;
        let updates = self.overlays.apply_pending(|id| maps.get(id).map(|e| e.snapshot.mesh_arc()));
        for (map, overlay) in updates {
            self.maps.set_overlay(map, overlay);
        }
        self.sync_stats_counts();
    }

    /// Stage a new dynamic obstacle on `map` (takes effect on the next [`publish_pending`](Self::publish_pending)).
    pub fn add_obstacle(&mut self, map: MapId, obstacle: Obstacle) -> Result<ObstacleId, NavError> {
        let entry = self.maps.get(map).ok_or(NavError::InvalidHandle)?;
        self.overlays.add_obstacle(map, entry.snapshot.mesh(), obstacle, self.config.max_obstacles)
    }

    /// Stage a carve-flag update for an existing dynamic obstacle (takes effect on the next
    /// [`publish_pending`](Self::publish_pending)).
    ///
    /// Returns [`NavError::InvalidArgument`] when enabling carving on a non-blocking obstacle.
    pub fn set_obstacle_carve(&mut self, id: ObstacleId, carve: bool) -> Result<(), NavError> {
        self.overlays.set_obstacle_carve(id, carve)
    }

    /// Return the non-carve replacement generation of `map`.
    pub(crate) fn map_game_replace_gen(&self, map: MapId) -> Result<u64, NavError> {
        Ok(self.maps.get(map).ok_or(NavError::InvalidHandle)?.game_replace_gen)
    }

    /// Return the optional owning scene ID of `map`.
    pub(crate) fn map_scene_id(&self, map: MapId) -> Result<Option<u32>, NavError> {
        Ok(self.maps.get(map).ok_or(NavError::InvalidHandle)?.scene_id)
    }

    /// Iterate published obstacles on `map` in deterministic [`ObstacleId`] order.
    pub(crate) fn published_obstacles(&self, map: MapId) -> impl Iterator<Item = (ObstacleId, Obstacle)> + '_ {
        self.overlays.published_obstacles(map)
    }

    /// Returns `true` when `id` is currently suppressed in the overlay because it is baked into the live mesh.
    pub(crate) fn is_baked_carved(&self, map: MapId, id: ObstacleId) -> bool {
        self.overlays.is_baked_carved(map, id)
    }

    /// The holes of the live mesh of `map`, see [`OverlayState::baked_holes`].
    pub(crate) fn baked_holes(&self, map: MapId) -> impl Iterator<Item = (ObstacleId, ObstacleShape, f32)> + '_ {
        self.overlays.baked_holes(map)
    }

    /// Returns `true` when `path` (from `cursor` onward) is still safe after a background carve replace.
    pub(crate) fn path_clear_after_carve_replace(&self, path: &NavPath, cursor: usize) -> bool {
        let Some(entry) = self.maps.get(path.map) else {
            return false;
        };
        if !entry.last_replace_was_carve {
            return false;
        }
        self.overlays.path_clear_of_obstacles(path.map, entry.snapshot.mesh(), path, cursor)
    }

    /// Stage a shape update for an existing dynamic obstacle (takes effect on the next [`publish_pending`](Self::publish_pending)).
    pub fn move_obstacle(&mut self, id: ObstacleId, shape: ObstacleShape) -> Result<(), NavError> {
        let maps = &self.maps;
        self.overlays.move_obstacle(id, shape, |map| maps.get(map).map(|e| e.snapshot.mesh()))
    }

    /// Remove a dynamic obstacle and immediately invalidate its handle (takes effect on the next [`publish_pending`](Self::publish_pending)).
    pub fn remove_obstacle(&mut self, id: ObstacleId) -> Result<(), NavError> {
        self.overlays.remove_obstacle(id)
    }

    /// Return the latest submitted descriptor for `id`, or [`NavError::InvalidHandle`] if invalid/removed.
    pub fn obstacle(&self, id: ObstacleId) -> Result<Obstacle, NavError> {
        self.overlays.obstacle(id)
    }

    /// Return the owning [`MapId`] for a live obstacle handle, if valid.
    #[allow(dead_code)]
    pub(crate) fn obstacle_map(&self, id: ObstacleId) -> Option<MapId> {
        self.overlays.obstacle_map(id)
    }

    /// Number of currently live dynamic obstacles across all maps.
    pub fn obstacle_count(&self) -> usize {
        self.overlays.live_count()
    }

    /// Number of obstacle slots permanently retired because their generation reached `u32::MAX`.
    pub fn retired_obstacle_slots(&self) -> usize {
        self.overlays.retired_slots()
    }

    /// Toggle all transitions carrying authored `link_id` on `map`, returning the matched count.
    ///
    /// Returns [`NavError::InvalidArgument`] when `link_id == 0` or no transition carries `link_id`.
    /// Takes effect on the next [`publish_pending`](Self::publish_pending) boundary.
    pub fn set_link_enabled(&mut self, map: MapId, link_id: u64, enabled: bool) -> Result<u32, NavError> {
        let entry = self.maps.get(map).ok_or(NavError::InvalidHandle)?;
        self.overlays.set_link_enabled(map, entry.snapshot.mesh(), link_id, enabled)
    }

    /// Monotonic overlay revision for `map` (increments on every published obstacle or link-switch change).
    pub fn overlay_revision(&self, map: MapId) -> u64 {
        self.overlays.map_revision(map)
    }

    /// Look up a live named map handle.
    pub fn map(&self, name: &str) -> Option<MapId> {
        self.maps.find(name)
    }

    /// Return the [`NavMode`] of a live map.
    pub fn map_mode(&self, map: MapId) -> Result<NavMode, NavError> {
        Ok(self.maps.get(map).ok_or(NavError::InvalidHandle)?.mode)
    }

    /// Return the current topology revision of a live map.
    pub fn map_revision(&self, map: MapId) -> Result<u64, NavError> {
        Ok(self.maps.get(map).ok_or(NavError::InvalidHandle)?.revision)
    }

    /// Clone the immutable [`NavSnapshot`] currently published for `map`.
    pub fn snapshot(&self, map: MapId) -> Result<NavSnapshot, NavError> {
        Ok(self.maps.get(map).ok_or(NavError::InvalidHandle)?.snapshot.clone())
    }

    /// Iterate all named live maps in deterministic name order.
    #[cfg(feature = "scripts")]
    pub(crate) fn iter_named_maps(&self) -> impl Iterator<Item = (&str, MapId, NavMode, u64)> {
        self.maps.iter_named()
    }

    /// Register a named query filter.
    pub fn register_filter(&mut self, name: &str, filter: NavFilter) -> Result<FilterId, NavError> {
        self.filters.register(name, filter)
    }

    /// Look up a registered named filter handle.
    pub fn filter(&self, name: &str) -> Option<FilterId> {
        self.filters.find(name)
    }

    /// Resolve a filter handle (`FilterId::INVALID` maps to [`NavFilter::all`]).
    #[cfg(feature = "scripts")]
    pub(crate) fn resolve_filter(&self, filter: FilterId) -> Result<NavFilter, NavError> {
        self.filters.resolve(filter)
    }

    /// Iterate all named filters in deterministic name order.
    #[cfg(feature = "scripts")]
    pub(crate) fn iter_named_filters(&self) -> impl Iterator<Item = (&str, FilterId)> {
        self.filters.iter_named()
    }

    /// Immediate bounded nearest-point lookup using a fixed stack buffer (zero allocation).
    pub fn nearest(
        &self,
        map: MapId,
        point: NavPoint,
        extent: NavExtent,
        filter: FilterId,
        work: &mut WorkBudget,
    ) -> Result<Option<NavLocation>, NavError> {
        let entry = self.maps.get(map).ok_or(NavError::InvalidHandle)?;
        let resolved = self.filters.resolve(filter)?;
        if !point.matches_mode(entry.mode) {
            return Err(NavError::WrongDimension);
        }
        let query = NearestQuery::new(point, extent);
        nearest_point_stack(entry.snapshot.mesh(), entry.snapshot.overlay(), &query, &resolved, work)
    }

    /// Immediate bounded nearest-point lookup supporting [`NearestQuery::include_blocked`] and hints.
    pub fn nearest_query(
        &self,
        map: MapId,
        query: NearestQuery,
        filter: FilterId,
        work: &mut WorkBudget,
    ) -> Result<Option<NavLocation>, NavError> {
        let entry = self.maps.get(map).ok_or(NavError::InvalidHandle)?;
        let resolved = self.filters.resolve(filter)?;
        if !query.point.matches_mode(entry.mode) {
            return Err(NavError::WrongDimension);
        }
        nearest_point_stack(entry.snapshot.mesh(), entry.snapshot.overlay(), &query, &resolved, work)
    }

    /// Validate a retained path and cursor against the current live map revision and dynamic overlay.
    ///
    /// Obstacles or disabled links behind `cursor` do not invalidate the remaining path.
    pub fn validate_path(&self, path: &NavPath, cursor: usize) -> PathValidity {
        let Some(entry) = self.maps.get(path.map) else {
            return PathValidity::MapRemoved;
        };
        if entry.revision != path.revision {
            return PathValidity::Stale;
        }
        if cursor >= path.points().len() {
            return PathValidity::CursorOutOfRange;
        }
        if let Some(overlay) = entry.snapshot.overlay()
            && crate::runtime::overlay::path_is_blocked(path, cursor, entry.snapshot.mesh(), overlay)
        {
            return PathValidity::Blocked;
        }
        PathValidity::Valid
    }

    pub(super) fn terminate_pending(&mut self, request: RequestId, new_status: RequestStatus) -> Result<(), NavError> {
        let entry = self.requests.get_mut(request).ok_or(NavError::InvalidHandle)?;
        if entry.status.is_terminal() {
            return Ok(());
        }
        let prev_status = entry.status;
        let owner = entry.owner;
        entry.status = new_status;
        entry.completed_tick = Some(self.stats.current_tick);
        let taken_job = entry.job.take();
        if let Some(job) = taken_job
            && let Some(scratch) = job.take_scratch()
        {
            self.scratch_pool.release(scratch);
        }
        if prev_status == RequestStatus::Queued {
            if let Some(pos) = self.queued.iter().position(|q| q.request == request) {
                self.queued.swap_remove(pos);
            }
        } else if prev_status == RequestStatus::Running {
            if let Some(pos) = self.active.iter().position(|&id| id == request) {
                self.active.remove(pos);
            }
            self.requests.mark_owner_finished(owner);
        }
        match new_status {
            RequestStatus::Cancelled => self.stats.cancelled_total += 1,
            RequestStatus::Stale => self.stats.stale_total += 1,
            _ => {}
        }
        if self.config.result_ttl_ticks.is_some() {
            self.terminal_fifo.push_back((self.stats.current_tick, request));
        }
        self.sync_stats_counts();
        Ok(())
    }

    fn stale_requests_for_map(&mut self, map: MapId) {
        let ids = self.requests.pending_for_map(map);
        for id in ids {
            let _ = self.terminate_pending(id, RequestStatus::Stale);
        }
    }

    pub(crate) fn request_entry(&self, request: RequestId) -> Option<&crate::runtime::requests::RequestEntry> {
        self.requests.get(request)
    }

    pub(super) fn sync_stats_counts(&mut self) {
        self.stats.maps = self.maps.live_count();
        self.stats.active_searches = self.active.len();
        self.stats.queued_requests = self.queued.len();
        self.stats.retained_results = self.requests.live_count();
        self.stats.retired_map_slots = self.maps.retired_slots();
        self.stats.retired_request_slots = self.requests.retired_slots();
        self.stats.scratch_allocated = self.scratch_pool.allocated();
        self.stats.scratch_available = self.scratch_pool.available();
        self.stats.scratch_in_use = self.scratch_pool.in_use();
    }
}
