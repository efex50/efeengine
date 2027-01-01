//! Public request, backend, target, scheduler-config and status types for [`NavBuilds`](crate::NavBuilds)
//! and [`BakeJob`].

use crate::bake::ground3d::Ground3DJob;
use crate::bake::input::BakeInput;
use crate::bake::platformer::PlatformerJob;
use crate::bake::topdown::TopDownJob;
use crate::bake::types::{
    BakeBudget, BakeConfig, BakeError, BakeKernel, BakeLimits, BakeProgress, BakeStats, DEFAULT_MAX_CONCURRENT_BAKES,
    DEFAULT_MAX_QUEUED_BAKES, DEFAULT_WORKER_STEP_WORK,
};
use crate::ids::MapId;
use crate::runtime::changes::{MapSourceKey, PublishTarget};
use crate::units::NavMode;

/// Execution backend selected for an active bake job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BakeBackend {
    /// Running in the background via `efeengine_platform::thread::spawn`.
    Worker,
    /// Stepping cooperatively on the calling thread within `cooperative_budget`.
    Cooperative,
}

/// Steppable bake job wrapping any mode kernel implementing [`BakeKernel`].
///
/// The exact same state machine runs offline in CLI tools, cooperatively on single-threaded
/// `wasm32`, and inside worker tasks on `efeengine_platform::thread`.
pub struct BakeJob {
    kernel: Box<dyn BakeKernel>,
}

impl BakeJob {
    /// Construct a bake job for `input` using `config` and `limits`.
    pub fn new(input: BakeInput, config: BakeConfig, limits: BakeLimits) -> Result<Self, BakeError> {
        let kernel: Box<dyn BakeKernel> = match input {
            BakeInput::Ground3D(raw) => Box::new(Ground3DJob::from_raw(raw, config, limits)?),
            BakeInput::NormalizedGround3D(norm) => Box::new(Ground3DJob::from_normalized(norm, config.input_revision, limits)?),
            BakeInput::TopDown2D(raw) => Box::new(TopDownJob::from_raw(raw, config, limits)?),
            BakeInput::NormalizedTopDown(norm) => Box::new(TopDownJob::from_normalized(norm, config.input_revision, limits)?),
            BakeInput::Platform2D(raw) => Box::new(PlatformerJob::from_raw(raw, config, limits)?),
            BakeInput::NormalizedPlatform2D(norm) => Box::new(PlatformerJob::from_normalized(norm, config.input_revision, limits)?),
        };
        Ok(Self { kernel })
    }

    /// Wrap a custom [`BakeKernel`] (used by future 3D/platformer builders and unit tests).
    pub fn from_kernel(kernel: Box<dyn BakeKernel>) -> Self {
        Self { kernel }
    }

    /// Navigation mode produced by this job.
    pub fn mode(&self) -> NavMode {
        self.kernel.mode()
    }

    /// Canonical input hash once the normalization and hashing stages complete.
    pub fn input_hash(&self) -> Option<[u8; 32]> {
        self.kernel.input_hash()
    }

    /// Current progress and diagnostic statistics.
    pub fn stats(&self) -> BakeStats {
        self.kernel.stats()
    }

    /// Advance the state machine within `budget` (bounded by both work units and duration).
    pub fn step(&mut self, budget: BakeBudget) -> Result<BakeProgress, BakeError> {
        let deadline = budget.deadline();
        match self.kernel.step(budget.max_work, deadline)? {
            None => Ok(BakeProgress::Pending(self.kernel.stats())),
            Some(map) => Ok(BakeProgress::Complete(map)),
        }
    }

    /// Cancel this job so remaining work is skipped and scratch memory is released.
    pub fn cancel(&mut self) {
        self.kernel.cancel();
    }
}

/// Destination for a scheduled bake job in [`NavBuilds`](crate::NavBuilds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BakeTarget {
    /// Publish as a named map (inserting if missing or atomically replacing if present).
    Map {
        /// Map name registered in [`Navigation`](crate::Navigation).
        name: String,
        /// Optional owning scene ID (cancels the job if that scene unloads).
        scene_id: Option<u32>,
    },
    /// Atomically replace an existing live map handle (verifying its scene ID).
    Replace {
        /// Target map handle.
        map: MapId,
        /// Expected owning scene ID (`None` if unowned).
        expected_scene_id: Option<u32>,
    },
    /// Do not publish into [`Navigation`](crate::Navigation); retain the [`BakedMap`](crate::BakedMap)
    /// for [`NavBuilds::take_result`](crate::NavBuilds::take_result).
    Detached,
}

impl BakeTarget {
    pub(crate) fn scene_id(&self) -> Option<u32> {
        match self {
            Self::Map { scene_id, .. } => *scene_id,
            Self::Replace { expected_scene_id, .. } => *expected_scene_id,
            Self::Detached => None,
        }
    }

    pub(crate) fn default_source_key(&self) -> Option<MapSourceKey> {
        match self {
            Self::Map { name, .. } => Some(MapSourceKey::new(name.clone())),
            Self::Replace { map, .. } => Some(MapSourceKey::new(format!("map:{}:{}", map.slot(), map.generation()))),
            Self::Detached => None,
        }
    }

    pub(crate) fn into_publish_target(self) -> Option<PublishTarget> {
        match self {
            Self::Map { name, scene_id } => Some(PublishTarget::UpsertByName { name, scene_id }),
            Self::Replace { map, expected_scene_id } => Some(PublishTarget::ReplaceMap { map, expected_scene_id }),
            Self::Detached => None,
        }
    }
}

/// Submission descriptor for [`NavBuilds::request_bake`](crate::NavBuilds::request_bake).
pub struct BakeRequest {
    /// Where the completed mesh should be published (or held detached).
    pub target: BakeTarget,
    /// Logical source identity used to supersede outdated jobs when `input_revision` advances.
    /// Defaults to the target map name or handle when `None`.
    pub source_key: Option<MapSourceKey>,
    /// Monotonic source revision (`0` disables stale-revision rejection).
    pub input_revision: u64,
    /// Job state machine or source input to run.
    pub job: BakeJob,
}

impl BakeRequest {
    /// Build a request for a named map from raw or normalized [`BakeInput`].
    pub fn for_map(name: impl Into<String>, input: BakeInput, config: BakeConfig, limits: BakeLimits) -> Result<Self, BakeError> {
        let name = name.into();
        let job = BakeJob::new(input, config, limits)?;
        Ok(Self { target: BakeTarget::Map { name, scene_id: None }, source_key: None, input_revision: config.input_revision, job })
    }

    /// Build a request replacing an existing live [`MapId`] atomically on completion.
    pub fn replace_map(
        map: MapId,
        expected_scene_id: Option<u32>,
        input: BakeInput,
        config: BakeConfig,
        limits: BakeLimits,
    ) -> Result<Self, BakeError> {
        let job = BakeJob::new(input, config, limits)?;
        Ok(Self { target: BakeTarget::Replace { map, expected_scene_id }, source_key: None, input_revision: config.input_revision, job })
    }

    /// Build a detached request whose result is retrieved via [`NavBuilds::take_result`](crate::NavBuilds::take_result).
    pub fn detached(input: BakeInput, config: BakeConfig, limits: BakeLimits) -> Result<Self, BakeError> {
        let job = BakeJob::new(input, config, limits)?;
        Ok(Self { target: BakeTarget::Detached, source_key: None, input_revision: config.input_revision, job })
    }

    /// Attach a scene lifetime ID to a [`BakeTarget::Map`] job so unloading that scene cancels it.
    pub fn with_scene(mut self, scene_id: u32) -> Self {
        if let BakeTarget::Map { scene_id: sid, .. } = &mut self.target {
            *sid = Some(scene_id);
        }
        self
    }

    /// Override the source key used to detect and discard superseded revisions.
    pub fn with_source_key(mut self, key: MapSourceKey) -> Self {
        self.source_key = Some(key);
        self
    }
}

/// Runtime settings controlling [`NavBuilds`](crate::NavBuilds) concurrency, fallback and per-frame budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BakeSchedulerConfig {
    /// Maximum concurrently active bake jobs (including cancelled worker jobs still exiting).
    pub max_concurrent_jobs: usize,
    /// Maximum queued jobs waiting for an active slot.
    pub max_queued_jobs: usize,
    /// Budget shared by cooperative stepping during each [`NavBuilds::advance`](crate::NavBuilds::advance) call.
    pub cooperative_budget: BakeBudget,
    /// Work quantum per loop iteration on a worker thread before re-checking cancellation.
    pub worker_step_work: u64,
    /// Whether to offload jobs to `efeengine_platform::thread` when workers are available.
    pub use_workers: bool,
}

impl Default for BakeSchedulerConfig {
    fn default() -> Self {
        Self {
            max_concurrent_jobs: DEFAULT_MAX_CONCURRENT_BAKES,
            max_queued_jobs: DEFAULT_MAX_QUEUED_BAKES,
            cooperative_budget: BakeBudget::cooperative_default(),
            worker_step_work: DEFAULT_WORKER_STEP_WORK,
            use_workers: true,
        }
    }
}

/// Public lifecycle status reported by [`NavBuilds::status`](crate::NavBuilds::status).
#[derive(Clone, Debug, PartialEq)]
pub enum BuildStatus {
    /// Waiting in FIFO order for an active execution slot.
    Queued,
    /// Actively executing on a worker or cooperatively.
    Running {
        /// Execution backend handling this job.
        backend: BakeBackend,
        /// Latest progress snapshot.
        stats: BakeStats,
    },
    /// Completed and staged for the next fixed-tick publication boundary (or ready for `take_result`).
    ReadyToPublish {
        /// Final bake statistics.
        stats: BakeStats,
        /// Canonical input hash.
        input_hash: [u8; 32],
        /// Conservative clearance loss upper bound in world units.
        max_clearance_loss: f32,
    },
    /// Atomically published into [`Navigation`](crate::Navigation).
    Published {
        /// Live map handle.
        map: MapId,
        /// Stamped map revision.
        revision: u64,
        /// Final bake statistics.
        stats: BakeStats,
        /// Canonical input hash.
        input_hash: [u8; 32],
        /// Conservative clearance loss upper bound in world units.
        max_clearance_loss: f32,
    },
    /// Explicitly cancelled (or cancelled due to scene unload).
    Cancelled,
    /// Discarded because a newer input revision superseded this job.
    Superseded,
    /// Failed with an explicit error.
    Failed(BakeError),
}
