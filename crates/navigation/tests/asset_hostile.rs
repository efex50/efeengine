//! Hostile-input and invariant tests for `.efnav` v1.0 (section 18.6):
//! every truncation, every byte mutation, every structural violation on validly re-hashed files,
//! overflow/huge-count/memory-cap enforcement before allocation, and source-hash mismatch checks.

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    ALGORITHM_REVISION, ActionKind, AssetError, AssetLimits, BakedMap, DIR_ENTRY_LEN, HASH_LEN, HEADER_LEN, INTEGRITY_HASH_OFFSET,
    NavGraphBuilder, NavMode, NavPoint, Quantizer, REQUIRED_TAGS, SECTION_FLAG_OPTIONAL, STRIDE_TILE, TAG_ACTN, TAG_EDGE, TAG_PROF,
    TAG_PRTL, TAG_REGN, TAG_TILE, TAG_VERT, TransitionSpec, compute_integrity_hash, decode_navmesh, decode_navmesh_checked, encode_navmesh,
    parse_header,
};

fn rehash(buf: &mut [u8]) {
    let len = buf.len() as u64;
    buf[16..24].copy_from_slice(&len.to_le_bytes());
    let digest = compute_integrity_hash(buf);
    buf[INTEGRITY_HASH_OFFSET..INTEGRITY_HASH_OFFSET + HASH_LEN].copy_from_slice(&digest);
}

fn section_offset(buf: &[u8], tag: [u8; 4]) -> usize {
    let count = u32::from_le_bytes(buf[28..32].try_into().unwrap()) as usize;
    for i in 0..count {
        let base = HEADER_LEN + i * DIR_ENTRY_LEN;
        if buf[base..base + 4] == tag {
            return u64::from_le_bytes(buf[base + 16..base + 24].try_into().unwrap()) as usize;
        }
    }
    panic!("missing section {tag:?}");
}

fn dir_entry_offset(buf: &[u8], tag: [u8; 4]) -> usize {
    let count = u32::from_le_bytes(buf[28..32].try_into().unwrap()) as usize;
    for i in 0..count {
        let base = HEADER_LEN + i * DIR_ENTRY_LEN;
        if buf[base..base + 4] == tag {
            return base;
        }
    }
    panic!("missing section {tag:?}");
}

fn small_two_room_bytes() -> Vec<u8> {
    let mut b =
        NavGraphBuilder::new(NavMode::TopDown2D, efeengine_navigation::AgentProfile::top_down(0.4)).with_quantizer(Quantizer::pixels());
    let r0 = b
        .add_polygon(
            &[
                NavPoint::Two(Vec2::new(0.0, 0.0)),
                NavPoint::Two(Vec2::new(4.0, 0.0)),
                NavPoint::Two(Vec2::new(4.0, 4.0)),
                NavPoint::Two(Vec2::new(0.0, 4.0)),
            ],
            0,
        )
        .unwrap();
    let r1 = b
        .add_polygon(
            &[
                NavPoint::Two(Vec2::new(4.0, 0.0)),
                NavPoint::Two(Vec2::new(8.0, 0.0)),
                NavPoint::Two(Vec2::new(8.0, 4.0)),
                NavPoint::Two(Vec2::new(4.0, 4.0)),
            ],
            0,
        )
        .unwrap();
    b.connect_both(r0, r1, TransitionSpec::shared_edge()).unwrap();
    b.connect(
        r0,
        r1,
        TransitionSpec::Link {
            kind: ActionKind::Door,
            takeoff: NavPoint::Two(Vec2::new(3.5, 2.0)),
            landing: NavPoint::Two(Vec2::new(4.5, 2.0)),
            area: 0,
            traversal_cost: 500,
            required_capabilities: 0,
            link_id: 42,
            initial_velocity: Some(NavPoint::Two(Vec2::new(1.0, 2.0))),
            duration_ticks: 10,
            user_tag: 1,
            enabled: true,
        },
    )
    .unwrap();
    let mesh = b.build().unwrap();
    let map = BakedMap {
        mode: mesh.mode(),
        input_hash: [0x5A; 32],
        input_revision: 1,
        algorithm_revision: ALGORITHM_REVISION,
        mesh,
        diagnostics: Vec::new(),
        max_clearance_loss: 0.0,
    };
    encode_navmesh(&map, &AssetLimits::default()).unwrap()
}

fn small_waypoint_bytes() -> Vec<u8> {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, efeengine_navigation::AgentProfile::top_down(0.4));
    let w0 = b.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
    let w1 = b.add_waypoint(NavPoint::Two(Vec2::new(3.0, 0.0)), 0).unwrap();
    b.connect_both(w0, w1, TransitionSpec::waypoint_edge()).unwrap();
    let mesh = b.build().unwrap();
    let map = BakedMap {
        mode: mesh.mode(),
        input_hash: [0x77; 32],
        input_revision: 1,
        algorithm_revision: 0,
        mesh,
        diagnostics: Vec::new(),
        max_clearance_loss: 0.0,
    };
    encode_navmesh(&map, &AssetLimits::default()).unwrap()
}

#[test]
fn every_truncation_and_every_byte_mutation_is_rejected() {
    let valid = small_two_room_bytes();
    let limits = AssetLimits::default();
    assert!(decode_navmesh(&valid, &limits).is_ok());

    // Every single prefix length 0..valid.len() must fail cleanly.
    for len in 0..valid.len() {
        assert!(decode_navmesh(&valid[..len], &limits).is_err(), "truncation at {len} unexpectedly passed");
    }

    // Every byte flipped in several ways must fail cleanly (integrity hash catches all).
    for i in 0..valid.len() {
        for &mutated in &[valid[i] ^ 0x01, valid[i] ^ 0xFF, if valid[i] == 0 { 0x42 } else { 0x00 }] {
            let mut copy = valid.clone();
            copy[i] = mutated;
            assert!(decode_navmesh(&copy, &limits).is_err(), "mutation at byte {i} ({} -> {mutated}) unexpectedly passed", valid[i]);
        }
    }
}

#[test]
fn header_version_flags_reserved_and_hash_checks() {
    let base = small_two_room_bytes();
    let limits = AssetLimits::default();

    // Bad magic
    let mut m = base.clone();
    m[0] = b'X';
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::BadMagic { .. })));

    // Unsupported major (0 and 2)
    for bad_major in [0u16, 2u16] {
        let mut m = base.clone();
        m[4..6].copy_from_slice(&bad_major.to_le_bytes());
        rehash(&mut m);
        assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::UnsupportedVersion { major, .. }) if major == bad_major));
    }

    // Unsupported minor (1)
    let mut m = base.clone();
    m[6..8].copy_from_slice(&1u16.to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::UnsupportedVersion { minor: 1, .. })));

    // Non-zero header flags
    let mut m = base.clone();
    m[8..12].copy_from_slice(&0x0000_0001u32.to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::UnsupportedFlags { flags: 1 })));

    // Invalid mode
    let mut m = base.clone();
    m[12] = 9;
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::InvalidMode { code: 9 })));

    // Out-of-range quantum exponents
    for bad_exp in [-21i8, 1i8, i8::MIN, i8::MAX] {
        let mut m = base.clone();
        m[13] = bad_exp as u8;
        rehash(&mut m);
        assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::InvalidQuantum { .. })));
    }

    // Non-zero reserved0 and reserved1
    let mut m = base.clone();
    m[14] = 1;
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::NonZeroReserved { .. })));
    let mut m = base.clone();
    m[127] = 1;
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::NonZeroReserved { .. })));

    // Unsupported algorithm revision
    let mut m = base.clone();
    m[24..28].copy_from_slice(&(ALGORITHM_REVISION + 1).to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::UnsupportedAlgorithmRevision { .. })));

    // Invalid tile_side_q (> MAX_COORD_Q)
    let mut m = base.clone();
    m[96..100].copy_from_slice(&((1u32 << 28) + 1).to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::InvalidTileSide { .. })));

    // NaN origin
    let mut m = base.clone();
    m[100..104].copy_from_slice(&f32::NAN.to_bits().to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::InvalidFloat { .. })));

    // Source hash mismatch (integrity is valid!)
    assert!(matches!(decode_navmesh_checked(&base, Some([0xEE; 32]), &limits), Err(AssetError::InputHashMismatch { .. })));
    assert!(decode_navmesh_checked(&base, Some([0x5A; 32]), &limits).is_ok());

    // Wrong declared length inside header
    let mut m = base.clone();
    m[16..24].copy_from_slice(&(base.len() as u64 - 8).to_le_bytes());
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::LengthMismatch { .. })));

    // Trailing unreferenced bytes (breaks length + hash)
    let mut m = base.clone();
    m.extend_from_slice(&[0u8; 8]);
    assert!(decode_navmesh(&m, &limits).is_err());
}

#[test]
fn directory_overflows_overlaps_flags_and_huge_counts_rejected_before_alloc() {
    let base = small_two_room_bytes();
    let limits = AssetLimits::default();

    // Huge record_count overflowing count * stride (parse_header + parse_directory must reject immediately).
    let mut m = base.clone();
    let e = dir_entry_offset(&m, TAG_VERT);
    m[e + 4..e + 8].copy_from_slice(&u32::MAX.to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Limit { what: "vertices", .. })));

    // Same count inside record limit, but bogus byte_length (overflow / mismatch).
    let mut m = base.clone();
    let e = dir_entry_offset(&m, TAG_VERT);
    m[e + 24..e + 32].copy_from_slice(&u64::MAX.to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Overflow { .. } | AssetError::InvalidSectionBounds { .. })));

    // Overlapping sections (point EDGE offset onto ACTN offset)
    let mut m = base.clone();
    let actn_off = section_offset(&m, TAG_ACTN) as u64;
    let e = dir_entry_offset(&m, TAG_EDGE);
    m[e + 16..e + 24].copy_from_slice(&actn_off.to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::OverlappingSections { .. })));

    // Unaligned offset
    let mut m = base.clone();
    let e = dir_entry_offset(&m, TAG_PROF);
    let prof_off = section_offset(&m, TAG_PROF) as u64;
    m[e + 16..e + 24].copy_from_slice(&(prof_off + 1).to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::InvalidSectionBounds { .. })));

    // Unsorted directory tags (swap ACTN and EDGE)
    let mut m = base.clone();
    let e0 = HEADER_LEN;
    let e1 = HEADER_LEN + DIR_ENTRY_LEN;
    let copy0 = m[e0..e0 + DIR_ENTRY_LEN].to_vec();
    let copy1 = m[e1..e1 + DIR_ENTRY_LEN].to_vec();
    m[e0..e0 + DIR_ENTRY_LEN].copy_from_slice(&copy1);
    m[e1..e1 + DIR_ENTRY_LEN].copy_from_slice(&copy0);
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::UnsortedOrDuplicateSection { .. })));

    // Duplicate tag
    let mut m = base.clone();
    let copy0 = m[HEADER_LEN..HEADER_LEN + DIR_ENTRY_LEN].to_vec();
    m[HEADER_LEN + DIR_ENTRY_LEN..HEADER_LEN + 2 * DIR_ENTRY_LEN].copy_from_slice(&copy0);
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::UnsortedOrDuplicateSection { .. })));

    // Unsupported section flag bits
    let mut m = base.clone();
    let e = dir_entry_offset(&m, TAG_ACTN);
    m[e + 12..e + 16].copy_from_slice(&0x2u32.to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::UnsupportedSectionFlags { .. })));

    // Optional flag on required section
    let mut m = base.clone();
    let e = dir_entry_offset(&m, TAG_ACTN);
    m[e + 12..e + 16].copy_from_slice(&SECTION_FLAG_OPTIONAL.to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::UnsupportedSectionFlags { .. })));

    // Unknown mandatory section
    let section_count = REQUIRED_TAGS.len() + 1;
    let old_dir_end = HEADER_LEN + REQUIRED_TAGS.len() * DIR_ENTRY_LEN;
    let new_dir_end = HEADER_LEN + section_count * DIR_ENTRY_LEN;
    let delta = (new_dir_end - old_dir_end) as u64;
    let mut m = Vec::new();
    m.extend_from_slice(&base[..HEADER_LEN]);
    for i in 0..REQUIRED_TAGS.len() {
        let off = HEADER_LEN + i * DIR_ENTRY_LEN;
        let mut entry = base[off..off + DIR_ENTRY_LEN].to_vec();
        let old_o = u64::from_le_bytes(entry[16..24].try_into().unwrap());
        entry[16..24].copy_from_slice(&(old_o + delta).to_le_bytes());
        m.extend_from_slice(&entry);
    }
    let body = &base[old_dir_end..];
    let mut unk = [0u8; DIR_ENTRY_LEN];
    unk[0..4].copy_from_slice(b"ZZZZ");
    unk[16..24].copy_from_slice(&(new_dir_end as u64 + body.len() as u64).to_le_bytes());
    m.extend_from_slice(&unk);
    m.extend_from_slice(body);
    m[28..32].copy_from_slice(&(section_count as u32).to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::UnknownMandatorySection { .. })));

    // Non-zero gap/padding bytes
    let mut m = base.clone();
    m.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0]);
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::NonZeroReserved { .. })));

    // Combined memory limit rejects even when individual counts pass.
    let tight_mem = AssetLimits { max_memory_bytes: base.len() as u64 + 16, ..AssetLimits::default() };
    assert!(matches!(decode_navmesh(&base, &tight_mem), Err(AssetError::Limit { what: "memory_bytes", .. })));

    // Tiny max_file_bytes rejected at header parsing without decoding body.
    let tiny_file = AssetLimits { max_file_bytes: 256, ..AssetLimits::default() };
    assert!(matches!(parse_header(&base, &tiny_file), Err(AssetError::Limit { what: "file_bytes", .. })));
}

#[test]
fn corrupted_topology_profile_portal_action_and_tile_rejected() {
    let base = small_two_room_bytes();
    let limits = AssetLimits::default();

    // Invalid area ID (>= 32) on region 0
    let mut m = base.clone();
    let regn = section_offset(&m, TAG_REGN);
    m[regn + 5] = 32;
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Topology(_))));

    // Out-of-range vertex slice on region 0
    let mut m = base.clone();
    let regn = section_offset(&m, TAG_REGN);
    m[regn + 6] = 8;
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Topology(_))));

    // Invalid region bounds
    let mut m = base.clone();
    let regn = section_offset(&m, TAG_REGN);
    let old_max_x = i32::from_le_bytes(m[regn + 44..regn + 48].try_into().unwrap());
    m[regn + 44..regn + 48].copy_from_slice(&(old_max_x + 1).to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Topology(_))));

    // Non-convex / CW polygon (swap vertex 1 and vertex 3 of region 0)
    let mut m = base.clone();
    let vert = section_offset(&m, TAG_VERT);
    let v1 = m[vert + 12..vert + 24].to_vec();
    let v3 = m[vert + 36..vert + 48].to_vec();
    m[vert + 12..vert + 24].copy_from_slice(&v3);
    m[vert + 36..vert + 48].copy_from_slice(&v1);
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Topology(_))));

    // Non-zero Z coordinate in 2D mode
    let mut m = base.clone();
    let vert = section_offset(&m, TAG_VERT);
    m[vert + 8..vert + 12].copy_from_slice(&1i32.to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::InvalidRecord { .. })));

    // Dangling action index on link transition (transition 0 is Link or Portal - find Link!)
    let mut m = base.clone();
    let edge = section_offset(&m, TAG_EDGE);
    let edge_count =
        u32::from_le_bytes(m[dir_entry_offset(&m, TAG_EDGE) + 4..dir_entry_offset(&m, TAG_EDGE) + 8].try_into().unwrap()) as usize;
    let mut patched = false;
    for i in 0..edge_count {
        let off = edge + i * 40;
        if m[off + 8] == 2 {
            // Link
            m[off + 12..off + 16].copy_from_slice(&99u32.to_le_bytes());
            patched = true;
            break;
        }
    }
    assert!(patched);
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Topology(_))));

    // Inconsistent reciprocal portal index
    let mut m = base.clone();
    let prtl = section_offset(&m, TAG_PRTL);
    m[prtl + 4..prtl + 8].copy_from_slice(&99u32.to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Topology(_))));

    // Degenerate zero-width portal (right = left)
    let mut m = base.clone();
    let prtl = section_offset(&m, TAG_PRTL);
    let right = m[prtl + 8..prtl + 20].to_vec();
    m[prtl + 20..prtl + 32].copy_from_slice(&right);
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Topology(_))));

    // Invalid profile (radius = 0)
    let mut m = base.clone();
    let prof = section_offset(&m, TAG_PROF);
    m[prof..prof + 4].copy_from_slice(&0.0f32.to_bits().to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Nav(_))));

    // Non-zero movement_model_revision in PROF
    let mut m = base.clone();
    let prof = section_offset(&m, TAG_PROF);
    m[prof + 32..prof + 36].copy_from_slice(&1u32.to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::UnsupportedVersion { .. })));

    // Non-finite velocity in ACTN
    let mut m = base.clone();
    let actn = section_offset(&m, TAG_ACTN);
    m[actn + 40..actn + 44].copy_from_slice(&f32::INFINITY.to_bits().to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::InvalidFloat { .. })));

    // Non-zero Z velocity in 2D ACTN
    let mut m = base.clone();
    let actn = section_offset(&m, TAG_ACTN);
    m[actn + 48..actn + 52].copy_from_slice(&1.0f32.to_bits().to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::NonZeroReserved { .. })));

    // Exceed max_outgoing_per_region limit
    let tight_deg = AssetLimits { max_outgoing_per_region: 1, ..AssetLimits::default() };
    assert!(matches!(decode_navmesh(&base, &tight_deg), Err(AssetError::Limit { what: "outgoing_per_region", .. })));

    // Exceed max_vertices_per_polygon limit
    let tight_poly = AssetLimits { max_vertices_per_polygon: 3, ..AssetLimits::default() };
    assert!(matches!(decode_navmesh(&base, &tight_poly), Err(AssetError::Limit { what: "vertices_per_polygon", .. })));

    // Self-loop waypoint edge
    let wp = small_waypoint_bytes();
    let mut m = wp.clone();
    let edge = section_offset(&m, TAG_EDGE);
    m[edge + 4..edge + 8].copy_from_slice(&0u32.to_le_bytes()); // to = from = 0
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Topology(_))));

    // Duplicate non-zero link_id on two transitions from same region to same region
    let mut m = base.clone();
    let edge = section_offset(&m, TAG_EDGE);
    let edge_count =
        u32::from_le_bytes(m[dir_entry_offset(&m, TAG_EDGE) + 4..dir_entry_offset(&m, TAG_EDGE) + 8].try_into().unwrap()) as usize;
    for i in 0..edge_count {
        let off = edge + i * 40;
        m[off + 32..off + 40].copy_from_slice(&999u64.to_le_bytes());
    }
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::Topology(_))));

    // Corrupt TILE section (region_count exceeds regions.len())
    let section_count = REQUIRED_TAGS.len() + 1;
    let old_dir_end = HEADER_LEN + REQUIRED_TAGS.len() * DIR_ENTRY_LEN;
    let new_dir_end = HEADER_LEN + section_count * DIR_ENTRY_LEN;
    let delta = (new_dir_end - old_dir_end) as u64;
    let mut entries = Vec::new();
    for i in 0..REQUIRED_TAGS.len() {
        let off = HEADER_LEN + i * DIR_ENTRY_LEN;
        let mut e = base[off..off + DIR_ENTRY_LEN].to_vec();
        let old_o = u64::from_le_bytes(e[16..24].try_into().unwrap());
        e[16..24].copy_from_slice(&(old_o + delta).to_le_bytes());
        entries.push(e);
    }
    let body = &base[old_dir_end..];
    let tile_off = new_dir_end as u64 + body.len() as u64;
    let mut tile_entry = [0u8; DIR_ENTRY_LEN];
    tile_entry[0..4].copy_from_slice(&TAG_TILE);
    tile_entry[4..8].copy_from_slice(&1u32.to_le_bytes());
    tile_entry[8..12].copy_from_slice(&STRIDE_TILE.to_le_bytes());
    tile_entry[12..16].copy_from_slice(&SECTION_FLAG_OPTIONAL.to_le_bytes());
    tile_entry[16..24].copy_from_slice(&tile_off.to_le_bytes());
    tile_entry[24..32].copy_from_slice(&(STRIDE_TILE as u64).to_le_bytes());
    entries.insert(5, tile_entry.to_vec());
    let mut tile_bytes = [0u8; STRIDE_TILE as usize];
    tile_bytes[12..16].copy_from_slice(&5u32.to_le_bytes()); // 5 regions > 2
    let mut m = Vec::new();
    m.extend_from_slice(&base[..HEADER_LEN]);
    for e in entries {
        m.extend_from_slice(&e);
    }
    m.extend_from_slice(body);
    m.extend_from_slice(&tile_bytes);
    m[28..32].copy_from_slice(&(section_count as u32).to_le_bytes());
    rehash(&mut m);
    assert!(matches!(decode_navmesh(&m, &limits), Err(AssetError::InvalidRecord { .. })));

    // 3D mode rejects wrong dimension profile height < 2 * radius
    let mut b3 = NavGraphBuilder::new(NavMode::Ground3D, efeengine_navigation::AgentProfile::ground_default());
    let _ = b3.add_waypoint(NavPoint::Three(Vec3::ZERO), 0).unwrap();
    let mesh3 = b3.build().unwrap();
    let map3 = BakedMap {
        mode: mesh3.mode(),
        input_hash: [0; 32],
        input_revision: 0,
        algorithm_revision: 0,
        mesh: mesh3,
        diagnostics: Vec::new(),
        max_clearance_loss: 0.0,
    };
    let mut m3 = encode_navmesh(&map3, &limits).unwrap();
    let prof3 = section_offset(&m3, TAG_PROF);
    m3[prof3 + 4..prof3 + 8].copy_from_slice(&0.1f32.to_bits().to_le_bytes()); // height 0.1 < 2 * 0.35
    rehash(&mut m3);
    assert!(matches!(decode_navmesh(&m3, &limits), Err(AssetError::Nav(_))));
}

#[test]
fn hostile_header_with_huge_counts_returns_fast_without_oom() {
    let mut buf = vec![0u8; 512];
    buf[0..4].copy_from_slice(b"EFNV");
    buf[4..6].copy_from_slice(&1u16.to_le_bytes());
    buf[6..8].copy_from_slice(&0u16.to_le_bytes());
    buf[12] = 1; // TopDown2D
    buf[13] = (-10i8) as u8;
    buf[28..32].copy_from_slice(&6u32.to_le_bytes());
    let tags = [TAG_ACTN, TAG_EDGE, TAG_PROF, TAG_PRTL, TAG_REGN, TAG_VERT];
    for (i, tag) in tags.iter().enumerate() {
        let base = HEADER_LEN + i * DIR_ENTRY_LEN;
        buf[base..base + 4].copy_from_slice(tag);
        buf[base + 4..base + 8].copy_from_slice(&1_000_000u32.to_le_bytes());
        buf[base + 8..base + 12].copy_from_slice(&56u32.to_le_bytes());
        buf[base + 16..base + 24].copy_from_slice(&320u64.to_le_bytes());
        buf[base + 24..base + 32].copy_from_slice(&(56_000_000u64).to_le_bytes());
    }
    rehash(&mut buf);
    assert!(decode_navmesh(&buf, &AssetLimits::default()).is_err());
}
