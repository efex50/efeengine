//! Strings, output capture, `repr`/`str`, `print` and bounded f-string formatting (`str_format`).

use std::fmt::{self, Write as _};

use buke::abi::Value;
use buke::fmt_spec::{FmtAlign, FmtType, FormatSpec, parse_spec};
use buke::metadata::RuntimeMeta;
use efevm::Trap;

use super::value::fmt_value_into;
use super::{BukeHeap, HeapObj, MAX_DEPTH, R, View, err};

/// Python-like text of a float.
pub(crate) fn fmt_float(f: f64) -> String {
    if f.is_nan() {
        "nan".into()
    } else if f.is_infinite() {
        if f > 0.0 { "inf".into() } else { "-inf".into() }
    } else {
        format!("{f:?}")
    }
}

/// At most 40 characters of `s`, with `...` when cut (for error messages).
pub(super) fn clip(s: &str) -> String {
    let mut it = s.chars();
    let head: String = it.by_ref().take(40).collect();
    if it.next().is_some() { format!("{head}...") } else { head }
}

fn quote_str(s: &str, out: &mut String) {
    out.push('\'');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('\'');
}

struct Out {
    s: String,
    limit: usize,
    work: usize,
}

impl Out {
    fn push(&mut self, t: &str) -> R<()> {
        self.work = self.work.saturating_add(t.len());
        if self.s.len().saturating_add(t.len()) > self.limit {
            return err("string too long");
        }
        self.s.push_str(t);
        Ok(())
    }
}

/// `fmt::Write` sink that refuses to grow past `limit` bytes.
struct Bounded {
    s: String,
    limit: usize,
}

impl fmt::Write for Bounded {
    fn write_str(&mut self, chunk: &str) -> fmt::Result {
        if self.s.len().saturating_add(chunk.len()) > self.limit {
            return Err(fmt::Error);
        }
        self.s.push_str(chunk);
        Ok(())
    }
}

fn fmt_with<F>(limit: usize, f: F) -> R<String>
where
    F: FnOnce(&mut Bounded) -> fmt::Result,
{
    let mut b = Bounded { s: String::new(), limit };
    f(&mut b).map_err(|_| Trap::Host("buke: string too long".into()))?;
    Ok(b.s)
}

enum ValKind {
    Int(i64),
    Float(f64),
    Str(String),
    Other,
}

fn format_body(heap: &mut BukeHeap, val: u64, spec: FormatSpec, meta: Option<&RuntimeMeta>) -> R<(String, bool, bool, bool)> {
    let limit = heap.quota().max_string_bytes;
    let kind = match heap.view(val)? {
        View::Prim(Value::Int(i)) => ValKind::Int(i),
        View::Obj(_, HeapObj::Int64(i)) => ValKind::Int(*i),
        View::Prim(Value::F64(f)) => ValKind::Float(f),
        View::Obj(_, HeapObj::Str(s)) => ValKind::Str(s.to_string()),
        _ => ValKind::Other,
    };
    let name = |h: &BukeHeap| h.type_name(val);
    match spec.ty {
        Some(FmtType::Dec) => {
            let ValKind::Int(i) = kind else {
                return err(format!("format specifier `d` expects an int, got {}", name(heap)));
            };
            let s = fmt_with(limit, |w| write!(w, "{i}"))?;
            Ok((s, true, true, false))
        }
        Some(FmtType::Hex) => {
            let ValKind::Int(i) = kind else {
                return err(format!("format specifier `x` expects an int, got {}", name(heap)));
            };
            let s = fmt_with(limit, |w| if i < 0 { write!(w, "-{:x}", i.unsigned_abs()) } else { write!(w, "{i:x}") })?;
            Ok((s, true, true, false))
        }
        Some(FmtType::Float) => {
            let f = match kind {
                ValKind::Float(f) => f,
                ValKind::Int(i) => i as f64,
                _ => return err(format!("format specifier `f` expects an int or float, got {}", name(heap))),
            };
            if f.is_nan() {
                heap.check_str_len(3)?;
                Ok(("nan".into(), true, false, false))
            } else if f.is_infinite() {
                let s = if f > 0.0 { "inf" } else { "-inf" };
                heap.check_str_len(s.len())?;
                Ok((s.into(), true, false, false))
            } else {
                let prec = spec.precision.unwrap_or(6) as usize;
                let s = fmt_with(limit, |w| write!(w, "{f:.prec$}"))?;
                Ok((s, true, true, false))
            }
        }
        None => {
            if spec.zero && !matches!(kind, ValKind::Int(_) | ValKind::Float(_)) {
                return err(format!("zero padding expects an int or float, got {}", name(heap)));
            }
            match kind {
                ValKind::Int(i) => {
                    let s = fmt_with(limit, |w| write!(w, "{i}"))?;
                    Ok((s, true, true, false))
                }
                ValKind::Float(f) => {
                    let s = fmt_float(f);
                    heap.check_str_len(s.len())?;
                    Ok((s, true, f.is_finite(), false))
                }
                ValKind::Str(s) => Ok((s, false, false, true)),
                ValKind::Other => {
                    let s = heap.repr_charged(val, limit, meta)?;
                    Ok((s, false, false, false))
                }
            }
        }
    }
}

/// Formats `body` with alignment, fill, and sign-aware zero padding, checking `max_string_bytes`.
fn pad_formatted(body: &str, spec: FormatSpec, is_numeric: bool, finite_num: bool, limit: usize) -> R<Option<String>> {
    let char_len = body.chars().count();
    let width = spec.width.unwrap_or(0) as usize;
    let pad = width.saturating_sub(char_len);
    if pad == 0 {
        return Ok(None);
    }
    let (fill_char, align, sign_aware) = if spec.zero && finite_num {
        ('0', FmtAlign::Right, true)
    } else if spec.zero {
        // Non-finite floats (`nan`, `inf`, `-inf`) pad with spaces like Python.
        (' ', FmtAlign::Right, false)
    } else {
        let default_align = if is_numeric || spec.ty.is_some() { FmtAlign::Right } else { FmtAlign::Left };
        (spec.fill.unwrap_or(' '), spec.align.unwrap_or(default_align), false)
    };
    let pad_bytes = pad.checked_mul(fill_char.len_utf8()).ok_or_else(|| Trap::Host("buke: string too long".into()))?;
    let final_len = body.len().checked_add(pad_bytes).ok_or_else(|| Trap::Host("buke: string too long".into()))?;
    if final_len > limit {
        return err("string too long");
    }
    let mut out = String::with_capacity(final_len);
    if sign_aware && let Some(rest) = body.strip_prefix('-') {
        out.push('-');
        for _ in 0..pad {
            out.push('0');
        }
        out.push_str(rest);
        return Ok(Some(out));
    }
    match align {
        FmtAlign::Left => {
            out.push_str(body);
            for _ in 0..pad {
                out.push(fill_char);
            }
        }
        FmtAlign::Right => {
            for _ in 0..pad {
                out.push(fill_char);
            }
            out.push_str(body);
        }
        FmtAlign::Center => {
            let left = pad / 2;
            let right = pad - left;
            for _ in 0..left {
                out.push(fill_char);
            }
            out.push_str(body);
            for _ in 0..right {
                out.push(fill_char);
            }
        }
    }
    Ok(Some(out))
}

impl BukeHeap {
    pub(super) fn check_str_len(&self, n: usize) -> R<()> {
        if n > self.quota.max_string_bytes {
            return err("string too long");
        }
        Ok(())
    }

    /// A new string object.
    pub fn alloc_str(&mut self, s: &str) -> R<u64> {
        self.check_str_len(s.len())?;
        self.charge_n(s.len());
        self.alloc(HeapObj::Str(s.into()))
    }

    /// A new byte-buffer object (bounded by `max_string_bytes`).
    pub fn alloc_bytes(&mut self, bytes: &[u8]) -> R<u64> {
        self.check_str_len(bytes.len())?;
        self.charge_n(bytes.len());
        self.alloc(HeapObj::Bytes(bytes.to_vec()))
    }

    pub(super) fn alloc_string(&mut self, s: String) -> R<u64> {
        self.check_str_len(s.len())?;
        self.charge_n(s.len());
        self.alloc(HeapObj::Str(s.into_boxed_str()))
    }

    /// The text of a string object.
    pub fn str_of(&self, a: u64) -> R<&str> {
        match self.view(a)? {
            View::Obj(_, HeapObj::Str(s)) => Ok(s),
            _ => err("not a str"),
        }
    }

    pub fn str_concat(&mut self, a: u64, b: u64) -> R<u64> {
        let (x, y) = (self.str_of(a)?, self.str_of(b)?);
        let n = x.len().saturating_add(y.len());
        self.check_str_len(n)?;
        let mut s = String::with_capacity(n);
        s.push_str(x);
        s.push_str(y);
        self.alloc_string(s)
    }

    pub fn str_len(&mut self, a: u64) -> R<i64> {
        let n = self.str_of(a)?.chars().count();
        self.charge_n(n);
        Ok(n as i64)
    }

    pub fn str_slice(&mut self, a: u64, start: i64, end: i64) -> R<u64> {
        let s = self.str_of(a)?;
        let n = s.chars().count() as i64;
        let fix = |i: i64| if i < 0 { (i.saturating_add(n)).max(0) } else { i.min(n) };
        let (lo, hi) = (fix(start), fix(end));
        let out: String = if lo >= hi { String::new() } else { s.chars().skip(lo as usize).take((hi - lo) as usize).collect() };
        self.charge_n(n as usize);
        self.alloc_string(out)
    }

    /// The bytes `buke.str_export` writes: the first `min(len, cap)` bytes, and the full length.
    pub fn str_export_bytes(&self, a: u64, cap: i64) -> R<(Vec<u8>, i64)> {
        let s = self.str_of(a)?;
        let n = if cap <= 0 { 0 } else { (cap as u64).min(s.len() as u64) as usize };
        Ok((s.as_bytes().get(..n).unwrap_or(&[]).to_vec(), s.len() as i64))
    }

    /// Formats `val` according to the strict f-string format spec `spec`.
    pub fn str_format(&mut self, val: u64, spec: u64) -> R<u64> {
        self.str_format_with_meta(val, spec, None)
    }

    /// Formats `val` according to `spec`, using `meta` for boxed values.
    pub fn str_format_with_meta(&mut self, val: u64, spec: u64, meta: Option<&RuntimeMeta>) -> R<u64> {
        let spec_str = self.str_of(spec)?;
        let spec_len = spec_str.len();
        let parsed = parse_spec(spec_str).map_err(|m| Trap::Host(format!("buke: {m}")))?;
        self.charge_n(spec_len);
        // Fast path: an already-allocated `Str` with no padding needed avoids copying its text.
        if parsed.ty.is_none()
            && !parsed.zero
            && let View::Obj(_, HeapObj::Str(s)) = self.view(val)?
        {
            let width = parsed.width.unwrap_or(0) as usize;
            let char_len = s.chars().count();
            if char_len >= width {
                let n = s.len();
                self.charge_n(n);
                return Ok(val);
            }
        }
        let (body, is_numeric, finite_num, was_str) = format_body(self, val, parsed, meta)?;
        let padded = pad_formatted(&body, parsed, is_numeric, finite_num, self.quota().max_string_bytes)?;
        match padded {
            Some(out) => {
                // Charge body scanning too if multi-byte shrunk or non-str repr ran.
                self.charge_n(body.len());
                self.alloc_string(out)
            }
            None if was_str => {
                self.charge_n(body.len());
                Ok(val)
            }
            None => self.alloc_string(body),
        }
    }

    fn repr_into(&self, bits: u64, out: &mut Out, path: &mut Vec<u32>, meta: Option<&RuntimeMeta>) -> R<()> {
        match self.view(bits)? {
            View::Prim(Value::F64(f)) => out.push(&fmt_float(f)),
            View::Prim(Value::Null) => out.push("null"),
            View::Prim(Value::Bool(b)) => out.push(if b { "true" } else { "false" }),
            View::Prim(Value::Int(i)) => out.push(&i.to_string()),
            View::Prim(Value::Sym(s)) => out.push(&format!("<symbol {s}>")),
            View::Prim(Value::Func { table, arity }) => out.push(&format!("<func {table}/{arity}>")),
            View::Prim(_) => out.push("<reserved>"),
            View::Obj(_, HeapObj::Int64(i)) => out.push(&i.to_string()),
            View::Obj(_, HeapObj::Entity(e)) => out.push(&format!("<entity {e:#x}>")),
            View::Obj(_, HeapObj::Str(s)) => {
                let mut q = String::new();
                quote_str(s, &mut q);
                out.push(&q)
            }
            View::Obj(_, HeapObj::Bytes(b)) => {
                let mut q = String::from("b'");
                for &x in b {
                    match x {
                        b'\\' => q.push_str("\\\\"),
                        b'\'' => q.push_str("\\'"),
                        0x20..=0x7e => q.push(x as char),
                        _ => q.push_str(&format!("\\x{x:02x}")),
                    }
                    if q.len() > out.limit {
                        return err("string too long");
                    }
                }
                q.push('\'');
                out.push(&q)
            }
            View::Obj(_, HeapObj::Value { layout, lanes }) => fmt_value_into(meta, *layout, lanes, &mut |t| out.push(t), fmt_float),
            View::Obj(i, HeapObj::List(l) | HeapObj::ScriptInstance { fields: l, .. }) => {
                if path.contains(&i) || path.len() as u32 >= MAX_DEPTH {
                    return out.push("[...]");
                }
                path.push(i);
                out.push("[")?;
                for (k, &e) in l.iter().enumerate() {
                    if k > 0 {
                        out.push(", ")?;
                    }
                    self.repr_into(e, out, path, meta)?;
                }
                path.pop();
                out.push("]")
            }
            View::Obj(i, HeapObj::Dict(d)) => {
                if path.contains(&i) || path.len() as u32 >= MAX_DEPTH {
                    return out.push("{...}");
                }
                path.push(i);
                out.push("{")?;
                for (k, e) in d.entries().iter().enumerate() {
                    if k > 0 {
                        out.push(", ")?;
                    }
                    self.repr_into(e.kbits, out, path, meta)?;
                    out.push(": ")?;
                    self.repr_into(e.val, out, path, meta)?;
                }
                path.pop();
                out.push("}")
            }
            View::Obj(_, HeapObj::Instance { class, .. }) => match self.class_name(*class, meta) {
                Some(name) => {
                    out.push("<")?;
                    out.push(name)?;
                    out.push(">")
                }
                None => out.push(&format!("<instance {}>", class.0)),
            },
            View::Obj(i, HeapObj::Cell { value }) => {
                if path.contains(&i) || path.len() as u32 >= MAX_DEPTH {
                    return out.push("<cell ...>");
                }
                path.push(i);
                out.push("<cell ")?;
                self.repr_into(*value, out, path, meta)?;
                path.pop();
                out.push(">")
            }
            View::Obj(_, HeapObj::Closure { .. } | HeapObj::BoundMethod { .. }) => out.push("<function>"),
        }
    }

    fn repr_charged(&mut self, a: u64, limit: usize, meta: Option<&RuntimeMeta>) -> R<String> {
        let mut out = Out { s: String::new(), limit, work: 0 };
        let res = self.repr_into(a, &mut out, &mut Vec::new(), meta);
        self.charge_n(out.work);
        res.map(|()| out.s)
    }

    /// `repr(a)` as a Rust string, at most `limit` bytes (else a trap).
    pub fn repr_limited(&self, a: u64, limit: usize) -> R<String> {
        self.repr_limited_with_meta(a, limit, None)
    }

    /// `repr(a)` as a Rust string with runtime metadata, at most `limit` bytes (else a trap).
    pub fn repr_limited_with_meta(&self, a: u64, limit: usize, meta: Option<&RuntimeMeta>) -> R<String> {
        let mut out = Out { s: String::new(), limit, work: 0 };
        self.repr_into(a, &mut out, &mut Vec::new(), meta)?;
        Ok(out.s)
    }

    /// `repr(a)` for display (the REPL): never fails; a problem shows as `<error: ...>`.
    pub fn repr(&self, a: u64) -> String {
        self.repr_with_meta(a, None)
    }

    /// `repr(a)` for display with runtime metadata: never fails; a problem shows as `<error: ...>`.
    pub fn repr_with_meta(&self, a: u64, meta: Option<&RuntimeMeta>) -> String {
        match self.repr_limited_with_meta(a, self.quota.max_string_bytes, meta) {
            Ok(s) => s,
            Err(Trap::Host(m)) => format!("<error: {m}>"),
            Err(t) => format!("<error: {t}>"),
        }
    }

    /// `str(a)`: a string is itself, everything else its repr.
    pub fn text_of(&self, a: u64) -> R<String> {
        self.text_of_with_meta(a, None)
    }

    /// `str(a)` with runtime metadata: a string is itself, `bytes` decodes strictly as UTF-8,
    /// everything else its repr.
    pub fn text_of_with_meta(&self, a: u64, meta: Option<&RuntimeMeta>) -> R<String> {
        match self.view(a)? {
            View::Obj(_, HeapObj::Str(s)) => Ok(s.to_string()),
            View::Obj(_, HeapObj::Bytes(b)) => {
                std::str::from_utf8(b).map(str::to_string).map_err(|_| Trap::Host("buke: bytes value is not valid UTF-8".into()))
            }
            _ => self.repr_limited_with_meta(a, self.quota.max_string_bytes, meta),
        }
    }

    pub fn to_str(&mut self, a: u64) -> R<u64> {
        self.to_str_with_meta(a, None)
    }

    pub fn to_str_with_meta(&mut self, a: u64, meta: Option<&RuntimeMeta>) -> R<u64> {
        match self.view(a)? {
            View::Obj(_, HeapObj::Str(_)) => return Ok(a),
            View::Obj(_, HeapObj::Bytes(b)) => {
                let n = b.len();
                let decoded = std::str::from_utf8(b).map(str::to_string);
                match decoded {
                    Ok(s) => return self.alloc_string(s),
                    Err(_) => {
                        self.charge_n(n);
                        return err("bytes value is not valid UTF-8");
                    }
                }
            }
            _ => {}
        }
        let s = self.repr_charged(a, self.quota.max_string_bytes, meta)?;
        self.alloc_string(s)
    }

    pub fn repr_obj(&mut self, a: u64) -> R<u64> {
        self.repr_obj_with_meta(a, None)
    }

    pub fn repr_obj_with_meta(&mut self, a: u64, meta: Option<&RuntimeMeta>) -> R<u64> {
        let s = self.repr_charged(a, self.quota.max_string_bytes, meta)?;
        self.alloc_string(s)
    }

    pub fn print(&mut self, a: u64) -> R<()> {
        self.print_with_meta(a, None)
    }

    pub fn print_with_meta(&mut self, a: u64, meta: Option<&RuntimeMeta>) -> R<()> {
        let mut t = match self.view(a)? {
            View::Obj(_, HeapObj::Str(s)) => s.to_string(),
            _ => self.repr_charged(a, self.quota.max_string_bytes, meta)?,
        };
        t.push('\n');
        self.charge_n(t.len());
        self.write_output(&t);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::BukeQuota;
    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    #[test]
    fn str_format_charges_proportional_to_output() {
        let mut h = BukeHeap::new(BukeQuota::default());
        let a = h.alloc_str("a").unwrap();
        let wide = h.alloc_str("😀>1000").unwrap();
        let _ = h.take_charge();
        let out = h.str_format(a, wide).unwrap();
        assert_eq!(h.str_of(out).unwrap().chars().count(), 1000);
        assert!(h.take_charge() >= 60);
    }
}
