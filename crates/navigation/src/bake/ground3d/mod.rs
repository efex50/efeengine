//! Steppable 3D ground navigation map builder implementing [`BakeKernel`] (WP6).

pub mod clearance;
mod footprint;
pub mod grid;
pub mod hash;
mod math;
mod memory;
pub mod mesh;
mod mesh_finalize;
mod mesh_ops;
mod mesh_spatial;
pub mod raster;
#[doc(hidden)]
pub mod reference;
pub mod spans;
pub mod storage;
pub mod types;
pub mod validate;

use std::sync::Arc;

use efeengine_platform::time::Instant;

use crate::bake::ground3d::clearance::ClearanceAndRegionsJob;
use crate::bake::ground3d::hash::GroundHashJob;
use crate::bake::ground3d::mesh::{GroundMeshAssembleJob, mesh_bytes};
use crate::bake::ground3d::raster::RasterizeJob;
use crate::bake::ground3d::spans::BuildWalkSpansJob;
use crate::bake::ground3d::storage::release_vec_step;
use crate::bake::ground3d::types::{GroundInput, NormalizedGround3D};
use crate::bake::ground3d::validate::NormalizeGround3DJob;
use crate::bake::types::{
    ALGORITHM_REVISION, BakeConfig, BakeDiagnostic, BakeError, BakeKernel, BakeLimits, BakeStage, BakeStats, BakedMap,
};
use crate::units::NavMode;

enum State {
    Normalize(Box<NormalizeGround3DJob>),
    Hash {
        normalized: Arc<NormalizedGround3D>,
        hasher: Box<GroundHashJob>,
    },
    Rasterize {
        normalized: Arc<NormalizedGround3D>,
        input_hash: [u8; 32],
        raster: Box<RasterizeJob>,
    },
    BuildSpans {
        normalized: Arc<NormalizedGround3D>,
        input_hash: [u8; 32],
        builder: Box<BuildWalkSpansJob>,
    },
    ClearanceRegions {
        normalized: Arc<NormalizedGround3D>,
        input_hash: [u8; 32],
        job: Box<ClearanceAndRegionsJob>,
    },
    Assemble {
        normalized: Arc<NormalizedGround3D>,
        input_hash: [u8; 32],
        assembler: Box<GroundMeshAssembleJob>,
    },
    /// The map is built; the input is freed piece by piece when nobody else holds it.
    Release {
        normalized: Arc<NormalizedGround3D>,
        map: Box<BakedMap>,
    },
    Done,
    Cancelled,
}

/// Incremental 3D ground generator converting triangles with area IDs, roles, winding flags,
/// bounds and agent profile into a validated, radius-eroded, tiled convex [`NavMesh`](crate::NavMesh).
pub struct Ground3DJob {
    input_revision: u64,
    limits: BakeLimits,
    drop_unsnapped_links: bool,
    state: State,
    input_hash: Option<[u8; 32]>,
    diagnostics: Vec<BakeDiagnostic>,
    stats: BakeStats,
}

impl Ground3DJob {
    /// Start from a raw [`GroundInput`] (normalized and hashed incrementally inside `step`).
    pub fn from_raw(input: GroundInput, config: BakeConfig, limits: BakeLimits) -> Result<Self, BakeError> {
        let norm_job = NormalizeGround3DJob::new(input, config.quantizer, limits)?;
        let mut stats = BakeStats::initial(BakeStage::Normalize);
        stats.stage_total = norm_job.estimated_total();
        Ok(Self {
            input_revision: config.input_revision,
            limits,
            drop_unsnapped_links: false,
            state: State::Normalize(Box::new(norm_job)),
            input_hash: None,
            diagnostics: Vec::new(),
            stats,
        })
    }

    /// Start from an already normalized, validated and hashed [`NormalizedGround3D`] snapshot.
    pub fn from_normalized(normalized: Arc<NormalizedGround3D>, input_revision: u64, limits: BakeLimits) -> Result<Self, BakeError> {
        limits.validate()?;
        let input_hash = normalized.input_hash();
        let bytes = normalized.memory_bytes_estimate();
        if bytes >= limits.max_scratch_bytes {
            return Err(BakeError::Limit { what: "scratch_bytes", value: bytes, limit: limits.max_scratch_bytes });
        }
        let points = normalized.triangles().len() * 3;
        if points > limits.max_input_points || normalized.links().len() > limits.max_input_points {
            return Err(BakeError::Limit {
                what: "input_points",
                value: points.max(normalized.links().len()) as u64,
                limit: limits.max_input_points as u64,
            });
        }
        let raster = RasterizeJob::new(&normalized, BakeLimits { max_scratch_bytes: limits.max_scratch_bytes - bytes, ..limits })?;
        let mut stats = BakeStats::initial(BakeStage::Generate);
        stats.stage_total = raster.estimated_total();
        stats.progress_bps = 1500;
        Ok(Self {
            input_revision,
            limits,
            drop_unsnapped_links: false,
            state: State::Rasterize { normalized, input_hash, raster: Box::new(raster) },
            input_hash: Some(input_hash),
            diagnostics: Vec::new(),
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
            BakeStage::Normalize => (0u32, 1000u32),
            BakeStage::Hash => (1000, 500),
            BakeStage::SpatialIndex => (1500, 500),
            BakeStage::Generate => (2000, 4000),
            BakeStage::Merge => (6000, 2000),
            BakeStage::Assemble => (8000, 1500),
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

    fn phase_limits(&self, input: &NormalizedGround3D) -> Result<BakeLimits, BakeError> {
        let bytes = input.memory_bytes_estimate();
        self.check_scratch(bytes)?;
        Ok(BakeLimits { max_scratch_bytes: self.limits.max_scratch_bytes - bytes, ..self.limits })
    }

    fn check_scratch(&self, bytes: u64) -> Result<(), BakeError> {
        if bytes > self.limits.max_scratch_bytes {
            return Err(BakeError::Limit { what: "scratch_bytes", value: bytes, limit: self.limits.max_scratch_bytes });
        }
        Ok(())
    }

    fn push_diag(&mut self, stage: BakeStage, msg: impl Into<String>) {
        self.diagnostics.push(BakeDiagnostic::new(stage, msg));
        self.stats.diagnostic_count = self.diagnostics.len();
    }
}

impl BakeKernel for Ground3DJob {
    fn mode(&self) -> NavMode {
        NavMode::Ground3D
    }

    fn input_hash(&self) -> Option<[u8; 32]> {
        self.input_hash
    }

    fn stats(&self) -> BakeStats {
        self.stats
    }

    /// Frees everything the job holds at once, unlike [`step`](BakeKernel::step) which gives big
    /// buffers back in pieces.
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
                            if normalized.degenerate_dropped() > 0 {
                                self.push_diag(
                                    BakeStage::Normalize,
                                    format!("removed {} degenerate triangles", normalized.degenerate_dropped()),
                                );
                            }
                            if normalized.excluded_dropped() > 0 {
                                self.push_diag(
                                    BakeStage::Normalize,
                                    format!("skipped {} excluded triangles", normalized.excluded_dropped()),
                                );
                            }
                            if normalized.bounds_clipped_dropped() > 0 {
                                self.push_diag(
                                    BakeStage::Normalize,
                                    format!("clipped {} triangles outside explicit bounds", normalized.bounds_clipped_dropped()),
                                );
                            }
                            let scratch = normalized.memory_bytes_estimate();
                            self.check_scratch(scratch)?;
                            let hasher = GroundHashJob::new();
                            let bytes = scratch + hasher.memory_bytes_estimate();
                            self.check_scratch(bytes)?;
                            self.update_progress(BakeStage::Hash, 0, GroundHashJob::total(&normalized), bytes);
                            self.state = State::Hash { normalized: Arc::new(normalized), hasher: Box::new(hasher) };
                        }
                        Err(err) => {
                            self.state = State::Cancelled;
                            return Err(err);
                        }
                    }
                }
                State::Hash { mut normalized, mut hasher } => {
                    let total_records = GroundHashJob::total(&normalized);
                    let res = hasher.step(&normalized);
                    self.stats.total_work = self.stats.total_work.saturating_add(1);
                    remaining = remaining.saturating_sub(1);
                    match res {
                        None => {
                            let scratch = normalized.memory_bytes_estimate() + hasher.memory_bytes_estimate();
                            self.update_progress(BakeStage::Hash, hasher.work_done(), total_records, scratch);
                            self.state = State::Hash { normalized, hasher };
                        }
                        Some(digest) => {
                            Arc::make_mut(&mut normalized).input_hash = digest;
                            self.input_hash = Some(digest);
                            let raster = match RasterizeJob::new(&normalized, self.phase_limits(&normalized)?) {
                                Ok(r) => r,
                                Err(err) => {
                                    self.state = State::Cancelled;
                                    return Err(err);
                                }
                            };
                            self.update_progress(
                                BakeStage::Generate,
                                0,
                                raster.estimated_total(),
                                normalized.memory_bytes_estimate() + raster.memory_bytes_estimate(),
                            );
                            self.state = State::Rasterize { normalized, input_hash: digest, raster: Box::new(raster) };
                        }
                    }
                }
                State::Rasterize { normalized, input_hash, mut raster } => {
                    let before = raster.work_done();
                    let res = raster.step(&normalized, remaining, deadline);
                    let spent = raster.work_done().saturating_sub(before);
                    self.stats.total_work = self.stats.total_work.saturating_add(spent);
                    remaining = remaining.saturating_sub(spent);
                    match res {
                        Ok(false) => {
                            let scratch = normalized.memory_bytes_estimate() + raster.memory_bytes_estimate();
                            self.update_progress(BakeStage::Generate, raster.work_done(), raster.estimated_total(), scratch);
                            self.state = State::Rasterize { normalized, input_hash, raster };
                            self.check_scratch(scratch)?;
                            if spent == 0 {
                                break;
                            }
                        }
                        Ok(true) => {
                            let grid = raster.finish();
                            let builder = match BuildWalkSpansJob::new(grid, normalized.settings(), self.phase_limits(&normalized)?) {
                                Ok(b) => b,
                                Err(err) => {
                                    self.state = State::Cancelled;
                                    return Err(err);
                                }
                            };
                            let scratch = normalized.memory_bytes_estimate() + builder.memory_bytes_estimate();
                            self.update_progress(BakeStage::Generate, 0, builder.estimated_total(), scratch);
                            self.state = State::BuildSpans { normalized, input_hash, builder: Box::new(builder) };
                        }
                        Err(err) => {
                            self.state = State::Cancelled;
                            return Err(err);
                        }
                    }
                }
                State::BuildSpans { normalized, input_hash, mut builder } => {
                    let before = builder.work_done();
                    let res = builder.step(remaining, deadline);
                    let spent = builder.work_done().saturating_sub(before);
                    self.stats.total_work = self.stats.total_work.saturating_add(spent);
                    remaining = remaining.saturating_sub(spent);
                    match res {
                        Ok(false) => {
                            let scratch = normalized.memory_bytes_estimate() + builder.memory_bytes_estimate();
                            self.update_progress(BakeStage::Generate, builder.work_done(), builder.estimated_total(), scratch);
                            self.state = State::BuildSpans { normalized, input_hash, builder };
                            self.check_scratch(scratch)?;
                            if spent == 0 {
                                break;
                            }
                        }
                        Ok(true) => {
                            let walk = builder.finish();
                            if walk.curbs_removed > 0 {
                                self.push_diag(
                                    BakeStage::Generate,
                                    format!("removed {} narrow curb spans (< min_step_width)", walk.curbs_removed),
                                );
                            }
                            let job = match ClearanceAndRegionsJob::new(walk, normalized.settings(), self.phase_limits(&normalized)?) {
                                Ok(j) => j,
                                Err(err) => {
                                    self.state = State::Cancelled;
                                    return Err(err);
                                }
                            };
                            let scratch = normalized.memory_bytes_estimate() + job.memory_bytes_estimate();
                            self.update_progress(BakeStage::Merge, 0, job.estimated_total(), scratch);
                            self.state = State::ClearanceRegions { normalized, input_hash, job: Box::new(job) };
                        }
                        Err(err) => {
                            self.state = State::Cancelled;
                            return Err(err);
                        }
                    }
                }
                State::ClearanceRegions { normalized, input_hash, mut job } => {
                    let before = job.work_done();
                    let res = job.step(remaining, deadline);
                    let spent = job.work_done().saturating_sub(before);
                    self.stats.total_work = self.stats.total_work.saturating_add(spent);
                    remaining = remaining.saturating_sub(spent);
                    match res {
                        Ok(false) => {
                            let scratch = normalized.memory_bytes_estimate() + job.memory_bytes_estimate();
                            self.update_progress(BakeStage::Merge, job.work_done(), job.estimated_total(), scratch);
                            self.state = State::ClearanceRegions { normalized, input_hash, job };
                            self.check_scratch(scratch)?;
                            if spent == 0 {
                                break;
                            }
                        }
                        Ok(true) => {
                            let (walk, region_ids) = job.finish();
                            if walk.hollow_removed > 0 {
                                self.push_diag(
                                    BakeStage::Merge,
                                    format!("filtered {} spans inside closed solid interiors", walk.hollow_removed),
                                );
                            }
                            if walk.eroded_removed > 0 {
                                self.push_diag(BakeStage::Merge, format!("eroded {} boundary spans for agent radius", walk.eroded_removed));
                            }
                            if walk.small_region_removed > 0 {
                                self.push_diag(
                                    BakeStage::Merge,
                                    format!("removed {} spans in islands smaller than min_region_cells", walk.small_region_removed),
                                );
                            }
                            let assembler =
                                GroundMeshAssembleJob::new(Arc::clone(&normalized), walk, region_ids, self.phase_limits(&normalized)?)?
                                    .with_drop_unsnapped_links(self.drop_unsnapped_links);
                            let scratch = normalized.memory_bytes_estimate() + assembler.memory_bytes_estimate();
                            self.update_progress(BakeStage::Assemble, 0, assembler.estimated_total(), scratch);
                            self.state = State::Assemble { normalized, input_hash, assembler: Box::new(assembler) };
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
                        Ok(Some(mesh)) => {
                            let dropped = assembler.dropped_links();
                            if dropped > 0 {
                                self.stats.dropped_links = self.stats.dropped_links.saturating_add(dropped);
                                self.push_diag(
                                    BakeStage::Assemble,
                                    format!("dropped {dropped} authored link(s) whose endpoint could not snap"),
                                );
                            }
                            let empty = mesh.region_count() == 0;
                            if empty {
                                self.push_diag(BakeStage::Done, "no walkable ground regions remained after filtering and erosion");
                            }
                            self.stats.empty_result = empty;
                            let map = Box::new(BakedMap {
                                mode: NavMode::Ground3D,
                                input_hash,
                                input_revision: self.input_revision,
                                algorithm_revision: ALGORITHM_REVISION,
                                mesh,
                                diagnostics: std::mem::take(&mut self.diagnostics),
                                max_clearance_loss: normalized.settings().max_clearance_loss(),
                            });
                            // The assembler holds the other reference to the input.
                            drop(assembler);
                            self.state = State::Release { normalized, map };
                        }
                        Err(err) => {
                            self.state = State::Cancelled;
                            return Err(err);
                        }
                    }
                }
                State::Release { mut normalized, map } => {
                    let released = Arc::get_mut(&mut normalized)
                        .is_none_or(|input| release_vec_step(&mut input.triangles) && release_vec_step(&mut input.links));
                    if !released {
                        self.stats.total_work = self.stats.total_work.saturating_add(1);
                        remaining -= 1;
                        let scratch = normalized.memory_bytes_estimate() + mesh_bytes(&map.mesh);
                        self.update_progress(BakeStage::Validate, 1, 1, scratch);
                        self.state = State::Release { normalized, map };
                        continue;
                    }
                    self.stats.stage = BakeStage::Done;
                    self.stats.progress_bps = 10_000;
                    self.stats.scratch_bytes_estimate = 0;
                    self.state = State::Done;
                    return Ok(Some(*map));
                }
                State::Done => {
                    return Err(BakeError::InvalidConfig { reason: "bake job already completed" });
                }
                State::Cancelled => {
                    return Err(BakeError::Cancelled);
                }
            }
        }
        Ok(None)
    }
}
