//! [`NavBuilds`] runtime scheduler running [`BakeJob`] state machines either on
//! `efeengine_platform`'s worker pool or cooperatively in bounded frame steps.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use efeengine_platform::{Request, thread};

use crate::bake::job_types::{BakeBackend, BakeJob, BakeRequest, BakeSchedulerConfig, BakeTarget, BuildStatus};
use crate::bake::types::{BakeBudget, BakeError, BakeProgress, BakeStage, BakeStats, BakedMap};
use crate::ids::BakeId;
use crate::ids::FIRST_GENERATION;
use crate::runtime::changes::{CarvePublishMeta, MapSourceKey, PublishOp, PublishOutcome};
use crate::runtime::scheduler::Navigation;

enum JobRuntime {
    Queued(Box<BakeJob>),
    Worker { request: Request<Result<BakedMap, BakeError>>, cancel: Arc<AtomicBool>, progress: Arc<Mutex<BakeStats>> },
    Cooperative(Box<BakeJob>),
    Publishing(Request<PublishOutcome>),
    Done,
}

struct JobEntry {
    submit_seq: u64,
    low_priority: bool,
    carve_meta: Option<CarvePublishMeta>,
    target: BakeTarget,
    source_key: Option<MapSourceKey>,
    input_revision: u64,
    status: BuildStatus,
    cancelled_or_superseded: bool,
    detached_result: Option<BakedMap>,
    runtime: Mutex<JobRuntime>,
}

struct JobSlot {
    generation: u32,
    retired: bool,
    entry: Option<JobEntry>,
}

struct DrainingWorker {
    request: Request<Result<BakedMap, BakeError>>,
}

/// Engine resource managing asynchronous and cooperative navigation map builds with bounded
/// concurrency, cancellation, stale-result discarding and fixed-tick publication handoff.
///
/// Empty instances perform an O(1) check and zero allocations.
pub struct NavBuilds {
    config: BakeSchedulerConfig,
    slots: Vec<JobSlot>,
    free_list: Vec<u32>,
    next_seq: u64,
    source_revisions: BTreeMap<MapSourceKey, u64>,
    draining_workers: Vec<DrainingWorker>,
    coop_cursor: usize,
    live_jobs: usize,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<NavBuilds>();
};

impl Default for NavBuilds {
    fn default() -> Self {
        Self::new(BakeSchedulerConfig::default())
    }
}

impl NavBuilds {
    /// Create a build scheduler with `config`.
    pub fn new(config: BakeSchedulerConfig) -> Self {
        let config = BakeSchedulerConfig {
            max_concurrent_jobs: config.max_concurrent_jobs.max(1),
            max_queued_jobs: config.max_queued_jobs.max(1),
            worker_step_work: config.worker_step_work.max(1),
            ..config
        };
        Self {
            config,
            slots: Vec::new(),
            free_list: Vec::new(),
            next_seq: 0,
            source_revisions: BTreeMap::new(),
            draining_workers: Vec::new(),
            coop_cursor: 0,
            live_jobs: 0,
        }
    }

    /// Active scheduler configuration.
    pub const fn config(&self) -> &BakeSchedulerConfig {
        &self.config
    }

    /// Returns `true` when there are no live jobs and no exiting cancelled workers.
    pub fn is_empty(&self) -> bool {
        self.live_jobs == 0 && self.draining_workers.is_empty()
    }

    /// Number of currently active execution slots, including cancelled workers that have not exited yet.
    pub fn active_count(&self) -> usize {
        let slot_active = self
            .slots
            .iter()
            .filter_map(|s| s.entry.as_ref())
            .filter(|e| matches!(e.runtime.try_lock().ok().as_deref(), Some(JobRuntime::Worker { .. } | JobRuntime::Cooperative(_))))
            .count();
        slot_active + self.draining_workers.len()
    }

    /// Number of queued jobs waiting for an active slot.
    pub fn queued_count(&self) -> usize {
        self.slots
            .iter()
            .filter_map(|s| s.entry.as_ref())
            .filter(|e| matches!(e.runtime.try_lock().ok().as_deref(), Some(JobRuntime::Queued(_))))
            .count()
    }

    /// Submit a bake job. Automatically supersedes older queued/running jobs for the same
    /// `source_key` when `input_revision` advances.
    pub fn request_bake(&mut self, req: BakeRequest) -> Result<BakeId, BakeError> {
        self.request_bake_with_meta(req, false, None)
    }

    /// Internal submission helper used by [`NavCarving`](crate::NavCarving) for low-priority
    /// background carving jobs with atomic overlay-swap metadata.
    pub(crate) fn request_bake_with_meta(
        &mut self,
        req: BakeRequest,
        low_priority: bool,
        carve_meta: Option<CarvePublishMeta>,
    ) -> Result<BakeId, BakeError> {
        let queued = self.queued_count();
        if queued >= self.config.max_queued_jobs {
            return Err(BakeError::QueueFull);
        }
        let source_key = req.source_key.or_else(|| req.target.default_source_key());
        if let Some(ref key) = source_key
            && req.input_revision > 0
        {
            if let Some(&latest) = self.source_revisions.get(key)
                && req.input_revision < latest
            {
                return Err(BakeError::Superseded);
            }
            self.supersede_source(key, req.input_revision);
        }

        let id = self.alloc_slot()?;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.slots[id.slot() as usize].entry = Some(JobEntry {
            submit_seq: seq,
            low_priority,
            carve_meta,
            target: req.target,
            source_key,
            input_revision: req.input_revision,
            status: BuildStatus::Queued,
            cancelled_or_superseded: false,
            detached_result: None,
            runtime: Mutex::new(JobRuntime::Queued(Box::new(req.job))),
        });
        self.live_jobs += 1;
        Ok(id)
    }

    /// Advance the recorded latest revision for `key` and supersede any older in-flight jobs.
    pub fn supersede_source(&mut self, key: &MapSourceKey, new_revision: u64) {
        let entry = self.source_revisions.entry(key.clone()).or_insert(0);
        if new_revision > *entry {
            *entry = new_revision;
        }
        let target_rev = *entry;
        for slot in &mut self.slots {
            let Some(job) = slot.entry.as_mut() else { continue };
            if job.source_key.as_ref() == Some(key) && job.input_revision < target_rev && !job.cancelled_or_superseded {
                Self::mark_aborted(job, true);
            }
        }
    }

    /// Cancel all queued and active jobs bound to `scene_id` (called when a scene unloads).
    pub fn handle_scene_unloaded(&mut self, scene_id: u32) {
        for slot in &mut self.slots {
            let Some(job) = slot.entry.as_mut() else { continue };
            if job.target.scene_id() == Some(scene_id) && !job.cancelled_or_superseded {
                Self::mark_aborted(job, false);
            }
        }
    }

    /// Return the current lifecycle status (including progress) for `id`.
    pub fn status(&self, id: BakeId) -> Result<BuildStatus, BakeError> {
        let entry = self.get(id).ok_or(BakeError::InvalidHandle)?;
        if let BuildStatus::Running { backend, .. } = entry.status
            && let Ok(rt) = entry.runtime.try_lock()
        {
            match &*rt {
                JobRuntime::Worker { progress, .. } => {
                    if let Ok(stats) = progress.try_lock() {
                        return Ok(BuildStatus::Running { backend, stats: *stats });
                    }
                }
                JobRuntime::Cooperative(job) => {
                    return Ok(BuildStatus::Running { backend, stats: job.stats() });
                }
                _ => {}
            }
        }
        Ok(entry.status.clone())
    }

    /// Cancel `id`. Cancelled worker jobs stay counted against `max_concurrent_jobs` until they exit.
    pub fn cancel(&mut self, id: BakeId) -> Result<(), BakeError> {
        let entry = self.get_mut(id).ok_or(BakeError::InvalidHandle)?;
        if !matches!(entry.status, BuildStatus::Queued | BuildStatus::Running { .. } | BuildStatus::ReadyToPublish { .. }) {
            return Ok(());
        }
        Self::mark_aborted(entry, false);
        Ok(())
    }

    /// Take the completed [`BakedMap`] for a [`BakeTarget::Detached`] job.
    pub fn take_result(&mut self, id: BakeId) -> Result<BakedMap, BakeError> {
        let entry = self.get_mut(id).ok_or(BakeError::InvalidHandle)?;
        entry.detached_result.take().ok_or(BakeError::InvalidHandle)
    }

    /// Release `id`'s handle slot. If a worker is still exiting, its handle moves into an internal
    /// draining list so concurrency limits remain enforced until the worker stops.
    pub fn release(&mut self, id: BakeId) -> Result<(), BakeError> {
        if !id.is_valid() {
            return Err(BakeError::InvalidHandle);
        }
        let slot = self.slots.get_mut(id.slot() as usize).ok_or(BakeError::InvalidHandle)?;
        if slot.retired || slot.generation != id.generation() {
            return Err(BakeError::InvalidHandle);
        }
        let Some(mut entry) = slot.entry.take() else {
            return Err(BakeError::InvalidHandle);
        };
        if !entry.cancelled_or_superseded && matches!(entry.status, BuildStatus::Queued | BuildStatus::Running { .. }) {
            Self::mark_aborted(&mut entry, false);
        }
        let rt = entry.runtime.get_mut().unwrap_or_else(|e| e.into_inner());
        if let JobRuntime::Worker { mut request, cancel, .. } = std::mem::replace(rt, JobRuntime::Done) {
            cancel.store(true, Ordering::Release);
            if request.try_take().is_none() {
                self.draining_workers.push(DrainingWorker { request });
            }
        }
        self.live_jobs = self.live_jobs.saturating_sub(1);
        if let Some(next_id) = id.next_generation() {
            slot.generation = next_id.generation();
            self.free_list.push(id.slot());
        } else {
            slot.retired = true;
        }
        Ok(())
    }

    /// Poll finished workers, admit queued jobs, step cooperative jobs within `cooperative_budget`
    /// and stage completed maps for publication into `nav` at the next fixed-tick boundary.
    pub fn advance(&mut self, nav: &mut Navigation) {
        if self.is_empty() {
            return;
        }
        self.draining_workers.retain_mut(|w| w.request.try_take().is_none());

        let mut active_workers = self.draining_workers.len();
        let mut active_coop = 0usize;
        let mut order: Vec<(bool, u64, usize)> =
            self.slots.iter().enumerate().filter_map(|(idx, s)| s.entry.as_ref().map(|e| (e.low_priority, e.submit_seq, idx))).collect();
        order.sort_unstable();

        for &(_, _, idx) in &order {
            let Some(entry) = self.slots[idx].entry.as_mut() else { continue };
            if entry.carve_meta.as_ref().is_some_and(|m| m.aborted.load(Ordering::Acquire)) && !entry.cancelled_or_superseded {
                Self::mark_aborted(entry, false);
            }
            let latest_rev = entry.source_key.as_ref().and_then(|k| self.source_revisions.get(k).copied()).unwrap_or(0);
            if entry.input_revision > 0 && entry.input_revision < latest_rev && !entry.cancelled_or_superseded {
                Self::mark_aborted(entry, true);
            }
            let rt = entry.runtime.get_mut().unwrap_or_else(|e| e.into_inner());
            match rt {
                JobRuntime::Worker { request, progress, .. } => {
                    if let Some(res) = request.try_take() {
                        let final_stats = progress.lock().ok().map(|s| *s);
                        *rt = JobRuntime::Done;
                        if !entry.cancelled_or_superseded {
                            Self::handle_finished_job(entry, final_stats, res, nav);
                        }
                    } else {
                        if !entry.cancelled_or_superseded
                            && let Ok(stats) = progress.try_lock()
                        {
                            entry.status = BuildStatus::Running { backend: BakeBackend::Worker, stats: *stats };
                        }
                        active_workers += 1;
                    }
                }
                JobRuntime::Cooperative(_) => active_coop += 1,
                JobRuntime::Publishing(receipt) => {
                    if let Some(outcome) = receipt.try_take() {
                        *rt = JobRuntime::Done;
                        if !entry.cancelled_or_superseded {
                            apply_receipt_outcome(entry, outcome);
                        }
                    }
                }
                JobRuntime::Queued(_) | JobRuntime::Done => {}
            }
        }

        self.admit_queued(&order, active_workers + active_coop);
        self.step_cooperative(&order, nav);
    }

    fn admit_queued(&mut self, order: &[(bool, u64, usize)], mut active_total: usize) {
        for &(_, _, idx) in order {
            if active_total >= self.config.max_concurrent_jobs {
                break;
            }
            let Some(entry) = self.slots[idx].entry.as_mut() else { continue };
            let rt = entry.runtime.get_mut().unwrap_or_else(|e| e.into_inner());
            if !matches!(rt, JobRuntime::Queued(_)) {
                continue;
            }
            let JobRuntime::Queued(mut job) = std::mem::replace(rt, JobRuntime::Done) else {
                unreachable!("matched Queued");
            };
            if entry.cancelled_or_superseded {
                job.cancel();
                continue;
            }
            let worker_step = self.config.worker_step_work;
            if self.config.use_workers && thread::can_spawn() {
                let cancel = Arc::new(AtomicBool::new(false));
                let progress = Arc::new(Mutex::new(job.stats()));
                let cancel_w = cancel.clone();
                let progress_w = progress.clone();
                let job_slot = Arc::new(Mutex::new(Some(job)));
                let job_w = job_slot.clone();
                match thread::spawn(move || {
                    let Some(job) = job_w.lock().unwrap_or_else(|e| e.into_inner()).take() else {
                        return Err(BakeError::Cancelled);
                    };
                    run_job_on_worker(*job, cancel_w, progress_w, worker_step)
                }) {
                    Ok(request) => {
                        let stats = progress.lock().map(|s| *s).unwrap_or_default();
                        entry.status = BuildStatus::Running { backend: BakeBackend::Worker, stats };
                        *rt = JobRuntime::Worker { request, cancel, progress };
                        active_total += 1;
                    }
                    Err(_) => {
                        if let Some(job) = job_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                            entry.status = BuildStatus::Running { backend: BakeBackend::Cooperative, stats: job.stats() };
                            *rt = JobRuntime::Cooperative(job);
                            active_total += 1;
                        } else {
                            entry.status = BuildStatus::Failed(BakeError::WorkerFailed {
                                message: "failed to spawn background bake worker".to_owned(),
                            });
                        }
                    }
                }
            } else {
                entry.status = BuildStatus::Running { backend: BakeBackend::Cooperative, stats: job.stats() };
                *rt = JobRuntime::Cooperative(job);
                active_total += 1;
            }
        }
    }

    fn step_cooperative(&mut self, order: &[(bool, u64, usize)], nav: &mut Navigation) {
        let coop_indices: Vec<usize> = order
            .iter()
            .filter_map(|&(_, _, idx)| {
                let entry = self.slots[idx].entry.as_mut()?;
                let rt = entry.runtime.get_mut().unwrap_or_else(|e| e.into_inner());
                matches!(rt, JobRuntime::Cooperative(_)).then_some(idx)
            })
            .collect();
        if coop_indices.is_empty() {
            return;
        }
        let mut rem_work = self.config.cooperative_budget.max_work;
        let deadline = self.config.cooperative_budget.deadline();
        let start = self.coop_cursor % coop_indices.len();
        let mut progressed = 0usize;
        for offset in 0..coop_indices.len() {
            if rem_work == 0 {
                break;
            }
            if let Some(dl) = deadline
                && offset > 0
                && efeengine_platform::time::Instant::now() >= dl
            {
                break;
            }
            let idx = coop_indices[(start + offset) % coop_indices.len()];
            let Some(entry) = self.slots[idx].entry.as_mut() else { continue };
            let rt = entry.runtime.get_mut().unwrap_or_else(|e| e.into_inner());
            let JobRuntime::Cooperative(job) = rt else { continue };
            let before = job.stats().total_work;
            let step_budget = BakeBudget {
                max_work: rem_work,
                max_duration: deadline.map(|dl| dl.saturating_duration_since(efeengine_platform::time::Instant::now())),
            };
            match job.step(step_budget) {
                Ok(BakeProgress::Pending(stats)) => {
                    rem_work = rem_work.saturating_sub(stats.total_work.saturating_sub(before));
                    entry.status = BuildStatus::Running { backend: BakeBackend::Cooperative, stats };
                }
                Ok(BakeProgress::Complete(map)) => {
                    let final_stats = job.stats();
                    rem_work = rem_work.saturating_sub(final_stats.total_work.saturating_sub(before));
                    *rt = JobRuntime::Done;
                    Self::handle_finished_job(entry, Some(final_stats), Ok(Ok(map)), nav);
                }
                Err(err) => {
                    let final_stats = job.stats();
                    rem_work = rem_work.saturating_sub(final_stats.total_work.saturating_sub(before));
                    *rt = JobRuntime::Done;
                    Self::handle_finished_job(entry, Some(final_stats), Ok(Err(err)), nav);
                }
            }
            progressed += 1;
        }
        self.coop_cursor = (start + progressed.max(1)) % coop_indices.len();
    }

    fn handle_finished_job(
        entry: &mut JobEntry,
        final_stats: Option<BakeStats>,
        res: Result<Result<BakedMap, BakeError>, efeengine_platform::Error>,
        nav: &mut Navigation,
    ) {
        match res {
            Ok(Ok(baked)) => {
                let mut stats = final_stats.unwrap_or_else(|| BakeStats::initial(BakeStage::Done));
                stats.stage = BakeStage::Done;
                stats.progress_bps = 10_000;
                stats.empty_result = baked.mesh.region_count() == 0;
                stats.diagnostic_count = baked.diagnostics.len();
                let input_hash = baked.input_hash;
                let max_clearance_loss = baked.max_clearance_loss;
                if let Some(pub_target) = entry.target.clone().into_publish_target() {
                    let (op, receipt) = PublishOp::with_receipt(pub_target, baked.mesh, entry.input_revision);
                    nav.queue_publish(op.with_carve_meta(entry.carve_meta.clone()));
                    entry.status = BuildStatus::ReadyToPublish { stats, input_hash, max_clearance_loss };
                    *entry.runtime.get_mut().unwrap_or_else(|e| e.into_inner()) = JobRuntime::Publishing(receipt);
                } else {
                    entry.detached_result = Some(baked);
                    entry.status = BuildStatus::ReadyToPublish { stats, input_hash, max_clearance_loss };
                }
            }
            Ok(Err(BakeError::Cancelled)) => entry.status = BuildStatus::Cancelled,
            Ok(Err(BakeError::Superseded)) => entry.status = BuildStatus::Superseded,
            Ok(Err(err)) => entry.status = BuildStatus::Failed(err),
            Err(err) => entry.status = BuildStatus::Failed(BakeError::WorkerFailed { message: err.to_string() }),
        }
    }

    fn mark_aborted(entry: &mut JobEntry, superseded: bool) {
        entry.cancelled_or_superseded = true;
        entry.status = if superseded { BuildStatus::Superseded } else { BuildStatus::Cancelled };
        let rt = entry.runtime.get_mut().unwrap_or_else(|e| e.into_inner());
        match rt {
            JobRuntime::Queued(job) | JobRuntime::Cooperative(job) => {
                job.cancel();
                *rt = JobRuntime::Done;
            }
            JobRuntime::Worker { cancel, .. } => cancel.store(true, Ordering::Release),
            JobRuntime::Publishing(receipt) => {
                receipt.cancel();
                *rt = JobRuntime::Done;
            }
            JobRuntime::Done => {}
        }
    }

    fn alloc_slot(&mut self) -> Result<BakeId, BakeError> {
        if let Some(slot_idx) = self.free_list.pop() {
            let slot = &self.slots[slot_idx as usize];
            return BakeId::from_parts(slot_idx, slot.generation).ok_or(BakeError::Limit {
                what: "bake_slots",
                value: u64::from(slot_idx),
                limit: u64::from(u32::MAX),
            });
        }
        let slot_idx = u32::try_from(self.slots.len()).map_err(|_| BakeError::Limit {
            what: "bake_slots",
            value: self.slots.len() as u64,
            limit: u64::from(u32::MAX),
        })?;
        self.slots.push(JobSlot { generation: FIRST_GENERATION, retired: false, entry: None });
        BakeId::from_parts(slot_idx, FIRST_GENERATION).ok_or(BakeError::Limit {
            what: "bake_slots",
            value: u64::from(slot_idx),
            limit: u64::from(u32::MAX),
        })
    }

    fn get(&self, id: BakeId) -> Option<&JobEntry> {
        if !id.is_valid() {
            return None;
        }
        let slot = self.slots.get(id.slot() as usize)?;
        if slot.retired || slot.generation != id.generation() {
            return None;
        }
        slot.entry.as_ref()
    }

    fn get_mut(&mut self, id: BakeId) -> Option<&mut JobEntry> {
        if !id.is_valid() {
            return None;
        }
        let slot = self.slots.get_mut(id.slot() as usize)?;
        if slot.retired || slot.generation != id.generation() {
            return None;
        }
        slot.entry.as_mut()
    }
}

fn apply_receipt_outcome(entry: &mut JobEntry, outcome: Result<PublishOutcome, efeengine_platform::Error>) {
    match outcome {
        Ok(PublishOutcome::Published { map, revision }) => {
            if let BuildStatus::ReadyToPublish { stats, input_hash, max_clearance_loss } = entry.status {
                entry.status = BuildStatus::Published { map, revision, stats, input_hash, max_clearance_loss };
            }
        }
        Ok(PublishOutcome::Discarded { .. }) => entry.status = BuildStatus::Superseded,
        Err(err) => entry.status = BuildStatus::Failed(BakeError::WorkerFailed { message: err.to_string() }),
    }
}

fn run_job_on_worker(
    mut job: BakeJob,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<BakeStats>>,
    step_work: u64,
) -> Result<BakedMap, BakeError> {
    let budget = BakeBudget::work(step_work.max(1));
    loop {
        if cancel.load(Ordering::Acquire) {
            job.cancel();
            return Err(BakeError::Cancelled);
        }
        match job.step(budget)? {
            BakeProgress::Pending(stats) => {
                if let Ok(mut guard) = progress.lock() {
                    *guard = stats;
                }
            }
            BakeProgress::Complete(map) => {
                if let Ok(mut guard) = progress.lock() {
                    *guard = job.stats();
                }
                return Ok(map);
            }
        }
    }
}
