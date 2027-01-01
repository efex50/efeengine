//! `.efnav` v1.0 binary asset format, checked encoder/decoder, steppable untrusted-file
//! validation and streaming integration with [`NavBuilds`](crate::NavBuilds) (WP5).

pub mod decode;
pub mod encode;
pub mod format;
pub mod stream;
pub mod validate;

use efeengine_platform::Bytes;

use crate::bake::types::{BakeBudget, BakeError, BakeKernel, BakedMap};

pub use decode::{ParsedDirectory, decode_profile, parse_directory, parse_header};
pub use encode::encode_navmesh;
pub use format::{
    ACTN_FLAG_HAS_VELOCITY, AssetError, AssetHeader, AssetLimits, DEFAULT_ASSET_CHUNK_BYTES, DEFAULT_MAX_ASSET_ACTIONS,
    DEFAULT_MAX_ASSET_REGIONS, DEFAULT_MAX_ASSET_TRANSITIONS, DEFAULT_MAX_ASSET_VERTICES, DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_MEMORY_BYTES,
    DEFAULT_MAX_OUTGOING_PER_REGION, DEFAULT_MAX_SECTIONS, DEFAULT_MAX_TILES, DIR_ENTRY_LEN, EDGE_FLAG_ENABLED, EFNAV_MAGIC,
    EFNAV_MAJOR_VERSION, EFNAV_MINOR_VERSION, HASH_LEN, HEADER_LEN, INTEGRITY_HASH_OFFSET, MAX_QUANTUM_EXP, MIN_QUANTUM_EXP,
    PLNK_FLAG_HAS_TAKEOFF_INTERVAL, REQUIRED_TAGS, SECTION_ALIGN, SECTION_FLAG_OPTIONAL, STRIDE_ACTN, STRIDE_EDGE, STRIDE_PLNK,
    STRIDE_PROF, STRIDE_PRTL, STRIDE_REGN, STRIDE_TILE, STRIDE_VERT, SectionEntry, TAG_ACTN, TAG_EDGE, TAG_PLNK, TAG_PROF, TAG_PRTL,
    TAG_REGN, TAG_TILE, TAG_VERT, TileRecord, align_up_8, compute_integrity_hash,
};
pub use stream::{AssetLoadJob, AssetLoadRequest, asset_to_bake_err};

/// Synchronously verify, decode, validate and index an `.efnav` v1.0 byte slice.
///
/// Uses the exact same bounded state machine as [`AssetLoadJob`]. Intended for offline tools,
/// tests and small bounded buffers; games should prefer [`NavBuilds::request_asset`](crate::NavBuilds::request_asset).
pub fn decode_navmesh(bytes: &[u8], limits: &AssetLimits) -> Result<BakedMap, AssetError> {
    decode_navmesh_checked(bytes, None, limits)
}

/// Synchronously verify, decode, validate and index an `.efnav` v1.0 byte slice, rejecting
/// stale files when `expected_hash` is `Some` and does not match the header's `input_hash`.
pub fn decode_navmesh_checked(bytes: &[u8], expected_hash: Option<[u8; 32]>, limits: &AssetLimits) -> Result<BakedMap, AssetError> {
    limits.validate()?;
    let header = parse_header(bytes, limits)?;
    if bytes.len() as u64 != header.file_length {
        return Err(AssetError::LengthMismatch { header: header.file_length, actual: bytes.len() as u64 });
    }
    let computed = compute_integrity_hash(bytes);
    if computed != header.integrity_hash {
        return Err(AssetError::IntegrityHashMismatch { expected: header.integrity_hash, actual: computed });
    }
    if let Some(expected) = expected_hash
        && header.input_hash != expected
    {
        return Err(AssetError::InputHashMismatch { expected, actual: header.input_hash });
    }
    let dir = parse_directory(bytes, &header, limits)?;
    let estimated_mem = dir.estimated_memory_bytes;
    let mut decoder = decode::IncrementalDecoder::new(bytes, header, dir)?;
    while !decoder.step_one(bytes)? {}
    let mut asset = decoder.finish();
    let base_mem = estimated_mem.saturating_sub(header.file_length);
    let mut validator = validate::AssetValidator::new(&asset, *limits, base_mem)?;
    while !validator.step_one(&mut asset)? {}
    let mut spatial_job = crate::bake::tiles::SpatialBuildJob::new(&asset.regions, asset.header.mode);
    while !spatial_job.step_one(&asset.regions).map_err(|e| AssetError::Io { message: e.to_string() })? {}
    let spatial = spatial_job.finish();
    let mode = asset.header.mode;
    let input_hash = asset.header.input_hash;
    let algorithm_revision = asset.header.algorithm_revision;
    let max_clearance_loss = asset.max_clearance_loss;
    let mesh = validator.finish(asset, spatial);
    Ok(BakedMap { mode, input_hash, input_revision: 0, algorithm_revision, mesh, diagnostics: Vec::new(), max_clearance_loss })
}

/// Drive an [`AssetLoadJob`] over `bytes` to completion (convenience helper for stepped tests).
pub fn decode_navmesh_via_job(
    bytes: Bytes,
    expected_hash: Option<[u8; 32]>,
    limits: &AssetLimits,
    step_work: u64,
) -> Result<BakedMap, BakeError> {
    let mut job = AssetLoadJob::from_bytes(bytes, expected_hash, 0, *limits, DEFAULT_ASSET_CHUNK_BYTES);
    let budget = BakeBudget::work(step_work.max(1));
    loop {
        if let Some(map) = job.step(budget.max_work, None)? {
            return Ok(map);
        }
    }
}
