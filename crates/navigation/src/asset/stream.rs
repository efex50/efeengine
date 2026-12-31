//! Streaming/steppable `.efnav` loader job (`BakeKernel`) integrating with `efeengine_platform`
//! and [`NavBuilds`] for native worker offloading and cooperative single-threaded `wasm32` loading.

use std::sync::Arc;

use efeengine_platform::fs::{AssetStore, ByteStream, Key};
use efeengine_platform::time::Instant;
use efeengine_platform::{Bytes, ErrorKind};

use crate::asset::decode::{DecodedAsset, IncrementalDecoder, parse_directory, parse_header};
use crate::asset::format::{
    AssetError, AssetHeader, AssetLimits, DEFAULT_ASSET_CHUNK_BYTES, HASH_LEN, HEADER_LEN, INTEGRITY_HASH_OFFSET, try_reserve_exact,
};
use crate::asset::validate::AssetValidator;
use crate::bake::job_types::{BakeJob, BakeRequest, BakeTarget};
use crate::bake::jobs::NavBuilds;
use crate::bake::tiles::SpatialBuildJob;
use crate::bake::types::{BakeError, BakeKernel, BakeStage, BakeStats, BakedMap};
use crate::ids::{BakeId, MapId};
use crate::runtime::changes::MapSourceKey;
use crate::units::NavMode;

/// Request to stream, verify, decode, validate and publish an `.efnav` asset via [`NavBuilds`].
pub struct AssetLoadRequest {
    /// Destination map target (named upsert, atomic replace or detached).
    pub target: BakeTarget,
    /// Optional logical source key used for superseding older revisions.
    pub source_key: Option<MapSourceKey>,
    /// Monotonic caller-supplied source revision (`0` disables stale-revision rejection).
    pub input_revision: u64,
    /// Platform asset store (native disk, APK, browser fetch/PWA or `MemoryAssets`).
    pub store: Arc<dyn AssetStore>,
    /// Logical key inside `store`.
    pub key: Key,
    /// Optional wanted canonical source input hash. Mismatches fail instead of publishing silently.
    pub expected_hash: Option<[u8; 32]>,
    /// Resource and memory limits enforced before allocations.
    pub limits: AssetLimits,
    /// Maximum bytes processed per streaming/hash work unit.
    pub chunk_bytes: usize,
}

impl AssetLoadRequest {
    /// Load an asset and publish it under `name` (inserting or atomically replacing).
    pub fn for_map(name: impl Into<String>, store: Arc<dyn AssetStore>, key: Key, expected_hash: Option<[u8; 32]>) -> Self {
        Self {
            target: BakeTarget::Map { name: name.into(), scene_id: None },
            source_key: None,
            input_revision: 0,
            store,
            key,
            expected_hash,
            limits: AssetLimits::default(),
            chunk_bytes: DEFAULT_ASSET_CHUNK_BYTES,
        }
    }

    /// Load an asset and atomically replace an existing live `map` handle.
    pub fn replace_map(
        map: MapId,
        expected_scene_id: Option<u32>,
        store: Arc<dyn AssetStore>,
        key: Key,
        expected_hash: Option<[u8; 32]>,
    ) -> Self {
        Self {
            target: BakeTarget::Replace { map, expected_scene_id },
            source_key: None,
            input_revision: 0,
            store,
            key,
            expected_hash,
            limits: AssetLimits::default(),
            chunk_bytes: DEFAULT_ASSET_CHUNK_BYTES,
        }
    }

    /// Load an asset detached from [`Navigation`](crate::Navigation) for [`NavBuilds::take_result`].
    pub fn detached(store: Arc<dyn AssetStore>, key: Key, expected_hash: Option<[u8; 32]>) -> Self {
        Self {
            target: BakeTarget::Detached,
            source_key: None,
            input_revision: 0,
            store,
            key,
            expected_hash,
            limits: AssetLimits::default(),
            chunk_bytes: DEFAULT_ASSET_CHUNK_BYTES,
        }
    }

    /// Bind this load to a scene ID so unloading the scene cancels loading and discards publication.
    pub fn with_scene(mut self, scene_id: u32) -> Self {
        if let BakeTarget::Map { scene_id: sid, .. } = &mut self.target {
            *sid = Some(scene_id);
        }
        self
    }

    /// Override the source key used to detect superseded revisions.
    pub fn with_source_key(mut self, key: MapSourceKey) -> Self {
        self.source_key = Some(key);
        self
    }

    /// Attach a monotonic source revision checked against in-flight jobs and live maps.
    pub fn with_input_revision(mut self, revision: u64) -> Self {
        self.input_revision = revision;
        self
    }

    /// Override asset decoding and memory limits.
    pub fn with_limits(mut self, limits: AssetLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Override the bounded chunk size processed per streaming work unit.
    pub fn with_chunk_bytes(mut self, chunk_bytes: usize) -> Self {
        self.chunk_bytes = chunk_bytes.max(1);
        self
    }
}

impl NavBuilds {
    /// Submit an asynchronous or cooperative `.efnav` asset load job.
    ///
    /// Disk streaming runs on a platform worker when workers are enabled and available, so native
    /// `FileStream::try_next` does not block the frame thread. On single-threaded `wasm32`, stream
    /// polling, integrity hashing, decoding, validation and BVH construction advance in bounded
    /// cooperative steps.
    pub fn request_asset(&mut self, req: AssetLoadRequest) -> Result<BakeId, BakeError> {
        req.limits.validate().map_err(asset_to_bake_err)?;
        let input_revision = req.input_revision;
        let target = req.target;
        let source_key = req.source_key;
        let job = AssetLoadJob::from_store(req.store, req.key, req.expected_hash, input_revision, req.limits, req.chunk_bytes);
        self.request_bake(BakeRequest { target, source_key, input_revision, job: BakeJob::from_kernel(Box::new(job)) })
    }
}

enum SourceState {
    Unopened { store: Arc<dyn AssetStore>, key: Key },
    Open(Box<dyn ByteStream>),
    Memory,
}

enum LoadPhase {
    ReadStream {
        source: SourceState,
        pending_chunk: Option<(Bytes, usize)>,
        eof: bool,
        buf: Vec<u8>,
        hasher: Box<blake3::Hasher>,
        header: Option<AssetHeader>,
    },
    VerifyHashes {
        buf: Vec<u8>,
        header: AssetHeader,
        computed_integrity: [u8; 32],
    },
    Decode {
        buf: Vec<u8>,
        decoder: IncrementalDecoder,
        estimated_memory_bytes: u64,
    },
    Validate {
        asset: DecodedAsset,
        validator: AssetValidator,
    },
    BuildSpatial {
        asset: DecodedAsset,
        validator: AssetValidator,
        spatial_job: SpatialBuildJob,
    },
    Done,
    Cancelled,
}

/// Steppable `.efnav` asset stream, integrity verifier, decoder, validator and BVH builder.
///
/// Implements [`BakeKernel`] so it reuses [`NavBuilds`]'s worker pool, cooperative budget,
/// cancellation, draining-worker slot retention, stale-revision discarding and atomic publication.
pub struct AssetLoadJob {
    expected_hash: Option<[u8; 32]>,
    input_revision: u64,
    limits: AssetLimits,
    chunk_bytes: usize,
    mode: NavMode,
    input_hash: Option<[u8; 32]>,
    stats: BakeStats,
    phase: LoadPhase,
}

impl AssetLoadJob {
    /// Create a streaming job that opens `key` inside `store` on the first `step` call.
    ///
    /// Deferring `store.stream(&key)` until the first `step` ensures native `File::open` executes
    /// on the worker thread when scheduled by [`NavBuilds`].
    pub fn from_store(
        store: Arc<dyn AssetStore>,
        key: Key,
        expected_hash: Option<[u8; 32]>,
        input_revision: u64,
        limits: AssetLimits,
        chunk_bytes: usize,
    ) -> Self {
        Self {
            expected_hash,
            input_revision,
            limits,
            chunk_bytes: chunk_bytes.max(1),
            mode: NavMode::TopDown2D,
            input_hash: None,
            stats: BakeStats::initial(BakeStage::Normalize),
            phase: LoadPhase::ReadStream {
                source: SourceState::Unopened { store, key },
                pending_chunk: None,
                eof: false,
                buf: Vec::new(),
                hasher: Box::new(blake3::Hasher::new()),
                header: None,
            },
        }
    }

    /// Create a steppable decode/validate job over already-loaded bytes (processed in bounded chunks).
    pub fn from_bytes(bytes: Bytes, expected_hash: Option<[u8; 32]>, input_revision: u64, limits: AssetLimits, chunk_bytes: usize) -> Self {
        Self {
            expected_hash,
            input_revision,
            limits,
            chunk_bytes: chunk_bytes.max(1),
            mode: NavMode::TopDown2D,
            input_hash: None,
            stats: BakeStats::initial(BakeStage::Normalize),
            phase: LoadPhase::ReadStream {
                source: SourceState::Memory,
                pending_chunk: Some((bytes, 0)),
                eof: true,
                buf: Vec::new(),
                hasher: Box::new(blake3::Hasher::new()),
                header: None,
            },
        }
    }

    fn abort_and_fail(&mut self, err: AssetError) -> BakeError {
        self.release_resources(BakeStage::Cancelled);
        asset_to_bake_err(err)
    }

    fn release_resources(&mut self, stage: BakeStage) {
        if let LoadPhase::ReadStream { source: SourceState::Open(stream), .. } = &mut self.phase {
            stream.cancel();
        }
        self.phase = match stage {
            BakeStage::Done => LoadPhase::Done,
            _ => LoadPhase::Cancelled,
        };
        self.stats.stage = stage;
        self.stats.scratch_bytes_estimate = 0;
    }

    fn step_one(&mut self) -> Result<StepResult, AssetError> {
        // Temporarily swap out phase so we can transition cleanly without extra clones.
        let phase = std::mem::replace(&mut self.phase, LoadPhase::Done);
        match phase {
            LoadPhase::ReadStream { mut source, mut pending_chunk, mut eof, mut buf, mut hasher, mut header } => {
                // 1. Validate limits before touching I/O or allocating.
                self.limits.validate()?;

                // 2. Open stream lazily (so native disk open happens on worker thread).
                if let SourceState::Unopened { store, key } = source {
                    let stream = store.stream(&key).map_err(|e| AssetError::Io { message: e.to_string() })?;
                    source = SourceState::Open(stream);
                    self.phase = LoadPhase::ReadStream { source, pending_chunk, eof, buf, hasher, header };
                    self.stats.stage = BakeStage::Normalize;
                    self.stats.progress_bps = 100;
                    return Ok(StepResult::Progress);
                }

                // 3. Pull a chunk if we have no retained slice remaining.
                if pending_chunk.is_none() && !eof {
                    match &mut source {
                        SourceState::Open(stream) => match stream.try_next() {
                            Ok(Some(chunk)) => {
                                if !chunk.is_empty() {
                                    pending_chunk = Some((chunk, 0));
                                }
                            }
                            Ok(None) => eof = true,
                            Err(e) if e.kind == ErrorKind::WouldBlock || e.kind == ErrorKind::NotReady => {
                                self.phase = LoadPhase::ReadStream { source, pending_chunk, eof, buf, hasher, header };
                                self.stats.stage = BakeStage::Normalize;
                                return Ok(StepResult::Yield);
                            }
                            Err(e) => return Err(AssetError::Io { message: e.to_string() }),
                        },
                        SourceState::Memory | SourceState::Unopened { .. } => eof = true,
                    }
                }

                // 4. Process at most `self.chunk_bytes` from the retained chunk.
                if let Some((chunk, off)) = pending_chunk.take() {
                    let remaining_in_chunk = chunk.len().saturating_sub(off);
                    let mut take = remaining_in_chunk.min(self.chunk_bytes);
                    // Read just enough to inspect the header first so huge files abort immediately.
                    if header.is_none() && buf.len() < HEADER_LEN {
                        take = take.min(HEADER_LEN - buf.len());
                    }
                    let slice = &chunk[off..off + take];
                    let new_len = (buf.len() as u64).checked_add(slice.len() as u64).ok_or(AssetError::Overflow { what: "file_bytes" })?;
                    if new_len > self.limits.max_file_bytes {
                        cancel_if_open(&mut source);
                        return Err(AssetError::Limit { what: "file_bytes", value: new_len, limit: self.limits.max_file_bytes });
                    }
                    if new_len > self.limits.max_memory_bytes {
                        cancel_if_open(&mut source);
                        return Err(AssetError::Limit { what: "memory_bytes", value: new_len, limit: self.limits.max_memory_bytes });
                    }
                    if let Some(h) = header
                        && new_len > h.file_length
                    {
                        cancel_if_open(&mut source);
                        return Err(AssetError::LengthMismatch { header: h.file_length, actual: new_len });
                    }

                    feed_integrity_chunk(&mut hasher, buf.len(), slice);
                    try_reserve_exact_growth(&mut buf, slice.len())?;
                    buf.extend_from_slice(slice);

                    if off + take < chunk.len() {
                        pending_chunk = Some((chunk, off + take));
                    }

                    if header.is_none() && buf.len() == HEADER_LEN {
                        match parse_header(&buf, &self.limits) {
                            Ok(parsed) => {
                                self.mode = parsed.mode;
                                self.input_hash = Some(parsed.input_hash);
                                header = Some(parsed);
                            }
                            Err(err) => {
                                cancel_if_open(&mut source);
                                return Err(err);
                            }
                        }
                    }

                    let total_expected = header.map_or(HEADER_LEN as u64, |h| h.file_length).max(1);
                    self.stats.stage = BakeStage::Normalize;
                    self.stats.stage_done = buf.len() as u64;
                    self.stats.stage_total = total_expected;
                    self.stats.scratch_bytes_estimate = buf.capacity() as u64;
                    self.stats.progress_bps = ((buf.len() as u64).saturating_mul(3900) / total_expected).min(3900) as u16;
                    self.phase = LoadPhase::ReadStream { source, pending_chunk, eof, buf, hasher, header };
                    return Ok(StepResult::Progress);
                }

                // 5. EOF reached and no pending chunk left: check header & length and finalize hash.
                let Some(parsed_header) = header else {
                    return Err(AssetError::Truncated { expected: HEADER_LEN as u64, actual: buf.len() as u64 });
                };
                if buf.len() as u64 != parsed_header.file_length {
                    return Err(AssetError::Truncated { expected: parsed_header.file_length, actual: buf.len() as u64 });
                }
                let computed_integrity = *hasher.finalize().as_bytes();
                self.stats.stage = BakeStage::Hash;
                self.stats.stage_done = 0;
                self.stats.stage_total = 1;
                self.stats.progress_bps = 4000;
                self.phase = LoadPhase::VerifyHashes { buf, header: parsed_header, computed_integrity };
                Ok(StepResult::Progress)
            }
            LoadPhase::VerifyHashes { buf, header, computed_integrity } => {
                if computed_integrity != header.integrity_hash {
                    return Err(AssetError::IntegrityHashMismatch { expected: header.integrity_hash, actual: computed_integrity });
                }
                if let Some(expected) = self.expected_hash
                    && header.input_hash != expected
                {
                    return Err(AssetError::InputHashMismatch { expected, actual: header.input_hash });
                }
                let dir = parse_directory(&buf, &header, &self.limits)?;
                let estimated_memory_bytes = dir.estimated_memory_bytes;
                let decoder = IncrementalDecoder::new(&buf, header, dir)?;
                self.stats.stage = BakeStage::Generate;
                self.stats.stage_done = 0;
                self.stats.stage_total = decoder.total_records();
                self.stats.scratch_bytes_estimate = estimated_memory_bytes;
                self.stats.progress_bps = 4500;
                self.phase = LoadPhase::Decode { buf, decoder, estimated_memory_bytes };
                Ok(StepResult::Progress)
            }
            LoadPhase::Decode { buf, mut decoder, estimated_memory_bytes } => {
                let done = decoder.step_one(&buf)?;
                self.stats.stage = BakeStage::Generate;
                self.stats.stage_done = decoder.done_records();
                self.stats.stage_total = decoder.total_records();
                let total = decoder.total_records().max(1);
                self.stats.progress_bps = 4500 + (decoder.done_records().saturating_mul(2000) / total).min(2000) as u16;
                if done {
                    let asset = decoder.finish();
                    drop(buf);
                    let file_freed = asset.header.file_length;
                    let base_mem = estimated_memory_bytes.saturating_sub(file_freed);
                    let validator = AssetValidator::new(&asset, self.limits, base_mem)?;
                    self.stats.stage = BakeStage::Validate;
                    self.stats.stage_done = 0;
                    self.stats.stage_total = validator.total_units();
                    self.stats.scratch_bytes_estimate = base_mem.saturating_add(validator.scratch_bytes());
                    self.stats.progress_bps = 6500;
                    self.phase = LoadPhase::Validate { asset, validator };
                } else {
                    self.phase = LoadPhase::Decode { buf, decoder, estimated_memory_bytes };
                }
                Ok(StepResult::Progress)
            }
            LoadPhase::Validate { mut asset, mut validator } => {
                let done = validator.step_one(&mut asset)?;
                self.stats.stage = BakeStage::Validate;
                self.stats.stage_done = validator.done_units();
                self.stats.stage_total = validator.total_units();
                let total = validator.total_units().max(1);
                self.stats.progress_bps = 6500 + (validator.done_units().saturating_mul(2000) / total).min(2000) as u16;
                if done {
                    let spatial_job = SpatialBuildJob::new(&asset.regions, asset.header.mode);
                    self.stats.stage = BakeStage::SpatialIndex;
                    self.stats.stage_done = 0;
                    self.stats.stage_total = spatial_job.estimated_total();
                    self.stats.scratch_bytes_estimate = spatial_job.memory_bytes_estimate();
                    self.stats.progress_bps = 8500;
                    self.phase = LoadPhase::BuildSpatial { asset, validator, spatial_job };
                } else {
                    self.phase = LoadPhase::Validate { asset, validator };
                }
                Ok(StepResult::Progress)
            }
            LoadPhase::BuildSpatial { asset, validator, mut spatial_job } => {
                let done = spatial_job.step_one(&asset.regions).map_err(|e| AssetError::Io { message: e.to_string() })?;
                self.stats.stage = BakeStage::SpatialIndex;
                self.stats.stage_done = spatial_job.done_nodes();
                self.stats.stage_total = spatial_job.estimated_total();
                self.stats.scratch_bytes_estimate = spatial_job.memory_bytes_estimate();
                let total = spatial_job.estimated_total().max(1);
                self.stats.progress_bps = 8500 + (spatial_job.done_nodes().saturating_mul(1499) / total).min(1499) as u16;
                if done {
                    let spatial = spatial_job.finish();
                    let mode = asset.header.mode;
                    let input_hash = asset.header.input_hash;
                    let algorithm_revision = asset.header.algorithm_revision;
                    let max_clearance_loss = asset.max_clearance_loss;
                    let mesh = validator.finish(asset, spatial);
                    self.stats.stage = BakeStage::Done;
                    self.stats.progress_bps = 10_000;
                    self.stats.empty_result = mesh.region_count() == 0;
                    self.stats.scratch_bytes_estimate = 0;
                    self.phase = LoadPhase::Done;
                    let baked = BakedMap {
                        mode,
                        input_hash,
                        input_revision: self.input_revision,
                        algorithm_revision,
                        mesh,
                        diagnostics: Vec::new(),
                        max_clearance_loss,
                    };
                    Ok(StepResult::Complete(Box::new(baked)))
                } else {
                    self.phase = LoadPhase::BuildSpatial { asset, validator, spatial_job };
                    Ok(StepResult::Progress)
                }
            }
            LoadPhase::Done => Err(AssetError::InvalidRecord { what: "asset load job already completed" }),
            LoadPhase::Cancelled => Err(AssetError::Cancelled),
        }
    }
}

impl Drop for AssetLoadJob {
    fn drop(&mut self) {
        if let LoadPhase::ReadStream { source: SourceState::Open(stream), .. } = &mut self.phase {
            stream.cancel();
        }
    }
}

impl BakeKernel for AssetLoadJob {
    fn mode(&self) -> NavMode {
        self.mode
    }

    fn input_hash(&self) -> Option<[u8; 32]> {
        self.input_hash
    }

    fn stats(&self) -> BakeStats {
        self.stats
    }

    fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<BakedMap>, BakeError> {
        if matches!(self.phase, LoadPhase::Cancelled) {
            return Err(BakeError::Cancelled);
        }
        if matches!(self.phase, LoadPhase::Done) {
            return Err(asset_to_bake_err(AssetError::InvalidRecord { what: "asset load job already completed" }));
        }
        self.stats.steps = self.stats.steps.saturating_add(1);
        let mut work_done = 0u64;
        while work_done < max_work {
            if let Some(dl) = deadline
                && work_done > 0
                && Instant::now() >= dl
            {
                break;
            }
            work_done = work_done.saturating_add(1);
            self.stats.total_work = self.stats.total_work.saturating_add(1);
            match self.step_one() {
                Ok(StepResult::Progress) => {}
                Ok(StepResult::Yield) => return Ok(None),
                Ok(StepResult::Complete(baked)) => return Ok(Some(*baked)),
                Err(err) => return Err(self.abort_and_fail(err)),
            }
        }
        Ok(None)
    }

    fn cancel(&mut self) {
        self.release_resources(BakeStage::Cancelled);
    }
}

enum StepResult {
    Progress,
    Yield,
    Complete(Box<BakedMap>),
}

fn cancel_if_open(source: &mut SourceState) {
    if let SourceState::Open(stream) = source {
        stream.cancel();
    }
}

/// Update `hasher` with `slice` starting at `file_offset`, substituting zeros for bytes `64..96`.
fn feed_integrity_chunk(hasher: &mut blake3::Hasher, file_offset: usize, slice: &[u8]) {
    let end = file_offset + slice.len();
    let z_start = INTEGRITY_HASH_OFFSET;
    let z_end = INTEGRITY_HASH_OFFSET + HASH_LEN;

    if end <= z_start || file_offset >= z_end {
        hasher.update(slice);
        return;
    }
    if file_offset < z_start {
        hasher.update(&slice[..z_start - file_offset]);
    }
    let overlap_start = file_offset.max(z_start);
    let overlap_end = end.min(z_end);
    if overlap_end > overlap_start {
        let zeros = [0u8; HASH_LEN];
        hasher.update(&zeros[..overlap_end - overlap_start]);
    }
    if end > z_end {
        hasher.update(&slice[z_end - file_offset..]);
    }
}

/// Grow `buf` geometrically using fallible reservation so hostile files cannot trigger blind 64 MiB
/// allocations before bytes actually arrive.
fn try_reserve_exact_growth(buf: &mut Vec<u8>, additional: usize) -> Result<(), AssetError> {
    if buf.capacity().saturating_sub(buf.len()) >= additional {
        return Ok(());
    }
    let needed = buf.len().checked_add(additional).ok_or(AssetError::Overflow { what: "file buffer" })?;
    let next_cap = buf.capacity().saturating_mul(2).max(needed).max(4096).min(needed.saturating_add(DEFAULT_ASSET_CHUNK_BYTES * 4));
    let reserve = next_cap.saturating_sub(buf.len());
    try_reserve_exact(buf, reserve, "file stream buffer")
}

/// Convert an [`AssetError`] into [`BakeError`] preserving its coarse [`NavError`] code and message.
pub fn asset_to_bake_err(err: AssetError) -> BakeError {
    if matches!(err, AssetError::Cancelled) {
        return BakeError::Cancelled;
    }
    BakeError::Asset { code: err.nav_error(), message: err.to_string() }
}
