//! Identifier sanitisation, unique naming, function signatures and expected type tables.

use efevm::{FuncType, ModuleData, Op, ValType};
use std::collections::HashSet;

use crate::num::{to_u32, to_usize};

const RESERVED: &[&str] = &[
    "import", "memory", "const", "global", "table", "fn", "export", "mut", "reg", "nregs", "null", "db", "dw", "dd", "dq", "resb", "i32",
    "i64", "f32", "f64", "inf", "nan",
];

// ---------------------------------------------------------------------------------------------
// Names

/// The function index of the `i`-th function defined after `nimports` imports.
pub(super) fn absolute(nimports: usize, i: usize) -> u32 {
    to_u32(nimports.saturating_add(i))
}

pub(super) fn count<T>(v: &[T]) -> u64 {
    u64::try_from(v.len()).unwrap_or(u64::MAX)
}

fn is_reg_like(s: &str) -> bool {
    s.strip_prefix('r').is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

fn ident_chars(s: &str) -> bool {
    let mut it = s.chars();
    match it.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    it.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A name the assembler accepts as a declaration (no dots, not reserved, not `r<digits>`).
pub(super) fn valid_ident(s: &str) -> bool {
    ident_chars(s) && !RESERVED.contains(&s) && !is_reg_like(s)
}

pub(super) fn sanitize(s: &str) -> String {
    let mut o: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if o.is_empty() {
        return "_".into();
    }
    if o.starts_with(|c: char| c.is_ascii_digit()) || RESERVED.contains(&o.as_str()) || is_reg_like(&o) {
        o.insert(0, '_');
    }
    o
}

/// Makes `base` unique within `used` (appending `_{n}`, then more underscores if needed).
pub(super) fn unique(base: String, n: u32, used: &mut HashSet<String>) -> String {
    let mut cand = base;
    if used.contains(&cand) {
        cand = format!("{cand}_{n}");
        while used.contains(&cand) {
            cand.push('_');
        }
    }
    used.insert(cand.clone());
    cand
}

/// The printed `ns.name` of an import and whether it had to be changed.
pub(super) fn import_name(ns: &str, name: &str) -> (String, bool) {
    let full = format!("{ns}.{name}");
    let ok = !ns.is_empty() && !name.is_empty() && full.split('.').all(ident_chars) && !name.contains('.');
    if ok {
        return (full, false);
    }
    let seg = |s: &str| -> String {
        let mut o: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
        if o.is_empty() || o.starts_with(|c: char| c.is_ascii_digit()) {
            o.insert(0, '_');
        }
        o
    };
    let nsp: Vec<String> = ns.split('.').map(seg).collect();
    let nsp = nsp.join(".");
    (format!("{}.{}", nsp, seg(name)), true)
}

pub(super) fn func_name(fnames: &[String], i: u32) -> String {
    fnames.get(to_usize(i)).cloned().unwrap_or_else(|| format!("f{i}"))
}

pub(super) fn type_text(t: ValType) -> &'static str {
    match t {
        ValType::I32 => "i32",
        ValType::I64 => "i64",
        ValType::F32 => "f32",
        ValType::F64 => "f64",
    }
}

pub(super) fn results_text(r: &[ValType]) -> String {
    match r {
        [t] => type_text(*t).to_string(),
        _ => format!("({})", r.iter().map(|t| type_text(*t)).collect::<Vec<_>>().join(", ")),
    }
}

/// `(a, b) -> r` form used by `call_indirect` (always with an arrow).
pub(super) fn full_sig_text(t: Option<&FuncType>) -> String {
    let empty = FuncType::default();
    let t = t.unwrap_or(&empty);
    format!("({}) -> {}", t.params.iter().map(|t| type_text(*t)).collect::<Vec<_>>().join(", "), results_text(&t.results))
}

/// `(a, b) -> r` for imports; the arrow is omitted when there are no results.
pub(super) fn sig_text(t: Option<&FuncType>) -> String {
    let empty = FuncType::default();
    let t = t.unwrap_or(&empty);
    let params = t.params.iter().map(|t| type_text(*t)).collect::<Vec<_>>().join(", ");
    if t.results.is_empty() {
        format!("({params})")
    } else {
        format!("({params}) -> {}", results_text(&t.results))
    }
}

/// The type table the assembler would build for this module (imports, functions, then
/// `call_indirect` signatures in body order). `None` if a type index is out of range.
pub(super) fn expected_types(d: &ModuleData) -> Option<Vec<FuncType>> {
    let mut out: Vec<FuncType> = Vec::new();
    let mut seen: HashSet<FuncType> = HashSet::new();
    let mut add = |t: &FuncType| {
        if seen.insert(t.clone()) {
            out.push(t.clone());
        }
    };
    for i in &d.imports {
        add(d.types.get(to_usize(i.type_idx))?);
    }
    for f in &d.functions {
        add(d.types.get(to_usize(f.type_idx))?);
    }
    for f in &d.functions {
        for inst in &f.code {
            if inst.op == Op::CallIndirect {
                add(d.types.get(to_usize(inst.a))?);
            }
        }
    }
    Some(out)
}
