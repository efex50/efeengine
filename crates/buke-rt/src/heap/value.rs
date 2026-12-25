//! Boxed struct and vector values: immutable raw-lane storage, transfer-buffer validation,
//! component byte marshalling, IEEE equality, formatting and field read/replace.

use buke::abi::{LANE_BUF_CAP, LANE_BUF_PTR, MAX_VALUE_LANES, Value, box_bool, box_f64};
use buke::metadata::{LayoutId, RuntimeMeta, SymbolId, ValueFieldDesc, ValueFieldKind, ValueKind, ValueLayout};
use efevm::Prim;
use efevm::api::MAX_COMPONENT_BYTES;

use super::{BukeHeap, HeapObj, OBJ_BASE, R, View, err};

/// Short display name for a layout (strips the `mod:<id>/` prefix of mod components).
pub(crate) fn short_layout_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// Validates that `lane_count` raw 8-byte lanes starting at `ptr` lie wholly inside the transfer
/// buffer `LANE_BUF_PTR .. LANE_BUF_PTR + LANE_BUF_CAP`. Returns the byte length.
pub(crate) fn check_lane_buf(ptr: u64, lane_count: usize) -> R<usize> {
    let byte_len = lane_count.checked_mul(8).ok_or_else(|| efevm::Trap::Host("buke: lane buffer length overflow".into()))?;
    let end = ptr.checked_add(byte_len as u64).ok_or_else(|| efevm::Trap::Host("buke: lane buffer pointer overflow".into()))?;
    let buf_end = LANE_BUF_PTR.checked_add(LANE_BUF_CAP).ok_or_else(|| efevm::Trap::Host("buke: lane buffer overflow".into()))?;
    if ptr < LANE_BUF_PTR || ptr >= buf_end || end > buf_end {
        return err(format!("lane buffer range [{ptr:#x}, {end:#x}) is outside {LANE_BUF_PTR:#x}..{buf_end:#x}"));
    }
    Ok(byte_len)
}

pub(crate) fn lookup_layout(meta: Option<&RuntimeMeta>, id: LayoutId) -> R<&ValueLayout> {
    let Some(meta) = meta else {
        return err("missing runtime metadata");
    };
    let Some(layout) = meta.layouts.get(id.0 as usize) else {
        return err(format!("unknown value layout {}", id.0));
    };
    if layout.elems.len() > MAX_VALUE_LANES as usize {
        return err(format!("value layout `{}` exceeds {MAX_VALUE_LANES} lanes", short_layout_name(&layout.name)));
    }
    Ok(layout)
}

fn vec_kind(n: u8) -> Option<ValueKind> {
    match n {
        2 => Some(ValueKind::Vec2),
        3 => Some(ValueKind::Vec3),
        4 => Some(ValueKind::Vec4),
        _ => None,
    }
}

fn find_vec_layout(meta: &RuntimeMeta, n: u8) -> R<LayoutId> {
    let Some(want) = vec_kind(n) else {
        return err(format!("invalid vector width {n}"));
    };
    let Some(pos) = meta.layouts.iter().position(|l| l.kind == want) else {
        return err(format!("missing Vec{n} layout in runtime metadata"));
    };
    let Some(layout) = meta.layouts.get(pos) else {
        return err(format!("missing Vec{n} layout in runtime metadata"));
    };
    if layout.elems.len() != usize::from(n) {
        return err(format!("Vec{n} layout has {} lanes, expected {n}", layout.elems.len()));
    }
    let id = u32::try_from(pos).map_err(|_| efevm::Trap::Host("buke: value layout id out of range".into()))?;
    Ok(LayoutId(id))
}

pub(crate) fn check_layout_lanes(layout: &ValueLayout, lane_len: usize) -> R<()> {
    if layout.elems.len() != lane_len {
        return err(format!("value layout `{}` expects {} lanes, got {lane_len}", short_layout_name(&layout.name), layout.elems.len()));
    }
    Ok(())
}

pub(crate) fn field_lane_range(layout: &ValueLayout, field: &ValueFieldDesc, lane_len: usize) -> R<(usize, usize)> {
    match field.kind {
        ValueFieldKind::Scalar if field.count != 1 => {
            return err(format!("malformed scalar field `{}` in `{}`", field.name, short_layout_name(&layout.name)));
        }
        ValueFieldKind::Vec(n) if vec_kind(n).is_none() || field.prim != Prim::F32 || field.count != u32::from(n) => {
            return err(format!("malformed vector field `{}` in `{}`", field.name, short_layout_name(&layout.name)));
        }
        ValueFieldKind::Scalar | ValueFieldKind::Vec(_) | ValueFieldKind::Opaque => {}
    }
    let start = usize::try_from(field.first).map_err(|_| efevm::Trap::Host("buke: field lane offset overflow".into()))?;
    let count = usize::try_from(field.count).map_err(|_| efevm::Trap::Host("buke: field lane count overflow".into()))?;
    let end = start.checked_add(count).ok_or_else(|| efevm::Trap::Host("buke: field lane range overflow".into()))?;
    if end > lane_len {
        return err(format!("field `{}` of `{}` exceeds value lanes", field.name, short_layout_name(&layout.name)));
    }
    Ok((start, end))
}

fn truncate_int(prim: Prim, v: i64) -> u64 {
    match prim {
        Prim::U8 => u64::from(v as u8),
        Prim::I8 => i64::from(v as i8).cast_unsigned(),
        Prim::U16 => u64::from(v as u16),
        Prim::I16 => i64::from(v as i16).cast_unsigned(),
        Prim::U32 => u64::from(v as u32),
        Prim::I32 => i64::from(v as i32).cast_unsigned(),
        Prim::U64 | Prim::I64 => v.cast_unsigned(),
        Prim::F32 | Prim::F64 | Prim::Bool | Prim::Entity => v.cast_unsigned(),
    }
}

/// Element-wise equality for two `HeapObj::Value` objects. Uses IEEE 754 equality for float lanes
/// (so `-0.0 == +0.0` and `NaN != NaN`) and compares opaque lanes as well.
pub(super) fn values_eq(meta: Option<&RuntimeMeta>, la: LayoutId, xa: &[u64], lb: LayoutId, xb: &[u64], steps: &mut u64) -> R<bool> {
    if meta.is_none() {
        return err("missing runtime metadata");
    }
    if la != lb {
        return Ok(false);
    }
    let layout = lookup_layout(meta, la)?;
    check_layout_lanes(layout, xa.len())?;
    check_layout_lanes(layout, xb.len())?;
    for ((&raw_a, &raw_b), elem) in xa.iter().zip(xb.iter()).zip(layout.elems.iter()) {
        if *steps == 0 {
            return err("comparison too large");
        }
        *steps -= 1;
        let same = match elem.prim {
            Prim::F32 | Prim::F64 => f64::from_bits(raw_a) == f64::from_bits(raw_b),
            Prim::Bool => (raw_a != 0) == (raw_b != 0),
            Prim::U8 | Prim::I8 | Prim::U16 | Prim::I16 | Prim::U32 | Prim::I32 | Prim::U64 | Prim::I64 | Prim::Entity => raw_a == raw_b,
        };
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

fn fmt_scalar_lane(prim: Prim, raw: u64, write: &mut impl FnMut(&str) -> R<()>, fmt_f64: &impl Fn(f64) -> String) -> R<()> {
    match prim {
        Prim::F32 | Prim::F64 => write(&fmt_f64(f64::from_bits(raw))),
        Prim::Bool => write(if raw != 0 { "true" } else { "false" }),
        Prim::Entity => write(&format!("<entity {raw:#x}>")),
        Prim::U8 | Prim::I8 | Prim::U16 | Prim::I16 | Prim::U32 | Prim::I32 | Prim::U64 | Prim::I64 => {
            write(&raw.cast_signed().to_string())
        }
    }
}

fn fmt_vec_lanes(n: usize, slice: &[u64], write: &mut impl FnMut(&str) -> R<()>, fmt_f64: &impl Fn(f64) -> String) -> R<()> {
    write(&format!("Vec{n}("))?;
    for (k, &raw) in slice.iter().enumerate() {
        if k > 0 {
            write(", ")?;
        }
        write(&fmt_f64(f64::from_bits(raw)))?;
    }
    write(")")
}

/// Formats a boxed value through `write` (bounded by the caller's output sink).
pub(super) fn fmt_value_into(
    meta: Option<&RuntimeMeta>,
    layout_id: LayoutId,
    lanes: &[u64],
    write: &mut impl FnMut(&str) -> R<()>,
    fmt_f64: impl Fn(f64) -> String,
) -> R<()> {
    let layout = lookup_layout(meta, layout_id)?;
    check_layout_lanes(layout, lanes.len())?;
    match layout.kind {
        ValueKind::Vec2 => return fmt_vec_lanes(2, lanes, write, &fmt_f64),
        ValueKind::Vec3 => return fmt_vec_lanes(3, lanes, write, &fmt_f64),
        ValueKind::Vec4 => return fmt_vec_lanes(4, lanes, write, &fmt_f64),
        ValueKind::Struct => {}
    }
    write(short_layout_name(&layout.name))?;
    write("(")?;
    for (i, field) in layout.fields.iter().enumerate() {
        if i > 0 {
            write(", ")?;
        }
        write(&field.name)?;
        write("=")?;
        let (start, end) = field_lane_range(layout, field, lanes.len())?;
        let Some(slice) = lanes.get(start..end) else {
            return err("field lane range out of bounds");
        };
        match field.kind {
            ValueFieldKind::Scalar => {
                let Some(&raw) = slice.first() else {
                    return err("field lane missing");
                };
                fmt_scalar_lane(field.prim, raw, write, &fmt_f64)?;
            }
            ValueFieldKind::Vec(n) => fmt_vec_lanes(usize::from(n), slice, write, &fmt_f64)?,
            ValueFieldKind::Opaque => {
                write("[")?;
                for (k, &raw) in slice.iter().enumerate() {
                    if k > 0 {
                        write(", ")?;
                    }
                    fmt_scalar_lane(field.prim, raw, write, &fmt_f64)?;
                }
                write("]")?;
            }
        }
    }
    write(")")
}

impl BukeHeap {
    fn value_ref(&self, val: u64) -> R<(LayoutId, &[u64])> {
        match self.view(val)? {
            View::Obj(_, HeapObj::Value { layout, lanes }) => Ok((*layout, lanes)),
            _ => err(format!("expected value, got {}", self.type_name(val))),
        }
    }

    /// Boxes raw little-endian 8-byte lanes into an immutable [`HeapObj::Value`].
    /// Preserves exact bit patterns (including full `f64` precision for `f32` fields and opaque
    /// array lanes); bool lanes normalize to `0` or `1`.
    pub fn value_box(&mut self, layout_id: LayoutId, raw_bytes: &[u8], meta: Option<&RuntimeMeta>) -> R<u64> {
        let layout = lookup_layout(meta, layout_id)?;
        let count = layout.elems.len();
        let expected_bytes = count.checked_mul(8).ok_or_else(|| efevm::Trap::Host("buke: lane buffer length overflow".into()))?;
        if raw_bytes.len() != expected_bytes {
            return err(format!("value layout `{}` expects {count} lanes, got {} bytes", short_layout_name(&layout.name), raw_bytes.len()));
        }
        self.charge_n(count);
        let (chunks, rem) = raw_bytes.as_chunks::<8>();
        if !rem.is_empty() {
            return err("lane buffer length is not a multiple of 8 bytes");
        }
        let mut lanes = Vec::with_capacity(count);
        for (chunk, elem) in chunks.iter().zip(layout.elems.iter()) {
            let raw = u64::from_le_bytes(*chunk);
            let stored = match elem.prim {
                Prim::Bool => u64::from(raw != 0),
                _ => raw,
            };
            lanes.push(stored);
        }
        self.alloc(HeapObj::Value { layout: layout_id, lanes: lanes.into_boxed_slice() })
    }

    /// Validates `val` has exact layout `layout_id` and returns its raw lanes as little-endian
    /// 8-byte words.
    pub fn value_unpack_bytes(&mut self, val: u64, layout_id: LayoutId, meta: Option<&RuntimeMeta>) -> R<Vec<u8>> {
        let want = lookup_layout(meta, layout_id)?;
        let (actual_id, lanes) = self.value_ref(val)?;
        if actual_id != layout_id {
            let got = meta.and_then(|m| m.layouts.get(actual_id.0 as usize)).map_or("unknown", |l| short_layout_name(&l.name));
            return err(format!("expected value layout `{}`, got `{got}`", short_layout_name(&want.name)));
        }
        check_layout_lanes(want, lanes.len())?;
        let mut out = Vec::with_capacity(lanes.len().saturating_mul(8));
        for &raw in lanes {
            out.extend_from_slice(&raw.to_le_bytes());
        }
        self.charge_n(lanes.len());
        Ok(out)
    }

    /// Returns the layout ID of a boxed value, or `-1` for any other valid `Any`.
    pub fn value_layout(&self, val: u64) -> R<i32> {
        match self.view(val)? {
            View::Obj(_, HeapObj::Value { layout, .. }) => {
                i32::try_from(layout.0).map_err(|_| efevm::Trap::Host("buke: value layout id out of range".into()))
            }
            View::Prim(Value::Reserved(_)) => err("reserved value"),
            _ => Ok(-1),
        }
    }

    /// Marshals a boxed component into exact `StructDesc` bytes (padding zeroed, `f32` demoted,
    /// integers truncated in little-endian order) and returns `(component_id, bytes)`.
    pub fn value_marshal_bytes(&mut self, val: u64, cap: i64, meta: Option<&RuntimeMeta>) -> R<(i32, Vec<u8>)> {
        if meta.is_none() {
            return err("missing runtime metadata");
        }
        if cap < 0 {
            return err("negative marshal buffer capacity");
        }
        let (lid, lanes) = self.value_ref(val)?;
        let layout = lookup_layout(meta, lid)?;
        check_layout_lanes(layout, lanes.len())?;
        let Some(cid) = layout.component else {
            return err(format!("value layout `{}` is not a component", short_layout_name(&layout.name)));
        };
        // Engine component IDs are full `u32` values (often FNV-1a hashes with bit 31 set),
        // passed across the VM `I32` ABI via two's-complement bitcast (`binder.rs`, `api_engine.rs`).
        let cid_i32 = cid.cast_signed();
        if layout.size > MAX_COMPONENT_BYTES {
            return err(format!(
                "component `{}` is {} bytes, more than the {MAX_COMPONENT_BYTES} byte limit",
                short_layout_name(&layout.name),
                layout.size
            ));
        }
        if u64::from(layout.size) > cap as u64 {
            return err(format!("marshal buffer too small: need {} bytes, got {cap}", layout.size));
        }
        let size = layout.size as usize;
        // Zero all bytes up front so padding is always deterministic even if metadata lied.
        let mut buf = vec![0u8; size];
        let work = lanes.len().saturating_add(size);
        for (&raw, elem) in lanes.iter().zip(layout.elems.iter()) {
            let esize = elem.prim.size() as usize;
            let start = elem.offset as usize;
            let Some(end) = start.checked_add(esize) else {
                self.charge_n(work);
                return err("component element offset overflow");
            };
            let Some(dst) = buf.get_mut(start..end) else {
                self.charge_n(work);
                return err(format!("component element exceeds layout size {}", layout.size));
            };
            match elem.prim {
                Prim::F32 => dst.copy_from_slice(&(f64::from_bits(raw) as f32).to_le_bytes()),
                Prim::F64 => dst.copy_from_slice(&raw.to_le_bytes()),
                Prim::I8 | Prim::U8 => dst.copy_from_slice(&[raw as u8]),
                Prim::I16 | Prim::U16 => dst.copy_from_slice(&(raw as u16).to_le_bytes()),
                Prim::I32 | Prim::U32 => dst.copy_from_slice(&(raw as u32).to_le_bytes()),
                Prim::I64 | Prim::U64 | Prim::Entity => dst.copy_from_slice(&raw.to_le_bytes()),
                Prim::Bool => dst.copy_from_slice(&[u8::from(raw != 0)]),
            }
        }
        self.charge_n(work);
        Ok((cid_i32, buf))
    }

    /// Reads field `sym_id` from a boxed value, boxing scalar or vector results.
    pub fn value_get_attr(&mut self, val: u64, sym_id: SymbolId, meta: Option<&RuntimeMeta>) -> R<u64> {
        let Some(meta) = meta else {
            return err("missing runtime metadata");
        };
        let Some(sym) = meta.symbols.get(sym_id.0 as usize) else {
            return err(format!("unknown symbol {}", sym_id.0));
        };
        enum Extracted {
            Float(f64),
            Bool(bool),
            Entity(u64),
            Int(i64),
            Vec(LayoutId, Box<[u64]>),
        }
        let (lid, lanes) = self.value_ref(val)?;
        let layout = lookup_layout(Some(meta), lid)?;
        check_layout_lanes(layout, lanes.len())?;
        let fc = layout.fields.len();
        let extracted = (|| -> R<Extracted> {
            let Some(field) = layout.fields.iter().find(|f| f.name == *sym) else {
                return err(format!("value `{}` has no field `{sym}`", short_layout_name(&layout.name)));
            };
            let (start, end) = field_lane_range(layout, field, lanes.len())?;
            let Some(slice) = lanes.get(start..end) else {
                return err("field lane range out of bounds");
            };
            match field.kind {
                ValueFieldKind::Opaque => err(format!("field `{sym}` of `{}` is opaque", short_layout_name(&layout.name))),
                ValueFieldKind::Scalar => {
                    let Some(&raw) = slice.first() else {
                        return err("field lane missing");
                    };
                    Ok(match field.prim {
                        Prim::F32 | Prim::F64 => Extracted::Float(f64::from_bits(raw)),
                        Prim::Bool => Extracted::Bool(raw != 0),
                        Prim::Entity => Extracted::Entity(raw),
                        Prim::U8 | Prim::I8 | Prim::U16 | Prim::I16 | Prim::U32 | Prim::I32 | Prim::U64 | Prim::I64 => {
                            Extracted::Int(raw.cast_signed())
                        }
                    })
                }
                ValueFieldKind::Vec(n) => {
                    let vec_id = find_vec_layout(meta, n)?;
                    Ok(Extracted::Vec(vec_id, slice.to_vec().into_boxed_slice()))
                }
            }
        })();
        self.charge_n(fc);
        match extracted? {
            Extracted::Float(f) => Ok(box_f64(f)),
            Extracted::Bool(b) => Ok(box_bool(b)),
            Extracted::Entity(e) => self.box_entity(e),
            Extracted::Int(i) => self.box_i64(i),
            Extracted::Vec(vec_id, copied) => {
                self.charge_n(copied.len());
                self.alloc(HeapObj::Value { layout: vec_id, lanes: copied })
            }
        }
    }

    /// Validates `new` and returns a new boxed value with field `sym_id` replaced.
    pub fn value_with_attr(&mut self, val: u64, sym_id: SymbolId, new: u64, meta: Option<&RuntimeMeta>) -> R<u64> {
        let Some(meta) = meta else {
            return err("missing runtime metadata");
        };
        let Some(sym) = meta.symbols.get(sym_id.0 as usize) else {
            return err(format!("unknown symbol {}", sym_id.0));
        };
        let (lid, lanes) = self.value_ref(val)?;
        let layout = lookup_layout(Some(meta), lid)?;
        check_layout_lanes(layout, lanes.len())?;
        let lane_len = lanes.len();
        let fc = layout.fields.len();
        let parsed = (|| -> R<(usize, usize, [u64; 4], usize)> {
            let Some(field) = layout.fields.iter().find(|f| f.name == *sym) else {
                return err(format!("value `{}` has no field `{sym}`", short_layout_name(&layout.name)));
            };
            let (start, end) = field_lane_range(layout, field, lane_len)?;
            let (rep, rep_len) = match field.kind {
                ValueFieldKind::Opaque => return err(format!("field `{sym}` of `{}` is opaque", short_layout_name(&layout.name))),
                ValueFieldKind::Scalar => {
                    let new_view = self.view(new)?;
                    let lane = match field.prim {
                        Prim::F32 | Prim::F64 => match new_view {
                            View::Prim(Value::F64(f)) => f.to_bits(),
                            View::Prim(Value::Int(i)) => (i as f64).to_bits(),
                            View::Obj(_, HeapObj::Int64(i)) => (*i as f64).to_bits(),
                            _ => return err(format!("field `{sym}` expects float, got {}", self.type_name(new))),
                        },
                        Prim::Bool => match new_view {
                            View::Prim(Value::Bool(b)) => u64::from(b),
                            _ => return err(format!("field `{sym}` expects bool, got {}", self.type_name(new))),
                        },
                        Prim::Entity => match new_view {
                            View::Obj(_, HeapObj::Entity(e)) => *e,
                            _ => return err(format!("field `{sym}` expects entity, got {}", self.type_name(new))),
                        },
                        prim => match new_view {
                            View::Prim(Value::Int(i)) => truncate_int(prim, i),
                            View::Obj(_, HeapObj::Int64(i)) => truncate_int(prim, *i),
                            _ => return err(format!("field `{sym}` expects int, got {}", self.type_name(new))),
                        },
                    };
                    ([lane, 0, 0, 0], 1usize)
                }
                ValueFieldKind::Vec(n) => {
                    let Some(want_kind) = vec_kind(n) else {
                        return err(format!("invalid vector width {n}"));
                    };
                    let View::Obj(_, HeapObj::Value { layout: new_lid, lanes: new_lanes }) = self.view(new)? else {
                        return err(format!("field `{sym}` expects Vec{n}, got {}", self.type_name(new)));
                    };
                    let new_layout = lookup_layout(Some(meta), *new_lid)?;
                    if new_layout.kind != want_kind || new_lanes.len() != usize::from(n) {
                        return err(format!("field `{sym}` expects Vec{n}, got {}", short_layout_name(&new_layout.name)));
                    }
                    let mut buf = [0u64; 4];
                    if let Some(dst) = buf.get_mut(..usize::from(n)) {
                        dst.copy_from_slice(new_lanes);
                    }
                    (buf, usize::from(n))
                }
            };
            Ok((start, end, rep, rep_len))
        })();
        self.charge_n(fc);
        let (start, end, replacement, rep_len) = parsed?;
        if self.objects >= self.quota.max_objects as usize {
            return err("heap limit exceeded (too many objects)");
        }
        self.ensure_room(OBJ_BASE.saturating_add(lane_len.saturating_mul(8)))?;
        let mut updated = self.value_ref(val)?.1.to_vec();
        self.charge_n(lane_len);
        let Some(dst) = updated.get_mut(start..end) else {
            return err("field lane range out of bounds");
        };
        let Some(src) = replacement.get(..rep_len) else {
            return err("field replacement lane count mismatch");
        };
        if dst.len() != src.len() {
            return err("field replacement lane count mismatch");
        }
        dst.copy_from_slice(src);
        self.alloc(HeapObj::Value { layout: lid, lanes: updated.into_boxed_slice() })
    }
}
