//! Frozen constants, header/directory records, resource limits and errors for `.efnav` v1.0.

use efeengine_core::math::Vec3;
use thiserror::Error;

use crate::error::{NavError, TopologyError};
use crate::graph::region::{RegionKind, TransitionKind};
use crate::units::{AabbQ, MAX_COORD_Q, MAX_QUANTA_PER_UNIT, MAX_VERTICES_PER_REGION, NavMode, Quantizer};

/// 4-byte magic prefix identifying `.efnav` files.
pub const EFNAV_MAGIC: [u8; 4] = *b"EFNV";
/// Supported major format version.
pub const EFNAV_MAJOR_VERSION: u16 = 1;
/// Supported minor format version.
pub const EFNAV_MINOR_VERSION: u16 = 0;
/// Fixed header size in bytes.
pub const HEADER_LEN: usize = 128;
/// Byte offset of the 32-byte `integrity_hash` field inside the header.
pub const INTEGRITY_HASH_OFFSET: usize = 64;
/// Byte length of the BLAKE3 hash fields.
pub const HASH_LEN: usize = 32;
/// Fixed directory entry size in bytes.
pub const DIR_ENTRY_LEN: usize = 32;
/// Byte alignment required for every section offset.
pub const SECTION_ALIGN: u64 = 8;

/// Directory entry flag marking an optional section that unknown readers may skip.
pub const SECTION_FLAG_OPTIONAL: u32 = 1;
/// Action record flag indicating an explicit `initial_velocity` vector is present.
pub const ACTN_FLAG_HAS_VELOCITY: u8 = 1;
/// Optional `PLNK` record flag indicating a `takeoff_interval` `(min, max)` pair is present.
pub const PLNK_FLAG_HAS_TAKEOFF_INTERVAL: u8 = 1;
/// Transition record flag indicating the directed transition is enabled.
pub const EDGE_FLAG_ENABLED: u8 = 1;

/// Minimum allowed quantum exponent (`2^-20 = 1 / MAX_QUANTA_PER_UNIT`).
pub const MIN_QUANTUM_EXP: i8 = -(MAX_QUANTA_PER_UNIT.ilog2() as i8);
/// Maximum allowed quantum exponent (`2^0 = 1`).
pub const MAX_QUANTUM_EXP: i8 = 0;

/// Canonical 4-byte section tags (strictly ascending ASCII order).
pub const TAG_ACTN: [u8; 4] = *b"ACTN";
pub const TAG_EDGE: [u8; 4] = *b"EDGE";
pub const TAG_PLNK: [u8; 4] = *b"PLNK";
pub const TAG_PROF: [u8; 4] = *b"PROF";
pub const TAG_PRTL: [u8; 4] = *b"PRTL";
pub const TAG_REGN: [u8; 4] = *b"REGN";
pub const TAG_TILE: [u8; 4] = *b"TILE";
pub const TAG_VERT: [u8; 4] = *b"VERT";

/// Required core sections present in every `.efnav` v1.0 file, sorted by tag.
pub const REQUIRED_TAGS: [[u8; 4]; 6] = [TAG_ACTN, TAG_EDGE, TAG_PROF, TAG_PRTL, TAG_REGN, TAG_VERT];

/// Fixed record strides in bytes for every v1.0 section.
pub const STRIDE_ACTN: u32 = 56;
pub const STRIDE_EDGE: u32 = 40;
pub const STRIDE_PLNK: u32 = 40;
pub const STRIDE_PROF: u32 = 48;
pub const STRIDE_PRTL: u32 = 32;
pub const STRIDE_REGN: u32 = 56;
pub const STRIDE_TILE: u32 = 40;
pub const STRIDE_VERT: u32 = 12;

/// Default maximum `.efnav` file size (64 MiB).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Default maximum section directory entries.
pub const DEFAULT_MAX_SECTIONS: usize = 16;
/// Default maximum tile descriptors.
pub const DEFAULT_MAX_TILES: usize = 4_096;
/// Default maximum vertices.
pub const DEFAULT_MAX_ASSET_VERTICES: usize = 1_000_000;
/// Default maximum regions.
pub const DEFAULT_MAX_ASSET_REGIONS: usize = 250_000;
/// Default maximum directed transitions.
pub const DEFAULT_MAX_ASSET_TRANSITIONS: usize = 1_000_000;
/// Default maximum action records.
pub const DEFAULT_MAX_ASSET_ACTIONS: usize = 65_536;
/// Default maximum outgoing transitions per region.
pub const DEFAULT_MAX_OUTGOING_PER_REGION: usize = 64;
/// Default maximum combined live decode + index memory allowance (128 MiB).
pub const DEFAULT_MAX_MEMORY_BYTES: u64 = 128 * 1024 * 1024;
/// Default streaming/hash chunk size in bytes.
pub const DEFAULT_ASSET_CHUNK_BYTES: usize = 16 * 1024;

/// Resource limits enforced before allocating while encoding, streaming or decoding `.efnav` files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetLimits {
    /// Maximum allowed file length in bytes.
    pub max_file_bytes: u64,
    /// Maximum allowed directory entries.
    pub max_sections: usize,
    /// Maximum allowed tile records.
    pub max_tiles: usize,
    /// Maximum allowed vertices.
    pub max_vertices: usize,
    /// Maximum allowed regions.
    pub max_regions: usize,
    /// Maximum allowed directed transitions.
    pub max_transitions: usize,
    /// Maximum allowed action records.
    pub max_actions: usize,
    /// Maximum allowed vertices per convex polygon region (capped at [`MAX_VERTICES_PER_REGION`]).
    pub max_vertices_per_polygon: usize,
    /// Maximum allowed outgoing transitions per region.
    pub max_outgoing_per_region: usize,
    /// Combined memory ceiling for file buffering, decoded arrays and derived indexes.
    pub max_memory_bytes: u64,
}

impl Default for AssetLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_sections: DEFAULT_MAX_SECTIONS,
            max_tiles: DEFAULT_MAX_TILES,
            max_vertices: DEFAULT_MAX_ASSET_VERTICES,
            max_regions: DEFAULT_MAX_ASSET_REGIONS,
            max_transitions: DEFAULT_MAX_ASSET_TRANSITIONS,
            max_actions: DEFAULT_MAX_ASSET_ACTIONS,
            max_vertices_per_polygon: MAX_VERTICES_PER_REGION,
            max_outgoing_per_region: DEFAULT_MAX_OUTGOING_PER_REGION,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
        }
    }
}

impl AssetLimits {
    /// Validate that configured limits are internally sensible.
    pub fn validate(self) -> Result<(), AssetError> {
        if self.max_file_bytes < HEADER_LEN as u64 {
            return Err(AssetError::Limit { what: "max_file_bytes", value: self.max_file_bytes, limit: HEADER_LEN as u64 });
        }
        if self.max_sections < REQUIRED_TAGS.len() {
            return Err(AssetError::Limit { what: "max_sections", value: self.max_sections as u64, limit: REQUIRED_TAGS.len() as u64 });
        }
        if self.max_vertices_per_polygon < 3 || self.max_vertices_per_polygon > MAX_VERTICES_PER_REGION {
            return Err(AssetError::Limit {
                what: "max_vertices_per_polygon",
                value: self.max_vertices_per_polygon as u64,
                limit: MAX_VERTICES_PER_REGION as u64,
            });
        }
        if self.max_memory_bytes == 0 {
            return Err(AssetError::Limit { what: "max_memory_bytes", value: 0, limit: 1 });
        }
        Ok(())
    }
}

/// Errors produced by `.efnav` encoding, streaming, parsing or untrusted-file validation.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum AssetError {
    /// File magic does not match `EFNV`.
    #[error("invalid .efnav magic: {magic:?}")]
    BadMagic { magic: [u8; 4] },
    /// Unsupported format major or minor version.
    #[error("unsupported .efnav version {major}.{minor} (expected {EFNAV_MAJOR_VERSION}.{EFNAV_MINOR_VERSION})")]
    UnsupportedVersion { major: u16, minor: u16 },
    /// Header contains unknown non-zero format flags.
    #[error("unsupported .efnav header flags: {flags:#010x}")]
    UnsupportedFlags { flags: u32 },
    /// File was created by a newer baker algorithm revision than this build supports.
    #[error("unsupported baker algorithm revision {revision} (max supported {max_supported})")]
    UnsupportedAlgorithmRevision { revision: u32, max_supported: u32 },
    /// Reserved header, directory or record bytes were non-zero.
    #[error("non-zero reserved or padding bytes in {what}")]
    NonZeroReserved { what: &'static str },
    /// File ended before `expected` bytes were available.
    #[error("truncated .efnav data: expected {expected} bytes, got {actual}")]
    Truncated { expected: u64, actual: u64 },
    /// Header `file_length` did not match the actual byte count.
    #[error(".efnav file length mismatch: header declares {header}, actual is {actual}")]
    LengthMismatch { header: u64, actual: u64 },
    /// File integrity BLAKE3 digest did not match the bytes on disk.
    #[error(".efnav integrity hash mismatch")]
    IntegrityHashMismatch { expected: [u8; 32], actual: [u8; 32] },
    /// Canonical input BLAKE3 digest did not match the caller's wanted hash.
    #[error(".efnav input hash mismatch (stale asset)")]
    InputHashMismatch { expected: [u8; 32], actual: [u8; 32] },
    /// Invalid navigation mode code.
    #[error("invalid navigation mode code {code}")]
    InvalidMode { code: u8 },
    /// Quantum exponent lies outside `MIN_QUANTUM_EXP..=MAX_QUANTUM_EXP`.
    #[error("invalid coordinate quantum exponent {exp} (expected {MIN_QUANTUM_EXP}..={MAX_QUANTUM_EXP})")]
    InvalidQuantum { exp: i8 },
    /// Header `tile_side_q` exceeds `MAX_COORD_Q`.
    #[error("invalid tile_side_q {tile_side_q}")]
    InvalidTileSide { tile_side_q: u32 },
    /// Header origin or profile float was non-finite or out of valid range.
    #[error("invalid floating-point field: {what}")]
    InvalidFloat { what: &'static str },
    /// Section directory entries were unsorted or contained duplicates.
    #[error("section directory is unsorted or contains duplicate tag {tag}")]
    UnsortedOrDuplicateSection { tag: String },
    /// A required v1.0 section was missing or marked optional.
    #[error("missing required section {tag}")]
    MissingSection { tag: &'static str },
    /// An unknown section did not carry the `OPTIONAL` flag.
    #[error("unknown mandatory section {tag}")]
    UnknownMandatorySection { tag: String },
    /// A directory entry had unsupported flag bits.
    #[error("unsupported flags {flags:#010x} on section {tag}")]
    UnsupportedSectionFlags { tag: String, flags: u32 },
    /// A section had an unexpected record stride or record count.
    #[error("invalid layout in section {tag}: count={count}, stride={stride}")]
    InvalidSectionLayout { tag: String, count: u32, stride: u32 },
    /// A section offset was misaligned, before directory end or out of bounds.
    #[error("invalid offset/length in section {tag}: offset={offset}, length={length}")]
    InvalidSectionBounds { tag: String, offset: u64, length: u64 },
    /// Two sections overlapped in byte range.
    #[error("section {tag} overlaps an earlier section")]
    OverlappingSections { tag: String },
    /// Checked integer arithmetic overflowed while validating counts, offsets or memory.
    #[error("arithmetic overflow while processing {what}")]
    Overflow { what: &'static str },
    /// A configured file, record, topology or memory limit was exceeded.
    #[error(".efnav limit exceeded ({what}: {value} > {limit})")]
    Limit { what: &'static str, value: u64, limit: u64 },
    /// A record field contained an invalid enum code, flag bit or sentinel.
    #[error("invalid record field in {what}")]
    InvalidRecord { what: &'static str },
    /// The decoded mesh failed structural, geometric or topological validation.
    #[error("invalid navigation topology: {0}")]
    Topology(#[from] TopologyError),
    /// Error propagated from core navigation types.
    #[error("navigation error: {0}")]
    Nav(#[from] NavError),
    /// Fallible allocation refused the requested buffer.
    #[error("out of memory while allocating {what}")]
    OutOfMemory { what: &'static str },
    /// Streaming read failed on the underlying `AssetStore`.
    #[error("asset I/O error: {message}")]
    Io { message: String },
    /// Operation was cancelled before completion.
    #[error("asset load cancelled")]
    Cancelled,
}

impl AssetError {
    /// Map this error onto the shared coarse [`NavError`] contract.
    pub const fn nav_error(&self) -> NavError {
        match self {
            Self::UnsupportedVersion { .. } | Self::UnsupportedAlgorithmRevision { .. } => NavError::UnsupportedVersion,
            Self::InputHashMismatch { .. } => NavError::InputHashMismatch,
            Self::Limit { .. } | Self::Overflow { .. } | Self::OutOfMemory { .. } => NavError::Limit,
            Self::Cancelled => NavError::Cancelled,
            Self::Topology(
                TopologyError::NonConvexPolygon { .. }
                | TopologyError::SelfIntersectingPolygon { .. }
                | TopologyError::DegenerateSurface { .. }
                | TopologyError::DegeneratePortal { .. },
            ) => NavError::UnsupportedGeometry,
            Self::Nav(e) => *e,
            _ => NavError::InvalidAsset,
        }
    }
}

/// Decoded 128-byte `.efnav` v1.0 header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetHeader {
    pub major: u16,
    pub minor: u16,
    pub flags: u32,
    pub mode: NavMode,
    pub quantum_exp: i8,
    pub file_length: u64,
    pub algorithm_revision: u32,
    pub section_count: u32,
    pub input_hash: [u8; 32],
    pub integrity_hash: [u8; 32],
    pub tile_side_q: u32,
    pub origin_bits: [u32; 3],
}

impl AssetHeader {
    /// Recover the validated [`Quantizer`] from `quantum_exp` and `origin_bits`.
    pub fn quantizer(&self) -> Result<Quantizer, AssetError> {
        let qpu = quantum_exp_to_qpu(self.quantum_exp)?;
        let origin =
            Vec3::new(f32::from_bits(self.origin_bits[0]), f32::from_bits(self.origin_bits[1]), f32::from_bits(self.origin_bits[2]));
        Quantizer::new(origin, qpu).map_err(|_| AssetError::InvalidFloat { what: "header.origin" })
    }
}

/// Decoded 32-byte section directory entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionEntry {
    pub tag: [u8; 4],
    pub record_count: u32,
    pub record_stride: u32,
    pub flags: u32,
    pub offset: u64,
    pub length: u64,
}

impl SectionEntry {
    /// Returns `true` when the `OPTIONAL` flag bit is set.
    pub const fn is_optional(self) -> bool {
        self.flags & SECTION_FLAG_OPTIONAL != 0
    }
}

/// Validated optional `TILE` section descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRecord {
    pub tx: i32,
    pub ty: i32,
    pub region_start: u32,
    pub region_count: u32,
    pub bounds: AabbQ,
}

/// Convert a 4-byte tag into a safe printable string for error reporting.
pub fn tag_string(tag: [u8; 4]) -> String {
    let mut s = String::with_capacity(4);
    for b in tag {
        if b.is_ascii_graphic() {
            s.push(b as char);
        } else {
            s.push('?');
        }
    }
    s
}

/// Round `value` up to the next multiple of [`SECTION_ALIGN`] with overflow checking.
pub fn align_up_8(value: u64) -> Option<u64> {
    let rem = value % SECTION_ALIGN;
    if rem == 0 { Some(value) } else { value.checked_add(SECTION_ALIGN - rem) }
}

/// Compute the BLAKE3 integrity digest of `bytes` with header bytes `64..96` zeroed.
pub fn compute_integrity_hash(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    let head_end = bytes.len().min(INTEGRITY_HASH_OFFSET);
    hasher.update(&bytes[..head_end]);
    let zero_start = head_end;
    let zero_end = bytes.len().min(INTEGRITY_HASH_OFFSET + HASH_LEN);
    if zero_end > zero_start {
        let zeros = [0u8; HASH_LEN];
        hasher.update(&zeros[..zero_end - zero_start]);
    }
    if bytes.len() > INTEGRITY_HASH_OFFSET + HASH_LEN {
        hasher.update(&bytes[INTEGRITY_HASH_OFFSET + HASH_LEN..]);
    }
    *hasher.finalize().as_bytes()
}

/// Encode [`NavMode`] to its frozen wire byte.
pub const fn mode_to_byte(mode: NavMode) -> u8 {
    match mode {
        NavMode::Ground3D => 0,
        NavMode::TopDown2D => 1,
        NavMode::Platform2D => 2,
    }
}

/// Decode [`NavMode`] from its frozen wire byte.
pub const fn mode_from_byte(code: u8) -> Option<NavMode> {
    match code {
        0 => Some(NavMode::Ground3D),
        1 => Some(NavMode::TopDown2D),
        2 => Some(NavMode::Platform2D),
        _ => None,
    }
}

/// Encode [`RegionKind`] to its frozen wire byte.
pub const fn region_kind_to_byte(kind: RegionKind) -> u8 {
    match kind {
        RegionKind::ConvexPolygon => 0,
        RegionKind::SurfaceInterval => 1,
        RegionKind::Waypoint => 2,
    }
}

/// Decode [`RegionKind`] from its frozen wire byte.
pub const fn region_kind_from_byte(code: u8) -> Option<RegionKind> {
    match code {
        0 => Some(RegionKind::ConvexPolygon),
        1 => Some(RegionKind::SurfaceInterval),
        2 => Some(RegionKind::Waypoint),
        _ => None,
    }
}

/// Encode [`TransitionKind`] to its frozen wire byte.
pub const fn transition_kind_to_byte(kind: TransitionKind) -> u8 {
    match kind {
        TransitionKind::Portal => 0,
        TransitionKind::WaypointEdge => 1,
        TransitionKind::Link => 2,
    }
}

/// Decode [`TransitionKind`] from its frozen wire byte.
pub const fn transition_kind_from_byte(code: u8) -> Option<TransitionKind> {
    match code {
        0 => Some(TransitionKind::Portal),
        1 => Some(TransitionKind::WaypointEdge),
        2 => Some(TransitionKind::Link),
        _ => None,
    }
}

/// Convert a validated power-of-two `quanta_per_unit` into `quantum_exp`.
pub fn qpu_to_quantum_exp(qpu: u32) -> Result<i8, AssetError> {
    if qpu == 0 || !qpu.is_power_of_two() || qpu > MAX_QUANTA_PER_UNIT {
        return Err(AssetError::InvalidQuantum { exp: i8::MIN });
    }
    Ok(-(qpu.ilog2() as i8))
}

/// Convert `quantum_exp` back into `quanta_per_unit`.
pub const fn quantum_exp_to_qpu(exp: i8) -> Result<u32, AssetError> {
    if exp < MIN_QUANTUM_EXP || exp > MAX_QUANTUM_EXP {
        return Err(AssetError::InvalidQuantum { exp });
    }
    Ok(1u32 << (-exp as u32))
}

/// Validate `tile_side_q` (`0` for untiled or `1..=MAX_COORD_Q`).
pub const fn validate_tile_side(tile_side_q: u32) -> Result<(), AssetError> {
    if tile_side_q > MAX_COORD_Q as u32 { Err(AssetError::InvalidTileSide { tile_side_q }) } else { Ok(()) }
}

/// Decode a finite IEEE-754 `f32`, normalizing `-0.0` to `+0.0`.
pub fn decode_finite_f32(bits: u32, what: &'static str) -> Result<f32, AssetError> {
    let v = f32::from_bits(bits);
    if !v.is_finite() {
        return Err(AssetError::InvalidFloat { what });
    }
    Ok(if v == 0.0 { 0.0 } else { v })
}

/// Read a little-endian `u16` from `buf[off..off + 2]`.
pub fn read_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

/// Read a little-endian `u32` from `buf[off..off + 4]`.
pub fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// Read a little-endian `i32` from `buf[off..off + 4]`.
pub fn read_i32(buf: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// Read a little-endian `u64` from `buf[off..off + 8]`.
pub fn read_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3], buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]])
}

/// Fallibly reserve exactly `additional` elements in `vec`.
pub fn try_reserve_exact<T>(vec: &mut Vec<T>, additional: usize, what: &'static str) -> Result<(), AssetError> {
    vec.try_reserve_exact(additional).map_err(|_| AssetError::OutOfMemory { what })
}
