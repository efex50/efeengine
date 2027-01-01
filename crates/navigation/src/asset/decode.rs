//! Checked header/directory parser and bounded incremental section decoder for `.efnav` v1.0.

use efeengine_core::math::{Vec2, Vec3};

use crate::asset::format::{
    ACTN_FLAG_HAS_VELOCITY, AssetError, AssetHeader, AssetLimits, DIR_ENTRY_LEN, EDGE_FLAG_ENABLED, EFNAV_MAGIC, EFNAV_MAJOR_VERSION,
    EFNAV_MINOR_VERSION, HASH_LEN, HEADER_LEN, INTEGRITY_HASH_OFFSET, PLNK_FLAG_HAS_TAKEOFF_INTERVAL, REQUIRED_TAGS, SECTION_ALIGN,
    SECTION_FLAG_OPTIONAL, STRIDE_ACTN, STRIDE_EDGE, STRIDE_PLNK, STRIDE_PROF, STRIDE_PRTL, STRIDE_REGN, STRIDE_TILE, STRIDE_VERT,
    SectionEntry, TAG_ACTN, TAG_EDGE, TAG_PLNK, TAG_PROF, TAG_PRTL, TAG_REGN, TAG_TILE, TAG_VERT, TileRecord, align_up_8,
    decode_finite_f32, mode_from_byte, read_i32, read_u16, read_u32, read_u64, region_kind_from_byte, tag_string,
    transition_kind_from_byte, try_reserve_exact, validate_tile_side,
};
use crate::bake::input::action_kind_from_code;
use crate::bake::types::ALGORITHM_REVISION;
use crate::config::AgentProfile;
use crate::graph::region::{ActionRecord, PortalEdge, Region, Transition};
use crate::graph::spatial::BvhNode;
use crate::units::{AabbQ, NavPoint, Q2Point, QPoint, Quantizer};

/// Parsed and structurally verified `.efnav` section directory.
#[derive(Clone, Debug)]
pub struct ParsedDirectory {
    /// All entries in ascending tag order.
    pub entries: Vec<SectionEntry>,
    pub actn: SectionEntry,
    pub edge: SectionEntry,
    pub prof: SectionEntry,
    pub prtl: SectionEntry,
    pub regn: SectionEntry,
    pub vert: SectionEntry,
    pub tile: Option<SectionEntry>,
    pub plnk: Option<SectionEntry>,
    /// Conservative pre-allocation memory estimate for decoded buffers and derived indexes.
    pub estimated_memory_bytes: u64,
}

/// Raw decoded section payloads awaiting stepped topological validation and BVH construction.
#[derive(Debug)]
pub(crate) struct DecodedAsset {
    pub(crate) header: AssetHeader,
    pub(crate) quantizer: Quantizer,
    pub(crate) profile: AgentProfile,
    pub(crate) max_clearance_loss: f32,
    pub(crate) vertices: Vec<QPoint>,
    pub(crate) regions: Vec<Region>,
    pub(crate) transitions: Vec<Transition>,
    pub(crate) portals: Vec<PortalEdge>,
    pub(crate) actions: Vec<ActionRecord>,
    pub(crate) tiles: Vec<TileRecord>,
}

/// Parse and validate the fixed 128-byte `.efnav` v1.0 header without reading the body.
pub fn parse_header(bytes: &[u8], limits: &AssetLimits) -> Result<AssetHeader, AssetError> {
    limits.validate()?;
    if bytes.len() < HEADER_LEN {
        return Err(AssetError::Truncated { expected: HEADER_LEN as u64, actual: bytes.len() as u64 });
    }
    let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if magic != EFNAV_MAGIC {
        return Err(AssetError::BadMagic { magic });
    }
    let major = read_u16(bytes, 4);
    let minor = read_u16(bytes, 6);
    if major != EFNAV_MAJOR_VERSION || minor != EFNAV_MINOR_VERSION {
        return Err(AssetError::UnsupportedVersion { major, minor });
    }
    let flags = read_u32(bytes, 8);
    if flags != 0 {
        return Err(AssetError::UnsupportedFlags { flags });
    }
    let mode_byte = bytes[12];
    let mode = mode_from_byte(mode_byte).ok_or(AssetError::InvalidMode { code: mode_byte })?;
    let quantum_exp = bytes[13] as i8;
    let reserved0 = read_u16(bytes, 14);
    if reserved0 != 0 {
        return Err(AssetError::NonZeroReserved { what: "header.reserved0" });
    }
    let file_length = read_u64(bytes, 16);
    if file_length < HEADER_LEN as u64 {
        return Err(AssetError::LengthMismatch { header: file_length, actual: bytes.len() as u64 });
    }
    if file_length > limits.max_file_bytes {
        return Err(AssetError::Limit { what: "file_bytes", value: file_length, limit: limits.max_file_bytes });
    }
    let algorithm_revision = read_u32(bytes, 24);
    if algorithm_revision > ALGORITHM_REVISION {
        return Err(AssetError::UnsupportedAlgorithmRevision { revision: algorithm_revision, max_supported: ALGORITHM_REVISION });
    }
    let section_count = read_u32(bytes, 28);
    if (section_count as usize) < REQUIRED_TAGS.len() {
        return Err(AssetError::InvalidSectionLayout { tag: "DIR".to_owned(), count: section_count, stride: DIR_ENTRY_LEN as u32 });
    }
    if (section_count as usize) > limits.max_sections {
        return Err(AssetError::Limit { what: "sections", value: u64::from(section_count), limit: limits.max_sections as u64 });
    }
    let mut input_hash = [0u8; HASH_LEN];
    input_hash.copy_from_slice(&bytes[32..64]);
    let mut integrity_hash = [0u8; HASH_LEN];
    integrity_hash.copy_from_slice(&bytes[INTEGRITY_HASH_OFFSET..INTEGRITY_HASH_OFFSET + HASH_LEN]);
    let tile_side_q = read_u32(bytes, 96);
    validate_tile_side(tile_side_q)?;
    let origin_bits = [read_u32(bytes, 100), read_u32(bytes, 104), read_u32(bytes, 108)];
    let _ = decode_finite_f32(origin_bits[0], "header.origin.x")?;
    let _ = decode_finite_f32(origin_bits[1], "header.origin.y")?;
    let _ = decode_finite_f32(origin_bits[2], "header.origin.z")?;
    if bytes[112..128].iter().any(|&b| b != 0) {
        return Err(AssetError::NonZeroReserved { what: "header.reserved1" });
    }
    let header = AssetHeader {
        major,
        minor,
        flags,
        mode,
        quantum_exp,
        file_length,
        algorithm_revision,
        section_count,
        input_hash,
        integrity_hash,
        tile_side_q,
        origin_bits,
    };
    let _ = header.quantizer()?;
    Ok(header)
}

/// Validate the full section directory, padding bytes, record limits and memory estimate before
/// any section payload is allocated.
pub fn parse_directory(bytes: &[u8], header: &AssetHeader, limits: &AssetLimits) -> Result<ParsedDirectory, AssetError> {
    if bytes.len() as u64 != header.file_length {
        return Err(AssetError::LengthMismatch { header: header.file_length, actual: bytes.len() as u64 });
    }
    let count = usize::try_from(header.section_count).map_err(|_| AssetError::Overflow { what: "section_count" })?;
    let dir_bytes = (count as u64).checked_mul(DIR_ENTRY_LEN as u64).ok_or(AssetError::Overflow { what: "directory length" })?;
    let dir_end = (HEADER_LEN as u64).checked_add(dir_bytes).ok_or(AssetError::Overflow { what: "directory end" })?;
    if dir_end > header.file_length {
        return Err(AssetError::Truncated { expected: dir_end, actual: header.file_length });
    }
    let data_start = align_up_8(dir_end).ok_or(AssetError::Overflow { what: "data_start alignment" })?;
    if data_start > header.file_length {
        return Err(AssetError::Truncated { expected: data_start, actual: header.file_length });
    }

    let mut entries = Vec::new();
    try_reserve_exact(&mut entries, count, "section directory")?;
    let mut prev_tag: Option<[u8; 4]> = None;
    let mut actn = None;
    let mut edge = None;
    let mut prof = None;
    let mut prtl = None;
    let mut regn = None;
    let mut vert = None;
    let mut tile = None;
    let mut plnk = None;

    for i in 0..count {
        let base = HEADER_LEN + i * DIR_ENTRY_LEN;
        let tag = [bytes[base], bytes[base + 1], bytes[base + 2], bytes[base + 3]];
        let record_count = read_u32(bytes, base + 4);
        let record_stride = read_u32(bytes, base + 8);
        let flags = read_u32(bytes, base + 12);
        let offset = read_u64(bytes, base + 16);
        let length = read_u64(bytes, base + 24);
        let tname = tag_string(tag);

        if let Some(prev) = prev_tag
            && tag <= prev
        {
            return Err(AssetError::UnsortedOrDuplicateSection { tag: tname });
        }
        prev_tag = Some(tag);

        if flags & !SECTION_FLAG_OPTIONAL != 0 {
            return Err(AssetError::UnsupportedSectionFlags { tag: tname, flags });
        }
        if offset < data_start || !offset.is_multiple_of(SECTION_ALIGN) {
            return Err(AssetError::InvalidSectionBounds { tag: tname, offset, length });
        }
        let end = offset.checked_add(length).ok_or(AssetError::Overflow { what: "section offset+length" })?;
        if end > header.file_length {
            return Err(AssetError::InvalidSectionBounds { tag: tname, offset, length });
        }
        let entry = SectionEntry { tag, record_count, record_stride, flags, offset, length };

        match tag {
            TAG_ACTN => {
                check_required_layout(entry, STRIDE_ACTN, limits.max_actions, "actions")?;
                actn = Some(entry);
            }
            TAG_EDGE => {
                check_required_layout(entry, STRIDE_EDGE, limits.max_transitions, "transitions")?;
                edge = Some(entry);
            }
            TAG_PROF => {
                if entry.is_optional() {
                    return Err(AssetError::MissingSection { tag: "PROF" });
                }
                if record_count != 1 || record_stride != STRIDE_PROF || length != u64::from(STRIDE_PROF) {
                    return Err(AssetError::InvalidSectionLayout { tag: tname, count: record_count, stride: record_stride });
                }
                prof = Some(entry);
            }
            TAG_PRTL => {
                check_required_layout(entry, STRIDE_PRTL, limits.max_transitions, "portals")?;
                prtl = Some(entry);
            }
            TAG_REGN => {
                check_required_layout(entry, STRIDE_REGN, limits.max_regions, "regions")?;
                regn = Some(entry);
            }
            TAG_VERT => {
                check_required_layout(entry, STRIDE_VERT, limits.max_vertices, "vertices")?;
                vert = Some(entry);
            }
            TAG_PLNK => {
                check_fixed_layout(entry, STRIDE_PLNK, limits.max_actions, "plnk")?;
                plnk = Some(entry);
            }
            TAG_TILE => {
                check_fixed_layout(entry, STRIDE_TILE, limits.max_tiles, "tiles")?;
                tile = Some(entry);
            }
            _ => {
                if !entry.is_optional() {
                    return Err(AssetError::UnknownMandatorySection { tag: tname });
                }
                if record_count > 0 && record_stride == 0 {
                    return Err(AssetError::InvalidSectionLayout { tag: tname, count: record_count, stride: record_stride });
                }
                let expected_len = u64::from(record_count)
                    .checked_mul(u64::from(record_stride))
                    .ok_or(AssetError::Overflow { what: "optional section length" })?;
                if expected_len != length {
                    return Err(AssetError::InvalidSectionLayout { tag: tname, count: record_count, stride: record_stride });
                }
            }
        }
        entries.push(entry);
    }

    let actn = actn.ok_or(AssetError::MissingSection { tag: "ACTN" })?;
    let edge = edge.ok_or(AssetError::MissingSection { tag: "EDGE" })?;
    let prof = prof.ok_or(AssetError::MissingSection { tag: "PROF" })?;
    let prtl = prtl.ok_or(AssetError::MissingSection { tag: "PRTL" })?;
    let regn = regn.ok_or(AssetError::MissingSection { tag: "REGN" })?;
    let vert = vert.ok_or(AssetError::MissingSection { tag: "VERT" })?;

    // Sort by (offset, length) to reject overlaps and verify all gaps/padding are zero.
    let mut by_offset = entries.clone();
    by_offset.sort_by_key(|e| (e.offset, e.length, e.tag));
    let mut cursor = dir_end;
    for entry in &by_offset {
        if entry.offset < cursor {
            return Err(AssetError::OverlappingSections { tag: tag_string(entry.tag) });
        }
        check_zero_range(bytes, cursor, entry.offset, "section gap/padding")?;
        cursor = entry.offset.checked_add(entry.length).ok_or(AssetError::Overflow { what: "section cursor" })?;
    }
    check_zero_range(bytes, cursor, header.file_length, "trailing padding")?;

    let tile_count = tile.map_or(0, |t| t.record_count);
    let estimated_memory_bytes = estimate_decode_memory(
        header.file_length,
        vert.record_count,
        regn.record_count,
        edge.record_count,
        prtl.record_count,
        actn.record_count,
        tile_count,
    )?;
    if estimated_memory_bytes > limits.max_memory_bytes {
        return Err(AssetError::Limit { what: "memory_bytes", value: estimated_memory_bytes, limit: limits.max_memory_bytes });
    }

    Ok(ParsedDirectory { entries, actn, edge, prof, prtl, regn, vert, tile, plnk, estimated_memory_bytes })
}

fn check_required_layout(entry: SectionEntry, expected_stride: u32, max_count: usize, limit_name: &'static str) -> Result<(), AssetError> {
    if entry.is_optional() {
        return Err(AssetError::UnsupportedSectionFlags { tag: tag_string(entry.tag), flags: entry.flags });
    }
    check_fixed_layout(entry, expected_stride, max_count, limit_name)
}

fn check_fixed_layout(entry: SectionEntry, expected_stride: u32, max_count: usize, limit_name: &'static str) -> Result<(), AssetError> {
    if entry.record_stride != expected_stride {
        return Err(AssetError::InvalidSectionLayout {
            tag: tag_string(entry.tag),
            count: entry.record_count,
            stride: entry.record_stride,
        });
    }
    if entry.record_count as u64 > max_count as u64 {
        return Err(AssetError::Limit { what: limit_name, value: u64::from(entry.record_count), limit: max_count as u64 });
    }
    let expected_len = u64::from(entry.record_count)
        .checked_mul(u64::from(expected_stride))
        .ok_or(AssetError::Overflow { what: "record_count * record_stride" })?;
    if entry.length != expected_len {
        return Err(AssetError::InvalidSectionLayout {
            tag: tag_string(entry.tag),
            count: entry.record_count,
            stride: entry.record_stride,
        });
    }
    Ok(())
}

fn check_zero_range(bytes: &[u8], start: u64, end: u64, what: &'static str) -> Result<(), AssetError> {
    let s = usize::try_from(start).map_err(|_| AssetError::Overflow { what })?;
    let e = usize::try_from(end).map_err(|_| AssetError::Overflow { what })?;
    if bytes.get(s..e).is_none_or(|slice| slice.iter().any(|&b| b != 0)) {
        return Err(AssetError::NonZeroReserved { what });
    }
    Ok(())
}

fn estimate_decode_memory(
    file_bytes: u64,
    vert_count: u32,
    regn_count: u32,
    edge_count: u32,
    prtl_count: u32,
    actn_count: u32,
    tile_count: u32,
) -> Result<u64, AssetError> {
    let add = |acc: u64, count: u32, size: usize| -> Result<u64, AssetError> {
        let bytes = u64::from(count).checked_mul(size as u64).ok_or(AssetError::Overflow { what: "memory estimate" })?;
        acc.checked_add(bytes).ok_or(AssetError::Overflow { what: "memory estimate" })
    };
    let mut total = file_bytes;
    total = add(total, vert_count, std::mem::size_of::<QPoint>())?;
    total = add(total, regn_count, std::mem::size_of::<Region>())?;
    total = add(total, edge_count, std::mem::size_of::<Transition>())?;
    total = add(total, prtl_count, std::mem::size_of::<PortalEdge>())?;
    total = add(total, actn_count, std::mem::size_of::<ActionRecord>())?;
    total = add(total, tile_count, std::mem::size_of::<TileRecord>())?;
    // Worst-case derived shortcut_links slice.
    total = add(total, actn_count.min(edge_count), std::mem::size_of::<u32>())?;
    // SpatialIndex flat BVH (2 * count nodes + count region_order entries).
    let bvh_nodes = u64::from(regn_count).checked_mul(2).ok_or(AssetError::Overflow { what: "bvh estimate" })?;
    let bvh_bytes = bvh_nodes.checked_mul(std::mem::size_of::<BvhNode>() as u64).ok_or(AssetError::Overflow { what: "bvh estimate" })?;
    total = total.checked_add(bvh_bytes).ok_or(AssetError::Overflow { what: "memory estimate" })?;
    total = add(total, regn_count, std::mem::size_of::<u32>())?;
    Ok(total)
}

/// Decode and validate the single 48-byte `PROF` record.
pub fn decode_profile(bytes: &[u8], mode: crate::units::NavMode, entry: SectionEntry) -> Result<(AgentProfile, f32), AssetError> {
    let start = usize::try_from(entry.offset).map_err(|_| AssetError::Overflow { what: "PROF offset" })?;
    let end = start.checked_add(STRIDE_PROF as usize).ok_or(AssetError::Overflow { what: "PROF end" })?;
    let s = bytes.get(start..end).ok_or(AssetError::InvalidSectionBounds {
        tag: "PROF".to_owned(),
        offset: entry.offset,
        length: entry.length,
    })?;
    let profile = AgentProfile {
        radius: decode_finite_f32(read_u32(s, 0), "PROF.radius")?,
        height: decode_finite_f32(read_u32(s, 4), "PROF.height")?,
        max_step: decode_finite_f32(read_u32(s, 8), "PROF.max_step")?,
        min_step_width: decode_finite_f32(read_u32(s, 12), "PROF.min_step_width")?,
        max_slope_radians: decode_finite_f32(read_u32(s, 16), "PROF.max_slope_radians")?,
        max_drop: decode_finite_f32(read_u32(s, 20), "PROF.max_drop")?,
        skin: decode_finite_f32(read_u32(s, 24), "PROF.skin")?,
    };
    profile.validate(mode)?;
    let max_clearance_loss = decode_finite_f32(read_u32(s, 28), "PROF.max_clearance_loss")?;
    if max_clearance_loss < 0.0 {
        return Err(AssetError::InvalidFloat { what: "PROF.max_clearance_loss" });
    }
    let movement_model_revision = read_u32(s, 32);
    if movement_model_revision != 0 {
        return Err(AssetError::UnsupportedVersion { major: EFNAV_MAJOR_VERSION, minor: EFNAV_MINOR_VERSION });
    }
    if s[36..48].iter().any(|&b| b != 0) {
        return Err(AssetError::NonZeroReserved { what: "PROF.reserved" });
    }
    Ok((profile, max_clearance_loss))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecodePhase {
    Vert,
    Regn,
    Prtl,
    Actn,
    Plnk,
    Edge,
    Tile,
    Done,
}

/// Bounded incremental decoder turning verified raw bytes into [`DecodedAsset`].
pub(crate) struct IncrementalDecoder {
    header: AssetHeader,
    dir: ParsedDirectory,
    quantizer: Quantizer,
    profile: AgentProfile,
    max_clearance_loss: f32,
    phase: DecodePhase,
    cursor: usize,
    vertices: Vec<QPoint>,
    regions: Vec<Region>,
    transitions: Vec<Transition>,
    portals: Vec<PortalEdge>,
    actions: Vec<ActionRecord>,
    tiles: Vec<TileRecord>,
    prev_plnk_action: Option<u32>,
    done_records: u64,
    total_records: u64,
}

impl IncrementalDecoder {
    /// Allocate bounded record buffers (fallibly) and prepare to decode `bytes`.
    pub(crate) fn new(bytes: &[u8], header: AssetHeader, dir: ParsedDirectory) -> Result<Self, AssetError> {
        let quantizer = header.quantizer()?;
        let (profile, max_clearance_loss) = decode_profile(bytes, header.mode, dir.prof)?;
        let mut vertices = Vec::new();
        let mut regions = Vec::new();
        let mut transitions = Vec::new();
        let mut portals = Vec::new();
        let mut actions = Vec::new();
        let mut tiles = Vec::new();

        try_reserve_exact(&mut vertices, dir.vert.record_count as usize, "VERT")?;
        try_reserve_exact(&mut regions, dir.regn.record_count as usize, "REGN")?;
        try_reserve_exact(&mut transitions, dir.edge.record_count as usize, "EDGE")?;
        try_reserve_exact(&mut portals, dir.prtl.record_count as usize, "PRTL")?;
        try_reserve_exact(&mut actions, dir.actn.record_count as usize, "ACTN")?;
        let tile_count = dir.tile.map_or(0, |t| t.record_count as usize);
        if tile_count > 0 {
            try_reserve_exact(&mut tiles, tile_count, "TILE")?;
        }
        let total_records = u64::from(dir.vert.record_count)
            + u64::from(dir.regn.record_count)
            + u64::from(dir.prtl.record_count)
            + u64::from(dir.actn.record_count)
            + u64::from(dir.edge.record_count)
            + dir.plnk.map_or(0, |p| u64::from(p.record_count))
            + tile_count as u64;

        Ok(Self {
            header,
            dir,
            quantizer,
            profile,
            max_clearance_loss,
            phase: DecodePhase::Vert,
            cursor: 0,
            vertices,
            regions,
            transitions,
            portals,
            actions,
            tiles,
            prev_plnk_action: None,
            done_records: 0,
            total_records,
        })
    }

    pub(crate) const fn done_records(&self) -> u64 {
        self.done_records
    }

    pub(crate) const fn total_records(&self) -> u64 {
        self.total_records
    }

    /// Decode a single record (or finish immediately when empty). Returns `Ok(true)` when done.
    pub(crate) fn step_one(&mut self, bytes: &[u8]) -> Result<bool, AssetError> {
        let mode = self.header.mode;
        loop {
            match self.phase {
                DecodePhase::Vert => {
                    if self.cursor >= self.dir.vert.record_count as usize {
                        self.phase = DecodePhase::Regn;
                        self.cursor = 0;
                        continue;
                    }
                    let off = section_rec_offset(self.dir.vert, self.cursor)?;
                    let p = read_qpoint(bytes, off);
                    if !p.is_in_range(mode) {
                        return Err(AssetError::InvalidRecord { what: "VERT coordinate out of range" });
                    }
                    self.vertices.push(p);
                    self.cursor += 1;
                    self.done_records += 1;
                    return Ok(false);
                }
                DecodePhase::Regn => {
                    if self.cursor >= self.dir.regn.record_count as usize {
                        self.phase = DecodePhase::Prtl;
                        self.cursor = 0;
                        continue;
                    }
                    let off = section_rec_offset(self.dir.regn, self.cursor)?;
                    let tile = read_u32(bytes, off);
                    let kind = region_kind_from_byte(bytes[off + 4]).ok_or(AssetError::InvalidRecord { what: "REGN.kind" })?;
                    let area = bytes[off + 5];
                    let vertex_count = bytes[off + 6];
                    if bytes[off + 7] != 0 || read_u32(bytes, off + 20) != 0 {
                        return Err(AssetError::NonZeroReserved { what: "REGN.reserved" });
                    }
                    let vertex_start = read_u32(bytes, off + 8);
                    let transition_start = read_u32(bytes, off + 12);
                    let transition_count = read_u32(bytes, off + 16);
                    let support = read_u64(bytes, off + 24);
                    let bounds = AabbQ { min: read_qpoint(bytes, off + 32), max: read_qpoint(bytes, off + 44) };
                    self.regions.push(Region {
                        id: self.cursor as u32,
                        tile,
                        kind,
                        area,
                        vertex_start,
                        vertex_count,
                        transition_start,
                        transition_count,
                        support,
                        bounds,
                    });
                    self.cursor += 1;
                    self.done_records += 1;
                    return Ok(false);
                }
                DecodePhase::Prtl => {
                    if self.cursor >= self.dir.prtl.record_count as usize {
                        self.phase = DecodePhase::Actn;
                        self.cursor = 0;
                        continue;
                    }
                    let off = section_rec_offset(self.dir.prtl, self.cursor)?;
                    let edge_index = bytes[off];
                    if bytes[off + 1] != 0 || bytes[off + 2] != 0 || bytes[off + 3] != 0 {
                        return Err(AssetError::NonZeroReserved { what: "PRTL.reserved" });
                    }
                    let reciprocal = read_u32(bytes, off + 4);
                    let right = read_qpoint(bytes, off + 8);
                    let left = read_qpoint(bytes, off + 20);
                    if !right.is_in_range(mode) || !left.is_in_range(mode) {
                        return Err(AssetError::InvalidRecord { what: "PRTL coordinate out of range" });
                    }
                    self.portals.push(PortalEdge { edge_index, right, left, reciprocal });
                    self.cursor += 1;
                    self.done_records += 1;
                    return Ok(false);
                }
                DecodePhase::Actn => {
                    if self.cursor >= self.dir.actn.record_count as usize {
                        self.phase = DecodePhase::Plnk;
                        self.cursor = 0;
                        continue;
                    }
                    let off = section_rec_offset(self.dir.actn, self.cursor)?;
                    let kind_code = bytes[off];
                    if kind_code > 8 {
                        return Err(AssetError::InvalidRecord { what: "ACTN.kind" });
                    }
                    let flags = bytes[off + 1];
                    if flags & !ACTN_FLAG_HAS_VELOCITY != 0 {
                        return Err(AssetError::InvalidRecord { what: "ACTN.flags" });
                    }
                    if read_u16(bytes, off + 2) != 0 {
                        return Err(AssetError::NonZeroReserved { what: "ACTN.reserved" });
                    }
                    let duration_ticks = read_u32(bytes, off + 4);
                    let link_id = read_u64(bytes, off + 8);
                    let takeoff = read_qpoint(bytes, off + 16);
                    let landing = read_qpoint(bytes, off + 28);
                    if !takeoff.is_in_range(mode) || !landing.is_in_range(mode) {
                        return Err(AssetError::InvalidRecord { what: "ACTN coordinate out of range" });
                    }
                    let vxb = read_u32(bytes, off + 40);
                    let vyb = read_u32(bytes, off + 44);
                    let vzb = read_u32(bytes, off + 48);
                    let initial_velocity = if flags & ACTN_FLAG_HAS_VELOCITY == 0 {
                        if vxb != 0 || vyb != 0 || vzb != 0 {
                            return Err(AssetError::NonZeroReserved { what: "ACTN.velocity_bits" });
                        }
                        None
                    } else {
                        let vx = decode_finite_f32(vxb, "ACTN.velocity.x")?;
                        let vy = decode_finite_f32(vyb, "ACTN.velocity.y")?;
                        if mode.is_2d() {
                            if vzb != 0 {
                                return Err(AssetError::NonZeroReserved { what: "ACTN.velocity.z" });
                            }
                            Some(NavPoint::Two(Vec2::new(vx, vy)))
                        } else {
                            let vz = decode_finite_f32(vzb, "ACTN.velocity.z")?;
                            Some(NavPoint::Three(Vec3::new(vx, vy, vz)))
                        }
                    };
                    let user_tag = read_u32(bytes, off + 52);
                    self.actions.push(ActionRecord {
                        kind: action_kind_from_code(kind_code),
                        link_id,
                        takeoff,
                        landing,
                        initial_velocity,
                        duration_ticks,
                        user_tag,
                        support_id: 0,
                        takeoff_interval: None,
                    });
                    self.cursor += 1;
                    self.done_records += 1;
                    return Ok(false);
                }
                DecodePhase::Plnk => {
                    let Some(plnk_entry) = self.dir.plnk else {
                        self.phase = DecodePhase::Edge;
                        self.cursor = 0;
                        continue;
                    };
                    if self.cursor >= plnk_entry.record_count as usize {
                        self.phase = DecodePhase::Edge;
                        self.cursor = 0;
                        continue;
                    }
                    let off = section_rec_offset(plnk_entry, self.cursor)?;
                    let action_idx = read_u32(bytes, off);
                    if action_idx as usize >= self.actions.len() {
                        return Err(AssetError::InvalidRecord { what: "PLNK.action_index out of range" });
                    }
                    if let Some(prev) = self.prev_plnk_action
                        && action_idx <= prev
                    {
                        return Err(AssetError::InvalidRecord { what: "PLNK.action_index not strictly ascending" });
                    }
                    self.prev_plnk_action = Some(action_idx);
                    let flags = bytes[off + 4];
                    if flags & !PLNK_FLAG_HAS_TAKEOFF_INTERVAL != 0 {
                        return Err(AssetError::InvalidRecord { what: "PLNK.flags" });
                    }
                    if bytes[off + 5..off + 8].iter().any(|&b| b != 0) {
                        return Err(AssetError::NonZeroReserved { what: "PLNK.reserved" });
                    }
                    let support_id = read_u64(bytes, off + 8);
                    let t_min = read_qpoint(bytes, off + 16);
                    let t_max = read_qpoint(bytes, off + 28);
                    let takeoff_interval = if flags & PLNK_FLAG_HAS_TAKEOFF_INTERVAL == 0 {
                        if t_min != QPoint::default() || t_max != QPoint::default() {
                            return Err(AssetError::NonZeroReserved { what: "PLNK.takeoff_interval" });
                        }
                        None
                    } else {
                        if !t_min.is_in_range(mode) || !t_max.is_in_range(mode) || t_min.x > t_max.x {
                            return Err(AssetError::InvalidRecord { what: "PLNK.takeoff_interval out of range" });
                        }
                        Some((t_min, t_max))
                    };
                    self.actions[action_idx as usize].support_id = support_id;
                    self.actions[action_idx as usize].takeoff_interval = takeoff_interval;
                    self.cursor += 1;
                    self.done_records += 1;
                    return Ok(false);
                }
                DecodePhase::Edge => {
                    if self.cursor >= self.dir.edge.record_count as usize {
                        self.phase = DecodePhase::Tile;
                        self.cursor = 0;
                        continue;
                    }
                    let off = section_rec_offset(self.dir.edge, self.cursor)?;
                    let from = read_u32(bytes, off);
                    let to = read_u32(bytes, off + 4);
                    let kind = transition_kind_from_byte(bytes[off + 8]).ok_or(AssetError::InvalidRecord { what: "EDGE.kind" })?;
                    let area = bytes[off + 9];
                    let flags = bytes[off + 10];
                    if flags & !EDGE_FLAG_ENABLED != 0 {
                        return Err(AssetError::InvalidRecord { what: "EDGE.flags" });
                    }
                    if bytes[off + 11] != 0 || read_u32(bytes, off + 20) != 0 {
                        return Err(AssetError::NonZeroReserved { what: "EDGE.reserved" });
                    }
                    let portal_or_action = read_u32(bytes, off + 12);
                    let required_capabilities = read_u32(bytes, off + 16);
                    let traversal_cost = read_u64(bytes, off + 24);
                    let link_id = read_u64(bytes, off + 32);
                    self.transitions.push(Transition {
                        id: self.cursor as u32,
                        from,
                        to,
                        kind,
                        portal_or_action,
                        exit_point: Q2Point::default(),
                        arrival_point: Q2Point::default(),
                        area,
                        required_capabilities,
                        traversal_cost,
                        link_id,
                        enabled: flags & EDGE_FLAG_ENABLED != 0,
                    });
                    self.cursor += 1;
                    self.done_records += 1;
                    return Ok(false);
                }
                DecodePhase::Tile => {
                    let Some(tile_entry) = self.dir.tile else {
                        self.phase = DecodePhase::Done;
                        return Ok(true);
                    };
                    if self.cursor >= tile_entry.record_count as usize {
                        self.phase = DecodePhase::Done;
                        return Ok(true);
                    }
                    let off = section_rec_offset(tile_entry, self.cursor)?;
                    let tx = read_i32(bytes, off);
                    let ty = read_i32(bytes, off + 4);
                    let region_start = read_u32(bytes, off + 8);
                    let region_count = read_u32(bytes, off + 12);
                    let bounds = AabbQ { min: read_qpoint(bytes, off + 16), max: read_qpoint(bytes, off + 28) };
                    self.tiles.push(TileRecord { tx, ty, region_start, region_count, bounds });
                    self.cursor += 1;
                    self.done_records += 1;
                    return Ok(false);
                }
                DecodePhase::Done => return Ok(true),
            }
        }
    }

    /// Consume this finished decoder into [`DecodedAsset`].
    pub(crate) fn finish(self) -> DecodedAsset {
        DecodedAsset {
            header: self.header,
            quantizer: self.quantizer,
            profile: self.profile,
            max_clearance_loss: self.max_clearance_loss,
            vertices: self.vertices,
            regions: self.regions,
            transitions: self.transitions,
            portals: self.portals,
            actions: self.actions,
            tiles: self.tiles,
        }
    }
}

fn section_rec_offset(entry: SectionEntry, index: usize) -> Result<usize, AssetError> {
    let rel = (index as u64).checked_mul(u64::from(entry.record_stride)).ok_or(AssetError::Overflow { what: "record offset" })?;
    let abs = entry.offset.checked_add(rel).ok_or(AssetError::Overflow { what: "record offset" })?;
    usize::try_from(abs).map_err(|_| AssetError::Overflow { what: "record offset" })
}

fn read_qpoint(buf: &[u8], off: usize) -> QPoint {
    QPoint { x: read_i32(buf, off), y: read_i32(buf, off + 4), z: read_i32(buf, off + 8) }
}
