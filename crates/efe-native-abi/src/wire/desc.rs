//! Canonical little-endian binary encoding and decoding for ABI v1 module descriptors.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::codec::{Reader, WireError, Writer, malformed, read_u32_at, read_u64_at, too_large};
use crate::descriptor::{NativeDescriptor, validate_schema};
use crate::types::{ApiType, FieldDesc, FunctionDesc, LayoutDesc, ParamDesc, Prim, compute_layout_hash, compute_signature_hash};
use crate::{
    ABI_VERSION, DESCRIPTOR_MAGIC_U32, FIELD_ENTRY_SIZE, FN_ENTRY_SIZE, LAYOUT_ENTRY_SIZE, MAX_DESCRIPTOR_BYTES, MAX_FIELDS, MAX_FUNCTIONS,
    MAX_LAYOUTS, MAX_PARAMS, MODULE_FLAG_KNOWN_MASK, MODULE_HEADER_SIZE, PARAM_ENTRY_SIZE,
};

fn append_str(strings: &mut Vec<u8>, base: usize, s: &str) -> Result<(u32, u32), WireError> {
    let rel = strings.len();
    let offset = base.checked_add(rel).ok_or_else(|| WireError::TooLarge(String::from("descriptor offset overflow")))?;
    let offset = u32::try_from(offset).map_err(|_| WireError::TooLarge(String::from("descriptor offset exceeds u32")))?;
    let len = u32::try_from(s.len()).map_err(|_| WireError::TooLarge(String::from("string length exceeds u32")))?;
    strings.extend_from_slice(s.as_bytes());
    Ok((offset, len))
}

/// Encodes `desc`'s schema (excluding `platforms`) into the canonical ABI v1 binary format.
///
/// Layouts are emitted sorted by name (with fields sorted by offset) and functions sorted by id,
/// so equivalent Rust and C descriptors produce identical byte streams.
pub fn encode_descriptor(desc: &NativeDescriptor) -> Result<Vec<u8>, WireError> {
    validate_schema(desc)?;

    let mut layouts: Vec<LayoutDesc> = desc.layouts.clone();
    layouts.sort_by(|a, b| a.name.cmp(&b.name));
    for lay in &mut layouts {
        lay.fields.sort_by_key(|f| (f.offset, f.name.clone()));
        lay.layout_hash = compute_layout_hash(lay);
    }

    let mut funcs: Vec<FunctionDesc> = desc.functions.clone();
    funcs.sort_by_key(|f| f.id);
    for func in &mut funcs {
        let sig = compute_signature_hash(func, &layouts)
            .ok_or_else(|| WireError::Malformed(format!("function `{}` references an unknown layout", func.name)))?;
        func.signature_hash = sig;
    }

    // Compute exact aligned section offsets so string offsets are known in one pass.
    let fn_count = funcs.len();
    let lay_count = layouts.len();
    let total_fields: usize = layouts
        .iter()
        .try_fold(0usize, |acc, l| acc.checked_add(l.fields.len()))
        .ok_or_else(|| WireError::TooLarge(String::from("field count overflow")))?;
    let total_params: usize = funcs
        .iter()
        .try_fold(0usize, |acc, f| acc.checked_add(f.params.len()).and_then(|n| n.checked_add(f.results.len())))
        .ok_or_else(|| WireError::TooLarge(String::from("param count overflow")))?;

    let mut cursor = MODULE_HEADER_SIZE;
    // Align functions table to 8 bytes (MODULE_HEADER_SIZE == 48, already divisible by 8).
    cursor = align_up(cursor, 8)?;
    let functions_offset = cursor;
    cursor = cursor
        .checked_add(fn_count.checked_mul(FN_ENTRY_SIZE).ok_or_else(|| WireError::TooLarge(String::from("functions overflow")))?)
        .ok_or_else(|| WireError::TooLarge(String::from("functions overflow")))?;

    cursor = align_up(cursor, 8)?;
    let layouts_offset = cursor;
    cursor = cursor
        .checked_add(lay_count.checked_mul(LAYOUT_ENTRY_SIZE).ok_or_else(|| WireError::TooLarge(String::from("layouts overflow")))?)
        .ok_or_else(|| WireError::TooLarge(String::from("layouts overflow")))?;

    cursor = align_up(cursor, 4)?;
    let params_base = cursor;
    cursor = cursor
        .checked_add(total_params.checked_mul(PARAM_ENTRY_SIZE).ok_or_else(|| WireError::TooLarge(String::from("params overflow")))?)
        .ok_or_else(|| WireError::TooLarge(String::from("params overflow")))?;

    cursor = align_up(cursor, 4)?;
    let fields_base = cursor;
    cursor = cursor
        .checked_add(total_fields.checked_mul(FIELD_ENTRY_SIZE).ok_or_else(|| WireError::TooLarge(String::from("fields overflow")))?)
        .ok_or_else(|| WireError::TooLarge(String::from("fields overflow")))?;

    let strings_base = cursor;
    let mut strings = Vec::new();
    let (id_offset, id_len) = append_str(&mut strings, strings_base, &desc.id)?;
    let (version_offset, version_len) = append_str(&mut strings, strings_base, &desc.version)?;

    let mut lay_entries = Vec::with_capacity(lay_count);
    let mut field_entries = Vec::with_capacity(total_fields);
    let mut field_cursor = fields_base;
    for lay in &layouts {
        let (name_offset, name_len) = append_str(&mut strings, strings_base, &lay.name)?;
        let f_off = if lay.fields.is_empty() {
            0
        } else {
            u32::try_from(field_cursor).map_err(|_| WireError::TooLarge(String::from("fields offset overflow")))?
        };
        for f in &lay.fields {
            let (fn_off, fn_len) = append_str(&mut strings, strings_base, &f.name)?;
            field_entries.push((fn_off, fn_len, f.offset, u32::from(f.ty.tag()), f.count));
            field_cursor =
                field_cursor.checked_add(FIELD_ENTRY_SIZE).ok_or_else(|| WireError::TooLarge(String::from("fields offset overflow")))?;
        }
        lay_entries.push((
            name_offset,
            name_len,
            lay.size,
            lay.align,
            f_off,
            u32::try_from(lay.fields.len()).map_err(|_| WireError::TooLarge(String::from("field count overflow")))?,
            lay.layout_hash,
        ));
    }

    let mut fn_entries = Vec::with_capacity(fn_count);
    let mut param_entries = Vec::with_capacity(total_params);
    let mut param_cursor = params_base;
    for func in &funcs {
        let (name_offset, name_len) = append_str(&mut strings, strings_base, &func.name)?;
        let (doc_offset, doc_len) = append_str(&mut strings, strings_base, &func.doc)?;
        let p_off = if func.params.is_empty() {
            0
        } else {
            u32::try_from(param_cursor).map_err(|_| WireError::TooLarge(String::from("params offset overflow")))?
        };
        for p in &func.params {
            let (pn_off, pn_len) = append_str(&mut strings, strings_base, &p.name)?;
            let (sn_off, sn_len) = match &p.ty {
                ApiType::Struct(s) => append_str(&mut strings, strings_base, s)?,
                ApiType::I32
                | ApiType::I64
                | ApiType::F32
                | ApiType::F64
                | ApiType::Bool
                | ApiType::Entity
                | ApiType::Str
                | ApiType::Bytes => (0, 0),
            };
            param_entries.push((pn_off, pn_len, u32::from(p.ty.tag()), sn_off, sn_len));
            param_cursor =
                param_cursor.checked_add(PARAM_ENTRY_SIZE).ok_or_else(|| WireError::TooLarge(String::from("params offset overflow")))?;
        }
        let r_off = if func.results.is_empty() {
            0
        } else {
            u32::try_from(param_cursor).map_err(|_| WireError::TooLarge(String::from("results offset overflow")))?
        };
        for r in &func.results {
            let (rn_off, rn_len) = append_str(&mut strings, strings_base, &r.name)?;
            param_entries.push((rn_off, rn_len, u32::from(r.ty.tag()), 0, 0));
            param_cursor =
                param_cursor.checked_add(PARAM_ENTRY_SIZE).ok_or_else(|| WireError::TooLarge(String::from("results offset overflow")))?;
        }
        fn_entries.push((
            func.id,
            name_offset,
            name_len,
            doc_offset,
            doc_len,
            p_off,
            u32::try_from(func.params.len()).map_err(|_| WireError::TooLarge(String::from("param count overflow")))?,
            r_off,
            u32::try_from(func.results.len()).map_err(|_| WireError::TooLarge(String::from("result count overflow")))?,
            func.flags,
            func.signature_hash,
        ));
    }

    let total_size =
        strings_base.checked_add(strings.len()).ok_or_else(|| WireError::TooLarge(String::from("descriptor size overflow")))?;
    let total_u32 = u32::try_from(total_size).map_err(|_| WireError::TooLarge(String::from("descriptor size exceeds u32")))?;
    if total_u32 > MAX_DESCRIPTOR_BYTES {
        return too_large(format!("encoded descriptor is {total_u32} bytes (max {MAX_DESCRIPTOR_BYTES})"));
    }

    let mut w = Writer::new();
    w.buf.reserve(total_size);
    // EfeNativeModule
    w.u32(DESCRIPTOR_MAGIC_U32);
    w.u32(desc.abi);
    w.u32(total_u32);
    w.u32(u32::try_from(fn_count).map_err(|_| WireError::TooLarge(String::from("function count overflow")))?);
    w.u32(u32::try_from(lay_count).map_err(|_| WireError::TooLarge(String::from("layout count overflow")))?);
    w.u32(desc.flags);
    w.u32(id_offset);
    w.u32(id_len);
    w.u32(version_offset);
    w.u32(version_len);
    w.u32(if fn_count == 0 {
        0
    } else {
        u32::try_from(functions_offset).map_err(|_| WireError::TooLarge(String::from("functions offset overflow")))?
    });
    w.u32(if lay_count == 0 {
        0
    } else {
        u32::try_from(layouts_offset).map_err(|_| WireError::TooLarge(String::from("layouts offset overflow")))?
    });

    w.align_to(8);
    for (id, no, nl, doff, dlen, po, pc, ro, rc, flags, sig) in fn_entries {
        w.u32(id);
        w.u32(no);
        w.u32(nl);
        w.u32(doff);
        w.u32(dlen);
        w.u32(po);
        w.u32(pc);
        w.u32(ro);
        w.u32(rc);
        w.u32(flags);
        w.u64(sig);
    }

    w.align_to(8);
    for (no, nl, size, align, fo, fc, lhash) in lay_entries {
        w.u32(no);
        w.u32(nl);
        w.u32(size);
        w.u32(align);
        w.u32(fo);
        w.u32(fc);
        w.u64(lhash);
    }

    w.align_to(4);
    for (no, nl, tag, so, sl) in param_entries {
        w.u32(no);
        w.u32(nl);
        w.u32(tag);
        w.u32(so);
        w.u32(sl);
        w.u32(0);
    }

    w.align_to(4);
    for (no, nl, off, ptag, count) in field_entries {
        w.u32(no);
        w.u32(nl);
        w.u32(off);
        w.u32(ptag);
        w.u32(count);
        w.u32(0);
    }

    w.bytes(&strings);
    Ok(w.buf)
}

fn align_up(v: usize, align: usize) -> Result<usize, WireError> {
    v.checked_next_multiple_of(align).ok_or_else(|| WireError::TooLarge(String::from("alignment overflow")))
}

fn decode_param(r: &Reader<'_>, base: usize, index: usize, what: &str) -> Result<ParamDesc, WireError> {
    let at = base
        .checked_add(index.checked_mul(PARAM_ENTRY_SIZE).ok_or_else(|| WireError::Malformed(format!("{what}: offset overflow")))?)
        .ok_or_else(|| WireError::Malformed(format!("{what}: offset overflow")))?;
    let name_offset = read_u32_at(r.buf, at, what)?;
    let name_len = read_u32_at(r.buf, at.saturating_add(4), what)?;
    let ty_tag = read_u32_at(r.buf, at.saturating_add(8), what)?;
    let struct_off = read_u32_at(r.buf, at.saturating_add(12), what)?;
    let struct_len = read_u32_at(r.buf, at.saturating_add(16), what)?;
    let reserved = read_u32_at(r.buf, at.saturating_add(20), what)?;
    if reserved != 0 {
        return malformed(format!("{what}: reserved field must be 0, found {reserved}"));
    }
    let name = r.str_at(name_offset, name_len, what)?;
    let ty = match ty_tag {
        0 => ApiType::I32,
        1 => ApiType::I64,
        2 => ApiType::F32,
        3 => ApiType::F64,
        4 => ApiType::Bool,
        5 => ApiType::Entity,
        6 => ApiType::Str,
        7 => ApiType::Bytes,
        8 => ApiType::Struct(r.str_at(struct_off, struct_len, what)?),
        other => return malformed(format!("{what}: unknown type tag {other}")),
    };
    if ty_tag != 8 && (struct_off != 0 || struct_len != 0) {
        return malformed(format!("{what}: non-struct parameter must have zero struct_name offset/length"));
    }
    Ok(ParamDesc { name, ty })
}

/// Decodes and strictly validates an ABI v1 binary descriptor.
///
/// The returned [`NativeDescriptor`] has an empty `platforms` list (platform locations and library
/// hashes live in the declarative JSON sidecar).
pub fn decode_descriptor(bytes: &[u8]) -> Result<NativeDescriptor, WireError> {
    if bytes.len() < MODULE_HEADER_SIZE {
        return malformed(format!("descriptor too short: {} bytes (need at least {MODULE_HEADER_SIZE})", bytes.len()));
    }
    let total_u32 = u32::try_from(bytes.len()).map_err(|_| WireError::TooLarge(String::from("descriptor exceeds u32")))?;
    if total_u32 > MAX_DESCRIPTOR_BYTES {
        return too_large(format!("descriptor is {total_u32} bytes (max {MAX_DESCRIPTOR_BYTES})"));
    }
    let r = Reader::new(bytes);
    let magic = read_u32_at(bytes, 0, "magic")?;
    if magic != DESCRIPTOR_MAGIC_U32 {
        return malformed(format!("bad descriptor magic: 0x{magic:08x} (expected 0x{DESCRIPTOR_MAGIC_U32:08x})"));
    }
    let abi_version = read_u32_at(bytes, 4, "abi_version")?;
    if abi_version != ABI_VERSION {
        return Err(WireError::VersionMismatch { found: abi_version, expected: ABI_VERSION });
    }
    let descriptor_size = read_u32_at(bytes, 8, "descriptor_size")?;
    if descriptor_size != total_u32 {
        return malformed(format!("descriptor_size mismatch: header says {descriptor_size}, buffer has {total_u32}"));
    }
    let function_count = read_u32_at(bytes, 12, "function_count")?;
    let layout_count = read_u32_at(bytes, 16, "layout_count")?;
    let flags = read_u32_at(bytes, 20, "flags")?;
    let id_offset = read_u32_at(bytes, 24, "id_offset")?;
    let id_len = read_u32_at(bytes, 28, "id_len")?;
    let version_offset = read_u32_at(bytes, 32, "version_offset")?;
    let version_len = read_u32_at(bytes, 36, "version_len")?;
    let functions_offset = read_u32_at(bytes, 40, "functions_offset")?;
    let layouts_offset = read_u32_at(bytes, 44, "layouts_offset")?;

    if flags & !MODULE_FLAG_KNOWN_MASK != 0 {
        return malformed(format!("unknown module flags: 0x{flags:x}"));
    }
    if function_count > MAX_FUNCTIONS {
        return too_large(format!("function_count {function_count} exceeds max {MAX_FUNCTIONS}"));
    }
    let lay_count_usize = usize::try_from(layout_count).map_err(|_| WireError::TooLarge(String::from("layout_count overflow")))?;
    if lay_count_usize > MAX_LAYOUTS {
        return too_large(format!("layout_count {layout_count} exceeds max {MAX_LAYOUTS}"));
    }

    let id = r.str_at(id_offset, id_len, "module id")?;
    let version = r.str_at(version_offset, version_len, "module version")?;

    let mut layouts = Vec::with_capacity(lay_count_usize);
    if layout_count > 0 {
        if layouts_offset % 8 != 0 {
            return malformed(format!("layouts_offset {layouts_offset} is not 8-byte aligned"));
        }
        let lay_bytes = layout_count
            .checked_mul(u32::try_from(LAYOUT_ENTRY_SIZE).unwrap_or(u32::MAX))
            .ok_or_else(|| WireError::Malformed(String::from("layouts size overflow")))?;
        let _ = r.slice_at(layouts_offset, lay_bytes)?;
        let lay_base = usize::try_from(layouts_offset).map_err(|_| WireError::Malformed(String::from("layouts offset overflow")))?;
        for i in 0..lay_count_usize {
            let at = lay_base.saturating_add(i.saturating_mul(LAYOUT_ENTRY_SIZE));
            let name_off = read_u32_at(bytes, at, "layout.name_offset")?;
            let name_len = read_u32_at(bytes, at.saturating_add(4), "layout.name_len")?;
            let size = read_u32_at(bytes, at.saturating_add(8), "layout.size")?;
            let align = read_u32_at(bytes, at.saturating_add(12), "layout.align")?;
            let fields_off = read_u32_at(bytes, at.saturating_add(16), "layout.fields_offset")?;
            let field_count = read_u32_at(bytes, at.saturating_add(20), "layout.field_count")?;
            let layout_hash = read_u64_at(bytes, at.saturating_add(24), "layout.layout_hash")?;
            let name = r.str_at(name_off, name_len, "layout name")?;
            let fc_usize = usize::try_from(field_count).map_err(|_| WireError::TooLarge(String::from("field_count overflow")))?;
            if fc_usize > MAX_FIELDS {
                return too_large(format!("layout `{name}` has {fc_usize} fields (max {MAX_FIELDS})"));
            }
            let mut fields = Vec::with_capacity(fc_usize);
            if field_count > 0 {
                if fields_off % 4 != 0 {
                    return malformed(format!("layout `{name}` fields_offset {fields_off} is not 4-byte aligned"));
                }
                let fb = field_count
                    .checked_mul(u32::try_from(FIELD_ENTRY_SIZE).unwrap_or(u32::MAX))
                    .ok_or_else(|| WireError::Malformed(String::from("fields size overflow")))?;
                let _ = r.slice_at(fields_off, fb)?;
                let fbase = usize::try_from(fields_off).map_err(|_| WireError::Malformed(String::from("fields offset overflow")))?;
                for j in 0..fc_usize {
                    let fat = fbase.saturating_add(j.saturating_mul(FIELD_ENTRY_SIZE));
                    let fno = read_u32_at(bytes, fat, "field.name_offset")?;
                    let fnl = read_u32_at(bytes, fat.saturating_add(4), "field.name_len")?;
                    let offset = read_u32_at(bytes, fat.saturating_add(8), "field.offset")?;
                    let prim_tag = read_u32_at(bytes, fat.saturating_add(12), "field.prim_tag")?;
                    let count = read_u32_at(bytes, fat.saturating_add(16), "field.count")?;
                    let reserved = read_u32_at(bytes, fat.saturating_add(20), "field.reserved")?;
                    if reserved != 0 {
                        return malformed(format!("layout `{name}` field {j}: reserved field must be 0"));
                    }
                    let tag_u8 = u8::try_from(prim_tag).map_err(|_| WireError::Malformed(format!("unknown primitive tag {prim_tag}")))?;
                    let ty = Prim::from_tag(tag_u8).ok_or_else(|| WireError::Malformed(format!("unknown primitive tag {prim_tag}")))?;
                    let fname = r.str_at(fno, fnl, "field name")?;
                    fields.push(FieldDesc { name: fname, offset, ty, count });
                }
            } else if fields_off != 0 {
                return malformed(format!("layout `{name}` has 0 fields but non-zero fields_offset {fields_off}"));
            }
            layouts.push(LayoutDesc { name, size, align, fields, layout_hash });
        }
    } else if layouts_offset != 0 {
        return malformed(format!("module has 0 layouts but non-zero layouts_offset {layouts_offset}"));
    }

    let fn_count_usize = usize::try_from(function_count).map_err(|_| WireError::TooLarge(String::from("function_count overflow")))?;
    let mut functions = Vec::with_capacity(fn_count_usize);
    if function_count > 0 {
        if functions_offset % 8 != 0 {
            return malformed(format!("functions_offset {functions_offset} is not 8-byte aligned"));
        }
        let fn_bytes = function_count
            .checked_mul(u32::try_from(FN_ENTRY_SIZE).unwrap_or(u32::MAX))
            .ok_or_else(|| WireError::Malformed(String::from("functions size overflow")))?;
        let _ = r.slice_at(functions_offset, fn_bytes)?;
        let fn_base = usize::try_from(functions_offset).map_err(|_| WireError::Malformed(String::from("functions offset overflow")))?;
        for i in 0..fn_count_usize {
            let at = fn_base.saturating_add(i.saturating_mul(FN_ENTRY_SIZE));
            let fid = read_u32_at(bytes, at, "fn.id")?;
            let no = read_u32_at(bytes, at.saturating_add(4), "fn.name_offset")?;
            let nl = read_u32_at(bytes, at.saturating_add(8), "fn.name_len")?;
            let doff = read_u32_at(bytes, at.saturating_add(12), "fn.doc_offset")?;
            let dlen = read_u32_at(bytes, at.saturating_add(16), "fn.doc_len")?;
            let po = read_u32_at(bytes, at.saturating_add(20), "fn.params_offset")?;
            let pc = read_u32_at(bytes, at.saturating_add(24), "fn.param_count")?;
            let ro = read_u32_at(bytes, at.saturating_add(28), "fn.results_offset")?;
            let rc = read_u32_at(bytes, at.saturating_add(32), "fn.result_count")?;
            let fflags = read_u32_at(bytes, at.saturating_add(36), "fn.flags")?;
            let sig = read_u64_at(bytes, at.saturating_add(40), "fn.signature_hash")?;
            if fflags != 0 {
                return malformed(format!("function id {fid}: unknown flags 0x{fflags:x}"));
            }
            let name = r.str_at(no, nl, "function name")?;
            let doc = r.str_at(doff, dlen, "function doc")?;
            let pc_usize = usize::try_from(pc).map_err(|_| WireError::TooLarge(String::from("param_count overflow")))?;
            if pc_usize > MAX_PARAMS {
                return too_large(format!("function `{name}` has {pc_usize} parameters (max {MAX_PARAMS})"));
            }
            let mut params = Vec::with_capacity(pc_usize);
            if pc > 0 {
                if po % 4 != 0 {
                    return malformed(format!("function `{name}` params_offset {po} is not 4-byte aligned"));
                }
                let pb = pc
                    .checked_mul(u32::try_from(PARAM_ENTRY_SIZE).unwrap_or(u32::MAX))
                    .ok_or_else(|| WireError::Malformed(String::from("params size overflow")))?;
                let _ = r.slice_at(po, pb)?;
                let pbase = usize::try_from(po).map_err(|_| WireError::Malformed(String::from("params offset overflow")))?;
                for j in 0..pc_usize {
                    params.push(decode_param(&r, pbase, j, "param")?);
                }
            } else if po != 0 {
                return malformed(format!("function `{name}` has 0 params but non-zero params_offset {po}"));
            }
            let rc_usize = usize::try_from(rc).map_err(|_| WireError::TooLarge(String::from("result_count overflow")))?;
            if rc_usize > 1 {
                return malformed(format!("function `{name}` has {rc_usize} results (ABI v1 allows 0 or 1)"));
            }
            let mut results = Vec::with_capacity(rc_usize);
            if rc > 0 {
                if ro % 4 != 0 {
                    return malformed(format!("function `{name}` results_offset {ro} is not 4-byte aligned"));
                }
                let rb = rc
                    .checked_mul(u32::try_from(PARAM_ENTRY_SIZE).unwrap_or(u32::MAX))
                    .ok_or_else(|| WireError::Malformed(String::from("results size overflow")))?;
                let _ = r.slice_at(ro, rb)?;
                let rbase = usize::try_from(ro).map_err(|_| WireError::Malformed(String::from("results offset overflow")))?;
                for j in 0..rc_usize {
                    results.push(decode_param(&r, rbase, j, "result")?);
                }
            } else if ro != 0 {
                return malformed(format!("function `{name}` has 0 results but non-zero results_offset {ro}"));
            }
            functions.push(FunctionDesc { id: fid, name, doc, params, results, flags: fflags, signature_hash: sig });
        }
    } else if functions_offset != 0 {
        return malformed(format!("module has 0 functions but non-zero functions_offset {functions_offset}"));
    }

    let desc = NativeDescriptor { abi: abi_version, id, version, flags, layouts, functions, platforms: Vec::new() };
    validate_schema(&desc)?;
    Ok(desc)
}
