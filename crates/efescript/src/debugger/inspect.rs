//! Read-only debugger formatting and variable lookup over `buke::metadata::debug` and `buke_rt::inspect`.
//!
//! Never executes guest code, never mutates the program's heap or triggers GC, and bounds every
//! formatted inspection output to [`MAX_INSPECT_BYTES`] (16 KiB), [`MAX_INSPECT_DEPTH`] (4), and
//! [`MAX_INSPECT_CHILDREN`] (64).

use buke::metadata::{DebugInfo, DebugLocal, DebugType, LayoutId, RuntimeMeta};
use buke_rt::inspect::{
    inspect_global_with_debug, inspect_local_with_debug, inspect_unavailable, InspectedValue, MAX_INSPECT_BYTES, MAX_INSPECT_CHILDREN,
    MAX_INSPECT_DEPTH,
};
use buke_rt::{BukeHeap, BukeQuota};
use efevm::FrameView;

/// Result of looking up a named variable or dotted/indexed path in a paused frame.
pub enum LookupResult {
    Found(InspectedValue),
    Unavailable(InspectedValue),
    NotFound,
}

/// Short human-readable type label for a [`DebugType`].
pub fn format_debug_type(ty: &DebugType, meta: Option<&RuntimeMeta>, debug: &DebugInfo) -> String {
    match ty {
        DebugType::Any => "Any".into(),
        DebugType::Null => "null".into(),
        DebugType::Bool => "bool".into(),
        DebugType::Int => "int".into(),
        DebugType::Float => "float".into(),
        DebugType::Str => "str".into(),
        DebugType::Bytes => "bytes".into(),
        DebugType::List => "List".into(),
        DebugType::Dict => "Dict".into(),
        DebugType::Entity => "Entity".into(),
        DebugType::Callable => "Callable".into(),
        DebugType::Vec(n) => format!("Vec{n}"),
        DebugType::Struct(id) => layout_short_name(*id, meta, debug),
        DebugType::OptStruct(id) => format!("{}?", layout_short_name(*id, meta, debug)),
        DebugType::Class(id) => meta
            .and_then(|m| {
                let c = m.classes.get(crate::num::to_usize(id.0))?;
                m.symbols.get(crate::num::to_usize(c.name.0)).cloned()
            })
            .unwrap_or_else(|| format!("class#{}", id.0)),
    }
}

fn layout_short_name(id: LayoutId, meta: Option<&RuntimeMeta>, debug: &DebugInfo) -> String {
    let full = debug.layout(id).or_else(|| meta.and_then(|m| m.layouts.get(crate::num::to_usize(id.0)))).map(|l| l.name.as_str());
    match full {
        Some(name) => name.rsplit('/').next().unwrap_or(name).to_string(),
        None => format!("struct#{}", id.0),
    }
}

/// Returns the effective `pc` for source positions and local live-range queries.
///
/// For caller activations, `FrameView::pc` is the return address (`call_pc + 1`); stepping back
/// one instruction selects the `call` instruction itself so both line display and scope lookups
/// reflect the active call site.
pub fn frame_query_pc(frame: &FrameView<'_>, is_innermost: bool) -> u32 {
    if is_innermost {
        frame.pc
    } else {
        frame.pc.saturating_sub(1)
    }
}

/// Inspects every live local variable at `query_pc` in `frame`, preserving compiler emission order.
/// Never allocates into the program's heap or triggers collection.
pub fn inspect_frame_locals(
    frame: &FrameView<'_>,
    query_pc: u32,
    globals: &[u64],
    meta: Option<&RuntimeMeta>,
    debug: &DebugInfo,
    heap: Option<&BukeHeap>,
) -> Vec<(String, InspectedValue)> {
    let locals = debug.locals_at(frame.func, query_pc);
    if locals.is_empty() {
        return Vec::new();
    }
    let fallback;
    let heap_ref = if let Some(h) = heap {
        h
    } else {
        fallback = BukeHeap::new(BukeQuota::default());
        &fallback
    };
    let mut out = Vec::with_capacity(locals.len());
    for local in locals {
        let val = inspect_local_with_debug(local, frame, globals, meta, Some(debug), heap_ref);
        out.push((local.name.clone(), val));
    }
    out
}

/// Looks up `expr` (a variable name optionally followed by `.field` or `[index]` steps) in
/// `frame`'s live locals, falling back to module globals.
pub fn lookup_path_in_frame(
    expr: &str,
    frame: &FrameView<'_>,
    query_pc: u32,
    globals: &[u64],
    meta: Option<&RuntimeMeta>,
    debug: &DebugInfo,
    heap: Option<&BukeHeap>,
) -> LookupResult {
    let segments = match parse_path(expr) {
        Ok(s) => s,
        Err(reason) => return LookupResult::Unavailable(inspect_unavailable(&reason)),
    };
    let Some((PathSeg::Ident(root_name), tail)) = segments.split_first() else {
        return LookupResult::Unavailable(inspect_unavailable("empty inspection path"));
    };
    let fallback;
    let heap_ref = if let Some(h) = heap {
        h
    } else {
        fallback = BukeHeap::new(BukeQuota::default());
        &fallback
    };

    let root_val = if let Some(local) = debug.local_at(frame.func, query_pc, root_name) {
        inspect_local_with_debug(local, frame, globals, meta, Some(debug), heap_ref)
    } else if let Some(global) = debug.global_by_name(root_name) {
        inspect_global_with_debug(global, globals, meta, Some(debug), heap_ref)
    } else if has_inactive_local(debug, frame.func, root_name) {
        return LookupResult::Unavailable(inspect_unavailable(&format!("local `{root_name}` is not live here")));
    } else {
        return LookupResult::NotFound;
    };

    if tail.is_empty() {
        return LookupResult::Found(root_val);
    }
    match follow_path(root_val, tail) {
        Ok(v) => LookupResult::Found(v),
        Err(reason) => LookupResult::Unavailable(inspect_unavailable(&reason)),
    }
}

fn has_inactive_local(debug: &DebugInfo, func: u32, name: &str) -> bool {
    debug.function(func).is_some_and(|f| f.locals.iter().any(|l: &DebugLocal| l.name == name))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PathSeg {
    Ident(String),
    Index(String),
}

/// Parses `name`, `name.field`, `name[0]`, or `name["key"]` (bounded to depth 8).
fn parse_path(input: &str) -> Result<Vec<PathSeg>, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("empty variable name".into());
    }
    let mut segs = Vec::new();
    let mut rest = s;

    let (head, after_head) = take_ident(rest);
    if head.is_empty() {
        return Err(format!("invalid variable name `{s}`"));
    }
    segs.push(PathSeg::Ident(head.to_string()));
    rest = after_head;

    while !rest.is_empty() {
        if segs.len() > MAX_INSPECT_DEPTH.saturating_add(4) {
            return Err("inspection path too deep".into());
        }
        if let Some(after_dot) = rest.strip_prefix('.') {
            let (field, next) = take_ident(after_dot);
            if field.is_empty() {
                return Err(format!("expected field name after `.` in `{s}`"));
            }
            segs.push(PathSeg::Ident(field.to_string()));
            rest = next;
        } else if let Some(after_open) = rest.strip_prefix('[') {
            let Some((inside, next)) = after_open.split_once(']') else {
                return Err(format!("unclosed `[` in `{s}`"));
            };
            let key = inside.trim();
            if key.is_empty() {
                return Err(format!("empty index in `{s}`"));
            }
            segs.push(PathSeg::Index(key.to_string()));
            rest = next;
        } else {
            return Err(format!("unexpected `{rest}` in inspection path `{s}`"));
        }
    }
    Ok(segs)
}

fn take_ident(s: &str) -> (&str, &str) {
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        let valid = if idx == 0 { ch == '_' || ch.is_alphabetic() } else { ch == '_' || ch.is_alphanumeric() };
        if valid {
            end = idx.saturating_add(ch.len_utf8());
        } else {
            break;
        }
    }
    match (s.get(..end), s.get(end..)) {
        (Some(head), Some(tail)) => (head, tail),
        _ => ("", s),
    }
}

fn follow_path(mut cur: InspectedValue, tail: &[PathSeg]) -> Result<InspectedValue, String> {
    for seg in tail {
        let found = match seg {
            PathSeg::Ident(name) => cur.children.into_iter().find(|c| c.name == *name).map(|c| c.value),
            PathSeg::Index(key) => {
                // Match numeric indices (`0`), quoted string dict keys (`"k"`), or exact labels.
                let unquoted = key
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .or_else(|| key.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')));
                let target_double = unquoted.map(|u| format!("\"{u}\""));
                let target_single = unquoted.map(|u| format!("'{u}'"));
                cur.children
                    .into_iter()
                    .find(|c| {
                        c.name == *key
                            || unquoted.is_some_and(|u| c.name == u)
                            || target_double.as_deref().is_some_and(|q| c.name == q)
                            || target_single.as_deref().is_some_and(|q| c.name == q)
                    })
                    .map(|c| c.value)
            }
        };
        if let Some(next) = found {
            cur = next;
        } else {
            let label = match seg {
                PathSeg::Ident(n) => format!(".{n}"),
                PathSeg::Index(k) => format!("[{k}]"),
            };
            return Err(format!("member `{label}` not found or beyond inspection limits"));
        }
    }
    Ok(cur)
}

/// Formats a single-line summary for `locals` and `print`.
///
/// Unwraps single-child `Cell` wrappers (`Cell(int: 42)`) so captured locals show their live
/// value directly while still indicating shared cell storage.
pub fn format_inspected_value(val: &InspectedValue) -> String {
    let mut out = String::new();
    let suffix = if val.text_truncated { "..." } else { "" };
    if val.type_name == "Cell" {
        if let Some(inner) = val.children.iter().find(|c| c.name == "value") {
            let inner_s = format_inspected_value(&inner.value);
            push_capped(&mut out, &format!("Cell({inner_s})"), MAX_INSPECT_BYTES);
            return out;
        }
    }
    push_capped(&mut out, &format!("{}: {}{suffix}", val.type_name, val.text), MAX_INSPECT_BYTES);
    out
}

/// Formats a bounded multi-line inspection tree for `buke_inspect`.
///
/// Guarantees total output never exceeds [`MAX_INSPECT_BYTES`] (16 KiB), depth never exceeds
/// [`MAX_INSPECT_DEPTH`] (4), and emitted children per node never exceed [`MAX_INSPECT_CHILDREN`] (64).
pub fn format_inspected_tree(name: &str, val: &InspectedValue) -> String {
    let mut out = String::new();
    let mut truncated = false;
    format_node(&mut out, name, val, 0, &mut truncated);
    if truncated {
        let marker = "\n... (output truncated at 16 KiB)";
        let keep = MAX_INSPECT_BYTES.saturating_sub(marker.len());
        truncate_utf8(&mut out, keep);
        out.push_str(marker);
    }
    out
}

fn format_node(out: &mut String, label: &str, val: &InspectedValue, depth: usize, truncated: &mut bool) {
    if *truncated || out.len() >= MAX_INSPECT_BYTES {
        *truncated = true;
        return;
    }
    let indent = "  ".repeat(depth);
    let text_suffix = if val.text_truncated { "..." } else { "" };
    let line = format!("{indent}{label}: {} = {}{text_suffix}", val.type_name, val.text);
    if !push_line_capped(out, &line) {
        *truncated = true;
        return;
    }
    if depth >= MAX_INSPECT_DEPTH {
        if val.children_truncated || !val.children.is_empty() {
            let child_indent = "  ".repeat(depth.saturating_add(1));
            let _ = push_line_capped(out, &format!("{child_indent}... (depth limit {MAX_INSPECT_DEPTH})"));
        }
        return;
    }
    let mut shown = 0usize;
    for child in &val.children {
        if shown >= MAX_INSPECT_CHILDREN {
            let child_indent = "  ".repeat(depth.saturating_add(1));
            if !push_line_capped(out, &format!("{child_indent}... (children truncated at {MAX_INSPECT_CHILDREN})")) {
                *truncated = true;
            }
            return;
        }
        format_node(out, &child.name, &child.value, depth.saturating_add(1), truncated);
        if *truncated {
            return;
        }
        shown = shown.saturating_add(1);
    }
    if val.children_truncated {
        let child_indent = "  ".repeat(depth.saturating_add(1));
        if !push_line_capped(out, &format!("{child_indent}... (more omitted)")) {
            *truncated = true;
        }
    }
}

fn push_line_capped(out: &mut String, line: &str) -> bool {
    let need_nl = usize::from(!out.is_empty());
    let total = out.len().saturating_add(need_nl).saturating_add(line.len());
    if total > MAX_INSPECT_BYTES {
        return false;
    }
    if need_nl == 1 {
        out.push('\n');
    }
    out.push_str(line);
    true
}

fn push_capped(out: &mut String, chunk: &str, limit: usize) {
    let avail = limit.saturating_sub(out.len());
    if chunk.len() <= avail {
        out.push_str(chunk);
        return;
    }
    let mut end = avail;
    while end > 0 && !chunk.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    if let Some(prefix) = chunk.get(..end) {
        out.push_str(prefix);
    }
}

fn truncate_utf8(out: &mut String, max_bytes: usize) {
    if out.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !out.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    out.truncate(end);
}
