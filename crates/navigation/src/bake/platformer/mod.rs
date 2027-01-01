//! Steppable 2D platformer navigation map builder implementing [`BakeKernel`].
//!
//! Generates walkable surface intervals, step transitions, verified fixed-step jump arcs,
//! walk-off drops, one-way drop-through links, ladders and author-defined links without any
//! runtime dependency on `efeengine-physics2d`.

pub mod arc;
pub mod assemble;
pub mod canonical;
pub mod drops;
pub mod interval_ops;
pub mod intervals;
pub mod jumps;
pub mod ladders;
pub mod settings;
pub mod sweep;
pub mod sweep_math;
pub mod types;
pub mod validate;

use std::sync::Arc;

use efeengine_platform::time::Instant;

use crate::bake::canonical::InputHasher;
use crate::bake::platformer::assemble::PlatformAssembleJob;
use crate::bake::platformer::drops::DropGenJob;
use crate::bake::platformer::intervals::{GeneratedLink, IntervalBuildJob, IntervalIndex};
use crate::bake::platformer::jumps::JumpGenJob;
use crate::bake::platformer::ladders::LadderLinkJob;
use crate::bake::platformer::sweep::{SweepBuildJob, SweepWorld};
use crate::bake::platformer::validate::NormalizePlatformJob;
use crate::bake::types::{
    ALGORITHM_REVISION, BakeConfig, BakeDiagnostic, BakeError, BakeKernel, BakeLimits, BakeStage, BakeStats, BakedMap,
    DEFAULT_HASH_CHUNK_BYTES,
};
use crate::units::NavMode;

pub use canonical::{encode_normalized_platformer, hash_normalized_platformer, platformer_input_hasher};
pub use settings::{
    NormalizedLadder, NormalizedPlatform2D, NormalizedPlatformLink, NormalizedSolid, NormalizedSurface, NormalizedZone2D,
    NormalizedZoneEffect, PlatformSettingsQ, validate_platform_limits,
};
pub use types::{
    DEFAULT_PLATFORM_MAX_ARC_TICKS, DEFAULT_PLATFORM_MAX_CANDIDATES, DEFAULT_PLATFORM_MAX_LADDERS, DEFAULT_PLATFORM_MAX_LINKS,
    DEFAULT_PLATFORM_MAX_SOLID_VERTICES, DEFAULT_PLATFORM_MAX_SOLIDS, DEFAULT_PLATFORM_MAX_SURFACES, DEFAULT_PLATFORM_MAX_SWEEP_NODES,
    DEFAULT_PLATFORM_MAX_ZONES, MAX_PLATFORM_FIXED_DT, MIN_PLATFORM_FIXED_DT, PLATFORM_MOVEMENT_REVISION, PlatformBakeConfig,
    PlatformBounds, PlatformInput, PlatformInputError, PlatformLadder, PlatformLimits, PlatformLinkSpec, PlatformProfile, PlatformSolid,
    PlatformSurfaceInput, PlatformZone, PlatformZoneEffect,
};

enum State {
    Normalize(Box<NormalizePlatformJob>),
    Hash {
        normalized: Arc<NormalizedPlatform2D>,
        hasher: Box<InputHasher>,
    },
    Sweep {
        normalized: Arc<NormalizedPlatform2D>,
        input_hash: [u8; 32],
        builder: Box<SweepBuildJob>,
    },
    Intervals {
        normalized: Arc<NormalizedPlatform2D>,
        input_hash: [u8; 32],
        sweep: Arc<SweepWorld>,
        builder: Box<IntervalBuildJob>,
    },
    Jumps {
        normalized: Arc<NormalizedPlatform2D>,
        input_hash: [u8; 32],
        sweep: Arc<SweepWorld>,
        index: Arc<IntervalIndex>,
        links: Vec<GeneratedLink>,
        builder: Box<JumpGenJob>,
    },
    Drops {
        normalized: Arc<NormalizedPlatform2D>,
        input_hash: [u8; 32],
        sweep: Arc<SweepWorld>,
        index: Arc<IntervalIndex>,
        links: Vec<GeneratedLink>,
        builder: Box<DropGenJob>,
    },
    Ladders {
        normalized: Arc<NormalizedPlatform2D>,
        input_hash: [u8; 32],
        index: Arc<IntervalIndex>,
        links: Vec<GeneratedLink>,
        builder: Box<LadderLinkJob>,
    },
    Assemble {
        input_hash: [u8; 32],
        assembler: Box<PlatformAssembleJob>,
    },
    Done,
    Cancelled,
}

/// Incremental platformer 2D generator converting surfaces, solids, ladders, zones and links
/// into a validated [`NavMesh`](crate::NavMesh) under cooperative or worker budgets.
pub struct PlatformerJob {
    input_revision: u64,
    limits: BakeLimits,
    state: State,
    input_hash: Option<[u8; 32]>,
    stats: BakeStats,
}

impl PlatformerJob {
    /// Start from a raw [`PlatformInput`] (normalized and hashed incrementally inside `step`).
    pub fn from_raw(input: PlatformInput, config: BakeConfig, limits: BakeLimits) -> Result<Self, BakeError> {
        let norm_job = NormalizePlatformJob::new(input, config.quantizer, config.platformer, limits)?;
        let mut stats = BakeStats::initial(BakeStage::Normalize);
        stats.stage_total = norm_job.estimated_total();
        Ok(Self { input_revision: config.input_revision, limits, state: State::Normalize(Box::new(norm_job)), input_hash: None, stats })
    }

    /// Start from an already normalized, validated and hashed [`NormalizedPlatform2D`] snapshot.
    pub fn from_normalized(normalized: Arc<NormalizedPlatform2D>, input_revision: u64, limits: BakeLimits) -> Result<Self, BakeError> {
        limits.validate()?;
        let input_hash = normalized.input_hash();
        let builder = SweepBuildJob::new(&normalized)?;
        let mut stats = BakeStats::initial(BakeStage::SpatialIndex);
        stats.stage_total = builder.estimated_total();
        stats.progress_bps = 2000;
        Ok(Self {
            input_revision,
            limits,
            state: State::Sweep { normalized, input_hash, builder: Box::new(builder) },
            input_hash: Some(input_hash),
            stats,
        })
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
            BakeStage::Generate => (3000, 2500),
            BakeStage::Merge => (5500, 3000),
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

    fn transition_to_assemble(
        &mut self,
        normalized: Arc<NormalizedPlatform2D>,
        input_hash: [u8; 32],
        index: Arc<IntervalIndex>,
        links: Vec<GeneratedLink>,
    ) -> Result<(), BakeError> {
        let intervals = index.intervals().to_vec();
        let diagnostics: Vec<BakeDiagnostic> = Vec::new();
        let assembler = PlatformAssembleJob::new(normalized, self.limits, intervals, links, diagnostics)?;
        let est = assembler.estimated_total();
        let mem = assembler.memory_bytes_estimate();
        self.check_scratch(mem)?;
        self.state = State::Assemble { input_hash, assembler: Box::new(assembler) };
        self.update_progress(BakeStage::Assemble, 0, est, mem);
        Ok(())
    }
}

impl BakeKernel for PlatformerJob {
    fn mode(&self) -> NavMode {
        NavMode::Platform2D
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
        self.stats.steps = self.stats.steps.saturating_add(1);
        if matches!(self.state, State::Cancelled) {
            return Err(BakeError::Cancelled);
        }
        if matches!(self.state, State::Done) {
            return Err(BakeError::InvalidConfig { reason: "platformer bake job already completed" });
        }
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

            let cur = std::mem::replace(&mut self.state, State::Done);
            match cur {
                State::Normalize(mut norm_job) => {
                    let before = norm_job.work_done();
                    match norm_job.step(1, None) {
                        Ok(Some(normalized)) => {
                            let consumed = norm_job.work_done().saturating_sub(before).max(1);
                            self.stats.total_work = self.stats.total_work.saturating_add(consumed);
                            remaining = remaining.saturating_sub(consumed);

                            let norm_arc = Arc::new(normalized);
                            let hasher = platformer_input_hasher(&norm_arc, DEFAULT_HASH_CHUNK_BYTES);
                            let est_mem = norm_arc.memory_bytes_estimate().saturating_add(hasher.memory_bytes_estimate());
                            self.check_scratch(est_mem)?;
                            let total = (hasher.bytes_total().div_ceil(DEFAULT_HASH_CHUNK_BYTES)).max(1) as u64;
                            self.state = State::Hash { normalized: norm_arc, hasher: Box::new(hasher) };
                            self.update_progress(BakeStage::Hash, 0, total, est_mem);
                        }
                        Ok(None) => {
                            let consumed = norm_job.work_done().saturating_sub(before).max(1);
                            self.stats.total_work = self.stats.total_work.saturating_add(consumed);
                            remaining = remaining.saturating_sub(consumed);
                            let done = norm_job.work_done();
                            let total = norm_job.estimated_total();
                            let mem = norm_job.memory_bytes_estimate();
                            self.state = State::Normalize(norm_job);
                            self.update_progress(BakeStage::Normalize, done, total, mem);
                        }
                        Err(e) => {
                            self.state = State::Cancelled;
                            return Err(e);
                        }
                    }
                }
                State::Hash { mut normalized, mut hasher } => {
                    self.stats.total_work = self.stats.total_work.saturating_add(1);
                    remaining = remaining.saturating_sub(1);
                    if let Some(digest) = hasher.step_chunk() {
                        if let Some(n) = Arc::get_mut(&mut normalized) {
                            n.input_hash = digest;
                        }
                        self.input_hash = Some(digest);
                        let builder = match SweepBuildJob::new(&normalized) {
                            Ok(b) => b,
                            Err(e) => {
                                self.state = State::Cancelled;
                                return Err(e);
                            }
                        };
                        let mem = normalized.memory_bytes_estimate().saturating_add(builder.memory_bytes_estimate());
                        self.check_scratch(mem)?;
                        let total = builder.estimated_total();
                        self.state = State::Sweep { normalized, input_hash: digest, builder: Box::new(builder) };
                        self.update_progress(BakeStage::SpatialIndex, 0, total, mem);
                    } else {
                        let done = (hasher.bytes_done().div_ceil(DEFAULT_HASH_CHUNK_BYTES)) as u64;
                        let total = (hasher.bytes_total().div_ceil(DEFAULT_HASH_CHUNK_BYTES)).max(1) as u64;
                        let mem = normalized.memory_bytes_estimate().saturating_add(hasher.memory_bytes_estimate());
                        self.state = State::Hash { normalized, hasher };
                        self.update_progress(BakeStage::Hash, done, total, mem);
                    }
                }
                State::Sweep { normalized, input_hash, mut builder } => {
                    self.stats.total_work = self.stats.total_work.saturating_add(1);
                    remaining = remaining.saturating_sub(1);
                    match builder.step_one() {
                        Ok(true) => {
                            let sweep = Arc::new(builder.finish());
                            let iv_job = IntervalBuildJob::new(Arc::clone(&normalized), Arc::clone(&sweep), self.limits);
                            let total = iv_job.estimated_total();
                            let mem = normalized.memory_bytes_estimate().saturating_add(iv_job.memory_bytes_estimate());
                            self.check_scratch(mem)?;
                            self.state = State::Intervals { normalized, input_hash, sweep, builder: Box::new(iv_job) };
                            self.update_progress(BakeStage::Generate, 0, total, mem);
                        }
                        Ok(false) => {
                            let done = builder.done_nodes();
                            let total = builder.estimated_total();
                            let mem = normalized.memory_bytes_estimate().saturating_add(builder.memory_bytes_estimate());
                            if let Err(e) = self.check_scratch(mem) {
                                self.state = State::Cancelled;
                                return Err(e);
                            }
                            self.state = State::Sweep { normalized, input_hash, builder };
                            self.update_progress(BakeStage::SpatialIndex, done, total, mem);
                        }
                        Err(e) => {
                            self.state = State::Cancelled;
                            return Err(e);
                        }
                    }
                }
                State::Intervals { normalized, input_hash, sweep, mut builder } => {
                    self.stats.total_work = self.stats.total_work.saturating_add(1);
                    remaining = remaining.saturating_sub(1);
                    match builder.step_one() {
                        Ok(Some((index, step_links))) => {
                            let idx_arc = Arc::new(index);
                            let j_job = JumpGenJob::new(Arc::clone(&normalized), Arc::clone(&sweep), Arc::clone(&idx_arc), self.limits);
                            let total = j_job.estimated_total();
                            let mem = normalized.memory_bytes_estimate().saturating_add(j_job.memory_bytes_estimate());
                            if let Err(e) = self.check_scratch(mem) {
                                self.state = State::Cancelled;
                                return Err(e);
                            }
                            self.state =
                                State::Jumps { normalized, input_hash, sweep, index: idx_arc, links: step_links, builder: Box::new(j_job) };
                            self.update_progress(BakeStage::Merge, 0, total.saturating_mul(3), mem);
                        }
                        Ok(None) => {
                            let done = builder.work_done();
                            let total = builder.estimated_total().max(done);
                            let mem = normalized.memory_bytes_estimate().saturating_add(builder.memory_bytes_estimate());
                            if let Err(e) = self.check_scratch(mem) {
                                self.state = State::Cancelled;
                                return Err(e);
                            }
                            let stage = if builder.is_merging() { BakeStage::Merge } else { BakeStage::Generate };
                            self.state = State::Intervals { normalized, input_hash, sweep, builder };
                            self.update_progress(stage, done, total, mem);
                        }
                        Err(e) => {
                            self.state = State::Cancelled;
                            return Err(e);
                        }
                    }
                }
                State::Jumps { normalized, input_hash, sweep, index, mut links, mut builder } => {
                    self.stats.total_work = self.stats.total_work.saturating_add(1);
                    remaining = remaining.saturating_sub(1);
                    match builder.step_one() {
                        Ok(Some(jump_links)) => {
                            if links.len().saturating_add(jump_links.len()) > self.limits.max_transitions {
                                self.state = State::Cancelled;
                                return Err(BakeError::Limit {
                                    what: "transitions",
                                    value: (links.len() + jump_links.len()) as u64,
                                    limit: self.limits.max_transitions as u64,
                                });
                            }
                            links.extend(jump_links);
                            let d_job = DropGenJob::new(Arc::clone(&normalized), Arc::clone(&sweep), Arc::clone(&index), self.limits);
                            let total = d_job.estimated_total();
                            let mem = normalized.memory_bytes_estimate().saturating_add(d_job.memory_bytes_estimate());
                            self.state = State::Drops { normalized, input_hash, sweep, index, links, builder: Box::new(d_job) };
                            self.update_progress(BakeStage::Merge, total, total.saturating_mul(3), mem);
                        }
                        Ok(None) => {
                            let done = builder.work_done();
                            let total = builder.estimated_total().max(done);
                            let mem = normalized.memory_bytes_estimate().saturating_add(builder.memory_bytes_estimate());
                            if let Err(e) = self.check_scratch(mem) {
                                self.state = State::Cancelled;
                                return Err(e);
                            }
                            self.state = State::Jumps { normalized, input_hash, sweep, index, links, builder };
                            self.update_progress(BakeStage::Merge, done, total.saturating_mul(3), mem);
                        }
                        Err(e) => {
                            self.state = State::Cancelled;
                            return Err(e);
                        }
                    }
                }
                State::Drops { normalized, input_hash, sweep, index, mut links, mut builder } => {
                    self.stats.total_work = self.stats.total_work.saturating_add(1);
                    remaining = remaining.saturating_sub(1);
                    match builder.step_one() {
                        Ok(Some(drop_links)) => {
                            if links.len().saturating_add(drop_links.len()) > self.limits.max_transitions {
                                self.state = State::Cancelled;
                                return Err(BakeError::Limit {
                                    what: "transitions",
                                    value: (links.len() + drop_links.len()) as u64,
                                    limit: self.limits.max_transitions as u64,
                                });
                            }
                            links.extend(drop_links);
                            let l_job = LadderLinkJob::new(Arc::clone(&normalized), sweep, Arc::clone(&index));
                            let total = l_job.estimated_total();
                            let mem = normalized.memory_bytes_estimate().saturating_add(l_job.memory_bytes_estimate());
                            self.state = State::Ladders { normalized, input_hash, index, links, builder: Box::new(l_job) };
                            self.update_progress(BakeStage::Merge, total.saturating_mul(2), total.saturating_mul(3), mem);
                        }
                        Ok(None) => {
                            let done = builder.work_done();
                            let total = builder.estimated_total().max(done);
                            let mem = normalized.memory_bytes_estimate().saturating_add(builder.memory_bytes_estimate());
                            if let Err(e) = self.check_scratch(mem) {
                                self.state = State::Cancelled;
                                return Err(e);
                            }
                            self.state = State::Drops { normalized, input_hash, sweep, index, links, builder };
                            self.update_progress(BakeStage::Merge, total.saturating_add(done), total.saturating_mul(3), mem);
                        }
                        Err(e) => {
                            self.state = State::Cancelled;
                            return Err(e);
                        }
                    }
                }
                State::Ladders { normalized, input_hash, index, mut links, mut builder } => {
                    self.stats.total_work = self.stats.total_work.saturating_add(1);
                    remaining = remaining.saturating_sub(1);
                    match builder.step_one() {
                        Ok(Some(extra_links)) => {
                            self.stats.dropped_links = self.stats.dropped_links.saturating_add(builder.dropped_links());
                            if links.len().saturating_add(extra_links.len()) > self.limits.max_transitions {
                                self.state = State::Cancelled;
                                return Err(BakeError::Limit {
                                    what: "transitions",
                                    value: (links.len() + extra_links.len()) as u64,
                                    limit: self.limits.max_transitions as u64,
                                });
                            }
                            links.extend(extra_links);
                            if let Err(e) = self.transition_to_assemble(normalized, input_hash, index, links) {
                                self.state = State::Cancelled;
                                return Err(e);
                            }
                        }
                        Ok(None) => {
                            let done = builder.work_done();
                            let total = builder.estimated_total().max(done);
                            let mem = normalized.memory_bytes_estimate().saturating_add(builder.memory_bytes_estimate());
                            if let Err(e) = self.check_scratch(mem) {
                                self.state = State::Cancelled;
                                return Err(e);
                            }
                            self.state = State::Ladders { normalized, input_hash, index, links, builder };
                            self.update_progress(
                                BakeStage::Merge,
                                total.saturating_mul(2).saturating_add(done),
                                total.saturating_mul(3),
                                mem,
                            );
                        }
                        Err(e) => {
                            self.state = State::Cancelled;
                            return Err(e);
                        }
                    }
                }
                State::Assemble { input_hash, mut assembler } => {
                    self.stats.total_work = self.stats.total_work.saturating_add(1);
                    remaining = remaining.saturating_sub(1);
                    match assembler.step_one() {
                        Ok(Some((mesh, diagnostics))) => {
                            self.stats.empty_result = mesh.regions().is_empty();
                            self.stats.diagnostic_count = diagnostics.len();
                            self.stats.stage = BakeStage::Done;
                            self.stats.progress_bps = 10_000;
                            self.stats.scratch_bytes_estimate = 0;
                            let max_clearance_loss = mesh.quantizer().quantum();
                            self.state = State::Done;
                            return Ok(Some(BakedMap {
                                mode: NavMode::Platform2D,
                                input_hash,
                                input_revision: self.input_revision,
                                algorithm_revision: ALGORITHM_REVISION,
                                mesh,
                                diagnostics,
                                max_clearance_loss,
                            }));
                        }
                        Ok(None) => {
                            let done = assembler.work_done();
                            let total = assembler.estimated_total().max(done);
                            let mem = assembler.memory_bytes_estimate();
                            if let Err(e) = self.check_scratch(mem) {
                                self.state = State::Cancelled;
                                return Err(e);
                            }
                            let stage = if assembler.is_validating() { BakeStage::Validate } else { BakeStage::Assemble };
                            self.stats.diagnostic_count = assembler.diagnostics().len();
                            self.state = State::Assemble { input_hash, assembler };
                            self.update_progress(stage, done, total, mem);
                        }
                        Err(e) => {
                            self.state = State::Cancelled;
                            return Err(e);
                        }
                    }
                }
                State::Done | State::Cancelled => {
                    return Err(BakeError::Cancelled);
                }
            }
        }
        Ok(None)
    }
}
