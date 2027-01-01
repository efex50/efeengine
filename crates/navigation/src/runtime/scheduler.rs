//! Deterministic fixed-tick navigation scheduler and the [`Navigation`] engine resource.

use std::collections::VecDeque;

use crate::config::{NavConfig, RequestPriority, WorkBudget};
use crate::error::NavError;
use crate::graph::mesh::{NavMesh, NavSnapshot};
use crate::ids::{FilterId, MapId, ObstacleId, RequestId};
use crate::query::astar::{NavSearch, PathQuery, SearchProgress};
use crate::query::filter::NavFilter;
use crate::query::nearest::{NavLocation, NearestQuery, NearestSearch, nearest_point_stack};
use crate::query::path::{NavPath, PathOutcome};
use crate::runtime::changes::{PublishBatch, PublishOp};
use crate::runtime::maps::{FilterTable, MapTable, PendingMapOp};
use crate::runtime::overlay::OverlayState;
use crate::runtime::overlay_geom::{Obstacle, ObstacleShape};
use crate::runtime::requests::{InsertReject, PathPool, RequestJob, RequestTable, ScratchPool};
use crate::runtime::stats::{NavStats, PathValidity, RequestKind, RequestStatus};
use crate::units::{NavExtent, NavMode, NavPoint};

/// Number of ticks a queued request waits before gaining one effective priority tier (anti-starvation).
const AGING_TICKS_PER_TIER: u64 = 64;

#[derive(Clone, Copy, Debug)]
struct QueuedItem {
    request: RequestId,
    priority: RequestPriority,
    submit_seq: u64,
    submit_tick: u64,
    owner: u64,
}

/// Runtime navigation resource owning loaded maps, named filters, generational requests, pooled
/// scratch buffers and the deterministic fixed-tick scheduler.
///
/// A freshly created `Navigation` with no maps or requests allocates no scratch buffers or path
/// storage and performs no per-tick iteration.
pub struct Navigation {
    config: NavConfig,
    maps: MapTable,
    overlays: OverlayState,
    filters: FilterTable,
    requests: RequestTable,
    scratch_pool: ScratchPool,
    path_pool: PathPool,
    queued: Vec<QueuedItem>,
    active: VecDeque<RequestId>,
    terminal_fifo: VecDeque<(u64, RequestId)>,
    admit_seq: u64,
    stats: NavStats,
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

    /// Enqueue a scheduled pathfinding request against the current snapshot of `query.map`.
    pub fn request_path(&mut self, query: PathQuery) -> Result<RequestId, NavError> {
        let resolved = self.filters.resolve(query.filter)?;
        self.request_path_with_filter(query, resolved)
    }

    /// Enqueue a scheduled pathfinding request using an already resolved [`NavFilter`].
    pub(crate) fn request_path_with_filter(&mut self, query: PathQuery, filter: NavFilter) -> Result<RequestId, NavError> {
        let entry = self.maps.get(query.map).ok_or(NavError::InvalidHandle)?;
        filter.validate()?;
        query.start_extent.validate()?;
        query.goal_extent.validate()?;
        if query.max_states == 0 {
            return Err(NavError::InvalidArgument);
        }
        let mut query = query;
        if query.max_states > self.config.max_states_per_request {
            query.max_states = self.config.max_states_per_request;
        }
        if !query.start.matches_mode(entry.mode) || !query.goal.matches_mode(entry.mode) {
            return Err(NavError::WrongDimension);
        }
        let mesh = entry.snapshot.mesh();
        let _ = mesh.quantizer().quantize_point(entry.mode, query.start)?;
        let _ = mesh.quantizer().quantize_point(entry.mode, query.goal)?;

        let snapshot = entry.snapshot.clone();
        let map_rev = entry.revision;
        let inserted = self.requests.insert(
            &self.config,
            query.map,
            map_rev,
            query.owner,
            query.priority,
            RequestKind::Path,
            RequestJob::QueuedPath { snapshot, query, filter },
        );
        self.record_inserted(inserted, query.priority, query.owner)
    }

    /// Enqueue a scheduled nearest-point request with default priority and owner `0`.
    pub fn request_nearest(&mut self, map: MapId, filter: FilterId, query: NearestQuery) -> Result<RequestId, NavError> {
        self.request_nearest_with(map, filter, query, RequestPriority::Normal, 0)
    }

    /// Enqueue a scheduled nearest-point request with explicit priority and owner ID.
    pub fn request_nearest_with(
        &mut self,
        map: MapId,
        filter: FilterId,
        query: NearestQuery,
        priority: RequestPriority,
        owner: u64,
    ) -> Result<RequestId, NavError> {
        let resolved = self.filters.resolve(filter)?;
        self.request_nearest_with_filter(map, resolved, query, priority, owner)
    }

    /// Enqueue a scheduled nearest-point request using an already resolved [`NavFilter`].
    pub(crate) fn request_nearest_with_filter(
        &mut self,
        map: MapId,
        filter: NavFilter,
        query: NearestQuery,
        priority: RequestPriority,
        owner: u64,
    ) -> Result<RequestId, NavError> {
        let entry = self.maps.get(map).ok_or(NavError::InvalidHandle)?;
        filter.validate()?;
        query.extent.validate()?;
        if !query.point.matches_mode(entry.mode) {
            return Err(NavError::WrongDimension);
        }
        let _ = entry.snapshot.mesh().quantizer().quantize_point(entry.mode, query.point)?;

        let snapshot = entry.snapshot.clone();
        let map_rev = entry.revision;
        let inserted = self.requests.insert(
            &self.config,
            map,
            map_rev,
            owner,
            priority,
            RequestKind::Nearest,
            RequestJob::QueuedNearest { snapshot, query, filter },
        );
        self.record_inserted(inserted, priority, owner)
    }

    fn record_inserted(
        &mut self,
        inserted: Result<(RequestId, u64), InsertReject>,
        priority: RequestPriority,
        owner: u64,
    ) -> Result<RequestId, NavError> {
        match inserted {
            Ok((id, submit_seq)) => {
                self.queued.push(QueuedItem { request: id, priority, submit_seq, submit_tick: self.stats.current_tick, owner });
                self.stats.submitted_total += 1;
                self.sync_stats_counts();
                Ok(id)
            }
            Err(InsertReject::QueueFull) => {
                self.stats.rejected_queue_full += 1;
                Err(NavError::QueueFull)
            }
            Err(InsertReject::OwnerQuota) => {
                self.stats.rejected_owner_quota += 1;
                Err(NavError::Limit)
            }
        }
    }

    /// Return the current lifecycle status of `request`.
    pub fn status(&self, request: RequestId) -> Result<RequestStatus, NavError> {
        Ok(self.requests.get(request).ok_or(NavError::InvalidHandle)?.status)
    }

    /// Return the map revision captured when `request` was submitted.
    pub fn request_revision(&self, request: RequestId) -> Result<u64, NavError> {
        Ok(self.requests.get(request).ok_or(NavError::InvalidHandle)?.map_revision)
    }

    /// Borrow the completed or partial path retained for `request`.
    pub fn path(&self, request: RequestId) -> Result<&NavPath, NavError> {
        let entry = self.requests.get(request).ok_or(NavError::InvalidHandle)?;
        if entry.kind != RequestKind::Path {
            return Err(NavError::InvalidArgument);
        }
        match entry.status {
            RequestStatus::Queued | RequestStatus::Running => Err(NavError::NotReady),
            RequestStatus::Complete | RequestStatus::Partial(_) => entry.path_result.as_ref().ok_or(NavError::NotReady),
            RequestStatus::NoPath => Err(NavError::NoPath),
            RequestStatus::Cancelled => Err(NavError::Cancelled),
            RequestStatus::Stale => Err(NavError::Stale),
            RequestStatus::Failed(err) => Err(err),
        }
    }

    /// Return the completed nearest-point result retained for `request`.
    pub fn location(&self, request: RequestId) -> Result<Option<NavLocation>, NavError> {
        let entry = self.requests.get(request).ok_or(NavError::InvalidHandle)?;
        if entry.kind != RequestKind::Nearest {
            return Err(NavError::InvalidArgument);
        }
        match entry.status {
            RequestStatus::Queued | RequestStatus::Running => Err(NavError::NotReady),
            RequestStatus::Complete => entry.nearest_result.ok_or(NavError::NotReady),
            RequestStatus::Cancelled => Err(NavError::Cancelled),
            RequestStatus::Stale => Err(NavError::Stale),
            RequestStatus::Failed(err) => Err(err),
            RequestStatus::NoPath | RequestStatus::Partial(_) => Err(NavError::NoPath),
        }
    }

    /// Cancel a queued or running request, immediately returning any held scratch buffer to the pool.
    ///
    /// Already-terminal requests return `Ok(())` without altering their outcome.
    pub fn cancel(&mut self, request: RequestId) -> Result<(), NavError> {
        self.terminate_pending(request, RequestStatus::Cancelled)
    }

    /// Cancel and release every live request owned by `owner`.
    pub fn cancel_and_release_owner(&mut self, owner: u64) {
        let ids = self.requests.all_for_owner(owner);
        for id in ids {
            let _ = self.release(id);
        }
    }

    /// Release a request slot, cancelling it if pending and returning its pooled buffers.
    pub fn release(&mut self, request: RequestId) -> Result<(), NavError> {
        if self.requests.get(request).is_none() {
            return Err(NavError::InvalidHandle);
        }
        let _ = self.terminate_pending(request, RequestStatus::Cancelled);
        if let Some(entry) = self.requests.remove(request, self.config.max_requests) {
            if let Some(job) = entry.job
                && let Some(scratch) = job.take_scratch()
            {
                self.scratch_pool.release(scratch);
            }
            if let Some(path) = entry.path_result {
                self.path_pool.release(path);
            }
        }
        self.sync_stats_counts();
        Ok(())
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

    /// Reset per-frame telemetry counters (called at `PreUpdate` by `NavigationPlugin`).
    pub fn begin_frame(&mut self) {
        self.stats.last_frame_work = 0;
    }

    /// Advance the fixed-tick scheduler by one simulation tick using `config.work_per_tick`.
    pub fn advance_tick(&mut self) {
        self.stats.current_tick += 1;
        self.expire_old_results();
        self.publish_pending();

        if self.queued.is_empty() && self.active.is_empty() {
            self.stats.last_tick_work = 0;
            return;
        }

        let mut tick_budget = WorkBudget::new(self.config.work_per_tick);
        self.fill_active_slots();

        while !tick_budget.is_exhausted() {
            if self.active.is_empty() {
                self.fill_active_slots();
                if self.active.is_empty() {
                    break;
                }
            }
            let Some(req_id) = self.active.pop_front() else {
                break;
            };
            let turn_limit = self.config.work_per_request_turn.min(tick_budget.remaining());
            let (spent, finished) = self.step_one_request(req_id, turn_limit);
            let _ = tick_budget.consume(spent);
            if finished {
                self.fill_active_slots();
            } else {
                if spent == 0 {
                    self.active.push_front(req_id);
                    break;
                }
                self.active.push_back(req_id);
            }
        }

        let spent = tick_budget.spent();
        self.stats.last_tick_work = spent;
        self.stats.last_frame_work = self.stats.last_frame_work.saturating_add(spent);
        self.stats.total_work = self.stats.total_work.saturating_add(spent);
        self.sync_stats_counts();
    }

    fn terminate_pending(&mut self, request: RequestId, new_status: RequestStatus) -> Result<(), NavError> {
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

    fn expire_old_results(&mut self) {
        let Some(ttl) = self.config.result_ttl_ticks else {
            return;
        };
        if self.terminal_fifo.is_empty() {
            return;
        }
        let now = self.stats.current_tick;
        while let Some(&(completed_tick, id)) = self.terminal_fifo.front() {
            if now.saturating_sub(completed_tick) < ttl {
                break;
            }
            self.terminal_fifo.pop_front();
            let still_same_terminal =
                self.requests.get(id).is_some_and(|e| e.status.is_terminal() && e.completed_tick == Some(completed_tick));
            if still_same_terminal && self.release(id).is_ok() {
                self.stats.expired_total += 1;
            }
        }
    }

    fn fill_active_slots(&mut self) {
        let max_active = self.config.concurrent_searches;
        let reserved = self.config.urgent_reserved_searches.min(max_active.saturating_sub(1));
        let non_urgent_limit = max_active - reserved;

        while self.active.len() < max_active && !self.queued.is_empty() {
            let active_non_urgent =
                self.active.iter().filter(|&&id| self.requests.get(id).is_some_and(|e| e.priority != RequestPriority::Urgent)).count();
            let can_non_urgent = active_non_urgent < non_urgent_limit;
            let Some(pos) = self.pick_next_queued(can_non_urgent) else {
                break;
            };
            let item = self.queued.swap_remove(pos);
            let Ok(scratch) = self.scratch_pool.acquire(&self.config) else {
                self.queued.push(item);
                break;
            };
            let Some(entry) = self.requests.get_mut(item.request) else {
                self.scratch_pool.release(scratch);
                continue;
            };
            let Some(job) = entry.job.take() else {
                self.scratch_pool.release(scratch);
                continue;
            };
            let begin_result = match job {
                RequestJob::QueuedPath { snapshot, query, filter } => {
                    NavSearch::try_begin(snapshot, query, filter, scratch).map(RequestJob::RunningPath)
                }
                RequestJob::QueuedNearest { snapshot, query, filter } => {
                    NearestSearch::try_begin(snapshot, query, filter, scratch).map(RequestJob::RunningNearest)
                }
                other => Err((NavError::InvalidArgument, other.take_scratch().unwrap_or(scratch))),
            };
            match begin_result {
                Ok(running) => {
                    self.admit_seq += 1;
                    entry.job = Some(running);
                    entry.status = RequestStatus::Running;
                    self.requests.mark_owner_admitted(item.owner, self.admit_seq);
                    self.active.push_back(item.request);
                }
                Err((err, returned_scratch)) => {
                    self.scratch_pool.release(returned_scratch);
                    self.finish_entry_error(item.request, err);
                }
            }
        }
    }

    fn pick_next_queued(&self, can_non_urgent: bool) -> Option<usize> {
        type AdmitKey = (u8, usize, u64, u64, u64);
        let now = self.stats.current_tick;
        let mut best: Option<(usize, AdmitKey)> = None;
        for (idx, item) in self.queued.iter().enumerate() {
            if !can_non_urgent && item.priority != RequestPriority::Urgent {
                continue;
            }
            let age_boost = (now.saturating_sub(item.submit_tick) / AGING_TICKS_PER_TIER).min(3) as u8;
            let eff_prio = (item.priority as u8).saturating_add(age_boost).min(3);
            let owner = self.requests.owner_counts(item.owner);
            // Invert priority so smaller tuple wins deterministically.
            let key = (3 - eff_prio, owner.active, owner.last_admit_seq, item.submit_seq, item.owner);
            if best.is_none_or(|(_, best_key)| key < best_key) {
                best = Some((idx, key));
            }
        }
        best.map(|(idx, _)| idx)
    }

    fn step_one_request(&mut self, req_id: RequestId, turn_limit: u64) -> (u64, bool) {
        let mut turn_budget = WorkBudget::new(turn_limit);
        let Some(entry) = self.requests.get_mut(req_id) else {
            return (0, true);
        };
        let owner = entry.owner;
        let Some(mut job) = entry.job.take() else {
            self.requests.mark_owner_finished(owner);
            return (0, true);
        };

        match &mut job {
            RequestJob::RunningPath(search) => match search.advance(&mut turn_budget) {
                Ok(SearchProgress::Pending) => {
                    entry.job = Some(job);
                    (turn_budget.spent(), false)
                }
                Ok(SearchProgress::Done) => {
                    let RequestJob::RunningPath(search) = job else {
                        unreachable!("matched RunningPath");
                    };
                    let mut path = self.path_pool.acquire(&self.config);
                    match search.try_finish_into(&mut path) {
                        Ok(scratch) => {
                            self.scratch_pool.release(scratch);
                            let outcome = path.outcome;
                            let status = match outcome {
                                PathOutcome::Complete => {
                                    self.stats.completed_total += 1;
                                    RequestStatus::Complete
                                }
                                PathOutcome::Partial(reason) => {
                                    self.stats.partial_total += 1;
                                    RequestStatus::Partial(reason)
                                }
                            };
                            entry.status = status;
                            entry.completed_tick = Some(self.stats.current_tick);
                            entry.path_result = Some(path);
                            self.requests.mark_owner_finished(owner);
                            if self.config.result_ttl_ticks.is_some() {
                                self.terminal_fifo.push_back((self.stats.current_tick, req_id));
                            }
                            (turn_budget.spent(), true)
                        }
                        Err((err, scratch)) => {
                            self.scratch_pool.release(scratch);
                            self.path_pool.release(path);
                            self.requests.mark_owner_finished(owner);
                            self.finish_entry_error(req_id, err);
                            (turn_budget.spent(), true)
                        }
                    }
                }
                Err(err) => {
                    if let Some(scratch) = job.take_scratch() {
                        self.scratch_pool.release(scratch);
                    }
                    self.requests.mark_owner_finished(owner);
                    self.finish_entry_error(req_id, err);
                    (turn_budget.spent(), true)
                }
            },
            RequestJob::RunningNearest(search) => match search.advance(&mut turn_budget) {
                Ok(None) => {
                    entry.job = Some(job);
                    (turn_budget.spent(), false)
                }
                Ok(Some(loc)) => {
                    if let Some(scratch) = job.take_scratch() {
                        self.scratch_pool.release(scratch);
                    }
                    entry.status = RequestStatus::Complete;
                    entry.completed_tick = Some(self.stats.current_tick);
                    entry.nearest_result = Some(loc);
                    self.stats.completed_total += 1;
                    self.requests.mark_owner_finished(owner);
                    if self.config.result_ttl_ticks.is_some() {
                        self.terminal_fifo.push_back((self.stats.current_tick, req_id));
                    }
                    (turn_budget.spent(), true)
                }
                Err(err) => {
                    if let Some(scratch) = job.take_scratch() {
                        self.scratch_pool.release(scratch);
                    }
                    self.requests.mark_owner_finished(owner);
                    self.finish_entry_error(req_id, err);
                    (turn_budget.spent(), true)
                }
            },
            RequestJob::QueuedPath { .. } | RequestJob::QueuedNearest { .. } => {
                self.requests.mark_owner_finished(owner);
                self.finish_entry_error(req_id, NavError::InvalidArgument);
                (turn_budget.spent(), true)
            }
        }
    }

    fn finish_entry_error(&mut self, req_id: RequestId, err: NavError) {
        if let Some(entry) = self.requests.get_mut(req_id) {
            entry.status = if err == NavError::NoPath { RequestStatus::NoPath } else { RequestStatus::Failed(err) };
            entry.completed_tick = Some(self.stats.current_tick);
            self.stats.failed_total += 1;
            if self.config.result_ttl_ticks.is_some() {
                self.terminal_fifo.push_back((self.stats.current_tick, req_id));
            }
        }
    }

    pub(crate) fn request_entry(&self, request: RequestId) -> Option<&crate::runtime::requests::RequestEntry> {
        self.requests.get(request)
    }

    fn sync_stats_counts(&mut self) {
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
