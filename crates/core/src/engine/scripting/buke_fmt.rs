//! Runtime implementation of `buke.str_format(value, spec)` for f-string format specifiers.
//!
//! Kept separate from `buke_rt.rs` to keep that file from growing further. Every spec is
//! re-validated here with [`buke::fmt_spec::parse_spec`] so forged guest specs trap cleanly;
//! output size is checked against `max_string_bytes` before allocation and charged via
//! `charge_n`.

use std::fmt::{self, Write as _};

use buke::abi::Value;
use buke::fmt_spec::{FmtAlign, FmtType, FormatSpec, parse_spec};
use efevm::Trap;

use super::buke_rt::{BukeHeap, HeapObj, View, err, fmt_float};

type R<T> = Result<T, Trap>;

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

enum ValKind<'a> {
    Int(i64),
    Float(f64),
    Str(&'a str),
    Other,
}

fn format_body(heap: &BukeHeap, val: u64, spec: FormatSpec) -> R<(String, bool, bool, bool)> {
    let limit = heap.quota().max_string_bytes;
    let kind = match heap.view(val)? {
        View::Prim(Value::Int(i)) => ValKind::Int(i),
        View::Obj(_, HeapObj::Int64(i)) => ValKind::Int(*i),
        View::Prim(Value::F64(f)) => ValKind::Float(f),
        View::Obj(_, HeapObj::Str(s)) => ValKind::Str(s),
        _ => ValKind::Other,
    };
    let name = || heap.type_name(val);
    match spec.ty {
        Some(FmtType::Dec) => {
            let ValKind::Int(i) = kind else {
                return err(format!("format specifier `d` expects an int, got {}", name()));
            };
            let s = fmt_with(limit, |w| write!(w, "{i}"))?;
            Ok((s, true, true, false))
        }
        Some(FmtType::Hex) => {
            let ValKind::Int(i) = kind else {
                return err(format!("format specifier `x` expects an int, got {}", name()));
            };
            let s = fmt_with(limit, |w| if i < 0 { write!(w, "-{:x}", i.unsigned_abs()) } else { write!(w, "{i:x}") })?;
            Ok((s, true, true, false))
        }
        Some(FmtType::Float) => {
            let f = match kind {
                ValKind::Float(f) => f,
                ValKind::Int(i) => i as f64,
                _ => return err(format!("format specifier `f` expects an int or float, got {}", name())),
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
                return err(format!("zero padding expects an int or float, got {}", name()));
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
                ValKind::Str(s) => Ok((s.to_string(), false, false, true)),
                ValKind::Other => {
                    let s = heap.text_of(val)?;
                    Ok((s, false, false, false))
                }
            }
        }
    }
}

/// Formats `body` with alignment, fill, and sign-aware zero padding, checking `max_string_bytes`.
pub(super) fn pad_formatted(body: &str, spec: FormatSpec, is_numeric: bool, finite_num: bool, limit: usize) -> R<Option<String>> {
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
    /// Formats `val` according to the strict f-string format spec `spec`.
    pub fn str_format(&mut self, val: u64, spec: u64) -> R<u64> {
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
        let (body, is_numeric, finite_num, was_str) = format_body(self, val, parsed)?;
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::scripting::buke_rt::BukeQuota;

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
