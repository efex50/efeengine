//! Byte-buffer (`bytes`) host functions: `bytes_new`, `bytes_from_str`, `bytes_import`,
//! `bytes_export` and `bytes_update`.

use efevm::{ApiType as T, GuestSlice, HostRegistry, RegistryError, Trap};

use crate::host::{BukeHost, any, bits, call, reg};

pub(super) fn register<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
    any(
        r,
        "bytes_new",
        "Allocate a zero-filled `bytes` buffer of `length` bytes (bounded by `max_string_bytes`).",
        &[("length", T::I64)],
        |h, a| h.bytes_new(a.i64(0)?),
    )?;
    any(r, "bytes_from_str", "Encode a `str` as a new `bytes` buffer containing its UTF-8 bytes.", &[("s", T::I64)], |h, a| {
        h.bytes_from_str(bits(a, 0)?)
    })?;
    reg(
        r,
        "bytes_import",
        "Copy `length` bytes from `ptr` in guest memory into a new `bytes` buffer (bounded by `max_string_bytes`).",
        &[("ptr", T::Ptr), ("length", T::I64)],
        &[("value", T::I64)],
        |c, a, res| {
            let ptr = a.ptr(0)?;
            let len_raw = a.i64(1)?;
            let len = {
                let h = c.host().buke_heap()?;
                let n = h.checked_bytes_len(len_raw, "bytes length")?;
                h.check_bytes_alloc(n)?;
                n
            };
            let data = c.read_bytes(GuestSlice::new(ptr, len as u64)).map_err(|t| {
                // Keep guest bounds failures clearly prefixed without partial allocation.
                Trap::Host(format!("buke: {t}"))
            })?;
            let (v, ok) = call(c, |h| h.bytes_import(data))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "bytes_export",
        "Write `buffer` at `ptr` if `buffer.len() <= capacity`; returns full byte length without partial writes on overflow.",
        &[("buffer", T::I64), ("ptr", T::Ptr), ("capacity", T::I64)],
        &[("len", T::I64)],
        |c, a, res| {
            let buf = bits(a, 0)?;
            let dst = a.ptr(1)?;
            let cap = a.i64(2)?;
            let ((bytes, full), ok) = call(c, |h| h.bytes_export_slice(buf, cap))?;
            // Check destination address validity even when `bytes` is empty (len 0 or overflow).
            c.write_bytes(dst, &bytes)?;
            res.set_i64(0, full)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "bytes_update",
        "Replace `buffer`'s contents with `length` bytes read from `ptr` atomically (no partial write on error).",
        &[("buffer", T::I64), ("ptr", T::Ptr), ("length", T::I64)],
        &[],
        |c, a, _res| {
            let buf = bits(a, 0)?;
            let ptr = a.ptr(1)?;
            let len_raw = a.i64(2)?;
            let len = {
                let h = c.host().buke_heap()?;
                let n = h.checked_bytes_len(len_raw, "bytes length")?;
                h.check_bytes_update(buf, n)?;
                n
            };
            let data = c.read_bytes(GuestSlice::new(ptr, len as u64)).map_err(|t| Trap::Host(format!("buke: {t}")))?;
            Ok(call(c, |h| h.bytes_update(buf, data))?.1)
        },
    )
}
