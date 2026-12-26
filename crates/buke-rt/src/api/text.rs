//! String, formatting, representation and `print` host functions.

use efevm::{ApiType as T, HostRegistry, RegistryError, Trap};

use crate::host::{BukeHost, any, bits, call, reg};

pub(super) fn register<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
    reg(
        r,
        "str_lit",
        "A new string from the UTF-8 text at `s` in guest memory (at most the module's string quota).",
        &[("s", T::Str)],
        &[("value", T::I64)],
        |c, a, res| {
            let sl = a.str(0)?;
            let max = c.host().buke_heap()?.quota().max_string_bytes as u64;
            if sl.len > max {
                return Err(Trap::Host("buke: string too long".into()));
            }
            let text = c.read_str(sl)?;
            let (v, ok) = call(c, |h| h.alloc_str(&text))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    any(r, "str_concat", "`a + b` of two strings.", &[("a", T::I64), ("b", T::I64)], |h, a| h.str_concat(bits(a, 0)?, bits(a, 1)?))?;
    reg(
        r,
        "str_format",
        "Format `a` according to the strict f-string format spec `spec` (`[[fill]align][0][width][.precision][type]`, width/precision <= 1000).",
        &[("a", T::I64), ("spec", T::I64)],
        &[("value", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let (v, ok) = call(c, |h| h.str_format_with_meta(bits(a, 0)?, bits(a, 1)?, meta.as_deref()))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    any(r, "str_len", "Length of a string in characters.", &[("s", T::I64)], |h, a| Ok(h.str_len(bits(a, 0)?)? as u64))?;
    any(
        r,
        "str_slice",
        "`s[start:end]` by character index, with Python clamping and negative indices.",
        &[("s", T::I64), ("start", T::I64), ("end", T::I64)],
        |h, a| h.str_slice(bits(a, 0)?, a.i64(1)?, a.i64(2)?),
    )?;
    reg(
        r,
        "str_export",
        "Write the first `min(len, cap)` UTF-8 bytes of string `s` at `dst` and return the string's full byte length.",
        &[("s", T::I64), ("dst", T::Ptr), ("cap", T::I64)],
        &[("len", T::I64)],
        |c, a, res| {
            let (dst, cap) = (a.ptr(1)?, a.i64(2)?);
            let ((bytes, full), ok) = call(c, |h| h.str_export_bytes(bits(a, 0)?, cap))?;
            c.write_bytes(dst, &bytes)?;
            c.charge((bytes.len() / 64) as u64);
            res.set_i64(0, full)?;
            Ok(ok)
        },
    )?;
    reg(r, "to_str", "`str(a)`: a string is itself, anything else its text.", &[("a", T::I64)], &[("value", T::I64)], |c, a, res| {
        let meta = c.host().buke_meta();
        let (v, ok) = call(c, |h| h.to_str_with_meta(bits(a, 0)?, meta.as_deref()))?;
        res.set_i64(0, v as i64)?;
        Ok(ok)
    })?;
    reg(
        r,
        "repr",
        "`repr(a)`: strings quoted, lists and dicts recursive (a cycle prints as `[...]`).",
        &[("a", T::I64)],
        &[("value", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let (v, ok) = call(c, |h| h.repr_obj_with_meta(bits(a, 0)?, meta.as_deref()))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "print",
        "Append `str(a)` and a newline to the module's output (the engine log, or the REPL's output; capped).",
        &[("a", T::I64)],
        &[],
        |c, a, _res| {
            let meta = c.host().buke_meta();
            Ok(call(c, |h| h.print_with_meta(bits(a, 0)?, meta.as_deref()))?.1)
        },
    )
}
