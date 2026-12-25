//! Bounded, read-only debugger inspector for Buke values and frame locations.
//!
//! Built on the read-only helpers in `heap::object` and `heap::value`. Never runs guest code,
//! never mutates the heap, never traps and never panics on arbitrary or corrupted register bits,
//! stale handles, cycles or malformed metadata.

use buke::abi::Value;
use buke::metadata::{
    DebugGlobal, DebugInfo, DebugLocal, DebugLocation, DebugType, LayoutId, RuntimeMeta, ValueFieldKind, ValueKind, ValueLayout,
};
use efevm::{FrameView, Prim};

use crate::heap::text::fmt_float;
use crate::heap::value::{check_layout_lanes, field_lane_range, lookup_layout, short_layout_name};
use crate::heap::{BukeHeap, HeapObj, InspectTarget};

/// Maximum nesting depth of expanded children (root is depth 0).
pub const MAX_INSPECT_DEPTH: usize = 4;
/// Maximum number of children emitted for any single inspected node.
pub const MAX_INSPECT_CHILDREN: usize = 64;
/// Maximum total formatted text bytes emitted across one inspection call (16 KiB).
pub const MAX_INSPECT_BYTES: usize = 16 * 1024;
/// Maximum preview text bytes for container nodes so room remains for expanding children.
const MAX_CONTAINER_PREVIEW_BYTES: usize = 256;
/// Maximum bytes formatted for one dictionary key label.
const MAX_KEY_LABEL_BYTES: usize = 64;
/// Hard cap on total nodes produced in one inspection tree.
const MAX_INSPECT_NODES: usize = 2048;

/// One read-only inspected value with bounded text and nested children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectedValue {
    /// Declared or observed type label (e.g. `"int"`, `"Transform"`, `"Transform?"`, `"List"`).
    pub type_name: String,
    /// Bounded textual representation.
    pub text: String,
    /// True when `text` was truncated to fit the remaining byte budget.
    pub text_truncated: bool,
    /// Named child entries for nested expansion (at most [`MAX_INSPECT_CHILDREN`]).
    pub children: Vec<InspectedChild>,
    /// True when additional children or deeper levels were omitted.
    pub children_truncated: bool,
}

/// One named child entry inside an [`InspectedValue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectedChild {
    pub name: String,
    pub value: InspectedValue,
}

/// Returns an unavailable placeholder value with the given reason.
pub fn inspect_unavailable(reason: &str) -> InspectedValue {
    let mut buf = BoundedBuf::new(MAX_INSPECT_BYTES);
    buf.push_str("<unavailable: ");
    buf.push_str(reason);
    buf.push_str(">");
    let (text, text_truncated) = buf.finish();
    InspectedValue { type_name: "unavailable".into(), text, text_truncated, children: Vec::new(), children_truncated: false }
}

/// Inspects an arbitrary boxed `Any` value on `heap` without mutating state or trapping.
pub fn inspect_value(bits: u64, meta: Option<&RuntimeMeta>, heap: &BukeHeap) -> InspectedValue {
    let mut cx = Cx::new(meta, None, heap);
    cx.inspect_any(bits, 0)
}

/// Inspects a [`DebugLocation`] in `frame` (or `globals` for [`DebugLocation::Global`]),
/// decoding raw registers strictly by `ty`.
pub fn inspect_location(
    loc: &DebugLocation,
    ty: &DebugType,
    frame: &FrameView<'_>,
    globals: &[u64],
    meta: Option<&RuntimeMeta>,
    heap: &BukeHeap,
) -> InspectedValue {
    inspect_location_with_debug(loc, ty, frame, globals, meta, None, heap)
}

/// Like [`inspect_location`], resolving `DebugLocation::Struct` layouts through `debug.layouts`
/// first (falling back to `meta.layouts`). Boxed heap values always use `meta.layouts`.
pub fn inspect_location_with_debug(
    loc: &DebugLocation,
    ty: &DebugType,
    frame: &FrameView<'_>,
    globals: &[u64],
    meta: Option<&RuntimeMeta>,
    debug: Option<&DebugInfo>,
    heap: &BukeHeap,
) -> InspectedValue {
    let mut cx = Cx::new(meta, debug, heap);
    cx.inspect_loc(loc, ty, frame, globals)
}

/// Inspects a [`DebugLocal`] in `frame`.
pub fn inspect_local(
    local: &DebugLocal,
    frame: &FrameView<'_>,
    globals: &[u64],
    meta: Option<&RuntimeMeta>,
    heap: &BukeHeap,
) -> InspectedValue {
    inspect_location(&local.location, &local.ty, frame, globals, meta, heap)
}

/// Inspects a [`DebugLocal`] using `debug.layouts` for raw struct registers.
pub fn inspect_local_with_debug(
    local: &DebugLocal,
    frame: &FrameView<'_>,
    globals: &[u64],
    meta: Option<&RuntimeMeta>,
    debug: Option<&DebugInfo>,
    heap: &BukeHeap,
) -> InspectedValue {
    inspect_location_with_debug(&local.location, &local.ty, frame, globals, meta, debug, heap)
}

/// Inspects a [`DebugGlobal`] from `globals`.
pub fn inspect_global(global: &DebugGlobal, globals: &[u64], meta: Option<&RuntimeMeta>, heap: &BukeHeap) -> InspectedValue {
    inspect_global_with_debug(global, globals, meta, None, heap)
}

/// Inspects a [`DebugGlobal`] using `debug.layouts` when applicable.
pub fn inspect_global_with_debug(
    global: &DebugGlobal,
    globals: &[u64],
    meta: Option<&RuntimeMeta>,
    debug: Option<&DebugInfo>,
    heap: &BukeHeap,
) -> InspectedValue {
    let empty = FrameView { func: 0, pc: 0, regs: &[] };
    inspect_location_with_debug(&DebugLocation::Global(global.index), &global.ty, &empty, globals, meta, debug, heap)
}

/// UTF-8-safe bounded text buffer that stops writing at `limit` bytes without over-allocating.
struct BoundedBuf {
    s: String,
    limit: usize,
    truncated: bool,
}

impl BoundedBuf {
    fn new(limit: usize) -> Self {
        BoundedBuf { s: String::new(), limit, truncated: false }
    }

    fn is_full(&self) -> bool {
        self.truncated || self.s.len() >= self.limit
    }

    fn push_str(&mut self, chunk: &str) {
        if self.truncated {
            return;
        }
        let avail = self.limit.saturating_sub(self.s.len());
        if chunk.len() <= avail {
            self.s.push_str(chunk);
            return;
        }
        let mut end = avail;
        while end > 0 && !chunk.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        if let Some(prefix) = chunk.get(..end) {
            self.s.push_str(prefix);
        }
        self.truncated = true;
    }

    fn push_char(&mut self, ch: char) {
        if self.truncated {
            return;
        }
        let mut tmp = [0u8; 4];
        self.push_str(ch.encode_utf8(&mut tmp));
    }

    fn push_quoted_str(&mut self, text: &str) {
        self.push_char('\'');
        for ch in text.chars() {
            if self.is_full() {
                self.truncated = true;
                return;
            }
            match ch {
                '\\' => self.push_str("\\\\"),
                '\'' => self.push_str("\\'"),
                '\n' => self.push_str("\\n"),
                '\r' => self.push_str("\\r"),
                '\t' => self.push_str("\\t"),
                c if u32::from(c) < 0x20 || u32::from(c) == 0x7f => {
                    let esc = format!("\\x{:02x}", u32::from(c));
                    self.push_str(&esc);
                }
                c => self.push_char(c),
            }
        }
        self.push_char('\'');
    }

    fn push_quoted_bytes(&mut self, bytes: &[u8]) {
        self.push_str("b'");
        for &b in bytes {
            if self.is_full() {
                self.truncated = true;
                return;
            }
            match b {
                b'\\' => self.push_str("\\\\"),
                b'\'' => self.push_str("\\'"),
                0x20..=0x7e => self.push_char(char::from(b)),
                x => {
                    let esc = format!("\\x{x:02x}");
                    self.push_str(&esc);
                }
            }
        }
        self.push_char('\'');
    }

    fn finish(mut self) -> (String, bool) {
        if self.truncated && self.limit >= 3 {
            let keep = self.limit.saturating_sub(3);
            if self.s.len() > keep {
                let mut end = keep;
                while end > 0 && !self.s.is_char_boundary(end) {
                    end = end.saturating_sub(1);
                }
                self.s.truncate(end);
            }
            self.s.push_str("...");
        }
        (self.s, self.truncated)
    }
}

struct Cx<'a> {
    meta: Option<&'a RuntimeMeta>,
    debug: Option<&'a DebugInfo>,
    heap: &'a BukeHeap,
    path: Vec<u32>,
    remaining_bytes: usize,
    remaining_nodes: usize,
}

impl<'a> Cx<'a> {
    fn new(meta: Option<&'a RuntimeMeta>, debug: Option<&'a DebugInfo>, heap: &'a BukeHeap) -> Self {
        Cx { meta, debug, heap, path: Vec::new(), remaining_bytes: MAX_INSPECT_BYTES, remaining_nodes: MAX_INSPECT_NODES }
    }

    fn debug_layout(&self, id: LayoutId) -> Option<&'a ValueLayout> {
        if let Some(layout) = self.debug.and_then(|d| d.layout(id))
            && layout.elems.len() <= usize::try_from(buke::abi::MAX_VALUE_LANES).ok()?
        {
            return Some(layout);
        }
        lookup_layout(self.meta, id).ok()
    }

    fn take_node(&mut self) -> bool {
        if self.remaining_nodes == 0 {
            return false;
        }
        self.remaining_nodes = self.remaining_nodes.saturating_sub(1);
        true
    }

    fn leaf(&mut self, type_name: impl Into<String>, raw_text: &str, cap: usize) -> InspectedValue {
        let limit = cap.min(self.remaining_bytes);
        let mut buf = BoundedBuf::new(limit);
        buf.push_str(raw_text);
        let (text, text_truncated) = buf.finish();
        self.remaining_bytes = self.remaining_bytes.saturating_sub(text.len());
        InspectedValue { type_name: type_name.into(), text, text_truncated, children: Vec::new(), children_truncated: false }
    }

    fn charge_text(&mut self, buf: BoundedBuf) -> (String, bool) {
        let (text, text_truncated) = buf.finish();
        self.remaining_bytes = self.remaining_bytes.saturating_sub(text.len());
        (text, text_truncated)
    }

    fn can_expand(&self, depth: usize) -> bool {
        depth < MAX_INSPECT_DEPTH && self.remaining_bytes > 0 && self.remaining_nodes > 0
    }

    fn unavailable(&mut self, reason: &str) -> InspectedValue {
        let msg = format!("<unavailable: {reason}>");
        self.leaf("unavailable", &msg, MAX_CONTAINER_PREVIEW_BYTES)
    }

    fn inspect_loc(&mut self, loc: &DebugLocation, ty: &DebugType, frame: &FrameView<'_>, globals: &[u64]) -> InspectedValue {
        let _ = self.take_node();
        match loc {
            DebugLocation::Any(reg) => {
                let Some(&bits) = frame.regs.get(usize::from(*reg)) else {
                    return self.unavailable(&format!("register r{reg} out of range"));
                };
                self.inspect_any(bits, 0)
            }
            DebugLocation::Raw(reg) => {
                let Some(&bits) = frame.regs.get(usize::from(*reg)) else {
                    return self.unavailable(&format!("register r{reg} out of range"));
                };
                self.inspect_raw_by_debug_type(bits, ty)
            }
            DebugLocation::Vector { first, count } => {
                if !(2..=4).contains(count) {
                    return self.unavailable(&format!("invalid vector width {count}"));
                }
                let start = usize::from(*first);
                let Some(end) = start.checked_add(usize::from(*count)) else {
                    return self.unavailable("vector register range overflow");
                };
                let Some(lanes) = frame.regs.get(start..end) else {
                    return self.unavailable(&format!("vector registers r{first}..r{end} out of range"));
                };
                self.inspect_vec_lanes(usize::from(*count), lanes, 0)
            }
            DebugLocation::Struct { first, layout, flag } => {
                let Some(layout_ref) = self.debug_layout(*layout) else {
                    return self.unavailable(&format!("unknown value layout {}", layout.0));
                };
                let short = short_layout_name(&layout_ref.name);
                if let Some(flag_reg) = flag {
                    let Some(&flag_bits) = frame.regs.get(usize::from(*flag_reg)) else {
                        return self.unavailable(&format!("flag register r{flag_reg} out of range"));
                    };
                    if flag_bits.trailing_zeros() >= 32 {
                        let ty_name = format!("{short}?");
                        return self.leaf(ty_name, "null", MAX_CONTAINER_PREVIEW_BYTES);
                    }
                }
                let start = usize::from(*first);
                let Some(end) = start.checked_add(layout_ref.elems.len()) else {
                    return self.unavailable("struct register range overflow");
                };
                let Some(lanes) = frame.regs.get(start..end) else {
                    return self.unavailable(&format!("struct registers r{first}..r{end} out of range"));
                };
                let ty_name = if flag.is_some() { format!("{short}?") } else { short.to_string() };
                self.inspect_value_lanes(layout_ref, lanes, &ty_name, false, 0)
            }
            DebugLocation::Cell(reg) => {
                let Some(&bits) = frame.regs.get(usize::from(*reg)) else {
                    return self.unavailable(&format!("register r{reg} out of range"));
                };
                match self.heap.inspect_any(bits) {
                    InspectTarget::Live { slot, gen_, weak, obj: HeapObj::Cell { value } } => {
                        self.inspect_cell(slot, gen_, weak, *value, 0)
                    }
                    InspectTarget::Stale { slot, gen_ } => self.stale(slot, gen_),
                    InspectTarget::DeadWeak { slot, gen_ } => self.dead_weak(slot, gen_),
                    InspectTarget::Live { .. } | InspectTarget::Prim(_) => self.unavailable("expected cell"),
                }
            }
            DebugLocation::Capture { env, index, by_cell } => {
                let Some(&env_bits) = frame.regs.get(usize::from(*env)) else {
                    return self.unavailable(&format!("closure register r{env} out of range"));
                };
                match self.heap.inspect_any(env_bits) {
                    InspectTarget::Live { slot: env_slot, gen_, obj: HeapObj::Closure { captures, .. }, .. } => {
                        if self.path.contains(&env_slot) {
                            return self.cycle(env_slot, gen_, "Callable");
                        }
                        let Some(&cap_bits) = captures.get(usize::from(*index)) else {
                            return self.unavailable(&format!("capture index {index} out of range"));
                        };
                        self.path.push(env_slot);
                        let res = if *by_cell {
                            match self.heap.inspect_any(cap_bits) {
                                InspectTarget::Live { slot, gen_: cgen, weak, obj: HeapObj::Cell { value } } => {
                                    self.inspect_cell(slot, cgen, weak, *value, 0)
                                }
                                InspectTarget::Stale { slot, gen_: cgen } => self.stale(slot, cgen),
                                InspectTarget::DeadWeak { slot, gen_: cgen } => self.dead_weak(slot, cgen),
                                InspectTarget::Live { .. } | InspectTarget::Prim(_) => self.unavailable("expected capture cell"),
                            }
                        } else {
                            self.inspect_any(cap_bits, 0)
                        };
                        self.path.pop();
                        res
                    }
                    InspectTarget::Stale { slot, gen_ } => self.stale(slot, gen_),
                    InspectTarget::DeadWeak { slot, gen_ } => self.dead_weak(slot, gen_),
                    InspectTarget::Live { .. } | InspectTarget::Prim(_) => self.unavailable("expected closure"),
                }
            }
            DebugLocation::Global(idx) => {
                let Some(gidx) = usize::try_from(*idx).ok() else {
                    return self.unavailable("global index overflow");
                };
                let Some(&bits) = globals.get(gidx) else {
                    return self.unavailable(&format!("global #{idx} out of range"));
                };
                match ty {
                    DebugType::Int | DebugType::Float | DebugType::Bool | DebugType::Entity => self.inspect_raw_by_debug_type(bits, ty),
                    DebugType::Any
                    | DebugType::Null
                    | DebugType::Str
                    | DebugType::Bytes
                    | DebugType::List
                    | DebugType::Dict
                    | DebugType::Callable
                    | DebugType::Vec(_)
                    | DebugType::Struct(_)
                    | DebugType::OptStruct(_)
                    | DebugType::Class(_) => self.inspect_any(bits, 0),
                }
            }
        }
    }

    fn inspect_raw_by_debug_type(&mut self, bits: u64, ty: &DebugType) -> InspectedValue {
        match ty {
            DebugType::Int => self.leaf("int", &bits.cast_signed().to_string(), MAX_CONTAINER_PREVIEW_BYTES),
            DebugType::Float => self.leaf("float", &fmt_float(f64::from_bits(bits)), MAX_CONTAINER_PREVIEW_BYTES),
            DebugType::Bool => {
                let text = if bits.trailing_zeros() < 32 { "true" } else { "false" };
                self.leaf("bool", text, MAX_CONTAINER_PREVIEW_BYTES)
            }
            DebugType::Entity => self.leaf("Entity", &format!("<entity {bits:#x}>"), MAX_CONTAINER_PREVIEW_BYTES),
            DebugType::Any
            | DebugType::Null
            | DebugType::Str
            | DebugType::Bytes
            | DebugType::List
            | DebugType::Dict
            | DebugType::Callable
            | DebugType::Vec(_)
            | DebugType::Struct(_)
            | DebugType::OptStruct(_)
            | DebugType::Class(_) => self.unavailable("raw register does not match declared type"),
        }
    }

    fn inspect_raw_prim(&mut self, prim: Prim, raw: u64) -> InspectedValue {
        match prim {
            Prim::F32 | Prim::F64 => self.leaf("float", &fmt_float(f64::from_bits(raw)), MAX_CONTAINER_PREVIEW_BYTES),
            Prim::Bool => {
                let text = if raw.trailing_zeros() < 32 { "true" } else { "false" };
                self.leaf("bool", text, MAX_CONTAINER_PREVIEW_BYTES)
            }
            Prim::Entity => self.leaf("Entity", &format!("<entity {raw:#x}>"), MAX_CONTAINER_PREVIEW_BYTES),
            Prim::U8 | Prim::I8 | Prim::U16 | Prim::I16 | Prim::U32 | Prim::I32 | Prim::U64 | Prim::I64 => {
                self.leaf("int", &raw.cast_signed().to_string(), MAX_CONTAINER_PREVIEW_BYTES)
            }
        }
    }

    fn stale(&mut self, slot: u32, gen_: u32) -> InspectedValue {
        self.leaf("stale", &format!("<stale handle {slot}:{gen_}>"), MAX_CONTAINER_PREVIEW_BYTES)
    }

    fn dead_weak(&mut self, slot: u32, gen_: u32) -> InspectedValue {
        self.leaf("weak", &format!("<dead weak {slot}:{gen_}>"), MAX_CONTAINER_PREVIEW_BYTES)
    }

    fn cycle(&mut self, slot: u32, gen_: u32, type_name: &str) -> InspectedValue {
        self.leaf(type_name, &format!("<cycle {slot}:{gen_}>"), MAX_CONTAINER_PREVIEW_BYTES)
    }

    fn inspect_any(&mut self, bits: u64, depth: usize) -> InspectedValue {
        match self.heap.inspect_any(bits) {
            InspectTarget::Stale { slot, gen_ } => self.stale(slot, gen_),
            InspectTarget::DeadWeak { slot, gen_ } => self.dead_weak(slot, gen_),
            InspectTarget::Prim(val) => self.inspect_prim(val),
            InspectTarget::Live { slot, gen_, weak, obj } => self.inspect_obj(slot, gen_, weak, obj, depth),
        }
    }

    fn inspect_prim(&mut self, val: Value) -> InspectedValue {
        match val {
            Value::Null => self.leaf("null", "null", MAX_CONTAINER_PREVIEW_BYTES),
            Value::Bool(b) => self.leaf("bool", if b { "true" } else { "false" }, MAX_CONTAINER_PREVIEW_BYTES),
            Value::Int(i) => self.leaf("int", &i.to_string(), MAX_CONTAINER_PREVIEW_BYTES),
            Value::F64(f) => self.leaf("float", &fmt_float(f), MAX_CONTAINER_PREVIEW_BYTES),
            Value::Sym(s) => self.leaf("symbol", &format!("<symbol {s}>"), MAX_CONTAINER_PREVIEW_BYTES),
            Value::Func { table, arity } => self.leaf("Callable", &format!("<func {table}/{arity}>"), MAX_CONTAINER_PREVIEW_BYTES),
            Value::Reserved(raw) => self.leaf("invalid", &format!("<reserved {raw:#x}>"), MAX_CONTAINER_PREVIEW_BYTES),
            Value::Obj { slot, gen_ } => self.stale(slot, gen_),
            Value::Weak { slot, gen_ } => self.dead_weak(slot, gen_),
        }
    }

    fn inspect_obj(&mut self, slot: u32, gen_: u32, weak: bool, obj: &HeapObj, depth: usize) -> InspectedValue {
        let weak_tag = if weak { " (weak)" } else { "" };
        match obj {
            HeapObj::Int64(i) => self.leaf("int", &format!("{i}{weak_tag}"), MAX_CONTAINER_PREVIEW_BYTES),
            HeapObj::Entity(e) => self.leaf("Entity", &format!("<entity {e:#x}>{weak_tag}"), MAX_CONTAINER_PREVIEW_BYTES),
            HeapObj::Str(s) => {
                let mut buf = BoundedBuf::new(self.remaining_bytes);
                buf.push_quoted_str(s);
                if weak && !buf.is_full() {
                    buf.push_str(weak_tag);
                }
                let (text, text_truncated) = self.charge_text(buf);
                InspectedValue { type_name: "str".into(), text, text_truncated, children: Vec::new(), children_truncated: false }
            }
            HeapObj::Bytes(b) => {
                let mut buf = BoundedBuf::new(self.remaining_bytes);
                buf.push_quoted_bytes(b);
                if weak && !buf.is_full() {
                    buf.push_str(weak_tag);
                }
                let (text, text_truncated) = self.charge_text(buf);
                InspectedValue { type_name: "bytes".into(), text, text_truncated, children: Vec::new(), children_truncated: false }
            }
            HeapObj::Value { layout, lanes } => {
                let Ok(layout_ref) = lookup_layout(self.meta, *layout) else {
                    return self.leaf("Value", &format!("<value layout {}>{weak_tag}", layout.0), MAX_CONTAINER_PREVIEW_BYTES);
                };
                let short = short_layout_name(&layout_ref.name);
                self.inspect_value_lanes(layout_ref, lanes, short, weak, depth)
            }
            HeapObj::List(items) => {
                if self.path.contains(&slot) {
                    return self.cycle(slot, gen_, "List");
                }
                let preview = self.preview_seq(items, "[", "]", weak);
                let (text, text_truncated) = self.charge_text(preview);
                if !self.can_expand(depth) {
                    return InspectedValue {
                        type_name: "List".into(),
                        text,
                        text_truncated,
                        children: Vec::new(),
                        children_truncated: !items.is_empty(),
                    };
                }
                self.path.push(slot);
                let (children, children_truncated) = self.expand_indexed(items, depth);
                self.path.pop();
                InspectedValue { type_name: "List".into(), text, text_truncated, children, children_truncated }
            }
            HeapObj::Dict(dict) => {
                if self.path.contains(&slot) {
                    return self.cycle(slot, gen_, "Dict");
                }
                let entries = dict.entries();
                let mut buf = BoundedBuf::new(MAX_CONTAINER_PREVIEW_BYTES.min(self.remaining_bytes));
                buf.push_str(&format!("{{{} entries}}{weak_tag}", entries.len()));
                let (text, text_truncated) = self.charge_text(buf);
                if !self.can_expand(depth) {
                    return InspectedValue {
                        type_name: "Dict".into(),
                        text,
                        text_truncated,
                        children: Vec::new(),
                        children_truncated: !entries.is_empty(),
                    };
                }
                self.path.push(slot);
                let mut children = Vec::new();
                let mut children_truncated = false;
                for (i, entry) in entries.iter().enumerate() {
                    if children.len() >= MAX_INSPECT_CHILDREN || !self.take_node() || self.remaining_bytes == 0 {
                        children_truncated = true;
                        break;
                    }
                    let label = self.format_key_label(entry.kbits, i);
                    let value = self.inspect_any(entry.val, depth.saturating_add(1));
                    children.push(InspectedChild { name: label, value });
                }
                self.path.pop();
                InspectedValue { type_name: "Dict".into(), text, text_truncated, children, children_truncated }
            }
            HeapObj::Instance { class, fields } => {
                let cname = self.heap.class_name(*class, self.meta).map_or_else(|| format!("instance#{}", class.0), str::to_string);
                if self.path.contains(&slot) {
                    return self.cycle(slot, gen_, &cname);
                }
                let (text, text_truncated) = self.charge_text(self.preview_text(&format!("<{cname}>{weak_tag}")));
                if !self.can_expand(depth) {
                    return InspectedValue {
                        type_name: cname,
                        text,
                        text_truncated,
                        children: Vec::new(),
                        children_truncated: !fields.is_empty(),
                    };
                }
                self.path.push(slot);
                let (children, children_truncated) = self.expand_instance_fields(*class, fields, false, depth);
                self.path.pop();
                InspectedValue { type_name: cname, text, text_truncated, children, children_truncated }
            }
            HeapObj::ScriptInstance { class, fields } => {
                let cname = self.heap.class_name(*class, self.meta).map_or_else(|| format!("script#{}", class.0), str::to_string);
                if self.path.contains(&slot) {
                    return self.cycle(slot, gen_, &cname);
                }
                let (text, text_truncated) = self.charge_text(self.preview_text(&format!("<{cname} ({} fields)>{weak_tag}", fields.len())));
                if !self.can_expand(depth) {
                    return InspectedValue {
                        type_name: cname,
                        text,
                        text_truncated,
                        children: Vec::new(),
                        children_truncated: !fields.is_empty(),
                    };
                }
                self.path.push(slot);
                let (children, children_truncated) = self.expand_instance_fields(*class, fields, true, depth);
                self.path.pop();
                InspectedValue { type_name: cname, text, text_truncated, children, children_truncated }
            }
            HeapObj::Cell { value } => self.inspect_cell(slot, gen_, weak, *value, depth),
            HeapObj::Closure { target, captures } => {
                if self.path.contains(&slot) {
                    return self.cycle(slot, gen_, "Callable");
                }
                let (text, text_truncated) =
                    self.charge_text(self.preview_text(&format!("<closure target={} captures={}>{weak_tag}", target.0, captures.len())));
                if !self.can_expand(depth) {
                    return InspectedValue {
                        type_name: "Callable".into(),
                        text,
                        text_truncated,
                        children: Vec::new(),
                        children_truncated: !captures.is_empty(),
                    };
                }
                self.path.push(slot);
                let mut children = Vec::new();
                let mut children_truncated = false;
                for (i, &cap) in captures.iter().enumerate() {
                    if children.len() >= MAX_INSPECT_CHILDREN || !self.take_node() || self.remaining_bytes == 0 {
                        children_truncated = true;
                        break;
                    }
                    let value = self.inspect_any(cap, depth.saturating_add(1));
                    children.push(InspectedChild { name: format!("capture[{i}]"), value });
                }
                self.path.pop();
                InspectedValue { type_name: "Callable".into(), text, text_truncated, children, children_truncated }
            }
            HeapObj::BoundMethod { receiver, target } => {
                if self.path.contains(&slot) {
                    return self.cycle(slot, gen_, "BoundMethod");
                }
                let method_label = match self.heap.inspect_any(*receiver) {
                    InspectTarget::Live { obj: HeapObj::Instance { class, .. } | HeapObj::ScriptInstance { class, .. }, .. } => {
                        self.heap.target_method_name(*class, *target, self.meta).map(str::to_string)
                    }
                    _ => None,
                };
                let summary = match method_label {
                    Some(name) => format!("<bound method {name}>{weak_tag}"),
                    None => format!("<bound method target={}>{weak_tag}", target.0),
                };
                let (text, text_truncated) = self.charge_text(self.preview_text(&summary));
                if !self.can_expand(depth) {
                    return InspectedValue {
                        type_name: "BoundMethod".into(),
                        text,
                        text_truncated,
                        children: Vec::new(),
                        children_truncated: true,
                    };
                }
                self.path.push(slot);
                let value =
                    if self.take_node() { self.inspect_any(*receiver, depth.saturating_add(1)) } else { self.unavailable("node limit") };
                self.path.pop();
                InspectedValue {
                    type_name: "BoundMethod".into(),
                    text,
                    text_truncated,
                    children: vec![InspectedChild { name: "receiver".into(), value }],
                    children_truncated: false,
                }
            }
        }
    }

    fn inspect_cell(&mut self, slot: u32, gen_: u32, weak: bool, inner: u64, depth: usize) -> InspectedValue {
        if self.path.contains(&slot) {
            return self.cycle(slot, gen_, "Cell");
        }
        let weak_tag = if weak { " (weak)" } else { "" };
        let (text, text_truncated) = self.charge_text(self.preview_text(&format!("<cell>{weak_tag}")));
        if !self.can_expand(depth) {
            return InspectedValue { type_name: "Cell".into(), text, text_truncated, children: Vec::new(), children_truncated: true };
        }
        self.path.push(slot);
        let value = if self.take_node() { self.inspect_any(inner, depth.saturating_add(1)) } else { self.unavailable("node limit") };
        self.path.pop();
        InspectedValue {
            type_name: "Cell".into(),
            text,
            text_truncated,
            children: vec![InspectedChild { name: "value".into(), value }],
            children_truncated: false,
        }
    }

    fn inspect_vec_lanes(&mut self, n: usize, lanes: &[u64], depth: usize) -> InspectedValue {
        let ty_name = format!("Vec{n}");
        let mut buf = BoundedBuf::new(MAX_CONTAINER_PREVIEW_BYTES.min(self.remaining_bytes));
        buf.push_str(&ty_name);
        buf.push_char('(');
        for (i, &raw) in lanes.iter().enumerate() {
            if i > 0 {
                buf.push_str(", ");
            }
            buf.push_str(&fmt_float(f64::from_bits(raw)));
        }
        buf.push_char(')');
        let (text, text_truncated) = self.charge_text(buf);
        if !self.can_expand(depth) {
            return InspectedValue {
                type_name: ty_name,
                text,
                text_truncated,
                children: Vec::new(),
                children_truncated: !lanes.is_empty(),
            };
        }
        let mut children = Vec::new();
        let mut children_truncated = false;
        let names = ["x", "y", "z", "w"];
        for (i, &raw) in lanes.iter().enumerate() {
            if children.len() >= MAX_INSPECT_CHILDREN || !self.take_node() || self.remaining_bytes == 0 {
                children_truncated = true;
                break;
            }
            let name = names.get(i).copied().map_or_else(|| i.to_string(), str::to_string);
            let value = self.leaf("float", &fmt_float(f64::from_bits(raw)), MAX_CONTAINER_PREVIEW_BYTES);
            children.push(InspectedChild { name, value });
        }
        InspectedValue { type_name: ty_name, text, text_truncated, children, children_truncated }
    }

    fn inspect_value_lanes(&mut self, layout: &ValueLayout, lanes: &[u64], type_name: &str, weak: bool, depth: usize) -> InspectedValue {
        if check_layout_lanes(layout, lanes.len()).is_err() {
            return self.unavailable(&format!("invalid value layout `{}`", short_layout_name(&layout.name)));
        }
        match layout.kind {
            ValueKind::Vec2 => return self.inspect_vec_lanes(2, lanes, depth),
            ValueKind::Vec3 => return self.inspect_vec_lanes(3, lanes, depth),
            ValueKind::Vec4 => return self.inspect_vec_lanes(4, lanes, depth),
            ValueKind::Struct => {}
        }
        let weak_tag = if weak { " (weak)" } else { "" };
        let short = short_layout_name(&layout.name);
        let mut buf = BoundedBuf::new(MAX_CONTAINER_PREVIEW_BYTES.min(self.remaining_bytes));
        buf.push_str(short);
        buf.push_char('(');
        for (i, field) in layout.fields.iter().enumerate() {
            if buf.is_full() {
                break;
            }
            if i > 0 {
                buf.push_str(", ");
            }
            buf.push_str(&field.name);
            buf.push_char('=');
            let Ok((start, end)) = field_lane_range(layout, field, lanes.len()) else {
                buf.push_str("<invalid>");
                continue;
            };
            let Some(slice) = lanes.get(start..end) else {
                buf.push_str("<invalid>");
                continue;
            };
            match field.kind {
                ValueFieldKind::Scalar => {
                    if let Some(&raw) = slice.first() {
                        push_raw_prim_preview(&mut buf, field.prim, raw);
                    }
                }
                ValueFieldKind::Vec(n) => {
                    buf.push_str(&format!("Vec{n}("));
                    for (k, &raw) in slice.iter().enumerate() {
                        if k > 0 {
                            buf.push_str(", ");
                        }
                        buf.push_str(&fmt_float(f64::from_bits(raw)));
                    }
                    buf.push_char(')');
                }
                ValueFieldKind::Opaque => {
                    buf.push_char('[');
                    for (k, &raw) in slice.iter().enumerate() {
                        if buf.is_full() {
                            break;
                        }
                        if k > 0 {
                            buf.push_str(", ");
                        }
                        push_raw_prim_preview(&mut buf, field.prim, raw);
                    }
                    buf.push_char(']');
                }
            }
        }
        buf.push_char(')');
        if weak && !buf.is_full() {
            buf.push_str(weak_tag);
        }
        let (text, text_truncated) = self.charge_text(buf);
        if !self.can_expand(depth) {
            return InspectedValue {
                type_name: type_name.to_string(),
                text,
                text_truncated,
                children: Vec::new(),
                children_truncated: !layout.fields.is_empty(),
            };
        }
        let mut children = Vec::new();
        let mut children_truncated = false;
        let next_depth = depth.saturating_add(1);
        for field in &layout.fields {
            if children.len() >= MAX_INSPECT_CHILDREN || !self.take_node() || self.remaining_bytes == 0 {
                children_truncated = true;
                break;
            }
            let value = match field_lane_range(layout, field, lanes.len()).ok().and_then(|(s, e)| lanes.get(s..e)) {
                None => self.unavailable("field lane range out of bounds"),
                Some(slice) => match field.kind {
                    ValueFieldKind::Scalar => match slice.first() {
                        Some(&raw) => self.inspect_raw_prim(field.prim, raw),
                        None => self.unavailable("missing scalar lane"),
                    },
                    ValueFieldKind::Vec(n) => self.inspect_vec_lanes(usize::from(n), slice, next_depth),
                    ValueFieldKind::Opaque => self.inspect_opaque_lanes(field.prim, slice, next_depth),
                },
            };
            children.push(InspectedChild { name: field.name.clone(), value });
        }
        InspectedValue { type_name: type_name.to_string(), text, text_truncated, children, children_truncated }
    }

    fn inspect_opaque_lanes(&mut self, prim: Prim, slice: &[u64], depth: usize) -> InspectedValue {
        let mut buf = BoundedBuf::new(MAX_CONTAINER_PREVIEW_BYTES.min(self.remaining_bytes));
        buf.push_str(&format!("[{} items]", slice.len()));
        let (text, text_truncated) = self.charge_text(buf);
        if !self.can_expand(depth) {
            return InspectedValue {
                type_name: "array".into(),
                text,
                text_truncated,
                children: Vec::new(),
                children_truncated: !slice.is_empty(),
            };
        }
        let mut children = Vec::new();
        let mut children_truncated = false;
        for (i, &raw) in slice.iter().enumerate() {
            if children.len() >= MAX_INSPECT_CHILDREN || !self.take_node() || self.remaining_bytes == 0 {
                children_truncated = true;
                break;
            }
            let value = self.inspect_raw_prim(prim, raw);
            children.push(InspectedChild { name: i.to_string(), value });
        }
        InspectedValue { type_name: "array".into(), text, text_truncated, children, children_truncated }
    }

    fn expand_indexed(&mut self, items: &[u64], depth: usize) -> (Vec<InspectedChild>, bool) {
        let mut children = Vec::new();
        let mut children_truncated = false;
        for (i, &val) in items.iter().enumerate() {
            if children.len() >= MAX_INSPECT_CHILDREN || !self.take_node() || self.remaining_bytes == 0 {
                children_truncated = true;
                break;
            }
            let value = self.inspect_any(val, depth.saturating_add(1));
            children.push(InspectedChild { name: i.to_string(), value });
        }
        (children, children_truncated)
    }

    fn expand_instance_fields(
        &mut self,
        class: buke::metadata::ClassId,
        fields: &[u64],
        numeric_fallback: bool,
        depth: usize,
    ) -> (Vec<InspectedChild>, bool) {
        let mut children = Vec::new();
        let mut children_truncated = false;
        for (i, &val) in fields.iter().enumerate() {
            if children.len() >= MAX_INSPECT_CHILDREN || !self.take_node() || self.remaining_bytes == 0 {
                children_truncated = true;
                break;
            }
            let name = u32::try_from(i)
                .ok()
                .and_then(|s| self.heap.field_name(class, s, self.meta))
                .map_or_else(|| if numeric_fallback { i.to_string() } else { format!("slot[{i}]") }, str::to_string);
            let value = self.inspect_any(val, depth.saturating_add(1));
            children.push(InspectedChild { name, value });
        }
        (children, children_truncated)
    }

    fn preview_text(&self, s: &str) -> BoundedBuf {
        let mut buf = BoundedBuf::new(MAX_CONTAINER_PREVIEW_BYTES.min(self.remaining_bytes));
        buf.push_str(s);
        buf
    }

    fn preview_seq(&self, items: &[u64], open: &str, close: &str, weak: bool) -> BoundedBuf {
        let mut buf = BoundedBuf::new(MAX_CONTAINER_PREVIEW_BYTES.min(self.remaining_bytes));
        buf.push_str(&format!("{open}{} items{close}", items.len()));
        if weak && !buf.is_full() {
            buf.push_str(" (weak)");
        }
        buf
    }

    fn format_key_label(&self, bits: u64, fallback_index: usize) -> String {
        let mut buf = BoundedBuf::new(MAX_KEY_LABEL_BYTES);
        match self.heap.inspect_any(bits) {
            InspectTarget::Prim(Value::Null) => buf.push_str("null"),
            InspectTarget::Prim(Value::Bool(b)) => buf.push_str(if b { "true" } else { "false" }),
            InspectTarget::Prim(Value::Int(i)) => buf.push_str(&i.to_string()),
            InspectTarget::Prim(Value::F64(f)) => buf.push_str(&fmt_float(f)),
            InspectTarget::Live { obj: HeapObj::Str(s), .. } => buf.push_quoted_str(s),
            InspectTarget::Live { obj: HeapObj::Int64(i), .. } => buf.push_str(&i.to_string()),
            InspectTarget::Live { obj: HeapObj::Entity(e), .. } => buf.push_str(&format!("<entity {e:#x}>")),
            InspectTarget::Live { obj: HeapObj::Bytes(b), .. } => buf.push_quoted_bytes(b),
            InspectTarget::Live { .. } | InspectTarget::Prim(_) | InspectTarget::Stale { .. } | InspectTarget::DeadWeak { .. } => {
                buf.push_str(&format!("entry[{fallback_index}]"));
            }
        }
        buf.finish().0
    }
}

fn push_raw_prim_preview(buf: &mut BoundedBuf, prim: Prim, raw: u64) {
    match prim {
        Prim::F32 | Prim::F64 => buf.push_str(&fmt_float(f64::from_bits(raw))),
        Prim::Bool => buf.push_str(if raw.trailing_zeros() < 32 { "true" } else { "false" }),
        Prim::Entity => buf.push_str(&format!("<entity {raw:#x}>")),
        Prim::U8 | Prim::I8 | Prim::U16 | Prim::I16 | Prim::U32 | Prim::I32 | Prim::U64 | Prim::I64 => {
            buf.push_str(&raw.cast_signed().to_string());
        }
    }
}
