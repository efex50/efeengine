//! Steppable top-down 2D navigation map builder implementing [`BakeKernel`].

pub mod clearance;
pub mod mesh;
pub mod mesh_check;
pub mod rings;
pub mod subdivide;
pub mod validate;

use std::sync::Arc;

use efeengine_platform::time::Instant;

use crate::bake::canonical::InputHasher;
use crate::bake::input::{NormalizedTopDown, TopDownInput};
use crate::bake::topdown::clearance::EdgeIndexBuildJob;
use crate::bake::topdown::mesh::MeshAssembleJob;
use crate::bake::topdown::subdivide::SubdivideJob;
use crate::bake::topdown::validate::NormalizeTopDownJob;
use crate::bake::types::{
    ALGORITHM_REVISION, BakeConfig, BakeError, BakeKernel, BakeLimits, BakeStage, BakeStats, BakedMap, DEFAULT_HASH_CHUNK_BYTES,
};
use crate::units::NavMode;

enum State {
    Normalize(Box<NormalizeTopDownJob>),
    Hash { normalized: Arc<NormalizedTopDown>, hasher: Box<InputHasher> },
    EdgeIndex { normalized: Arc<NormalizedTopDown>, input_hash: [u8; 32], builder: Box<EdgeIndexBuildJob> },
    Generate { normalized: Arc<NormalizedTopDown>, input_hash: [u8; 32], subdivider: Box<SubdivideJob> },
    Assemble { normalized: Arc<NormalizedTopDown>, input_hash: [u8; 32], assembler: Box<MeshAssembleJob> },
    Done,
    Cancelled,
}

/// Incremental top-down 2D generator converting authored rings, holes, obstacles, zones and links
/// into a validated, conservative, radius-eroded convex [`NavMesh`](crate::NavMesh).
pub struct TopDownJob {
    input_revision: u64,
    limits: BakeLimits,
    drop_unsnapped_links: bool,
    state: State,
    input_hash: Option<[u8; 32]>,
    stats: BakeStats,
}

impl TopDownJob {
    /// Start from a raw [`TopDownInput`] (normalized and hashed incrementally inside `step`).
    pub fn from_raw(input: TopDownInput, config: BakeConfig, limits: BakeLimits) -> Result<Self, BakeError> {
        let norm_job = NormalizeTopDownJob::new(input, config.quantizer, config.top_down, limits)?;
        let initial_stage = BakeStage::Normalize;
        let mut stats = BakeStats::initial(initial_stage);
        stats.stage_total = norm_job.estimated_total();
        Ok(Self {
            input_revision: config.input_revision,
            limits,
            drop_unsnapped_links: false,
            state: State::Normalize(Box::new(norm_job)),
            input_hash: None,
            stats,
        })
    }

    /// Start from an already normalized, validated and hashed [`NormalizedTopDown`] snapshot.
    pub fn from_normalized(normalized: Arc<NormalizedTopDown>, input_revision: u64, limits: BakeLimits) -> Result<Self, BakeError> {
        limits.validate()?;
        let input_hash = normalized.input_hash();
        let builder = EdgeIndexBuildJob::new(&normalized);
        let mut stats = BakeStats::initial(BakeStage::SpatialIndex);
        stats.stage_total = builder.estimated_total();
        stats.progress_bps = 2000;
        Ok(Self {
            input_revision,
            limits,
            drop_unsnapped_links: false,
            state: State::EdgeIndex { normalized, input_hash, builder: Box::new(builder) },
            input_hash: Some(input_hash),
            stats,
        })
    }

    pub(crate) fn with_drop_unsnapped_links(mut self, drop: bool) -> Self {
        self.drop_unsnapped_links = drop;
        self
    }

    fn update_progress(&mut self, stage: BakeStage, stage_done: u64, stage_total: u64, scratch_bytes: u64) {
        self.stats.stage = stage;
        self.stats.stage_done = stage_done;
        self.stats.stage_total = stage_total;
        self.stats.scratch_bytes_estimate = scratch_bytes;

        let (base, span) = match stage {
            BakeStage::Normalize => (0u32, 1500u32),
            BakeStage::Hash => (1500, 500),
            BakeStage::SpatialIndex => (2000, 1000),
            BakeStage::Generate => (3000, 4000),
            BakeStage::Merge => (7000, 1500),
            BakeStage::Assemble => (8500, 1000),
            BakeStage::Validate => (9500, 499),
            BakeStage::Done => (10_000, 0),
            BakeStage::Cancelled => (self.stats.progress_bps as u32, 0),
        };
        let frac =
            if stage_total == 0 { span } else { ((stage_done.min(stage_total) as u128 * span as u128) / stage_total as u128) as u32 };
        let bps = (base + frac).min(10_000) as u16;
        if bps > self.stats.progress_bps {
            self.stats.progress_bps = bps;
        }
    }

    fn check_scratch(&self, bytes: u64) -> Result<(), BakeError> {
        if bytes > self.limits.max_scratch_bytes {
            return Err(BakeError::Limit { what: "scratch_bytes", value: bytes, limit: self.limits.max_scratch_bytes });
        }
        Ok(())
    }
}

impl BakeKernel for TopDownJob {
    fn mode(&self) -> NavMode {
        NavMode::TopDown2D
    }

    fn input_hash(&self) -> Option<[u8; 32]> {
        self.input_hash
    }

    fn stats(&self) -> BakeStats {
        self.stats
    }

    fn cancel(&mut self) {
        self.state = State::Cancelled;
        self.stats.stage = BakeStage::Cancelled;
        self.stats.scratch_bytes_estimate = 0;
    }

    fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<BakedMap>, BakeError> {
        if matches!(self.state, State::Cancelled) {
            return Err(BakeError::Cancelled);
        }
        if matches!(self.state, State::Done) {
            return Err(BakeError::InvalidConfig { reason: "bake job already completed" });
        }
        self.stats.steps += 1;
        if max_work == 0 {
            return Ok(None);
        }

        let mut remaining = max_work;
        while remaining > 0 {
            if let Some(dl) = deadline
                && remaining < max_work
                && Instant::now() >= dl
            {
                break;
            }
            let current = std::mem::replace(&mut self.state, State::Cancelled);
            match current {
                State::Normalize(mut norm_job) => {
                    let before = norm_job.work_done();
                    let result = norm_job.step(remaining, deadline);
                    let spent = norm_job.work_done().saturating_sub(before);
                    self.stats.total_work = self.stats.total_work.saturating_add(spent);
                    remaining = remaining.saturating_sub(spent);
                    match result {
                        Ok(None) => {
                            let scratch = norm_job.memory_bytes_estimate();
                            self.update_progress(BakeStage::Normalize, norm_job.work_done(), norm_job.estimated_total(), scratch);
                            self.state = State::Normalize(norm_job);
                            self.check_scratch(scratch)?;
                            if spent == 0 {
                                break;
                            }
                        }
                        Ok(Some(normalized)) => {
                            let scratch = normalized.memory_bytes_estimate();
                            self.check_scratch(scratch)?;
                            let hasher = InputHasher::for_topdown(&normalized, DEFAULT_HASH_CHUNK_BYTES);
                            let total_chunks = hasher.bytes_total().div_ceil(DEFAULT_HASH_CHUNK_BYTES) as u64;
                            self.update_progress(BakeStage::Hash, 0, total_chunks.max(1), scratch + hasher.memory_bytes_estimate());
                            self.state = State::Hash { normalized: Arc::new(normalized), hasher: Box::new(hasher) };
                        }
                        Err(err) => {
                            self.state = State::Cancelled;
                            return Err(err);
                        }
                    }
                }
                State::Hash { mut normalized, mut hasher } => {
                    let total_chunks = hasher.bytes_total().div_ceil(DEFAULT_HASH_CHUNK_BYTES) as u64;
                    let res = hasher.step_chunk();
                    self.stats.total_work = self.stats.total_work.saturating_add(1);
                    remaining = remaining.saturating_sub(1);
                    if let Some(digest) = res {
                        if let Some(mut_norm) = Arc::get_mut(&mut normalized) {
                            mut_norm.input_hash = digest;
                        }
                        self.input_hash = Some(digest);
                        let builder = EdgeIndexBuildJob::new(&normalized);
                        let scratch = normalized.memory_bytes_estimate() + builder.memory_bytes_estimate();
                        self.update_progress(BakeStage::SpatialIndex, 0, builder.estimated_total(), scratch);
                        self.state = State::EdgeIndex { normalized, input_hash: digest, builder: Box::new(builder) };
                        self.check_scratch(scratch)?;
                    } else {
                        let done_chunks = hasher.bytes_done().div_ceil(DEFAULT_HASH_CHUNK_BYTES) as u64;
                        let scratch = normalized.memory_bytes_estimate() + hasher.memory_bytes_estimate();
                        self.update_progress(BakeStage::Hash, done_chunks, total_chunks.max(1), scratch);
                        self.state = State::Hash { normalized, hasher };
                    }
                }
                State::EdgeIndex { normalized, input_hash, mut builder } => {
                    let res = builder.step_one();
                    self.stats.total_work = self.stats.total_work.saturating_add(1);
                    remaining = remaining.saturating_sub(1);
                    match res {
                        Ok(false) => {
                            let scratch = normalized.memory_bytes_estimate() + builder.memory_bytes_estimate();
                            self.update_progress(BakeStage::SpatialIndex, builder.done_nodes(), builder.estimated_total(), scratch);
                            self.state = State::EdgeIndex { normalized, input_hash, builder };
                            self.check_scratch(scratch)?;
                        }
                        Ok(true) => {
                            let edge_index = builder.finish();
                            let subdivider = SubdivideJob::new(normalized.clone(), edge_index, self.limits)?;
                            let scratch = normalized.memory_bytes_estimate() + subdivider.memory_bytes_estimate();
                            self.update_progress(BakeStage::Generate, 0, subdivider.estimated_total(), scratch);
                            self.state = State::Generate { normalized, input_hash, subdivider: Box::new(subdivider) };
                            self.check_scratch(scratch)?;
                        }
                        Err(err) => {
                            self.state = State::Cancelled;
                            return Err(err);
                        }
                    }
                }
                State::Generate { normalized, input_hash, mut subdivider } => {
                    let before = subdivider.work_done();
                    let res = subdivider.step(remaining, deadline);
                    let spent = subdivider.work_done().saturating_sub(before);
                    self.stats.total_work = self.stats.total_work.saturating_add(spent);
                    remaining = remaining.saturating_sub(spent);
                    match res {
                        Ok(None) => {
                            let scratch = normalized.memory_bytes_estimate() + subdivider.memory_bytes_estimate();
                            self.update_progress(BakeStage::Generate, subdivider.work_done(), subdivider.estimated_total(), scratch);
                            self.state = State::Generate { normalized, input_hash, subdivider };
                            self.check_scratch(scratch)?;
                            if spent == 0 {
                                break;
                            }
                        }
                        Ok(Some((cells, diagnostics))) => {
                            self.stats.diagnostic_count = diagnostics.len();
                            let assembler = MeshAssembleJob::new(normalized.clone(), cells, diagnostics, self.limits)
                                .with_drop_unsnapped_links(self.drop_unsnapped_links);
                            let scratch = normalized.memory_bytes_estimate() + assembler.memory_bytes_estimate();
                            self.update_progress(assembler.stage(), 0, assembler.estimated_total(), scratch);
                            self.state = State::Assemble { normalized, input_hash, assembler: Box::new(assembler) };
                            self.check_scratch(scratch)?;
                        }
                        Err(err) => {
                            self.state = State::Cancelled;
                            return Err(err);
                        }
                    }
                }
                State::Assemble { normalized, input_hash, mut assembler } => {
                    let before = assembler.work_done();
                    let res = assembler.step(remaining, deadline);
                    let spent = assembler.work_done().saturating_sub(before);
                    self.stats.total_work = self.stats.total_work.saturating_add(spent);
                    remaining = remaining.saturating_sub(spent);
                    match res {
                        Ok(None) => {
                            let scratch = normalized.memory_bytes_estimate() + assembler.memory_bytes_estimate();
                            self.update_progress(assembler.stage(), assembler.work_done(), assembler.estimated_total(), scratch);
                            self.state = State::Assemble { normalized, input_hash, assembler };
                            self.check_scratch(scratch)?;
                            if spent == 0 {
                                break;
                            }
                        }
                        Ok(Some((mesh, diagnostics))) => {
                            let empty = mesh.region_count() == 0;
                            self.stats.diagnostic_count = diagnostics.len();
                            self.stats.empty_result = empty;
                            self.stats.dropped_links = assembler.dropped_links();
                            self.stats.stage = BakeStage::Done;
                            self.stats.progress_bps = 10_000;
                            self.stats.scratch_bytes_estimate = 0;
                            let max_clearance_loss = normalized.settings().max_clearance_loss();
                            self.state = State::Done;
                            return Ok(Some(BakedMap {
                                mode: NavMode::TopDown2D,
                                input_hash,
                                input_revision: self.input_revision,
                                algorithm_revision: ALGORITHM_REVISION,
                                mesh,
                                diagnostics,
                                max_clearance_loss,
                            }));
                        }
                        Err(err) => {
                            self.state = State::Cancelled;
                            return Err(err);
                        }
                    }
                }
                State::Done => {
                    self.state = State::Done;
                    return Err(BakeError::InvalidConfig { reason: "bake job already completed" });
                }
                State::Cancelled => {
                    self.state = State::Cancelled;
                    return Err(BakeError::Cancelled);
                }
            }
        }
        Ok(None)
    }
}
