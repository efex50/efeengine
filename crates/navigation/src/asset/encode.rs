//! Checked, canonical little-endian `.efnav` v1.0 encoder.

use crate::asset::format::{
    ACTN_FLAG_HAS_VELOCITY, AssetError, AssetLimits, DIR_ENTRY_LEN, EDGE_FLAG_ENABLED, EFNAV_MAGIC, EFNAV_MAJOR_VERSION,
    EFNAV_MINOR_VERSION, HASH_LEN, HEADER_LEN, INTEGRITY_HASH_OFFSET, PLNK_FLAG_HAS_TAKEOFF_INTERVAL, REQUIRED_TAGS, SECTION_FLAG_OPTIONAL,
    STRIDE_ACTN, STRIDE_EDGE, STRIDE_PLNK, STRIDE_PROF, STRIDE_PRTL, STRIDE_REGN, STRIDE_VERT, TAG_ACTN, TAG_EDGE, TAG_PLNK, TAG_PROF,
    TAG_PRTL, TAG_REGN, TAG_VERT, align_up_8, compute_integrity_hash, mode_to_byte, qpu_to_quantum_exp, region_kind_to_byte,
    transition_kind_to_byte, try_reserve_exact,
};
use crate::bake::input::{action_kind_code, normalize_f32_bits};
use crate::bake::types::{ALGORITHM_REVISION, BakedMap};
use crate::graph::validate::validate_mesh;
use crate::units::{NavPoint, QPoint};

/// Encode a validated [`BakedMap`] into deterministic `.efnav` v1.0 bytes.
///
/// Identical maps produce bit-for-bit identical output. Caller-local `input_revision` and
/// build-time `diagnostics` are intentionally excluded.
pub fn encode_navmesh(map: &BakedMap, limits: &AssetLimits) -> Result<Vec<u8>, AssetError> {
    limits.validate()?;
    let mesh = &map.mesh;
    let mode = mesh.mode();
    if map.mode != mode {
        return Err(AssetError::InvalidRecord { what: "BakedMap.mode disagrees with NavMesh.mode" });
    }
    if map.algorithm_revision > ALGORITHM_REVISION {
        return Err(AssetError::UnsupportedAlgorithmRevision { revision: map.algorithm_revision, max_supported: ALGORITHM_REVISION });
    }
    if !map.max_clearance_loss.is_finite() || map.max_clearance_loss < 0.0 {
        return Err(AssetError::InvalidFloat { what: "max_clearance_loss" });
    }
    mesh.profile().validate(mode)?;
    let q_exp = qpu_to_quantum_exp(mesh.quantizer().quanta_per_unit())?;
    let origin = mesh.quantizer().origin();
    if !origin.is_finite() {
        return Err(AssetError::InvalidFloat { what: "header.origin" });
    }

    // Enforce asset limits before encoding.
    let actn_len = mesh.actions().len();
    let edge_len = mesh.transitions().len();
    let prtl_len = mesh.portals().len();
    let regn_len = mesh.regions().len();
    let vert_len = mesh.vertices().len();
    check_limit("actions", actn_len as u64, limits.max_actions as u64)?;
    check_limit("transitions", edge_len as u64, limits.max_transitions as u64)?;
    check_limit("portals", prtl_len as u64, limits.max_transitions as u64)?;
    check_limit("regions", regn_len as u64, limits.max_regions as u64)?;
    check_limit("vertices", vert_len as u64, limits.max_vertices as u64)?;
    for r in mesh.regions() {
        check_limit("vertices_per_polygon", u64::from(r.vertex_count), limits.max_vertices_per_polygon as u64)?;
        check_limit("outgoing_per_region", u64::from(r.transition_count), limits.max_outgoing_per_region as u64)?;
    }

    // Never emit a structurally invalid mesh.
    validate_mesh(mesh)?;

    let plnk_indices: Vec<usize> = mesh
        .actions()
        .iter()
        .enumerate()
        .filter_map(|(i, a)| if a.support_id != 0 || a.takeoff_interval.is_some() { Some(i) } else { None })
        .collect();
    let has_plnk = !plnk_indices.is_empty();
    let mut specs: Vec<([u8; 4], usize, u32, u32)> = vec![(TAG_ACTN, actn_len, STRIDE_ACTN, 0), (TAG_EDGE, edge_len, STRIDE_EDGE, 0)];
    if has_plnk {
        specs.push((TAG_PLNK, plnk_indices.len(), STRIDE_PLNK, SECTION_FLAG_OPTIONAL));
    }
    specs.extend([
        (TAG_PROF, 1, STRIDE_PROF, 0),
        (TAG_PRTL, prtl_len, STRIDE_PRTL, 0),
        (TAG_REGN, regn_len, STRIDE_REGN, 0),
        (TAG_VERT, vert_len, STRIDE_VERT, 0),
    ]);
    let _ = REQUIRED_TAGS;
    let section_count = specs.len();
    let dir_bytes = (section_count as u64).checked_mul(DIR_ENTRY_LEN as u64).ok_or(AssetError::Overflow { what: "directory size" })?;
    let dir_end = (HEADER_LEN as u64).checked_add(dir_bytes).ok_or(AssetError::Overflow { what: "directory end" })?;
    let mut cursor = align_up_8(dir_end).ok_or(AssetError::Overflow { what: "data start alignment" })?;

    let mut offsets = vec![0u64; section_count];
    let mut lengths = vec![0u64; section_count];
    for (i, &(_, count, stride, _)) in specs.iter().enumerate() {
        let count_u32 = u32::try_from(count).map_err(|_| AssetError::Overflow { what: "section record_count" })?;
        let byte_len = u64::from(count_u32).checked_mul(u64::from(stride)).ok_or(AssetError::Overflow { what: "section byte_length" })?;
        offsets[i] = cursor;
        lengths[i] = byte_len;
        cursor = cursor.checked_add(byte_len).ok_or(AssetError::Overflow { what: "section end" })?;
        cursor = align_up_8(cursor).ok_or(AssetError::Overflow { what: "section padding" })?;
    }
    let off_prof = if has_plnk { 3 } else { 2 };
    let off_prtl = off_prof + 1;
    let off_regn = off_prof + 2;
    let off_vert = off_prof + 3;

    let file_len = cursor;
    check_limit("file_bytes", file_len, limits.max_file_bytes)?;
    let total_usize = usize::try_from(file_len).map_err(|_| AssetError::Overflow { what: "file buffer size" })?;

    let mut out = Vec::new();
    try_reserve_exact(&mut out, total_usize, "encode output")?;

    // 1. Header (128 bytes; integrity hash field zeroed until computed at the end).
    out.extend_from_slice(&EFNAV_MAGIC);
    out.extend_from_slice(&EFNAV_MAJOR_VERSION.to_le_bytes());
    out.extend_from_slice(&EFNAV_MINOR_VERSION.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // flags
    out.push(mode_to_byte(mode));
    out.push(q_exp as u8);
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved0
    out.extend_from_slice(&file_len.to_le_bytes());
    out.extend_from_slice(&map.algorithm_revision.to_le_bytes());
    out.extend_from_slice(&(section_count as u32).to_le_bytes());
    out.extend_from_slice(&map.input_hash);
    out.extend_from_slice(&[0u8; HASH_LEN]); // integrity_hash placeholder
    out.extend_from_slice(&0u32.to_le_bytes()); // tile_side_q (untiled in v1.0)
    out.extend_from_slice(&normalize_f32_bits(origin.x).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(origin.y).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(origin.z).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // reserved1
    debug_assert_eq!(out.len(), HEADER_LEN);

    // 2. Section directory (sorted strictly ascending by tag).
    for (i, &(tag, count, stride, flags)) in specs.iter().enumerate() {
        out.extend_from_slice(&tag);
        out.extend_from_slice(&(count as u32).to_le_bytes());
        out.extend_from_slice(&stride.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&offsets[i].to_le_bytes());
        out.extend_from_slice(&lengths[i].to_le_bytes());
    }
    pad_to_align_8(&mut out);

    // 3. ACTN
    debug_assert_eq!(out.len() as u64, offsets[0]);
    for a in mesh.actions() {
        out.push(action_kind_code(a.kind));
        let (flags, vel_bits) = match a.initial_velocity {
            None => (0u8, [0u32; 3]),
            Some(NavPoint::Two(v)) => {
                if !mode.is_2d() || !v.is_finite() {
                    return Err(AssetError::InvalidRecord { what: "ACTN.initial_velocity" });
                }
                (ACTN_FLAG_HAS_VELOCITY, [normalize_f32_bits(v.x), normalize_f32_bits(v.y), 0])
            }
            Some(NavPoint::Three(v)) => {
                if !mode.is_3d() || !v.is_finite() {
                    return Err(AssetError::InvalidRecord { what: "ACTN.initial_velocity" });
                }
                (ACTN_FLAG_HAS_VELOCITY, [normalize_f32_bits(v.x), normalize_f32_bits(v.y), normalize_f32_bits(v.z)])
            }
        };
        out.push(flags);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&a.duration_ticks.to_le_bytes());
        out.extend_from_slice(&a.link_id.to_le_bytes());
        push_qpoint(&mut out, a.takeoff);
        push_qpoint(&mut out, a.landing);
        for bits in vel_bits {
            out.extend_from_slice(&bits.to_le_bytes());
        }
        out.extend_from_slice(&a.user_tag.to_le_bytes());
    }
    pad_to_align_8(&mut out);

    // 4. EDGE
    debug_assert_eq!(out.len() as u64, offsets[1]);
    for t in mesh.transitions() {
        out.extend_from_slice(&t.from.to_le_bytes());
        out.extend_from_slice(&t.to.to_le_bytes());
        out.push(transition_kind_to_byte(t.kind));
        out.push(t.area);
        out.push(if t.enabled { EDGE_FLAG_ENABLED } else { 0 });
        out.push(0); // reserved
        out.extend_from_slice(&t.portal_or_action.to_le_bytes());
        out.extend_from_slice(&t.required_capabilities.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved2
        out.extend_from_slice(&t.traversal_cost.to_le_bytes());
        out.extend_from_slice(&t.link_id.to_le_bytes());
    }
    pad_to_align_8(&mut out);

    // 4b. Optional PLNK (platformer action support_id and takeoff_interval metadata)
    if has_plnk {
        debug_assert_eq!(out.len() as u64, offsets[2]);
        for &a_idx in &plnk_indices {
            let a = &mesh.actions()[a_idx];
            out.extend_from_slice(&(a_idx as u32).to_le_bytes());
            let (flags, t_min, t_max) = match a.takeoff_interval {
                None => (0u8, QPoint::default(), QPoint::default()),
                Some((mn, mx)) => (PLNK_FLAG_HAS_TAKEOFF_INTERVAL, mn, mx),
            };
            out.push(flags);
            out.extend_from_slice(&[0u8; 3]); // reserved
            out.extend_from_slice(&a.support_id.to_le_bytes());
            push_qpoint(&mut out, t_min);
            push_qpoint(&mut out, t_max);
        }
        pad_to_align_8(&mut out);
    }

    // 5. PROF
    debug_assert_eq!(out.len() as u64, offsets[off_prof]);
    let p = mesh.profile();
    out.extend_from_slice(&normalize_f32_bits(p.radius).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(p.height).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(p.max_step).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(p.min_step_width).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(p.max_slope_radians).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(p.max_drop).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(p.skin).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(map.max_clearance_loss).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // movement_model_revision
    out.extend_from_slice(&[0u8; 12]); // reserved
    pad_to_align_8(&mut out);

    // 6. PRTL
    debug_assert_eq!(out.len() as u64, offsets[off_prtl]);
    for portal in mesh.portals() {
        out.push(portal.edge_index);
        out.extend_from_slice(&[0u8; 3]);
        out.extend_from_slice(&portal.reciprocal.to_le_bytes());
        push_qpoint(&mut out, portal.right);
        push_qpoint(&mut out, portal.left);
    }
    pad_to_align_8(&mut out);

    // 7. REGN
    debug_assert_eq!(out.len() as u64, offsets[off_regn]);
    let mut v_cursor = 0u32;
    let mut t_cursor = 0u32;
    for r in mesh.regions() {
        if r.vertex_start != v_cursor || r.transition_start != t_cursor {
            return Err(AssetError::InvalidRecord { what: "REGN slices are not contiguous" });
        }
        v_cursor = v_cursor.checked_add(u32::from(r.vertex_count)).ok_or(AssetError::Overflow { what: "REGN vertex cursor" })?;
        t_cursor = t_cursor.checked_add(r.transition_count).ok_or(AssetError::Overflow { what: "REGN transition cursor" })?;
        out.extend_from_slice(&r.tile.to_le_bytes());
        out.push(region_kind_to_byte(r.kind));
        out.push(r.area);
        out.push(r.vertex_count);
        out.push(0); // reserved
        out.extend_from_slice(&r.vertex_start.to_le_bytes());
        out.extend_from_slice(&r.transition_start.to_le_bytes());
        out.extend_from_slice(&r.transition_count.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved2
        out.extend_from_slice(&r.support.to_le_bytes());
        push_qpoint(&mut out, r.bounds.min);
        push_qpoint(&mut out, r.bounds.max);
    }
    if v_cursor as usize != vert_len || t_cursor as usize != edge_len {
        return Err(AssetError::InvalidRecord { what: "REGN slices do not cover all vertices/transitions" });
    }
    pad_to_align_8(&mut out);

    // 8. VERT
    debug_assert_eq!(out.len() as u64, offsets[off_vert]);
    for &v in mesh.vertices() {
        if mode.is_2d() && v.z != 0 {
            return Err(AssetError::InvalidRecord { what: "VERT.z must be 0 in 2D mode" });
        }
        push_qpoint(&mut out, v);
    }
    pad_to_align_8(&mut out);

    debug_assert_eq!(out.len() as u64, file_len);
    let digest = compute_integrity_hash(&out);
    out[INTEGRITY_HASH_OFFSET..INTEGRITY_HASH_OFFSET + HASH_LEN].copy_from_slice(&digest);
    Ok(out)
}

fn push_qpoint(out: &mut Vec<u8>, p: QPoint) {
    out.extend_from_slice(&p.x.to_le_bytes());
    out.extend_from_slice(&p.y.to_le_bytes());
    out.extend_from_slice(&p.z.to_le_bytes());
}

fn pad_to_align_8(out: &mut Vec<u8>) {
    let rem = out.len() % 8;
    if rem != 0 {
        out.extend(std::iter::repeat_n(0u8, 8 - rem));
    }
}

const fn check_limit(what: &'static str, value: u64, limit: u64) -> Result<(), AssetError> {
    if value > limit { Err(AssetError::Limit { what, value, limit }) } else { Ok(()) }
}
