//! Boxed value host functions: `value_box`, `value_unpack`, `value_layout`, `value_marshal`,
//! `get_attr` and `with_attr`.

use buke::metadata::{LayoutId, SymbolId};
use efevm::{ApiType as T, GuestSlice, HostRegistry, RegistryError, Trap};

use crate::heap::value::{check_lane_buf, lookup_layout, short_layout_name};
use crate::host::{BukeHost, bits, call, reg};

fn layout_id_arg(raw: i32) -> Result<LayoutId, Trap> {
    u32::try_from(raw).map(LayoutId).map_err(|_| Trap::Host(format!("buke: unknown value layout {raw}")))
}

fn symbol_id_arg(raw: i32) -> Result<SymbolId, Trap> {
    u32::try_from(raw).map(SymbolId).map_err(|_| Trap::Host(format!("buke: unknown symbol {raw}")))
}

pub(super) fn register<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
    reg(
        r,
        "value_box",
        "Box `count` raw 64-bit lanes from the transfer buffer (`0x0500..=0x24ff`) under `layout`.",
        &[("layout", T::I32), ("ptr", T::Ptr), ("count", T::I32)],
        &[("value", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let lid = layout_id_arg(a.i32(0)?)?;
            let ptr = a.ptr(1)?;
            let count_raw = a.i32(2)?;
            let count = usize::try_from(count_raw).map_err(|_| Trap::Host(format!("buke: negative lane count {count_raw}")))?;
            let layout = lookup_layout(meta.as_deref(), lid)?;
            if count != layout.elems.len() {
                return Err(Trap::Host(format!(
                    "buke: value layout `{}` expects {} lanes, got {count}",
                    short_layout_name(&layout.name),
                    layout.elems.len()
                )));
            }
            let byte_len = check_lane_buf(ptr, count)?;
            let raw = c.read_bytes(GuestSlice::new(ptr, byte_len as u64))?;
            let (v, ok) = call(c, |h| h.value_box(lid, &raw, meta.as_deref()))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "value_unpack",
        "Verify `value` has exact `layout` and write its raw 64-bit lanes into the transfer buffer (`0x0500..=0x24ff`).",
        &[("value", T::I64), ("layout", T::I32), ("ptr", T::Ptr)],
        &[],
        |c, a, _res| {
            let meta = c.host().buke_meta();
            let val = bits(a, 0)?;
            let lid = layout_id_arg(a.i32(1)?)?;
            let ptr = a.ptr(2)?;
            let layout = lookup_layout(meta.as_deref(), lid)?;
            check_lane_buf(ptr, layout.elems.len())?;
            let (bytes, ok) = call(c, |h| h.value_unpack_bytes(val, lid, meta.as_deref()))?;
            c.write_bytes(ptr, &bytes)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "value_layout",
        "Return the layout ID of a boxed value, or -1 for any other kind.",
        &[("value", T::I64)],
        &[("layout", T::I32)],
        |c, a, res| {
            let val = bits(a, 0)?;
            let (id, ok) = call(c, |h| h.value_layout(val))?;
            res.set_i32(0, id)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "value_marshal",
        "Marshal a boxed component into exact `StructDesc` bytes at `(ptr, cap)` and return its component ID.",
        &[("value", T::I64), ("ptr", T::Ptr), ("cap", T::I64)],
        &[("component", T::I32)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let val = bits(a, 0)?;
            let ptr = a.ptr(1)?;
            let cap = a.i64(2)?;
            if cap < 0 {
                return Err(Trap::Host("buke: negative marshal buffer capacity".into()));
            }
            if ptr > i64::MAX.unsigned_abs() {
                return Err(Trap::OutOfBounds);
            }
            let end = ptr.checked_add(cap as u64).ok_or(Trap::OutOfBounds)?;
            if end > c.memory().len() {
                return Err(Trap::OutOfBounds);
            }
            let ((cid, bytes), ok) = call(c, |h| h.value_marshal_bytes(val, cap, meta.as_deref()))?;
            c.write_bytes(ptr, &bytes)?;
            res.set_i32(0, cid)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "get_attr",
        "Read field `symbol` from a boxed value or class instance; reading a method on an instance returns a bound method.",
        &[("value", T::I64), ("symbol", T::I32)],
        &[("result", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let val = bits(a, 0)?;
            let sym = symbol_id_arg(a.i32(1)?)?;
            let (v, ok) = call(c, |h| h.get_attr(val, sym, meta.as_ref()))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "with_attr",
        "Validate `new` and return a new boxed value with field `symbol` replaced.",
        &[("value", T::I64), ("symbol", T::I32), ("new", T::I64)],
        &[("result", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let val = bits(a, 0)?;
            let sym = symbol_id_arg(a.i32(1)?)?;
            let new = bits(a, 2)?;
            let (v, ok) = call(c, |h| h.value_with_attr(val, sym, new, meta.as_deref()))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )
}
