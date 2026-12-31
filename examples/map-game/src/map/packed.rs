//! Compact binary encoding for [`MapData`] (version 2).
//!
//! Layout:
//! - Header (16 bytes, uncompressed): `version: u32 LE`, `magic: b"EFMP"`,
//!   `quant_scale: u32 LE`, `raw_len: u32 LE`.
//! - Body: zlib-compressed (`miniz_oxide`) stream of prefix-coded strings,
//!   quantized delta/zigzag-varint border runs, deduplicated vertex pool
//!   references, and delta/zigzag-varint triangle indices.
//!
//! Every length and allocation is bounded before allocating so a truncated,
//! corrupted, or hostile file yields [`MapError`] instead of panicking or OOMing.

use std::collections::HashMap;

use miniz_oxide::deflate::compress_to_vec_zlib;
use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;

use super::format::{Border, Country, Lod, MAP_VERSION, MapData, MapError, NO_PROVINCE, Province};

/// Default quantization grid stored in baked files: `1000` steps per world unit
/// (~10 m at the equator, strictly injective in `f32` across `[-2048, +2048]`).
pub const PACK_SCALE: u32 = 1_000;

const MAGIC: [u8; 4] = *b"EFMP";
const HEADER_LEN: usize = 16;
const ZLIB_LEVEL: u8 = 8;

/// Hard caps guarding against hostile or damaged files.
const MAX_RAW_BYTES: usize = 64 * 1024 * 1024;
const MAX_QUANT_SCALE: u32 = 100_000;
const MAX_COUNTRIES: usize = u16::MAX as usize - 1;
const MAX_PROVINCES: usize = NO_PROVINCE as usize - 1;
const MAX_LODS: usize = 16;
const MAX_STR_LEN: usize = 4096;
const MAX_BORDERS: usize = 1_000_000;
const MAX_VERTS: usize = 4_000_000;
const MAX_INDICES: usize = 12_000_000;

const BORDER_CLOSED: u8 = 1;
const BORDER_FAST_INTERIOR: u8 = 2;
const LOD_CONTIGUOUS_RANGES: u8 = 1;

const OP_CHILD: u8 = 0;
const OP_POP: u8 = 1;
const OP_ROOT: u8 = 2;
const OP_RAW: u8 = 3;

fn decode_err(msg: impl Into<String>) -> MapError {
    MapError::Decode(msg.into())
}

/// Encodes a validated [`MapData`] into the compact version-2 binary format.
pub(crate) fn encode(map: &MapData) -> Result<Vec<u8>, MapError> {
    map.validate()?;
    let scale = PACK_SCALE as f64;
    let mut w = Writer::new();

    // Global metadata.
    w.f32_array4(map.bounds);

    // Countries.
    w.uvarint(map.countries.len() as u64);
    for c in &map.countries {
        w.str(&c.code)?;
        w.str(&c.name)?;
        w.bytes(&c.color);
    }

    // Provinces (sorted by `id`, so prefix-coding shrinks repeated country prefixes).
    w.uvarint(map.provinces.len() as u64);
    let mut prev_id = "";
    for p in &map.provinces {
        w.prefix_str(prev_id, &p.id)?;
        prev_id = &p.id;
        w.str(&p.name)?;
        w.uvarint(p.country as u64);
        w.f32_array2(p.center);
        w.f32_array4(p.bounds);
        w.f32(p.area_km2);
        w.uvarint(p.neighbours.len() as u64);
        let mut prev_nb: i64 = -1;
        for &nb in &p.neighbours {
            let delta = nb as i64 - prev_nb - 1;
            debug_assert!(delta >= 0);
            w.uvarint(delta as u64);
            prev_nb = nb as i64;
        }
    }

    // LODs.
    if map.lods.len() > MAX_LODS {
        return Err(MapError::Invalid("too many LODs".into()));
    }
    w.uvarint(map.lods.len() as u64);
    for lod in &map.lods {
        encode_lod(&mut w, lod, scale)?;
    }

    let raw = w.buf;
    if raw.len() > MAX_RAW_BYTES {
        return Err(MapError::Invalid(format!("uncompressed map exceeds limit ({} bytes)", raw.len())));
    }
    let compressed = compress_to_vec_zlib(&raw, ZLIB_LEVEL);

    let mut out = Vec::with_capacity(HEADER_LEN + compressed.len());
    out.extend_from_slice(&MAP_VERSION.to_le_bytes());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&PACK_SCALE.to_le_bytes());
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&compressed);
    Ok(out)
}

fn encode_lod(w: &mut Writer, lod: &Lod, scale: f64) -> Result<(), MapError> {
    if lod.borders.len() > MAX_BORDERS || lod.positions.len() > MAX_VERTS || lod.indices.len() > MAX_INDICES {
        return Err(MapError::Invalid("LOD exceeds format limits".into()));
    }
    w.f32(lod.error);

    let mut pt_to_uid: HashMap<[i32; 2], u32> = HashMap::new();
    let mut next_uid: u32 = 0;
    let mut last_q = [0_i32, 0_i32];

    let write_tagged = |w: &mut Writer, q: [i32; 2], pt_to_uid: &mut HashMap<[i32; 2], u32>, next_uid: &mut u32, last_q: &mut [i32; 2]| {
        if let Some(&uid) = pt_to_uid.get(&q) {
            w.uvarint(uid as u64 + 1);
        } else {
            w.uvarint(0);
            w.ivarint(q[0] as i64 - (*last_q)[0] as i64);
            w.ivarint(q[1] as i64 - (*last_q)[1] as i64);
            pt_to_uid.insert(q, *next_uid);
            *next_uid += 1;
            *last_q = q;
        }
    };

    // Borders: each border stores its point run once while populating the shared vertex pool.
    w.uvarint(lod.borders.len() as u64);
    for b in &lod.borders {
        let mut qpts: Vec<[i32; 2]> = Vec::with_capacity(b.points.len());
        for &p in &b.points {
            qpts.push(quantize_pt(p, scale)?);
        }
        let closed = qpts.len() >= 2 && qpts.first() == qpts.last();
        let interior = &qpts[1..qpts.len() - 1];

        // Check if every interior point is brand new (no tag byte needed per vertex).
        let first_q = qpts[0];
        let mut fast_interior = true;
        if !interior.is_empty() {
            let mut local_seen = std::collections::HashSet::with_capacity(interior.len() + 1);
            local_seen.insert(first_q);
            for &iq in interior {
                if pt_to_uid.contains_key(&iq) || !local_seen.insert(iq) {
                    fast_interior = false;
                    break;
                }
            }
        }

        let mut flags = 0_u8;
        if closed {
            flags |= BORDER_CLOSED;
        }
        if fast_interior {
            flags |= BORDER_FAST_INTERIOR;
        }

        w.uvarint(b.left as u64);
        w.uvarint(if b.right == NO_PROVINCE { 0 } else { b.right as u64 + 1 });
        w.u8(flags);
        write_tagged(w, first_q, &mut pt_to_uid, &mut next_uid, &mut last_q);
        w.uvarint(interior.len() as u64);
        if fast_interior {
            for &iq in interior {
                w.ivarint(iq[0] as i64 - last_q[0] as i64);
                w.ivarint(iq[1] as i64 - last_q[1] as i64);
                pt_to_uid.insert(iq, next_uid);
                next_uid += 1;
                last_q = iq;
            }
        } else {
            for &iq in interior {
                write_tagged(w, iq, &mut pt_to_uid, &mut next_uid, &mut last_q);
            }
        }
        if !closed {
            write_tagged(w, *qpts.last().unwrap(), &mut pt_to_uid, &mut next_uid, &mut last_q);
        }
    }

    // Extra mesh vertices not appearing on any border (e.g., interior Steiner points).
    let mut pos_uids: Vec<u32> = Vec::with_capacity(lod.positions.len());
    let mut extras: Vec<[i32; 2]> = Vec::new();
    for &p in &lod.positions {
        let q = quantize_pt(p, scale)?;
        if let Some(&uid) = pt_to_uid.get(&q) {
            pos_uids.push(uid);
        } else {
            let uid = next_uid;
            pt_to_uid.insert(q, uid);
            next_uid += 1;
            extras.push(q);
            pos_uids.push(uid);
        }
    }
    w.uvarint(extras.len() as u64);
    for eq in extras {
        w.ivarint(eq[0] as i64 - last_q[0] as i64);
        w.ivarint(eq[1] as i64 - last_q[1] as i64);
        last_q = eq;
    }

    // `lod.positions` as delta-coded references into the deduplicated vertex pool.
    w.uvarint(pos_uids.len() as u64);
    let mut prev_uid: i64 = 0;
    for uid in pos_uids {
        w.ivarint(uid as i64 - prev_uid);
        prev_uid = uid as i64;
    }

    // Province triangle ranges (contiguous partition of `indices` in baked maps).
    let mut cursor = 0_u32;
    let contiguous = lod.ranges.iter().all(|&[s, e]| {
        let ok = s == cursor && e >= s && (e - s) % 3 == 0;
        cursor = e;
        ok
    }) && cursor as usize == lod.indices.len();
    w.u8(if contiguous { LOD_CONTIGUOUS_RANGES } else { 0 });
    if contiguous {
        for &[s, e] in &lod.ranges {
            w.uvarint(((e - s) / 3) as u64);
        }
    } else {
        for &[s, e] in &lod.ranges {
            w.uvarint(s as u64);
            w.uvarint(e as u64);
        }
    }

    // Triangle indices using dual-edge-stack coding (2-bit ops packed 4/byte + separate delta stream).
    w.uvarint(lod.indices.len() as u64);
    let mut op_w = OpWriter::new();
    let mut delta_w = Writer::new();
    let mut prev_idx: i64 = 0;
    let mut edge_stack: Vec<(u32, u32)> = Vec::new();
    let mut edge_rem: HashMap<(u32, u32), u32> = HashMap::new();
    for &[s, e] in &lod.ranges {
        edge_stack.clear();
        edge_rem.clear();
        let slice = &lod.indices[s as usize..e as usize];
        for tri in slice.as_chunks::<3>().0 {
            *edge_rem.entry((tri[0], tri[1])).or_insert(0) += 1;
            *edge_rem.entry((tri[1], tri[2])).or_insert(0) += 1;
            *edge_rem.entry((tri[2], tri[0])).or_insert(0) += 1;
        }
        let dec = |m: &mut HashMap<(u32, u32), u32>, k: (u32, u32)| {
            if let Some(c) = m.get_mut(&k) {
                *c -= 1;
                if *c == 0 {
                    m.remove(&k);
                }
            }
        };
        for tri in slice.as_chunks::<3>().0 {
            let [i0, i1, i2] = *tri;
            let mut emitted = false;
            while let Some(&(eu, ev)) = edge_stack.last() {
                if i0 == eu && i1 == ev {
                    edge_stack.pop();
                    op_w.push(OP_CHILD);
                    delta_w.ivarint(i2 as i64 - eu as i64);
                    edge_stack.push((i0, i2));
                    edge_stack.push((i2, i1));
                    prev_idx = i2 as i64;
                    emitted = true;
                    break;
                }
                if !edge_rem.contains_key(&(eu, ev)) {
                    edge_stack.pop();
                    op_w.push(OP_POP);
                } else {
                    break;
                }
            }
            if !emitted {
                if edge_stack.is_empty() {
                    op_w.push(OP_ROOT);
                    delta_w.ivarint(i0 as i64 - prev_idx);
                    delta_w.ivarint(i1 as i64 - i0 as i64);
                    delta_w.ivarint(i2 as i64 - i1 as i64);
                    edge_stack.push((i0, i2));
                    edge_stack.push((i2, i1));
                    edge_stack.push((i1, i0));
                } else {
                    op_w.push(OP_RAW);
                    delta_w.ivarint(i0 as i64 - prev_idx);
                    delta_w.ivarint(i1 as i64 - i0 as i64);
                    delta_w.ivarint(i2 as i64 - i1 as i64);
                }
                prev_idx = i2 as i64;
            }
            dec(&mut edge_rem, (i0, i1));
            dec(&mut edge_rem, (i1, i2));
            dec(&mut edge_rem, (i2, i0));
        }
    }
    let op_count = op_w.count;
    let op_bytes = op_w.finish();
    w.uvarint(op_count as u64);
    w.bytes(&op_bytes);
    w.uvarint(delta_w.buf.len() as u64);
    w.bytes(&delta_w.buf);
    Ok(())
}

/// Decodes and validates a [`MapData`] from the compact version-2 binary format.
pub(crate) fn decode(bytes: &[u8]) -> Result<MapData, MapError> {
    if bytes.len() < 4 {
        return Err(decode_err("file shorter than version header"));
    }
    let found = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if found != MAP_VERSION {
        return Err(MapError::Version { found });
    }
    if bytes.len() < HEADER_LEN {
        return Err(decode_err("file shorter than header"));
    }
    if bytes[4..8] != MAGIC {
        return Err(decode_err("bad magic bytes"));
    }
    let quant_scale = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if quant_scale == 0 || quant_scale > MAX_QUANT_SCALE {
        return Err(decode_err(format!("invalid quant scale {quant_scale}")));
    }
    let raw_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    if raw_len > MAX_RAW_BYTES {
        return Err(decode_err(format!("uncompressed size {raw_len} exceeds limit")));
    }

    let raw = decompress_to_vec_zlib_with_limit(&bytes[HEADER_LEN..], raw_len).map_err(|e| decode_err(format!("inflate failed: {e:?}")))?;
    if raw.len() != raw_len {
        return Err(decode_err(format!("size mismatch: header says {raw_len}, got {}", raw.len())));
    }

    let scale = quant_scale as f64;
    let mut r = Reader::new(&raw);

    let bounds = r.f32_array4()?;

    let n_countries = r.bounded_count(MAX_COUNTRIES, 5)?;
    let mut countries = Vec::with_capacity(n_countries);
    for _ in 0..n_countries {
        let code = r.str()?;
        let name = r.str()?;
        let col = r.take(3)?;
        countries.push(Country { code, name, color: [col[0], col[1], col[2]] });
    }

    let n_provinces = r.bounded_count(MAX_PROVINCES, 30)?;
    let mut provinces = Vec::with_capacity(n_provinces);
    let mut prev_id = String::new();
    for _ in 0..n_provinces {
        let id = r.prefix_str(&prev_id)?;
        prev_id = id.clone();
        let name = r.str()?;
        let country_u64 = r.uvarint()?;
        if country_u64 >= countries.len() as u64 {
            return Err(MapError::Invalid(format!("{id}: country index {country_u64}")));
        }
        let center = r.f32_array2()?;
        let p_bounds = r.f32_array4()?;
        let area_km2 = r.f32()?;
        let n_nb = r.bounded_count(n_provinces, 1)?;
        let mut neighbours = Vec::with_capacity(n_nb);
        let mut prev_nb: i64 = -1;
        for _ in 0..n_nb {
            let delta = r.uvarint()?;
            let nb = prev_nb.checked_add(1).and_then(|v| v.checked_add(i64::try_from(delta).ok()?));
            let Some(nb) = nb else { return Err(decode_err("neighbour index overflow")) };
            if nb < 0 || nb >= n_provinces as i64 {
                return Err(MapError::Invalid(format!("{id}: neighbour index {nb}")));
            }
            neighbours.push(nb as u16);
            prev_nb = nb;
        }
        provinces.push(Province { id, name, country: country_u64 as u16, center, bounds: p_bounds, area_km2, neighbours });
    }

    let n_lods = r.bounded_count(MAX_LODS, 7)?;
    let mut lods = Vec::with_capacity(n_lods);
    for _ in 0..n_lods {
        lods.push(decode_lod(&mut r, n_provinces, scale)?);
    }

    if r.remaining() != 0 {
        return Err(decode_err(format!("{} trailing bytes in map stream", r.remaining())));
    }

    let map = MapData { bounds, countries, provinces, lods };
    map.validate()?;
    Ok(map)
}

fn decode_lod(r: &mut Reader<'_>, n_provinces: usize, scale: f64) -> Result<Lod, MapError> {
    let error = r.f32()?;
    let n_borders = r.bounded_count(MAX_BORDERS, 5)?;
    let mut borders = Vec::with_capacity(n_borders);
    let mut uniq_pts: Vec<[f32; 2]> = Vec::new();
    let mut last_q = [0_i32, 0_i32];

    let read_tagged = |r: &mut Reader<'_>, uniq_pts: &mut Vec<[f32; 2]>, last_q: &mut [i32; 2]| -> Result<[f32; 2], MapError> {
        let tok = r.uvarint()?;
        if tok == 0 {
            let dx = r.ivarint()?;
            let dy = r.ivarint()?;
            let qx = i32::try_from((*last_q)[0] as i64 + dx).map_err(|_| decode_err("x overflow"))?;
            let qy = i32::try_from((*last_q)[1] as i64 + dy).map_err(|_| decode_err("y overflow"))?;
            *last_q = [qx, qy];
            let pt = dequantize_pt(*last_q, scale);
            if uniq_pts.len() >= MAX_VERTS {
                return Err(decode_err("too many unique vertices"));
            }
            uniq_pts.push(pt);
            Ok(pt)
        } else {
            let uid = tok - 1;
            let &pt = uniq_pts
                .get(usize::try_from(uid).map_err(|_| decode_err("vertex id overflow"))?)
                .ok_or_else(|| decode_err("vertex ref out of range"))?;
            Ok(pt)
        }
    };

    for _ in 0..n_borders {
        let left_u64 = r.uvarint()?;
        if left_u64 >= n_provinces as u64 {
            return Err(MapError::Invalid(format!("border left {left_u64}")));
        }
        let right_enc = r.uvarint()?;
        let right = if right_enc == 0 {
            NO_PROVINCE
        } else {
            let rv = right_enc - 1;
            if rv >= n_provinces as u64 {
                return Err(MapError::Invalid(format!("border right {rv}")));
            }
            rv as u16
        };
        let flags = r.u8()?;
        let closed = (flags & BORDER_CLOSED) != 0;
        let fast_interior = (flags & BORDER_FAST_INTERIOR) != 0;
        if flags & !(BORDER_CLOSED | BORDER_FAST_INTERIOR) != 0 {
            return Err(decode_err(format!("unknown border flags {flags:#x}")));
        }

        let first = read_tagged(r, &mut uniq_pts, &mut last_q)?;
        let min_item = if fast_interior { 2 } else { 1 };
        let interior_len = r.bounded_count(MAX_VERTS, min_item)?;
        let total_pts = interior_len.checked_add(2).ok_or_else(|| decode_err("border length overflow"))?;
        let mut points = Vec::with_capacity(total_pts);
        points.push(first);
        if fast_interior {
            for _ in 0..interior_len {
                let dx = r.ivarint()?;
                let dy = r.ivarint()?;
                let qx = i32::try_from(last_q[0] as i64 + dx).map_err(|_| decode_err("x overflow"))?;
                let qy = i32::try_from(last_q[1] as i64 + dy).map_err(|_| decode_err("y overflow"))?;
                last_q = [qx, qy];
                let pt = dequantize_pt(last_q, scale);
                if uniq_pts.len() >= MAX_VERTS {
                    return Err(decode_err("too many unique vertices"));
                }
                uniq_pts.push(pt);
                points.push(pt);
            }
        } else {
            for _ in 0..interior_len {
                points.push(read_tagged(r, &mut uniq_pts, &mut last_q)?);
            }
        }
        let last = if closed { first } else { read_tagged(r, &mut uniq_pts, &mut last_q)? };
        points.push(last);
        borders.push(Border { left: left_u64 as u16, right, points });
    }

    let n_extras = r.bounded_count(MAX_VERTS.saturating_sub(uniq_pts.len()), 2)?;
    uniq_pts.reserve(n_extras);
    for _ in 0..n_extras {
        let dx = r.ivarint()?;
        let dy = r.ivarint()?;
        let qx = i32::try_from(last_q[0] as i64 + dx).map_err(|_| decode_err("x overflow"))?;
        let qy = i32::try_from(last_q[1] as i64 + dy).map_err(|_| decode_err("y overflow"))?;
        last_q = [qx, qy];
        uniq_pts.push(dequantize_pt(last_q, scale));
    }

    let n_pos = r.bounded_count(MAX_VERTS, 1)?;
    let mut positions = Vec::with_capacity(n_pos);
    let mut prev_uid: i64 = 0;
    for _ in 0..n_pos {
        let delta = r.ivarint()?;
        let uid = prev_uid.checked_add(delta).ok_or_else(|| decode_err("pos uid overflow"))?;
        if uid < 0 || uid >= uniq_pts.len() as i64 {
            return Err(MapError::Invalid(format!("position ref {uid} out of range {}", uniq_pts.len())));
        }
        positions.push(uniq_pts[uid as usize]);
        prev_uid = uid;
    }

    let lod_flags = r.u8()?;
    if lod_flags & !LOD_CONTIGUOUS_RANGES != 0 {
        return Err(decode_err(format!("unknown LOD flags {lod_flags:#x}")));
    }
    let mut ranges = Vec::with_capacity(n_provinces);
    if (lod_flags & LOD_CONTIGUOUS_RANGES) != 0 {
        let mut cursor = 0_u64;
        for _ in 0..n_provinces {
            let tris = r.uvarint()?;
            let len = tris.checked_mul(3).ok_or_else(|| decode_err("range overflow"))?;
            let end = cursor.checked_add(len).ok_or_else(|| decode_err("range end overflow"))?;
            if end > MAX_INDICES as u64 || end > u32::MAX as u64 {
                return Err(MapError::Invalid("triangle range exceeds limits".into()));
            }
            ranges.push([cursor as u32, end as u32]);
            cursor = end;
        }
    } else {
        for _ in 0..n_provinces {
            let s = u32::try_from(r.uvarint()?).map_err(|_| decode_err("range start overflow"))?;
            let e = u32::try_from(r.uvarint()?).map_err(|_| decode_err("range end overflow"))?;
            ranges.push([s, e]);
        }
    }

    let n_indices = r.bounded_count(MAX_INDICES, 0)?;
    if n_indices % 3 != 0 {
        return Err(MapError::Invalid("triangle index count not divisible by 3".into()));
    }
    if ranges.iter().any(|&[s, e]| s > e || e as usize > n_indices || (e - s) % 3 != 0) {
        return Err(MapError::Invalid("triangle range exceeds index count".into()));
    }
    let n_ops = r.bounded_count(MAX_INDICES.saturating_mul(2), 0)?;
    let op_byte_len = n_ops.div_ceil(4);
    let op_bytes = r.take(op_byte_len)?;
    let delta_byte_len = r.bounded_count(MAX_RAW_BYTES, 1)?;
    let delta_bytes = r.take(delta_byte_len)?;

    let mut op_r = OpReader::new(op_bytes, n_ops);
    let mut delta_r = Reader::new(delta_bytes);
    let mut indices = vec![0_u32; n_indices];
    let mut prev_idx: i64 = 0;
    let mut edge_stack: Vec<(u32, u32)> = Vec::new();
    let max_pos = positions.len() as i64;
    let check_idx = |v: i64| -> Result<u32, MapError> {
        if v < 0 || v >= max_pos {
            return Err(MapError::Invalid(format!("triangle index {v} out of range {max_pos}")));
        }
        Ok(v as u32)
    };

    for &[s, e] in &ranges {
        edge_stack.clear();
        let mut out = s as usize;
        let end = e as usize;
        while out < end {
            match op_r.next()? {
                OP_POP => {
                    if edge_stack.pop().is_none() {
                        return Err(decode_err("triangle edge stack underflow"));
                    }
                }
                OP_CHILD => {
                    let Some((eu, ev)) = edge_stack.pop() else {
                        return Err(decode_err("triangle edge stack empty on child"));
                    };
                    let dw = delta_r.ivarint()?;
                    let w = check_idx((eu as i64).checked_add(dw).ok_or_else(|| decode_err("triangle index overflow"))?)?;
                    indices[out] = eu;
                    indices[out + 1] = ev;
                    indices[out + 2] = w;
                    out += 3;
                    if edge_stack.len() >= MAX_INDICES {
                        return Err(decode_err("triangle edge stack overflow"));
                    }
                    edge_stack.push((eu, w));
                    edge_stack.push((w, ev));
                    prev_idx = w as i64;
                }
                OP_ROOT => {
                    let d0 = delta_r.ivarint()?;
                    let d1 = delta_r.ivarint()?;
                    let d2 = delta_r.ivarint()?;
                    let i0 = check_idx(prev_idx.checked_add(d0).ok_or_else(|| decode_err("triangle index overflow"))?)?;
                    let i1 = check_idx((i0 as i64).checked_add(d1).ok_or_else(|| decode_err("triangle index overflow"))?)?;
                    let i2 = check_idx((i1 as i64).checked_add(d2).ok_or_else(|| decode_err("triangle index overflow"))?)?;
                    indices[out] = i0;
                    indices[out + 1] = i1;
                    indices[out + 2] = i2;
                    out += 3;
                    if edge_stack.len() >= MAX_INDICES {
                        return Err(decode_err("triangle edge stack overflow"));
                    }
                    edge_stack.push((i0, i2));
                    edge_stack.push((i2, i1));
                    edge_stack.push((i1, i0));
                    prev_idx = i2 as i64;
                }
                OP_RAW => {
                    let d0 = delta_r.ivarint()?;
                    let d1 = delta_r.ivarint()?;
                    let d2 = delta_r.ivarint()?;
                    let i0 = check_idx(prev_idx.checked_add(d0).ok_or_else(|| decode_err("triangle index overflow"))?)?;
                    let i1 = check_idx((i0 as i64).checked_add(d1).ok_or_else(|| decode_err("triangle index overflow"))?)?;
                    let i2 = check_idx((i1 as i64).checked_add(d2).ok_or_else(|| decode_err("triangle index overflow"))?)?;
                    indices[out] = i0;
                    indices[out + 1] = i1;
                    indices[out + 2] = i2;
                    out += 3;
                    prev_idx = i2 as i64;
                }
                _ => unreachable!(),
            }
        }
    }
    if op_r.remaining() != 0 || delta_r.remaining() != 0 {
        return Err(decode_err("trailing triangle stream bytes"));
    }

    Ok(Lod { error, positions, indices, ranges, borders })
}

struct OpWriter {
    bytes: Vec<u8>,
    count: usize,
}

impl OpWriter {
    fn new() -> Self {
        Self { bytes: Vec::new(), count: 0 }
    }

    #[inline]
    fn push(&mut self, op: u8) {
        let shift = (self.count & 3) * 2;
        if shift == 0 {
            self.bytes.push(op & 3);
        } else {
            *self.bytes.last_mut().unwrap() |= (op & 3) << shift;
        }
        self.count += 1;
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

struct OpReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    total: usize,
}

impl<'a> OpReader<'a> {
    fn new(bytes: &'a [u8], total: usize) -> Self {
        Self { bytes, pos: 0, total }
    }

    #[inline]
    fn remaining(&self) -> usize {
        self.total - self.pos
    }

    #[inline]
    fn next(&mut self) -> Result<u8, MapError> {
        if self.pos >= self.total {
            return Err(decode_err("unexpected end of triangle ops"));
        }
        let byte = self.bytes[self.pos >> 2];
        let shift = (self.pos & 3) * 2;
        self.pos += 1;
        Ok((byte >> shift) & 3)
    }
}

fn quantize_pt(p: [f32; 2], scale: f64) -> Result<[i32; 2], MapError> {
    if !p[0].is_finite() || !p[1].is_finite() {
        return Err(MapError::Invalid("non-finite vertex position".into()));
    }
    let qx = (p[0] as f64 * scale).round();
    let qy = (p[1] as f64 * scale).round();
    if qx < i32::MIN as f64 || qx > i32::MAX as f64 || qy < i32::MIN as f64 || qy > i32::MAX as f64 {
        return Err(MapError::Invalid("vertex position exceeds quantized i32 range".into()));
    }
    Ok([qx as i32, qy as i32])
}

#[inline]
fn dequantize_pt(q: [i32; 2], scale: f64) -> [f32; 2] {
    [(q[0] as f64 / scale) as f32, (q[1] as f64 / scale) as f32]
}

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    #[inline]
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    #[inline]
    fn bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    #[inline]
    fn f32(&mut self, v: f32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn f32_array2(&mut self, v: [f32; 2]) {
        self.f32(v[0]);
        self.f32(v[1]);
    }

    #[inline]
    fn f32_array4(&mut self, v: [f32; 4]) {
        for x in v {
            self.f32(x);
        }
    }

    #[inline]
    fn uvarint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.buf.push((v as u8) | 0x80);
            v >>= 7;
        }
        self.buf.push(v as u8);
    }

    #[inline]
    fn ivarint(&mut self, v: i64) {
        let zz = ((v << 1) ^ (v >> 63)) as u64;
        self.uvarint(zz);
    }

    fn str(&mut self, s: &str) -> Result<(), MapError> {
        if s.len() > MAX_STR_LEN {
            return Err(MapError::Invalid("string exceeds format limit".into()));
        }
        self.uvarint(s.len() as u64);
        self.bytes(s.as_bytes());
        Ok(())
    }

    fn prefix_str(&mut self, prev: &str, s: &str) -> Result<(), MapError> {
        if s.len() > MAX_STR_LEN {
            return Err(MapError::Invalid("string exceeds format limit".into()));
        }
        let prefix = prev.bytes().zip(s.bytes()).take_while(|(a, b)| a == b).count();
        self.uvarint(prefix as u64);
        let tail = &s.as_bytes()[prefix..];
        self.uvarint(tail.len() as u64);
        self.bytes(tail);
        Ok(())
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    #[inline]
    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    #[inline]
    fn take(&mut self, n: usize) -> Result<&'a [u8], MapError> {
        let end = self.pos.checked_add(n).ok_or_else(|| decode_err("read overflow"))?;
        if end > self.buf.len() {
            return Err(decode_err("unexpected end of file"));
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    #[inline]
    fn u8(&mut self) -> Result<u8, MapError> {
        Ok(self.take(1)?[0])
    }

    #[inline]
    fn f32(&mut self) -> Result<f32, MapError> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    fn f32_array2(&mut self) -> Result<[f32; 2], MapError> {
        Ok([self.f32()?, self.f32()?])
    }

    #[inline]
    fn f32_array4(&mut self) -> Result<[f32; 4], MapError> {
        Ok([self.f32()?, self.f32()?, self.f32()?, self.f32()?])
    }

    #[inline]
    fn uvarint(&mut self) -> Result<u64, MapError> {
        let mut out = 0_u64;
        let mut shift = 0_u32;
        loop {
            let byte = self.u8()?;
            let val = (byte & 0x7f) as u64;
            if shift == 63 && val > 1 {
                return Err(decode_err("varint overflow"));
            }
            out |= val << shift;
            if byte < 0x80 {
                return Ok(out);
            }
            shift += 7;
            if shift > 63 {
                return Err(decode_err("varint too long"));
            }
        }
    }

    #[inline]
    fn ivarint(&mut self) -> Result<i64, MapError> {
        let zz = self.uvarint()?;
        Ok(((zz >> 1) as i64) ^ -((zz & 1) as i64))
    }

    fn bounded_count(&mut self, max: usize, min_bytes_each: usize) -> Result<usize, MapError> {
        let raw = self.uvarint()?;
        let n = usize::try_from(raw).map_err(|_| decode_err("count overflow"))?;
        if n > max {
            return Err(decode_err(format!("count {n} exceeds limit {max}")));
        }
        if min_bytes_each > 0 && n > self.remaining() / min_bytes_each {
            return Err(decode_err(format!("count {n} exceeds remaining stream bytes")));
        }
        Ok(n)
    }

    fn str(&mut self) -> Result<String, MapError> {
        let len = self.bounded_count(MAX_STR_LEN, 1)?;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes).map(str::to_owned).map_err(|e| decode_err(format!("invalid UTF-8: {e}")))
    }

    fn prefix_str(&mut self, prev: &str) -> Result<String, MapError> {
        let prefix = self.bounded_count(prev.len(), 0)?;
        let tail_len = self.bounded_count(MAX_STR_LEN.saturating_sub(prefix), 1)?;
        let tail = self.take(tail_len)?;
        let mut bytes = Vec::with_capacity(prefix + tail_len);
        bytes.extend_from_slice(&prev.as_bytes()[..prefix]);
        bytes.extend_from_slice(tail);
        String::from_utf8(bytes).map_err(|e| decode_err(format!("invalid UTF-8 in id: {e}")))
    }
}
