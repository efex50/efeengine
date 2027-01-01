//! Request submission, result reading, cancellation, release and tick stepping for [`Navigation`].

use crate::config::{RequestPriority, WorkBudget};
use crate::error::NavError;
use crate::ids::{FilterId, MapId, RequestId};
use crate::query::astar::{NavSearch, PathQuery, SearchProgress};
use crate::query::filter::NavFilter;
use crate::query::nearest::{NavLocation, NearestQuery, NearestSearch};
use crate::query::path::{NavPath, PathOutcome};
use crate::runtime::requests::{InsertReject, RequestJob};
use crate::runtime::stats::{RequestKind, RequestStatus};

use super::scheduler::{AGING_TICKS_PER_TIER, Navigation, QueuedItem};

impl Navigation {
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
}
