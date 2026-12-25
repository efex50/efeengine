//! The Buke runtime of the engine: [`BukeHeap`] (the per-module object heap behind the NaN-boxed
//! `Any` values, with quotas, generational handles and a precise tracing collector), and the glue
//! that lets `ScriptHost::drive` run that collector when a `buke.*` allocation asks for it by
//! yielding.
//!
//! The value ABI itself (tags, type and operator codes, [`RootMaps`]) lives in the `buke` crate
//! (`buke::abi`) and is re-exported here.
//!
//! # Handles
//!
//! A strong handle is `0xFFFF` plus `(slot << 28) | generation`. Generations start at 1; freeing
//! a slot bumps its generation, so every outstanding handle to it turns stale (a trap, never an
//! alias). A slot whose generation would pass `MAX_GEN` is *retired*: it is never reused.
//!
//! # Collection
//!
//! `buke.*` functions never collect on their own (the guest's registers are not visible to a host
//! function). An allocating function that finds the heap over its soft threshold sets
//! `pending_gc` and returns `HostOk::Yield`; `drive` then sees the yield, reads every frame of
//! the suspended fiber ([`gc_at_yield`]), and traces precisely through the root maps. If any frame
//! has no root map entry the collection is skipped (precise or nothing).
//!
//! `Script.state` values are roots too: a `@script class` keeps its instance handle in the
//! `state` of its `Script`. [`gc_at_yield`] adds the `state` of every `Script` of the running
//! module that decodes as a strong heap handle, taken from the frame's world snapshot and from
//! the lane's pending (not yet merged) `script_state` values.

use std::collections::HashMap;
use std::sync::Arc;

use efevm::{FiberId, Instance, Trap};

pub use buke::abi::*;

use super::host::{LogLevel, ScriptHost};
use super::{ModuleId, Scripting};

type R<T> = Result<T, Trap>;

pub(super) fn err<T>(msg: impl AsRef<str>) -> R<T> {
    Err(Trap::Host(format!("buke: {}", msg.as_ref())))
}

/// Limits of one module's heap (the grant's, or the defaults).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BukeQuota {
    /// Most bytes the objects may take (accounted: payload plus a fixed header per object).
    pub max_heap_bytes: usize,
    /// Most live objects.
    pub max_objects: u32,
    /// Longest string / byte buffer, in bytes.
    pub max_string_bytes: usize,
    /// Most elements of one list or dict.
    pub max_collection_len: usize,
}

impl Default for BukeQuota {
    fn default() -> Self {
        BukeQuota { max_heap_bytes: 16 << 20, max_objects: 262_144, max_string_bytes: 1 << 20, max_collection_len: 65_536 }
    }
}

/// First soft thresholds (bytes and objects); afterwards `max(2 * live, start)`.
const GC_START_BYTES: usize = 256 * 1024;
const GC_START_OBJECTS: usize = 4096;
/// Cap of the captured `print` output.
pub const OUTPUT_CAP: usize = 64 * 1024;
const OUTPUT_TRUNCATED: &str = "[output truncated]\n";
/// Accounted size of an object header.
const OBJ_BASE: usize = 32;
/// Budget units charged per 64 elements / bytes of an O(n) host operation.
const CHARGE_DIV: usize = 64;
/// Recursion limit of `repr` and `==`.
const MAX_DEPTH: u32 = 64;
/// Element comparisons one `==` may do.
const MAX_EQ_STEPS: u64 = 1_000_000;

/// A dict key: what makes two `Any` values the same key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DictKey {
    Null,
    Bool(bool),
    Int(i64),
    /// A float that is not an exact integer (canonical bits).
    Float(u64),
    Str(Box<str>),
    Entity(u64),
    Sym(u32),
    Func(u64),
}

#[derive(Debug)]
pub struct DictEntry {
    pub key: DictKey,
    /// The key as the guest gave it (handed back by iteration).
    pub kbits: u64,
    pub val: u64,
}

/// An insertion-ordered dict.
#[derive(Debug, Default)]
pub struct DictObj {
    entries: Vec<DictEntry>,
    index: HashMap<DictKey, usize>,
    /// Bytes of the string keys (accounted).
    key_bytes: usize,
}

impl DictObj {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[DictEntry] {
        &self.entries
    }

    fn find(&self, k: &DictKey) -> Option<usize> {
        self.index.get(k).copied()
    }

    fn insert_new(&mut self, key: DictKey, kbits: u64, val: u64) {
        if let DictKey::Str(s) = &key {
            self.key_bytes += s.len();
        }
        self.index.insert(key.clone(), self.entries.len());
        self.entries.push(DictEntry { key, kbits, val });
    }

    fn remove_at(&mut self, pos: usize) -> Option<DictEntry> {
        if pos >= self.entries.len() {
            return None;
        }
        let e = self.entries.remove(pos);
        self.index.remove(&e.key);
        if let DictKey::Str(s) = &e.key {
            self.key_bytes = self.key_bytes.saturating_sub(s.len());
        }
        for (i, en) in self.entries.iter().enumerate().skip(pos) {
            if let Some(slot) = self.index.get_mut(&en.key) {
                *slot = i;
            }
        }
        Some(e)
    }
}

/// What a heap slot holds.
#[derive(Debug)]
pub enum HeapObj {
    Int64(i64),
    Entity(u64),
    Str(Box<str>),
    Bytes(Vec<u8>),
    List(Vec<u64>),
    Dict(DictObj),
}

fn obj_size(o: &HeapObj) -> usize {
    match o {
        HeapObj::Int64(_) | HeapObj::Entity(_) => OBJ_BASE,
        HeapObj::Str(s) => OBJ_BASE + s.len(),
        HeapObj::Bytes(b) => OBJ_BASE + b.len(),
        HeapObj::List(l) => OBJ_BASE + 8 * l.len(),
        HeapObj::Dict(d) => 2 * OBJ_BASE + 64 * d.entries.len() + d.key_bytes,
    }
}

struct Slot {
    gen_: u32,
    obj: Option<HeapObj>,
    size: usize,
    mark: bool,
    retired: bool,
}

/// Counters of a heap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BukeStats {
    pub live_objects: usize,
    pub bytes: usize,
    /// Collections that swept.
    pub collections: u64,
    /// Collections requested but skipped for a missing root map entry.
    pub skipped_collections: u64,
    pub retired_slots: usize,
    /// Objects freed over the heap's life.
    pub freed_total: u64,
}

#[derive(Clone, Copy)]
enum Num {
    I(i64),
    F(f64),
}

impl Num {
    fn f(self) -> f64 {
        match self {
            Num::I(i) => i as f64,
            Num::F(f) => f,
        }
    }
}

pub(super) enum View<'a> {
    Prim(Value),
    Obj(u32, &'a HeapObj),
}

/// The heap of one module.
pub struct BukeHeap {
    slots: Vec<Slot>,
    free: Vec<u32>,
    quota: BukeQuota,
    bytes: usize,
    objects: usize,
    gc_bytes: usize,
    gc_objects: usize,
    pending_gc: bool,
    pinned: Vec<u64>,
    output: String,
    truncated: bool,
    capture_output: bool,
    charge: u64,
    last_gc_cost: u64,
    collections: u64,
    skipped: u64,
    retired: usize,
    freed_total: u64,
}

fn stale<T>() -> R<T> {
    err("stale handle")
}

fn norm_index(i: i64, len: usize) -> Option<usize> {
    let l = i64::try_from(len).ok()?;
    let j = if i < 0 { i.checked_add(l)? } else { i };
    if (0..l).contains(&j) { Some(j as usize) } else { None }
}

fn key_from_f64(f: f64) -> DictKey {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 9.2e18 { DictKey::Int(f as i64) } else { DictKey::Float(box_f64(f)) }
}

fn int_float_eq(i: i64, f: f64) -> bool {
    f.is_finite() && f.fract() == 0.0 && (-(2f64.powi(63))..2f64.powi(63)).contains(&f) && f as i64 == i
}

fn num_eq(x: Num, y: Num) -> bool {
    match (x, y) {
        (Num::I(a), Num::I(b)) => a == b,
        (Num::F(a), Num::F(b)) => a == b,
        (Num::I(i), Num::F(f)) | (Num::F(f), Num::I(i)) => int_float_eq(i, f),
    }
}

fn num_cmp(x: Num, y: Num) -> Option<std::cmp::Ordering> {
    match (x, y) {
        (Num::I(a), Num::I(b)) => Some(a.cmp(&b)),
        _ => x.f().partial_cmp(&y.f()),
    }
}

/// Python-like text of a float.
pub(super) fn fmt_float(f: f64) -> String {
    if f.is_nan() {
        "nan".into()
    } else if f.is_infinite() {
        if f > 0.0 { "inf".into() } else { "-inf".into() }
    } else {
        format!("{f:?}")
    }
}

/// At most 40 characters of `s`, with `...` when cut (for error messages).
fn clip(s: &str) -> String {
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
}

impl Out {
    fn push(&mut self, t: &str) -> R<()> {
        if self.s.len().saturating_add(t.len()) > self.limit {
            return err("string too long");
        }
        self.s.push_str(t);
        Ok(())
    }
}

impl BukeHeap {
    pub fn new(quota: BukeQuota) -> Self {
        let mut h = BukeHeap {
            slots: Vec::new(),
            free: Vec::new(),
            quota,
            bytes: 0,
            objects: 0,
            gc_bytes: 0,
            gc_objects: 0,
            pending_gc: false,
            pinned: Vec::new(),
            output: String::new(),
            truncated: false,
            capture_output: false,
            charge: 0,
            last_gc_cost: 0,
            collections: 0,
            skipped: 0,
            retired: 0,
            freed_total: 0,
        };
        h.rearm();
        h
    }

    pub fn quota(&self) -> BukeQuota {
        self.quota
    }

    pub fn stats(&self) -> BukeStats {
        BukeStats {
            live_objects: self.objects,
            bytes: self.bytes,
            collections: self.collections,
            skipped_collections: self.skipped,
            retired_slots: self.retired,
            freed_total: self.freed_total,
        }
    }

    /// Whether an allocation found the heap over its soft threshold and wants a collection.
    pub fn gc_pending(&self) -> bool {
        self.pending_gc
    }

    /// Ask for a collection at the next yield (what `buke.gc_collect` does).
    pub fn request_gc(&mut self) {
        self.pending_gc = true;
    }

    /// Keep `bits` (and everything it reaches) alive across collections. Counted: pin twice,
    /// unpin twice.
    pub fn pin(&mut self, bits: u64) {
        self.pinned.push(bits);
    }

    pub fn unpin(&mut self, bits: u64) {
        if let Some(i) = self.pinned.iter().rposition(|&p| p == bits) {
            self.pinned.swap_remove(i);
        }
    }

    /// Output is not flushed into the engine log but kept for [`take_output`](Self::take_output)
    /// (the REPL).
    pub fn set_capture_output(&mut self, on: bool) {
        self.capture_output = on;
    }

    pub fn captures_output(&self) -> bool {
        self.capture_output
    }

    /// Takes everything `print` wrote since the last call.
    pub fn take_output(&mut self) -> String {
        self.truncated = false;
        std::mem::take(&mut self.output)
    }

    pub fn has_output(&self) -> bool {
        !self.output.is_empty()
    }

    /// Appends `text` to the output (capped at [`OUTPUT_CAP`], then a marker, then dropped).
    pub fn write_output(&mut self, text: &str) {
        if self.truncated {
            return;
        }
        if self.output.len() + text.len() > OUTPUT_CAP {
            self.truncated = true;
            self.output.push_str(OUTPUT_TRUNCATED);
        } else {
            self.output.push_str(text);
        }
    }

    /// Takes the budget units accumulated by O(n) operations since the last call.
    pub(crate) fn take_charge(&mut self) -> u64 {
        std::mem::take(&mut self.charge)
    }

    pub(super) fn charge_n(&mut self, n: usize) {
        self.charge = self.charge.saturating_add((n / CHARGE_DIV) as u64);
    }

    // ---- slots -------------------------------------------------------------------------

    fn rearm(&mut self) {
        let hard = self.quota.max_heap_bytes;
        let hard_obj = self.quota.max_objects as usize;
        self.gc_bytes = (2 * self.bytes).max(GC_START_BYTES).min(hard - hard / 8).max(self.bytes.saturating_add(1024));
        self.gc_objects = (2 * self.objects).max(GC_START_OBJECTS).min(hard_obj - hard_obj / 8).max(self.objects + 16);
    }

    fn check_threshold(&mut self) {
        if self.bytes >= self.gc_bytes || self.objects >= self.gc_objects {
            self.pending_gc = true;
        }
    }

    fn ensure_room(&self, extra: usize) -> R<()> {
        if self.bytes.saturating_add(extra) > self.quota.max_heap_bytes {
            return err("heap limit exceeded");
        }
        Ok(())
    }

    fn alloc(&mut self, obj: HeapObj) -> R<u64> {
        let size = obj_size(&obj);
        if self.objects >= self.quota.max_objects as usize {
            return err("heap limit exceeded (too many objects)");
        }
        self.ensure_room(size)?;
        let idx = match self.free.pop() {
            Some(i) => i,
            None => {
                if self.slots.len() >= MAX_SLOTS as usize {
                    return err("heap limit exceeded (no free slot)");
                }
                self.slots.push(Slot { gen_: 1, obj: None, size: 0, mark: false, retired: false });
                (self.slots.len() - 1) as u32
            }
        };
        let Some(s) = self.slots.get_mut(idx as usize) else { return err("internal: bad slot") };
        s.obj = Some(obj);
        s.size = size;
        let g = s.gen_;
        self.bytes += size;
        self.objects += 1;
        self.check_threshold();
        Ok(box_obj(idx, g))
    }

    /// Recomputes the accounted size of slot `idx` after a mutation the caller already checked
    /// with [`ensure_room`](Self::ensure_room).
    fn resync(&mut self, idx: u32) {
        let Some(s) = self.slots.get_mut(idx as usize) else { return };
        let new = s.obj.as_ref().map_or(0, obj_size);
        let old = std::mem::replace(&mut s.size, new);
        self.bytes = self.bytes.saturating_sub(old).saturating_add(new);
        self.check_threshold();
    }

    fn live(&self, slot: u32, gen_: u32) -> Option<&HeapObj> {
        let s = self.slots.get(slot as usize)?;
        if s.gen_ == gen_ && !s.retired { s.obj.as_ref() } else { None }
    }

    pub(super) fn view(&self, bits: u64) -> R<View<'_>> {
        match decode(bits) {
            Value::Obj { slot, gen_ } => match self.live(slot, gen_) {
                Some(o) => Ok(View::Obj(slot, o)),
                None => stale(),
            },
            Value::Weak { slot, gen_ } => Ok(match self.live(slot, gen_) {
                Some(o) => View::Obj(slot, o),
                None => View::Prim(Value::Null),
            }),
            v => Ok(View::Prim(v)),
        }
    }

    /// The slot a (strong or live weak) handle names, or `None` for non-objects and dead weaks.
    fn obj_slot(&self, bits: u64) -> R<Option<u32>> {
        Ok(match self.view(bits)? {
            View::Obj(i, _) => Some(i),
            View::Prim(_) => None,
        })
    }

    fn obj_at_mut(&mut self, idx: u32) -> R<&mut HeapObj> {
        match self.slots.get_mut(idx as usize).and_then(|s| s.obj.as_mut()) {
            Some(o) => Ok(o),
            None => err("internal: dead slot"),
        }
    }

    fn list_at_mut(&mut self, idx: u32) -> R<&mut Vec<u64>> {
        match self.obj_at_mut(idx)? {
            HeapObj::List(l) => Ok(l),
            _ => err("not a list"),
        }
    }

    fn dict_at_mut(&mut self, idx: u32) -> R<&mut DictObj> {
        match self.obj_at_mut(idx)? {
            HeapObj::Dict(d) => Ok(d),
            _ => err("not a dict"),
        }
    }

    fn list_ref(&self, bits: u64) -> R<(u32, &Vec<u64>)> {
        match self.view(bits)? {
            View::Obj(i, HeapObj::List(l)) => Ok((i, l)),
            _ => err("not a list"),
        }
    }

    fn dict_ref(&self, bits: u64) -> R<(u32, &DictObj)> {
        match self.view(bits)? {
            View::Obj(i, HeapObj::Dict(d)) => Ok((i, d)),
            _ => err("not a dict"),
        }
    }

    // ---- scalars -----------------------------------------------------------------------

    fn num_of_view(v: &View<'_>) -> Option<Num> {
        match v {
            View::Prim(Value::F64(f)) => Some(Num::F(*f)),
            View::Prim(Value::Int(i)) => Some(Num::I(*i)),
            View::Prim(Value::Bool(b)) => Some(Num::I(*b as i64)),
            View::Obj(_, HeapObj::Int64(i)) => Some(Num::I(*i)),
            _ => None,
        }
    }

    fn num_of(&self, bits: u64) -> R<Option<Num>> {
        Ok(Self::num_of_view(&self.view(bits)?))
    }

    fn int_of(&self, bits: u64) -> R<Option<i64>> {
        Ok(match self.num_of(bits)? {
            Some(Num::I(i)) => Some(i),
            _ => None,
        })
    }

    fn expect_int(&self, bits: u64, what: &str) -> R<i64> {
        match self.int_of(bits)? {
            Some(i) => Ok(i),
            None => err(format!("{what} must be an int")),
        }
    }

    /// Boxes an `i64`: a small int when it fits, else an `Int64` cell.
    pub fn box_i64(&mut self, v: i64) -> R<u64> {
        match box_int48(v) {
            Some(b) => Ok(b),
            None => self.alloc(HeapObj::Int64(v)),
        }
    }

    pub fn unbox_i64(&self, a: u64) -> R<i64> {
        match self.int_of(a)? {
            Some(i) => Ok(i),
            None => err(format!("expected int, got {}", self.type_name(a))),
        }
    }

    /// The Buke name of the type of `a` (for error messages).
    pub fn type_name(&self, a: u64) -> &'static str {
        match self.type_of(a) {
            Ok(T_NULL) => "null",
            Ok(T_BOOL) => "bool",
            Ok(T_INT) => "int",
            Ok(T_FLOAT) => "float",
            Ok(T_STR) => "str",
            Ok(T_BYTES) => "bytes",
            Ok(T_LIST) => "list",
            Ok(T_DICT) => "dict",
            Ok(T_ENTITY) => "entity",
            Ok(T_SYMBOL) => "symbol",
            Ok(T_FUNC) => "function",
            Ok(T_WEAK) => "weak reference",
            _ => "invalid value",
        }
    }

    pub fn box_entity(&mut self, e: u64) -> R<u64> {
        self.alloc(HeapObj::Entity(e))
    }

    pub fn unbox_entity(&self, a: u64) -> R<u64> {
        match self.view(a)? {
            View::Obj(_, HeapObj::Entity(e)) => Ok(*e),
            _ => err(format!("expected entity, got {}", self.type_name(a))),
        }
    }

    pub fn to_f64(&self, a: u64) -> R<f64> {
        match self.num_of(a)? {
            Some(n) => Ok(n.f()),
            None => err(format!("expected float, got {}", self.type_name(a))),
        }
    }

    /// `int(a)`: an int stays, a float truncates toward zero, a bool is 0 or 1, a string is
    /// parsed (surrounding whitespace allowed). Anything else, an unparsable string, a float
    /// that is not finite or does not fit an `i64` traps.
    pub fn convert_int(&mut self, a: u64) -> R<u64> {
        let v = match self.num_of(a)? {
            Some(Num::I(i)) => {
                if matches!(decode(a), Value::Bool(_)) {
                    i
                } else {
                    return Ok(a);
                }
            }
            Some(Num::F(f)) => {
                if !f.is_finite() {
                    return err(format!("int(): cannot convert {} to int", fmt_float(f)));
                }
                let t = f.trunc();
                if t < i64::MIN as f64 || t >= -(i64::MIN as f64) {
                    return err("int(): float out of range for an int");
                }
                t as i64
            }
            None => match self.view(a)? {
                View::Obj(_, HeapObj::Str(s)) => {
                    let n = s.len();
                    let parsed = s.trim().parse::<i64>();
                    let text = clip(s);
                    self.charge_n(n);
                    match parsed {
                        Ok(i) => i,
                        Err(_) => return err(format!("int(): cannot convert \"{text}\" to int")),
                    }
                }
                _ => return err(format!("int(): expected a number, bool or str, got {}", self.type_name(a))),
            },
        };
        self.box_i64(v)
    }

    /// `float(a)`: a float stays, an int or bool converts, a string is parsed (surrounding
    /// whitespace allowed; `inf` and `nan` are accepted). Anything else traps.
    pub fn convert_float(&mut self, a: u64) -> R<u64> {
        match self.num_of(a)? {
            Some(Num::F(_)) => Ok(a),
            Some(n @ Num::I(_)) => Ok(box_f64(n.f())),
            None => match self.view(a)? {
                View::Obj(_, HeapObj::Str(s)) => {
                    let n = s.len();
                    let parsed = s.trim().parse::<f64>();
                    let text = clip(s);
                    self.charge_n(n);
                    match parsed {
                        Ok(f) => Ok(box_f64(f)),
                        Err(_) => err(format!("float(): cannot convert \"{text}\" to float")),
                    }
                }
                _ => err(format!("float(): expected a number, bool or str, got {}", self.type_name(a))),
            },
        }
    }

    pub fn type_of(&self, a: u64) -> R<i32> {
        if let Value::Weak { slot, gen_ } = decode(a) {
            return Ok(if self.live(slot, gen_).is_some() { T_WEAK } else { T_NULL });
        }
        Ok(match self.view(a)? {
            View::Prim(Value::F64(_)) => T_FLOAT,
            View::Prim(Value::Null) => T_NULL,
            View::Prim(Value::Bool(_)) => T_BOOL,
            View::Prim(Value::Int(_)) => T_INT,
            View::Prim(Value::Sym(_)) => T_SYMBOL,
            View::Prim(Value::Func { .. }) => T_FUNC,
            View::Prim(_) => return err("reserved value"),
            View::Obj(_, HeapObj::Int64(_)) => T_INT,
            View::Obj(_, HeapObj::Entity(_)) => T_ENTITY,
            View::Obj(_, HeapObj::Str(_)) => T_STR,
            View::Obj(_, HeapObj::Bytes(_)) => T_BYTES,
            View::Obj(_, HeapObj::List(_)) => T_LIST,
            View::Obj(_, HeapObj::Dict(_)) => T_DICT,
        })
    }

    pub fn truthy(&self, a: u64) -> R<bool> {
        Ok(match self.view(a)? {
            View::Prim(Value::F64(f)) => f != 0.0,
            View::Prim(Value::Null) => false,
            View::Prim(Value::Bool(b)) => b,
            View::Prim(Value::Int(i)) => i != 0,
            View::Prim(Value::Sym(_) | Value::Func { .. }) => true,
            View::Prim(_) => false,
            View::Obj(_, HeapObj::Int64(i)) => *i != 0,
            View::Obj(_, HeapObj::Entity(_)) => true,
            View::Obj(_, HeapObj::Str(s)) => !s.is_empty(),
            View::Obj(_, HeapObj::Bytes(b)) => !b.is_empty(),
            View::Obj(_, HeapObj::List(l)) => !l.is_empty(),
            View::Obj(_, HeapObj::Dict(d)) => !d.is_empty(),
        })
    }

    // ---- strings -----------------------------------------------------------------------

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

    // ---- text --------------------------------------------------------------------------

    fn repr_into(&self, bits: u64, out: &mut Out, path: &mut Vec<u32>) -> R<()> {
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
                    if q.len() > self.quota.max_string_bytes * 4 {
                        return err("string too long");
                    }
                }
                q.push('\'');
                out.push(&q)
            }
            View::Obj(i, HeapObj::List(l)) => {
                if path.contains(&i) || path.len() as u32 >= MAX_DEPTH {
                    return out.push("[...]");
                }
                path.push(i);
                out.push("[")?;
                for (k, &e) in l.iter().enumerate() {
                    if k > 0 {
                        out.push(", ")?;
                    }
                    self.repr_into(e, out, path)?;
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
                for (k, e) in d.entries.iter().enumerate() {
                    if k > 0 {
                        out.push(", ")?;
                    }
                    self.repr_into(e.kbits, out, path)?;
                    out.push(": ")?;
                    self.repr_into(e.val, out, path)?;
                }
                path.pop();
                out.push("}")
            }
        }
    }

    /// `repr(a)` as a Rust string, at most `limit` bytes (else a trap).
    pub fn repr_limited(&self, a: u64, limit: usize) -> R<String> {
        let mut out = Out { s: String::new(), limit };
        self.repr_into(a, &mut out, &mut Vec::new())?;
        Ok(out.s)
    }

    /// `repr(a)` for display (the REPL): never fails; a problem shows as `<error: ...>`.
    pub fn repr(&self, a: u64) -> String {
        match self.repr_limited(a, self.quota.max_string_bytes) {
            Ok(s) => s,
            Err(Trap::Host(m)) => format!("<error: {m}>"),
            Err(t) => format!("<error: {t}>"),
        }
    }

    /// `str(a)`: a string is itself, everything else its repr.
    pub fn text_of(&self, a: u64) -> R<String> {
        match self.view(a)? {
            View::Obj(_, HeapObj::Str(s)) => Ok(s.to_string()),
            _ => self.repr_limited(a, self.quota.max_string_bytes),
        }
    }

    pub fn to_str(&mut self, a: u64) -> R<u64> {
        if let View::Obj(_, HeapObj::Str(_)) = self.view(a)? {
            return Ok(a);
        }
        let s = self.repr_limited(a, self.quota.max_string_bytes)?;
        self.charge_n(s.len());
        self.alloc_string(s)
    }

    pub fn repr_obj(&mut self, a: u64) -> R<u64> {
        let s = self.repr_limited(a, self.quota.max_string_bytes)?;
        self.charge_n(s.len());
        self.alloc_string(s)
    }

    pub fn print(&mut self, a: u64) -> R<()> {
        let mut t = self.text_of(a)?;
        t.push('\n');
        self.charge_n(t.len());
        self.write_output(&t);
        Ok(())
    }

    // ---- equality, operators ------------------------------------------------------------

    fn eq_deep(&self, a: u64, b: u64, depth: u32, steps: &mut u64) -> R<bool> {
        if *steps == 0 {
            return err("comparison too large");
        }
        *steps -= 1;
        if depth > MAX_DEPTH {
            return err("comparison too deep");
        }
        let (va, vb) = (self.view(a)?, self.view(b)?);
        if let (Some(x), Some(y)) = (Self::num_of_view(&va), Self::num_of_view(&vb)) {
            return Ok(num_eq(x, y));
        }
        match (va, vb) {
            (View::Prim(x), View::Prim(y)) => Ok(x == y),
            (View::Obj(sa, oa), View::Obj(sb, ob)) => {
                if sa == sb {
                    return Ok(true);
                }
                match (oa, ob) {
                    (HeapObj::Str(x), HeapObj::Str(y)) => Ok(x == y),
                    (HeapObj::Bytes(x), HeapObj::Bytes(y)) => Ok(x == y),
                    (HeapObj::Entity(x), HeapObj::Entity(y)) => Ok(x == y),
                    (HeapObj::List(x), HeapObj::List(y)) => {
                        if x.len() != y.len() {
                            return Ok(false);
                        }
                        for (&p, &q) in x.iter().zip(y.iter()) {
                            if !self.eq_deep(p, q, depth + 1, steps)? {
                                return Ok(false);
                            }
                        }
                        Ok(true)
                    }
                    (HeapObj::Dict(x), HeapObj::Dict(y)) => {
                        if x.len() != y.len() {
                            return Ok(false);
                        }
                        for e in &x.entries {
                            let Some(j) = y.find(&e.key) else { return Ok(false) };
                            let Some(f) = y.entries.get(j) else { return Ok(false) };
                            if !self.eq_deep(e.val, f.val, depth + 1, steps)? {
                                return Ok(false);
                            }
                        }
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            }
            _ => Ok(false),
        }
    }

    pub fn eq(&mut self, a: u64, b: u64) -> R<bool> {
        let mut steps = MAX_EQ_STEPS;
        let r = self.eq_deep(a, b, 0, &mut steps);
        self.charge = self.charge.saturating_add((MAX_EQ_STEPS - steps) / CHARGE_DIV as u64);
        r
    }

    fn contains(&mut self, needle: u64, hay: u64) -> R<bool> {
        match self.view(hay)? {
            View::Obj(_, HeapObj::Str(h)) => {
                let n = self.str_of(needle).map_err(|_| Trap::Host("buke: 'in <str>' needs a str on the left".into()))?;
                let r = h.contains(n);
                let len = h.len();
                self.charge_n(len);
                Ok(r)
            }
            View::Obj(_, HeapObj::List(l)) => {
                let items = l.clone();
                self.charge_n(items.len());
                for e in items {
                    if self.eq(needle, e)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            View::Obj(_, HeapObj::Dict(d)) => {
                let k = self.key_of(needle)?;
                Ok(d.find(&k).is_some())
            }
            _ => err("'in' needs a str, list or dict on the right"),
        }
    }

    fn num_binop(&mut self, op: i32, x: Num, y: Num) -> R<u64> {
        const DIV0: &str = "division by zero";
        match op {
            BINOP_ADD | BINOP_SUB | BINOP_MUL => match (x, y) {
                (Num::I(a), Num::I(b)) => {
                    let r = match op {
                        BINOP_ADD => a.checked_add(b),
                        BINOP_SUB => a.checked_sub(b),
                        _ => a.checked_mul(b),
                    };
                    match r {
                        Some(v) => self.box_i64(v),
                        None => err("integer overflow"),
                    }
                }
                _ => {
                    let (a, b) = (x.f(), y.f());
                    Ok(box_f64(match op {
                        BINOP_ADD => a + b,
                        BINOP_SUB => a - b,
                        _ => a * b,
                    }))
                }
            },
            BINOP_DIV => {
                let (a, b) = (x.f(), y.f());
                if b == 0.0 {
                    return err(DIV0);
                }
                Ok(box_f64(a / b))
            }
            BINOP_FLOORDIV => match (x, y) {
                (Num::I(a), Num::I(b)) => {
                    if b == 0 {
                        return err(DIV0);
                    }
                    let Some(mut q) = a.checked_div(b) else { return err("integer overflow") };
                    if a % b != 0 && ((a < 0) != (b < 0)) {
                        q -= 1;
                    }
                    self.box_i64(q)
                }
                _ => {
                    let (a, b) = (x.f(), y.f());
                    if b == 0.0 {
                        return err(DIV0);
                    }
                    Ok(box_f64((a / b).floor()))
                }
            },
            BINOP_MOD => match (x, y) {
                (Num::I(a), Num::I(b)) => {
                    if b == 0 {
                        return err(DIV0);
                    }
                    let mut r = a.wrapping_rem(b);
                    if r != 0 && ((r < 0) != (b < 0)) {
                        r += b;
                    }
                    self.box_i64(r)
                }
                _ => {
                    let (a, b) = (x.f(), y.f());
                    if b == 0.0 {
                        return err(DIV0);
                    }
                    let mut r = a % b;
                    if r != 0.0 && ((r < 0.0) != (b < 0.0)) {
                        r += b;
                    }
                    Ok(box_f64(r))
                }
            },
            BINOP_POW => match (x, y) {
                (Num::I(a), Num::I(b)) if b >= 0 => {
                    let r = match u32::try_from(b) {
                        Ok(e) => a.checked_pow(e),
                        Err(_) => match a {
                            0 | 1 => Some(a),
                            -1 => Some(if b % 2 == 0 { 1 } else { -1 }),
                            _ => None,
                        },
                    };
                    match r {
                        Some(v) => self.box_i64(v),
                        None => err("integer overflow"),
                    }
                }
                _ => {
                    let (a, b) = (x.f(), y.f());
                    if a == 0.0 && b < 0.0 {
                        return err(DIV0);
                    }
                    Ok(box_f64(a.powf(b)))
                }
            },
            _ => err("unknown operator"),
        }
    }

    fn compare(&self, op: i32, a: u64, b: u64) -> R<bool> {
        use std::cmp::Ordering::{Greater, Less};
        let (va, vb) = (self.view(a)?, self.view(b)?);
        let ord = if let (Some(x), Some(y)) = (Self::num_of_view(&va), Self::num_of_view(&vb)) {
            num_cmp(x, y)
        } else if let (View::Obj(_, HeapObj::Str(x)), View::Obj(_, HeapObj::Str(y))) = (&va, &vb) {
            Some(x.cmp(y))
        } else {
            return err("cannot order these values");
        };
        Ok(match (op, ord) {
            (_, None) => false,
            (BINOP_LT, Some(o)) => o == Less,
            (BINOP_LE, Some(o)) => o != Greater,
            (BINOP_GT, Some(o)) => o == Greater,
            (_, Some(o)) => o != Less,
        })
    }

    fn repeat_count(&self, n: i64, unit: usize, limit: usize) -> R<usize> {
        if n <= 0 || unit == 0 {
            return Ok(0);
        }
        match usize::try_from(n).ok().and_then(|n| n.checked_mul(unit)) {
            Some(total) if total <= limit => Ok(n as usize),
            _ => err("result too long"),
        }
    }

    /// `buke.binop`: the result of `a <op> b`.
    pub fn binop(&mut self, op: i32, a: u64, b: u64) -> R<u64> {
        match op {
            BINOP_EQ => return Ok(box_bool(self.eq(a, b)?)),
            BINOP_NE => return Ok(box_bool(!self.eq(a, b)?)),
            BINOP_LT | BINOP_LE | BINOP_GT | BINOP_GE => return Ok(box_bool(self.compare(op, a, b)?)),
            BINOP_IN => return Ok(box_bool(self.contains(a, b)?)),
            BINOP_ADD..=BINOP_POW => {}
            _ => return err("unknown operator"),
        }
        if let (Some(x), Some(y)) = (self.num_of(a)?, self.num_of(b)?) {
            return self.num_binop(op, x, y);
        }
        match op {
            BINOP_ADD => {
                let is_list = |h: &Self, v| matches!(h.view(v), Ok(View::Obj(_, HeapObj::List(_))));
                if is_list(self, a) && is_list(self, b) {
                    let (x, y) = (self.list_ref(a)?.1, self.list_ref(b)?.1);
                    let n = x.len().saturating_add(y.len());
                    if n > self.quota.max_collection_len {
                        return err("list too long");
                    }
                    let mut v = Vec::with_capacity(n);
                    v.extend_from_slice(x);
                    v.extend_from_slice(y);
                    self.charge_n(n);
                    self.alloc(HeapObj::List(v))
                } else {
                    self.str_concat(a, b)
                }
            }
            BINOP_MUL => {
                let (seq, n) = match self.int_of(b)? {
                    Some(n) => (a, n),
                    None => (b, self.expect_int(a, "repeat count")?),
                };
                match self.view(seq)? {
                    View::Obj(_, HeapObj::Str(s)) => {
                        let k = self.repeat_count(n, s.len(), self.quota.max_string_bytes)?;
                        let out = s.repeat(k);
                        self.alloc_string(out)
                    }
                    View::Obj(_, HeapObj::List(l)) => {
                        let k = self.repeat_count(n, l.len(), self.quota.max_collection_len)?;
                        let mut v = Vec::with_capacity(l.len() * k);
                        for _ in 0..k {
                            v.extend_from_slice(l);
                        }
                        self.charge_n(v.len());
                        self.alloc(HeapObj::List(v))
                    }
                    _ => err("unsupported operand types for *"),
                }
            }
            _ => err("unsupported operand types"),
        }
    }

    /// `buke.unop`.
    pub fn unop(&mut self, op: i32, a: u64) -> R<u64> {
        match op {
            UNOP_NOT => Ok(box_bool(!self.truthy(a)?)),
            UNOP_NEG | UNOP_POS => match self.num_of(a)? {
                Some(Num::I(i)) => {
                    let v = if op == UNOP_NEG { i.checked_neg() } else { Some(i) };
                    match v {
                        Some(v) => self.box_i64(v),
                        None => err("integer overflow"),
                    }
                }
                Some(Num::F(f)) => Ok(box_f64(if op == UNOP_NEG { -f } else { f })),
                None => err("unsupported operand type"),
            },
            _ => err("unknown operator"),
        }
    }

    // ---- containers --------------------------------------------------------------------

    fn key_of(&self, k: u64) -> R<DictKey> {
        match self.view(k)? {
            View::Prim(Value::Null) => Ok(DictKey::Null),
            View::Prim(Value::Bool(b)) => Ok(DictKey::Bool(b)),
            View::Prim(Value::Int(i)) => Ok(DictKey::Int(i)),
            View::Prim(Value::F64(f)) => Ok(key_from_f64(f)),
            View::Prim(Value::Sym(s)) => Ok(DictKey::Sym(s)),
            View::Prim(Value::Func { .. }) => Ok(DictKey::Func(k)),
            View::Prim(_) => err("unhashable value"),
            View::Obj(_, HeapObj::Int64(i)) => Ok(DictKey::Int(*i)),
            View::Obj(_, HeapObj::Entity(e)) => Ok(DictKey::Entity(*e)),
            View::Obj(_, HeapObj::Str(s)) => Ok(DictKey::Str(s.clone())),
            View::Obj(_, _) => err("unhashable type"),
        }
    }

    pub fn len(&mut self, a: u64) -> R<i64> {
        match self.view(a)? {
            View::Obj(_, HeapObj::Str(s)) => {
                let n = s.chars().count();
                self.charge_n(n);
                Ok(n as i64)
            }
            View::Obj(_, HeapObj::Bytes(b)) => Ok(b.len() as i64),
            View::Obj(_, HeapObj::List(l)) => Ok(l.len() as i64),
            View::Obj(_, HeapObj::Dict(d)) => Ok(d.len() as i64),
            _ => err("object has no length"),
        }
    }

    pub fn get_item(&mut self, a: u64, k: u64) -> R<u64> {
        match self.view(a)? {
            View::Obj(_, HeapObj::List(l)) => {
                let i = self.expect_int(k, "list index")?;
                match norm_index(i, l.len()).and_then(|j| l.get(j)) {
                    Some(&v) => Ok(v),
                    None => err("list index out of range"),
                }
            }
            View::Obj(_, HeapObj::Dict(d)) => {
                let key = self.key_of(k)?;
                match d.find(&key).and_then(|j| d.entries.get(j)) {
                    Some(e) => Ok(e.val),
                    None => err("key not found"),
                }
            }
            View::Obj(_, HeapObj::Str(s)) => {
                let i = self.expect_int(k, "str index")?;
                let n = s.chars().count();
                let ch = norm_index(i, n).and_then(|j| s.chars().nth(j));
                self.charge_n(n);
                match ch {
                    Some(c) => {
                        let mut buf = [0u8; 4];
                        let t = c.encode_utf8(&mut buf);
                        self.alloc_str(t)
                    }
                    None => err("str index out of range"),
                }
            }
            View::Obj(_, HeapObj::Bytes(b)) => {
                let i = self.expect_int(k, "bytes index")?;
                match norm_index(i, b.len()).and_then(|j| b.get(j)) {
                    Some(&x) => Ok(box_int48(x as i64).unwrap_or(NULL)),
                    None => err("bytes index out of range"),
                }
            }
            _ => err("object is not subscriptable"),
        }
    }

    pub fn set_item(&mut self, a: u64, k: u64, v: u64) -> R<()> {
        match self.view(a)? {
            View::Obj(_, HeapObj::List(_)) => {
                let i = self.expect_int(k, "list index")?;
                self.list_set(a, i, v)
            }
            View::Obj(_, HeapObj::Dict(_)) => self.dict_set(a, k, v),
            _ => err("object does not support item assignment"),
        }
    }

    pub fn iter_len(&mut self, a: u64) -> R<i64> {
        self.len(a)
    }

    pub fn iter_at(&mut self, a: u64, i: i64) -> R<u64> {
        match self.view(a)? {
            View::Obj(_, HeapObj::Dict(d)) => match norm_index(i, d.len()).and_then(|j| d.entries.get(j)) {
                Some(e) => Ok(e.kbits),
                None => err("iteration index out of range"),
            },
            _ => self.get_item(a, box_int48(i).unwrap_or(NULL)),
        }
    }

    pub fn list_new(&mut self, cap: i64) -> R<u64> {
        let cap = cap.clamp(0, 1024) as usize;
        self.alloc(HeapObj::List(Vec::with_capacity(cap)))
    }

    /// A list holding `items`.
    pub fn list_from(&mut self, items: &[u64]) -> R<u64> {
        if items.len() > self.quota.max_collection_len {
            return err("list too long");
        }
        self.alloc(HeapObj::List(items.to_vec()))
    }

    pub fn list_len(&self, l: u64) -> R<i64> {
        Ok(self.list_ref(l)?.1.len() as i64)
    }

    pub fn list_get(&self, l: u64, i: i64) -> R<u64> {
        let v = self.list_ref(l)?.1;
        match norm_index(i, v.len()).and_then(|j| v.get(j)) {
            Some(&x) => Ok(x),
            None => err("list index out of range"),
        }
    }

    pub fn list_set(&mut self, l: u64, i: i64, v: u64) -> R<()> {
        let (idx, len) = {
            let (idx, vec) = self.list_ref(l)?;
            (idx, vec.len())
        };
        let Some(j) = norm_index(i, len) else { return err("list index out of range") };
        if let Some(e) = self.list_at_mut(idx)?.get_mut(j) {
            *e = v;
        }
        Ok(())
    }

    pub fn list_push(&mut self, l: u64, v: u64) -> R<()> {
        let (idx, len) = {
            let (idx, vec) = self.list_ref(l)?;
            (idx, vec.len())
        };
        if len >= self.quota.max_collection_len {
            return err("list too long");
        }
        self.ensure_room(8)?;
        self.list_at_mut(idx)?.push(v);
        self.resync(idx);
        Ok(())
    }

    pub fn list_pop(&mut self, l: u64) -> R<u64> {
        let idx = self.list_ref(l)?.0;
        let Some(v) = self.list_at_mut(idx)?.pop() else { return err("pop from empty list") };
        self.resync(idx);
        Ok(v)
    }

    pub fn list_remove(&mut self, l: u64, i: i64) -> R<u64> {
        let (idx, len) = {
            let (idx, vec) = self.list_ref(l)?;
            (idx, vec.len())
        };
        let Some(j) = norm_index(i, len) else { return err("list index out of range") };
        self.charge_n(len);
        let v = self.list_at_mut(idx)?.remove(j);
        self.resync(idx);
        Ok(v)
    }

    /// `l.copy()`: a new list with the same elements.
    pub fn list_copy(&mut self, l: u64) -> R<u64> {
        let items = self.list_ref(l)?.1.clone();
        self.charge_n(items.len());
        self.list_from(&items)
    }

    /// `l.remove(v)`: removes the first element equal to `v`; traps if there is none.
    pub fn list_remove_value(&mut self, l: u64, v: u64) -> R<()> {
        let items = self.list_ref(l)?.1.clone();
        self.charge_n(items.len());
        let mut found = None;
        for (j, &x) in items.iter().enumerate() {
            if self.eq(x, v)? {
                found = Some(j);
                break;
            }
        }
        let Some(j) = found else { return err("list.remove(x): the value is not in the list") };
        let idx = self.list_ref(l)?.0;
        let list = self.list_at_mut(idx)?;
        // `eq` cannot change the list, but never index blindly
        if j < list.len() {
            list.remove(j);
        }
        self.resync(idx);
        Ok(())
    }

    /// `d.keys()`: a new list of the keys in insertion order.
    pub fn dict_keys(&mut self, d: u64) -> R<u64> {
        let keys: Vec<u64> = self.dict_ref(d)?.1.entries.iter().map(|e| e.kbits).collect();
        self.charge_n(keys.len());
        self.list_from(&keys)
    }

    pub fn dict_new(&mut self, cap: i64) -> R<u64> {
        let cap = cap.clamp(0, 1024) as usize;
        let d = DictObj { entries: Vec::with_capacity(cap), index: HashMap::with_capacity(cap), key_bytes: 0 };
        self.alloc(HeapObj::Dict(d))
    }

    pub fn dict_len(&self, d: u64) -> R<i64> {
        Ok(self.dict_ref(d)?.1.len() as i64)
    }

    pub fn dict_get(&self, d: u64, k: u64, default: u64) -> R<u64> {
        let (_, dict) = self.dict_ref(d)?;
        let key = self.key_of(k)?;
        Ok(dict.find(&key).and_then(|j| dict.entries.get(j)).map_or(default, |e| e.val))
    }

    pub fn dict_set(&mut self, d: u64, k: u64, v: u64) -> R<()> {
        let key = self.key_of(k)?;
        let (idx, existing, len) = {
            let (idx, dict) = self.dict_ref(d)?;
            (idx, dict.find(&key), dict.len())
        };
        if let Some(j) = existing {
            if let Some(e) = self.dict_at_mut(idx)?.entries.get_mut(j) {
                e.val = v;
            }
            return Ok(());
        }
        if len >= self.quota.max_collection_len {
            return err("dict too long");
        }
        let extra = 64 + if let DictKey::Str(s) = &key { s.len() } else { 0 };
        self.ensure_room(extra)?;
        self.dict_at_mut(idx)?.insert_new(key, k, v);
        self.resync(idx);
        Ok(())
    }

    pub fn dict_has(&self, d: u64, k: u64) -> R<bool> {
        let (_, dict) = self.dict_ref(d)?;
        Ok(dict.find(&self.key_of(k)?).is_some())
    }

    pub fn dict_remove(&mut self, d: u64, k: u64) -> R<bool> {
        let key = self.key_of(k)?;
        let (idx, pos, len) = {
            let (idx, dict) = self.dict_ref(d)?;
            (idx, dict.find(&key), dict.len())
        };
        let Some(pos) = pos else { return Ok(false) };
        self.charge_n(len);
        self.dict_at_mut(idx)?.remove_at(pos);
        self.resync(idx);
        Ok(true)
    }

    /// The `pos`-th entry (insertion order) as `(key, value)`.
    pub fn dict_iter_at(&self, d: u64, pos: i64) -> R<Option<(u64, u64)>> {
        let (_, dict) = self.dict_ref(d)?;
        Ok(usize::try_from(pos).ok().and_then(|p| dict.entries.get(p)).map(|e| (e.kbits, e.val)))
    }

    // ---- collection --------------------------------------------------------------------

    fn mark_bits(&mut self, bits: u64, work: &mut Vec<u32>) {
        if let Value::Obj { slot, gen_ } = decode(bits)
            && let Some(s) = self.slots.get_mut(slot as usize)
            && s.gen_ == gen_
            && !s.retired
            && s.obj.is_some()
            && !s.mark
        {
            s.mark = true;
            work.push(slot);
        }
    }

    /// Marks everything reachable from `roots` and the pinned values, frees the rest and
    /// returns how many objects were freed. Weak handles are not followed.
    pub fn collect(&mut self, roots: impl IntoIterator<Item = u64>) -> usize {
        let mut work: Vec<u32> = Vec::new();
        for r in roots {
            self.mark_bits(r, &mut work);
        }
        for i in 0..self.pinned.len() {
            let p = self.pinned[i];
            self.mark_bits(p, &mut work);
        }
        let mut marked = 0u64;
        while let Some(i) = work.pop() {
            marked += 1;
            // Take the object out so its children can be marked through `&mut self`.
            let Some(obj) = self.slots.get_mut(i as usize).and_then(|s| s.obj.take()) else { continue };
            match &obj {
                HeapObj::List(l) => {
                    for &e in l {
                        self.mark_bits(e, &mut work);
                    }
                }
                HeapObj::Dict(d) => {
                    for e in &d.entries {
                        self.mark_bits(e.kbits, &mut work);
                        self.mark_bits(e.val, &mut work);
                    }
                }
                _ => {}
            }
            if let Some(s) = self.slots.get_mut(i as usize) {
                s.obj = Some(obj);
            }
        }
        let mut freed = 0usize;
        let n = self.slots.len();
        for i in 0..n {
            let Some(s) = self.slots.get_mut(i) else { break };
            if s.obj.is_none() {
                continue;
            }
            if s.mark {
                s.mark = false;
                continue;
            }
            s.obj = None;
            self.bytes = self.bytes.saturating_sub(s.size);
            s.size = 0;
            self.objects = self.objects.saturating_sub(1);
            freed += 1;
            if s.gen_ >= MAX_GEN {
                s.retired = true;
                self.retired += 1;
            } else {
                s.gen_ += 1;
                self.free.push(i as u32);
            }
        }
        self.freed_total += freed as u64;
        self.collections += 1;
        self.pending_gc = false;
        self.last_gc_cost = marked.saturating_add(n as u64) / 16;
        self.rearm();
        freed
    }

    /// A requested collection that could not trace precisely: nothing is freed, the threshold
    /// moves out so the program is not asked again at once.
    pub fn skip_collection(&mut self) {
        self.skipped += 1;
        self.pending_gc = false;
        self.last_gc_cost = 0;
        self.gc_bytes = self.bytes.saturating_add(GC_START_BYTES);
        self.gc_objects = self.objects.saturating_add(GC_START_OBJECTS);
    }

    /// Budget units the last collection should be charged (proportional to the heap).
    pub fn last_gc_cost(&self) -> u64 {
        self.last_gc_cost
    }

    /// A weak handle to the object `strong` names (not a root; reads as null after the object
    /// is swept).
    pub fn weak_of(&self, strong: u64) -> R<u64> {
        match decode(strong) {
            Value::Obj { slot, gen_ } if self.live(slot, gen_).is_some() => Ok(box_weak(slot, gen_)),
            _ => err("not a strong handle"),
        }
    }
}

// ---- engine glue -----------------------------------------------------------------------

impl ScriptHost {
    /// The heap of the running module, created with the module's quotas on first use.
    pub fn buke_heap(&mut self) -> Result<&mut BukeHeap, Trap> {
        let Some(id) = self.current else { return err("no module is running") };
        let Some(slot) = self.modules.get_mut(id.0 as usize).and_then(Option::as_mut) else { return err("no module is running") };
        let q = slot.buke_quota;
        Ok(slot.buke.get_or_insert_with(|| BukeHeap::new(q)))
    }

    /// Moves what the running module printed into the log (`[module] line`), unless its heap
    /// keeps the output for itself (the REPL).
    pub(crate) fn buke_flush_output(&mut self) {
        let Some(id) = self.current else { return };
        let Some(slot) = self.modules.get_mut(id.0 as usize).and_then(Option::as_mut) else { return };
        let Some(heap) = slot.buke.as_mut().filter(|h| !h.captures_output() && h.has_output()) else { return };
        let text = heap.take_output();
        let name = slot.name.clone();
        for line in text.lines() {
            self.log(LogLevel::Info, format!("[{name}] {line}"));
        }
    }
}

/// Called by `drive` on `Exit::Yield`. If the yield is a collection request of the running
/// module's heap, collects (or skips, when the root maps do not cover every frame) and returns
/// the budget units to charge; `None` for any other yield.
pub(crate) fn gc_at_yield(inst: &Instance<ScriptHost>, fiber: FiberId, host: &mut ScriptHost) -> Option<u64> {
    let id = host.current?;
    // Collected before the mutable slot borrow (and only when a collection is requested).
    let pending = host.modules.get(id.0 as usize).and_then(Option::as_ref).is_some_and(|s| s.buke.as_ref().is_some_and(|h| h.gc_pending()));
    let state_roots = if pending { script_state_roots(host, id) } else { Vec::new() };
    let slot = host.modules.get_mut(id.0 as usize).and_then(Option::as_mut)?;
    let maps = slot.buke_roots.clone();
    let heap = slot.buke.as_mut().filter(|h| h.gc_pending())?;
    match gather_roots(inst, fiber, maps.as_deref()) {
        Some(mut roots) => {
            roots.extend(state_roots);
            heap.collect(roots);
            Some(heap.last_gc_cost())
        }
        None => {
            heap.skip_collection();
            Some(0)
        }
    }
}

/// The `Script.state` values of module `id` that are strong heap handles: the snapshot's (the
/// states at the start of the phase) and this lane's pending ones (not merged yet).
fn script_state_roots(host: &ScriptHost, id: ModuleId) -> Vec<u64> {
    use super::Script;
    let is_handle = |v: i64| matches!(decode(v as u64), Value::Obj { .. });
    let mut out: Vec<u64> =
        host.frame.world.query::<&Script>().iter().filter(|s| s.module == id && is_handle(s.state)).map(|s| s.state as u64).collect();
    for &(e, v) in &host.script_state {
        if is_handle(v) && host.frame.world.get::<&Script>(e).is_ok_and(|s| s.module == id) {
            out.push(v as u64);
        }
    }
    out
}

/// Every root of the fiber (registers named by the maps at each frame's site, the maps'
/// globals), or `None` if a frame has no map entry.
fn gather_roots(inst: &Instance<ScriptHost>, fiber: FiberId, maps: Option<&RootMaps>) -> Option<Vec<u64>> {
    let maps = maps?;
    let frames = inst.fiber_frames(fiber)?;
    let mut roots = Vec::new();
    for f in &frames {
        let regs = maps.sites.get(&(f.func, f.pc))?;
        for &r in regs {
            roots.push(*f.regs.get(r as usize)?);
        }
    }
    for &g in &maps.globals {
        roots.push(inst.global(g)?);
    }
    Some(roots)
}

impl Scripting {
    /// Sets the GC root maps of module `id`'s compiled code (see [`RootMaps`]); without them a
    /// collection request is skipped. Cleared by unload and by a hot reload (the new code needs
    /// its own maps).
    pub fn set_buke_roots(&mut self, id: ModuleId, maps: Arc<RootMaps>) -> bool {
        match self.modules.get_mut(id.0 as usize) {
            Some(s) => {
                s.buke_roots = Some(maps);
                true
            }
            None => false,
        }
    }

    /// The heap counters of module `id` (`None` before its first `buke.*` call, or when
    /// unloaded).
    pub fn buke_stats(&self, id: ModuleId) -> Option<BukeStats> {
        self.modules.get(id.0 as usize)?.buke.as_ref().map(BukeHeap::stats)
    }

    /// The heap of module `id`, if it has one.
    pub fn buke_heap(&self, id: ModuleId) -> Option<&BukeHeap> {
        self.modules.get(id.0 as usize)?.buke.as_ref()
    }

    /// The heap of module `id`, created with the module's quotas if it has none yet (for the
    /// REPL, which keeps its own values in it). `None` for an unknown or unloaded module.
    pub fn buke_heap_mut(&mut self, id: ModuleId) -> Option<&mut BukeHeap> {
        let s = self.modules.get_mut(id.0 as usize).filter(|s| s.loaded)?;
        let q = s.buke_quota;
        Some(s.buke.get_or_insert_with(|| BukeHeap::new(q)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heap() -> BukeHeap {
        BukeHeap::new(BukeQuota::default())
    }

    fn s(h: &mut BukeHeap, t: &str) -> u64 {
        h.alloc_str(t).unwrap()
    }

    fn i(v: i64) -> u64 {
        box_int48(v).unwrap()
    }

    fn msg(r: R<impl std::fmt::Debug>) -> String {
        match r {
            Err(Trap::Host(m)) => m,
            other => panic!("expected a host trap, got {other:?}"),
        }
    }

    #[test]
    fn alloc_free_reuse_bumps_the_generation() {
        let mut h = heap();
        let a = s(&mut h, "one");
        let Value::Obj { slot, gen_ } = decode(a) else { panic!() };
        assert_eq!(gen_, 1, "generations start at 1");
        assert_eq!(h.collect([]), 1);
        assert_eq!(h.stats().live_objects, 0);
        let b = s(&mut h, "two");
        let Value::Obj { slot: s2, gen_: g2 } = decode(b) else { panic!() };
        assert_eq!((s2, g2), (slot, 2), "the slot is reused with the next generation");
        assert!(msg(h.str_of(a)).contains("stale"));
        assert_eq!(h.str_of(b).unwrap(), "two");
    }

    #[test]
    fn stale_handle_traps_everywhere() {
        let mut h = heap();
        let a = h.list_new(0).unwrap();
        h.collect([]);
        let _fresh = h.list_new(0).unwrap();
        for r in [h.list_len(a).map(|_| ()), h.list_push(a, NULL), h.type_of(a).map(|_| ()), h.truthy(a).map(|_| ())] {
            assert!(msg(r).contains("stale"));
        }
        assert!(msg(h.repr_limited(a, 100)).contains("stale"));
        assert!(msg(h.eq(a, NULL)).contains("stale"));
        // a made-up handle to a slot that never existed
        assert!(msg(h.str_of(box_obj(999, 1))).contains("stale"));
        // generation 0 is never valid
        assert!(msg(h.str_of(box_obj(0, 0))).contains("stale"));
    }

    #[test]
    fn generation_wrap_retires_the_slot() {
        let mut h = heap();
        let a = s(&mut h, "x");
        let Value::Obj { slot, .. } = decode(a) else { panic!() };
        h.slots[slot as usize].gen_ = MAX_GEN;
        let old = box_obj(slot, MAX_GEN);
        assert_eq!(h.str_of(old).unwrap(), "x");
        assert_eq!(h.collect([]), 1);
        assert_eq!(h.stats().retired_slots, 1);
        assert!(msg(h.str_of(old)).contains("stale"));
        // the retired slot is never handed out again, and the wrapped generation 0 is not valid
        for _ in 0..8 {
            let n = s(&mut h, "y");
            let Value::Obj { slot: s2, .. } = decode(n) else { panic!() };
            assert_ne!(s2, slot);
        }
        assert!(msg(h.str_of(box_obj(slot, 0))).contains("stale"));
        assert!(msg(h.str_of(box_obj(slot, 1))).contains("stale"));
    }

    #[test]
    fn cycles_are_collected() {
        let mut h = heap();
        let l = h.list_new(0).unwrap();
        h.list_push(l, l).unwrap();
        let d1 = h.dict_new(0).unwrap();
        let d2 = h.dict_new(0).unwrap();
        let k = s(&mut h, "k");
        h.dict_set(d1, k, d2).unwrap();
        h.dict_set(d2, k, d1).unwrap();
        assert_eq!(h.stats().live_objects, 4);
        assert_eq!(h.collect([]), 4);
        assert_eq!(h.stats().live_objects, 0);
        assert_eq!(h.stats().bytes, 0);
    }

    #[test]
    fn roots_and_pins_keep_values_alive() {
        let mut h = heap();
        let inner = s(&mut h, "inner");
        let l = h.list_new(0).unwrap();
        h.list_push(l, inner).unwrap();
        let junk = s(&mut h, "junk");
        assert_eq!(h.collect([l]), 1);
        assert_eq!(h.str_of(inner).unwrap(), "inner");
        assert!(msg(h.str_of(junk)).contains("stale"));
        h.pin(l);
        assert_eq!(h.collect([]), 0, "pinned");
        h.unpin(l);
        assert_eq!(h.collect([]), 2);
    }

    #[test]
    fn weak_is_not_a_root() {
        let mut h = heap();
        let strong = s(&mut h, "obj");
        let weak = h.weak_of(strong).unwrap();
        assert_eq!(h.type_of(weak).unwrap(), T_WEAK);
        assert_eq!(h.str_of(weak).unwrap(), "obj", "a live weak reads through");
        assert_eq!(h.collect([weak]), 1, "a weak handle does not keep it alive");
        assert_eq!(h.type_of(weak).unwrap(), T_NULL, "a dead weak reads as null");
        assert!(!h.truthy(weak).unwrap());
        assert_eq!(h.repr(weak), "null");
    }

    #[test]
    fn quotas_trap_cleanly() {
        let q = BukeQuota { max_heap_bytes: 4096, max_objects: 8, max_string_bytes: 64, max_collection_len: 4 };
        let mut h = BukeHeap::new(q);
        // string length
        assert!(msg(h.alloc_str(&"x".repeat(65))).contains("too long"));
        assert!(h.alloc_str(&"x".repeat(64)).is_ok());
        // collection length
        let l = h.list_new(0).unwrap();
        for k in 0..4 {
            h.list_push(l, i(k)).unwrap();
        }
        assert!(msg(h.list_push(l, i(9))).contains("too long"));
        let d = h.dict_new(0).unwrap();
        for k in 0..4 {
            h.dict_set(d, i(k), NULL).unwrap();
        }
        assert!(msg(h.dict_set(d, i(10), NULL)).contains("too long"));
        h.dict_set(d, i(0), i(1)).unwrap(); // overwriting an existing key is fine
        // concat / repeat results are checked before they are built
        let a = s(&mut h, &"a".repeat(40));
        assert!(msg(h.str_concat(a, a)).contains("too long"));
        assert!(msg(h.binop(BINOP_MUL, a, i(3))).contains("too long"));
        // objects: 4 so far (str, list, dict, str) + 64-char str = 5; fill up to 8
        h.collect([]);
        for _ in 0..8 {
            h.alloc_str("o").unwrap();
        }
        assert!(msg(h.alloc_str("o")).contains("heap limit"));
        // bytes
        let mut h = BukeHeap::new(BukeQuota { max_heap_bytes: 256, ..BukeQuota::default() });
        let mut last = Ok(0);
        for _ in 0..20 {
            last = h.alloc_str(&"z".repeat(100));
            if last.is_err() {
                break;
            }
        }
        assert!(msg(last).contains("heap limit"));
        assert!(h.stats().bytes <= 256);
    }

    #[test]
    fn accounting_follows_mutation_and_collection() {
        let mut h = heap();
        let l = h.list_new(0).unwrap();
        let before = h.stats().bytes;
        for k in 0..100 {
            h.list_push(l, i(k)).unwrap();
        }
        assert_eq!(h.stats().bytes, before + 800);
        h.list_pop(l).unwrap();
        assert_eq!(h.stats().bytes, before + 792);
        h.list_remove(l, 0).unwrap();
        assert_eq!(h.stats().bytes, before + 784);
        h.collect([]);
        assert_eq!(h.stats().bytes, 0);
        assert_eq!(h.stats().live_objects, 0);
    }

    #[test]
    fn soft_threshold_requests_a_collection() {
        let mut h = heap();
        assert!(!h.gc_pending());
        let big = "q".repeat(100_000);
        h.alloc_str(&big).unwrap();
        assert!(!h.gc_pending());
        h.alloc_str(&big).unwrap();
        h.alloc_str(&big).unwrap();
        assert!(h.gc_pending(), "over 256 KiB");
        h.collect([]);
        assert!(!h.gc_pending());
        // object-count threshold
        for _ in 0..GC_START_OBJECTS {
            h.alloc_str("").unwrap();
        }
        assert!(h.gc_pending());
        h.skip_collection();
        assert!(!h.gc_pending());
        assert_eq!(h.stats().skipped_collections, 1);
        assert_eq!(h.stats().live_objects, GC_START_OBJECTS, "a skip frees nothing");
    }

    #[test]
    fn dict_keeps_insertion_order_across_removals() {
        let mut h = heap();
        let d = h.dict_new(0).unwrap();
        let names = ["a", "b", "c", "d", "e"];
        for (n, name) in names.iter().enumerate() {
            let k = s(&mut h, name);
            h.dict_set(d, k, i(n as i64)).unwrap();
        }
        let b = s(&mut h, "b");
        let d_key = s(&mut h, "d");
        assert!(h.dict_remove(d, b).unwrap());
        assert!(!h.dict_remove(d, b).unwrap());
        assert!(h.dict_remove(d, d_key).unwrap());
        let a = s(&mut h, "a");
        h.dict_set(d, a, i(100)).unwrap(); // existing key keeps its place
        let b2 = s(&mut h, "b");
        h.dict_set(d, b2, i(7)).unwrap(); // re-added goes last
        let mut keys = Vec::new();
        let mut pos = 0;
        while let Some((k, v)) = h.dict_iter_at(d, pos).unwrap() {
            keys.push((h.str_of(k).unwrap().to_string(), h.unbox_i64(v).unwrap()));
            pos += 1;
        }
        assert_eq!(keys, [("a".into(), 100), ("c".into(), 2), ("e".into(), 4), ("b".into(), 7)]);
        assert_eq!(h.dict_len(d).unwrap(), 4);
        let c = s(&mut h, "c");
        assert_eq!(h.dict_get(d, c, NULL).unwrap(), i(2));
        assert_eq!(h.dict_get(d, d_key, i(-1)).unwrap(), i(-1));
        assert!(h.dict_has(d, c).unwrap() && !h.dict_has(d, d_key).unwrap());
        assert_eq!(h.dict_iter_at(d, -1).unwrap(), None);
        assert_eq!(h.dict_iter_at(d, 4).unwrap(), None);
        assert_eq!(h.repr(d), "{'a': 100, 'c': 2, 'e': 4, 'b': 7}");
    }

    #[test]
    fn dict_keys_follow_python_hashing() {
        let mut h = heap();
        let d = h.dict_new(0).unwrap();
        h.dict_set(d, i(1), i(10)).unwrap();
        assert_eq!(h.dict_get(d, box_f64(1.0), NULL).unwrap(), i(10), "1.0 is the key 1");
        h.dict_set(d, box_f64(1.0), i(11)).unwrap();
        assert_eq!(h.dict_len(d).unwrap(), 1);
        h.dict_set(d, box_f64(0.5), i(5)).unwrap();
        h.dict_set(d, box_f64(-0.0), i(6)).unwrap();
        h.dict_set(d, i(0), i(7)).unwrap();
        assert_eq!(h.dict_len(d).unwrap(), 3);
        let big = h.box_i64(1 << 60).unwrap();
        h.dict_set(d, big, i(8)).unwrap();
        let big2 = h.box_i64(1 << 60).unwrap();
        assert_ne!(big, big2);
        assert_eq!(h.dict_get(d, big2, NULL).unwrap(), i(8), "equal Int64 cells are one key");
        let l = h.list_new(0).unwrap();
        assert!(msg(h.dict_set(d, l, NULL)).contains("unhashable"));
        assert!(msg(h.get_item(d, i(99))).contains("key not found"));
    }

    #[test]
    fn repr_of_nested_and_cyclic_values() {
        let mut h = heap();
        let l = h.list_new(0).unwrap();
        let name = s(&mut h, "it's");
        let nl = s(&mut h, "a\nb");
        let d = h.dict_new(0).unwrap();
        h.dict_set(d, name, box_f64(2.5)).unwrap();
        for v in [i(1), box_f64(1.0), TRUE, NULL, name, nl, d, box_f64(f64::NAN), box_f64(f64::INFINITY)] {
            h.list_push(l, v).unwrap();
        }
        assert_eq!(h.repr(l), "[1, 1.0, true, null, 'it\\'s', 'a\\nb', {'it\\'s': 2.5}, nan, inf]");
        // self-reference
        h.list_push(l, l).unwrap();
        assert!(h.repr(l).ends_with(", [...]]"), "{}", h.repr(l));
        h.dict_set(d, i(1), d).unwrap();
        assert!(h.repr(d).contains("{...}"));
        assert_eq!(h.repr(box_f64(-0.0)), "-0.0");
        assert_eq!(h.repr(box_f64(1e21)), "1e21");
        let big = h.box_i64(i64::MIN).unwrap();
        assert_eq!(h.repr(big), i64::MIN.to_string());
        // str() of a string is itself, of anything else its repr
        assert_eq!(h.to_str(name).unwrap(), name);
        let t = h.to_str(i(5)).unwrap();
        assert_eq!(h.str_of(t).unwrap(), "5");
        // a deeply nested list stops at the depth limit instead of overflowing the stack
        let mut cur = h.list_new(0).unwrap();
        for _ in 0..500 {
            let n = h.list_new(0).unwrap();
            h.list_push(n, cur).unwrap();
            cur = n;
        }
        assert!(h.repr(cur).contains("[...]"));
    }

    #[test]
    fn repr_blowup_is_bounded() {
        // x = [y, y]; y = [z, z]; ... : the text is exponential in the depth
        let mut h = BukeHeap::new(BukeQuota { max_string_bytes: 4096, ..BukeQuota::default() });
        let mut cur = h.list_new(0).unwrap();
        for _ in 0..40 {
            let n = h.list_new(0).unwrap();
            h.list_push(n, cur).unwrap();
            h.list_push(n, cur).unwrap();
            cur = n;
        }
        assert!(msg(h.repr_obj(cur)).contains("too long"));
        assert!(h.repr(cur).starts_with("<error"));
        // and so is comparing it with a twin
        let mut twin = h.list_new(0).unwrap();
        for _ in 0..40 {
            let n = h.list_new(0).unwrap();
            h.list_push(n, twin).unwrap();
            h.list_push(n, twin).unwrap();
            twin = n;
        }
        let r = h.eq(cur, twin);
        assert!(r.is_err() || r == Ok(true));
    }

    #[test]
    fn eq_semantics() {
        let mut h = heap();
        assert!(h.eq(i(1), box_f64(1.0)).unwrap());
        assert!(h.eq(TRUE, i(1)).unwrap());
        assert!(!h.eq(i(1), box_f64(1.5)).unwrap());
        assert!(!h.eq(box_f64(f64::NAN), box_f64(f64::NAN)).unwrap());
        assert!(h.eq(NULL, NULL).unwrap());
        assert!(!h.eq(NULL, i(0)).unwrap());
        let (a, b) = (s(&mut h, "abc"), s(&mut h, "abc"));
        assert_ne!(a, b);
        assert!(h.eq(a, b).unwrap());
        let c = s(&mut h, "abd");
        assert!(!h.eq(a, c).unwrap());
        assert!(!h.eq(a, i(1)).unwrap());
        let (l1, l2) = (h.list_new(0).unwrap(), h.list_new(0).unwrap());
        for l in [l1, l2] {
            h.list_push(l, a).unwrap();
            h.list_push(l, i(2)).unwrap();
        }
        assert!(h.eq(l1, l2).unwrap());
        h.list_push(l2, NULL).unwrap();
        assert!(!h.eq(l1, l2).unwrap());
        let (d1, d2) = (h.dict_new(0).unwrap(), h.dict_new(0).unwrap());
        let (ka, kb) = (s(&mut h, "x"), s(&mut h, "y"));
        h.dict_set(d1, ka, i(1)).unwrap();
        h.dict_set(d1, kb, l1).unwrap();
        h.dict_set(d2, kb, l2).unwrap(); // different insertion order, different list
        h.dict_set(d2, ka, i(1)).unwrap();
        assert!(!h.eq(d1, d2).unwrap());
        h.list_pop(l2).unwrap();
        assert!(h.eq(d1, d2).unwrap(), "dict equality ignores order");
        // a list is equal to itself even when cyclic; two distinct cycles trap instead of looping
        let c1 = h.list_new(0).unwrap();
        h.list_push(c1, c1).unwrap();
        let c2 = h.list_new(0).unwrap();
        h.list_push(c2, c2).unwrap();
        assert!(h.eq(c1, c1).unwrap());
        assert!(msg(h.eq(c1, c2)).contains("too deep"));
        let e1 = h.box_entity(0x1_0000_0002).unwrap();
        let e2 = h.box_entity(0x1_0000_0002).unwrap();
        assert!(h.eq(e1, e2).unwrap());
        assert_eq!(h.unbox_entity(e1).unwrap(), 0x1_0000_0002);
        assert!(msg(h.unbox_entity(a)).contains("entity"));
    }

    #[test]
    fn arithmetic_semantics() {
        let mut h = heap();
        let op = |h: &mut BukeHeap, o, a, b| h.binop(o, a, b);
        let v = op(&mut h, BINOP_ADD, i(2), i(3)).unwrap();
        assert_eq!(v, i(5));
        assert_eq!(op(&mut h, BINOP_SUB, i(2), i(3)).unwrap(), i(-1));
        assert_eq!(op(&mut h, BINOP_MUL, i(6), TRUE).unwrap(), i(6), "bool is an int");
        assert_eq!(op(&mut h, BINOP_DIV, i(1), i(2)).unwrap(), box_f64(0.5), "int / int is a float");
        assert_eq!(op(&mut h, BINOP_DIV, i(4), i(2)).unwrap(), box_f64(2.0));
        assert_eq!(op(&mut h, BINOP_FLOORDIV, i(-7), i(2)).unwrap(), i(-4));
        assert_eq!(op(&mut h, BINOP_FLOORDIV, i(7), i(-2)).unwrap(), i(-4));
        assert_eq!(op(&mut h, BINOP_FLOORDIV, box_f64(7.5), i(2)).unwrap(), box_f64(3.0));
        assert_eq!(op(&mut h, BINOP_MOD, i(-7), i(3)).unwrap(), i(2));
        assert_eq!(op(&mut h, BINOP_MOD, i(7), i(-3)).unwrap(), i(-2));
        assert_eq!(op(&mut h, BINOP_MOD, box_f64(-7.5), i(2)).unwrap(), box_f64(0.5));
        assert_eq!(op(&mut h, BINOP_POW, i(2), i(10)).unwrap(), i(1024));
        assert_eq!(op(&mut h, BINOP_POW, i(2), i(-1)).unwrap(), box_f64(0.5));
        let huge = h.box_i64(i64::MAX).unwrap();
        assert_eq!(op(&mut h, BINOP_POW, i(-1), huge).unwrap(), i(-1));
        assert_eq!(op(&mut h, BINOP_ADD, i(1), box_f64(0.5)).unwrap(), box_f64(1.5));
        // overflow beyond i64 traps; beyond i48 is an Int64 cell that round-trips
        let max = h.box_i64(i64::MAX).unwrap();
        assert_eq!(tag(max), TAG_OBJ);
        assert_eq!(h.unbox_i64(max).unwrap(), i64::MAX);
        assert!(msg(op(&mut h, BINOP_ADD, max, i(1))).contains("overflow"));
        let min = h.box_i64(i64::MIN).unwrap();
        assert_eq!(op(&mut h, BINOP_MOD, min, i(-1)).unwrap(), i(0), "MIN % -1 is 0, not a panic");
        assert!(msg(op(&mut h, BINOP_SUB, min, i(1))).contains("overflow"));
        assert!(msg(op(&mut h, BINOP_MUL, max, i(2))).contains("overflow"));
        assert!(msg(op(&mut h, BINOP_POW, i(3), i(100))).contains("overflow"));
        assert!(msg(op(&mut h, BINOP_FLOORDIV, min, i(-1))).contains("overflow"));
        assert!(msg(h.unop(UNOP_NEG, min)).contains("overflow"));
        let r = op(&mut h, BINOP_ADD, i(INT48_MAX), i(1)).unwrap();
        assert_eq!(h.unbox_i64(r).unwrap(), INT48_MAX + 1);
        let r = op(&mut h, BINOP_SUB, r, i(1)).unwrap();
        assert_eq!(r, i(INT48_MAX), "results box small again when they fit");
        // division by zero
        for o in [BINOP_DIV, BINOP_FLOORDIV, BINOP_MOD] {
            assert!(msg(op(&mut h, o, i(1), i(0))).contains("division by zero"));
            assert!(msg(op(&mut h, o, box_f64(1.0), box_f64(0.0))).contains("division by zero"));
        }
        assert!(msg(op(&mut h, BINOP_POW, i(0), i(-1))).contains("division by zero"));
        // comparisons
        assert_eq!(op(&mut h, BINOP_LT, i(1), box_f64(1.5)).unwrap(), TRUE);
        assert_eq!(op(&mut h, BINOP_GE, i(1), i(2)).unwrap(), FALSE);
        assert_eq!(op(&mut h, BINOP_LT, box_f64(f64::NAN), i(2)).unwrap(), FALSE);
        assert_eq!(op(&mut h, BINOP_EQ, i(1), box_f64(1.0)).unwrap(), TRUE);
        assert_eq!(op(&mut h, BINOP_NE, i(1), NULL).unwrap(), TRUE);
        let (a, b) = (s(&mut h, "apple"), s(&mut h, "banana"));
        assert_eq!(op(&mut h, BINOP_LT, a, b).unwrap(), TRUE);
        assert!(msg(op(&mut h, BINOP_LT, a, i(1))).contains("cannot order"));
        assert!(msg(op(&mut h, BINOP_SUB, a, b)).contains("unsupported"));
        assert!(msg(op(&mut h, 99, i(1), i(1))).contains("unknown operator"));
        // unary
        assert_eq!(h.unop(UNOP_NEG, i(5)).unwrap(), i(-5));
        assert_eq!(h.unop(UNOP_NEG, box_f64(0.0)).unwrap(), box_f64(-0.0));
        assert_eq!(h.unop(UNOP_POS, TRUE).unwrap(), i(1));
        assert_eq!(h.unop(UNOP_NOT, i(0)).unwrap(), TRUE);
        assert_eq!(h.unop(UNOP_NOT, a).unwrap(), FALSE);
        assert!(msg(h.unop(UNOP_NEG, a)).contains("unsupported"));
        // NaN results are canonical
        let nan = op(&mut h, BINOP_SUB, box_f64(f64::INFINITY), box_f64(f64::INFINITY)).unwrap();
        assert_eq!(nan, CANON_NAN);
    }

    #[test]
    fn sequence_operators() {
        let mut h = heap();
        let (a, b) = (s(&mut h, "ab"), s(&mut h, "cd"));
        let ab = h.binop(BINOP_ADD, a, b).unwrap();
        assert_eq!(h.str_of(ab).unwrap(), "abcd");
        let r = h.binop(BINOP_MUL, a, i(3)).unwrap();
        assert_eq!(h.str_of(r).unwrap(), "ababab");
        let r = h.binop(BINOP_MUL, i(2), a).unwrap();
        assert_eq!(h.str_of(r).unwrap(), "abab");
        let r = h.binop(BINOP_MUL, a, i(-1)).unwrap();
        assert_eq!(h.str_of(r).unwrap(), "");
        let (l1, l2) = (h.list_new(0).unwrap(), h.list_new(0).unwrap());
        h.list_push(l1, i(1)).unwrap();
        h.list_push(l2, i(2)).unwrap();
        let l3 = h.binop(BINOP_ADD, l1, l2).unwrap();
        assert_eq!(h.repr(l3), "[1, 2]");
        let l4 = h.binop(BINOP_MUL, l3, i(2)).unwrap();
        assert_eq!(h.repr(l4), "[1, 2, 1, 2]");
        assert!(msg(h.binop(BINOP_ADD, l1, a)).contains("not a str"));
        // in
        assert_eq!(h.binop(BINOP_IN, a, ab).unwrap(), TRUE);
        assert_eq!(h.binop(BINOP_IN, b, a).unwrap(), FALSE);
        assert_eq!(h.binop(BINOP_IN, i(2), l3).unwrap(), TRUE);
        assert_eq!(h.binop(BINOP_IN, i(3), l3).unwrap(), FALSE);
        let d = h.dict_new(0).unwrap();
        h.dict_set(d, a, NULL).unwrap();
        assert_eq!(h.binop(BINOP_IN, a, d).unwrap(), TRUE);
        assert_eq!(h.binop(BINOP_IN, b, d).unwrap(), FALSE);
        assert!(msg(h.binop(BINOP_IN, i(1), i(2))).contains("'in'"));
    }

    #[test]
    fn strings_and_indexing() {
        let mut h = heap();
        let t = s(&mut h, "héllo");
        assert_eq!(h.str_len(t).unwrap(), 5);
        assert_eq!(h.len(t).unwrap(), 5);
        for (a, b, want) in [(1, 3, "él"), (-3, 100, "llo"), (-100, 2, "hé"), (3, 1, ""), (2, 2, "")] {
            let r = h.str_slice(t, a, b).unwrap();
            assert_eq!(h.str_of(r).unwrap(), want, "[{a}:{b}]");
        }
        let c = h.get_item(t, i(1)).unwrap();
        assert_eq!(h.str_of(c).unwrap(), "é");
        let c = h.get_item(t, i(-1)).unwrap();
        assert_eq!(h.str_of(c).unwrap(), "o");
        assert!(msg(h.get_item(t, i(5))).contains("out of range"));
        assert!(msg(h.get_item(t, NULL)).contains("must be an int"));
        let (bytes, full) = h.str_export_bytes(t, 3).unwrap();
        assert_eq!((bytes.as_slice(), full), ("hé".as_bytes().get(..3).unwrap(), 6));
        assert_eq!(h.str_export_bytes(t, -1).unwrap(), (vec![], 6));
        assert_eq!(h.str_export_bytes(t, i64::MAX).unwrap().0.len(), 6);
        assert!(msg(h.str_of(i(1))).contains("not a str"));
        // lists
        let l = h.list_new(-5).unwrap();
        for k in 0..5 {
            h.list_push(l, i(k * 10)).unwrap();
        }
        assert_eq!(h.get_item(l, i(-1)).unwrap(), i(40));
        h.set_item(l, i(-5), i(-1)).unwrap();
        assert_eq!(h.list_get(l, 0).unwrap(), i(-1));
        assert_eq!(h.list_remove(l, 1).unwrap(), i(10));
        assert_eq!(h.list_pop(l).unwrap(), i(40));
        assert_eq!(h.list_len(l).unwrap(), 3);
        assert!(msg(h.list_get(l, 3)).contains("out of range"));
        assert!(msg(h.list_get(l, i64::MIN)).contains("out of range"));
        assert!(msg(h.list_set(l, -4, NULL)).contains("out of range"));
        assert!(msg(h.list_remove(l, 99)).contains("out of range"));
        let empty = h.list_new(0).unwrap();
        assert!(msg(h.list_pop(empty)).contains("empty"));
        assert!(msg(h.list_len(t)).contains("not a list"));
        assert_eq!(h.iter_len(l).unwrap(), 3);
        assert_eq!(h.iter_at(l, 2).unwrap(), i(30));
        let d = h.dict_new(0).unwrap();
        h.dict_set(d, t, i(1)).unwrap();
        assert_eq!(h.iter_at(d, 0).unwrap(), t);
        assert!(msg(h.iter_at(d, 1)).contains("out of range"));
    }

    #[test]
    fn scalars_truthiness_and_type_codes() {
        let mut h = heap();
        let big = h.box_i64(1 << 50).unwrap();
        let st = s(&mut h, "");
        let l = h.list_new(0).unwrap();
        let ent = h.box_entity(7).unwrap();
        let cases: [(u64, i32, bool); 10] = [
            (NULL, T_NULL, false),
            (TRUE, T_BOOL, true),
            (i(0), T_INT, false),
            (big, T_INT, true),
            (box_f64(0.0), T_FLOAT, false),
            (st, T_STR, false),
            (l, T_LIST, false),
            (ent, T_ENTITY, true),
            (box_sym(3), T_SYMBOL, true),
            (box_func(1, 2), T_FUNC, true),
        ];
        for (v, t, truth) in cases {
            assert_eq!(h.type_of(v).unwrap(), t, "{v:#x}");
            assert_eq!(h.truthy(v).unwrap(), truth, "{v:#x}");
        }
        assert!(msg(h.type_of(0xFFFD_0000_0000_0001)).contains("reserved"));
        assert_eq!(h.to_f64(i(3)).unwrap(), 3.0);
        assert_eq!(h.to_f64(box_f64(2.5)).unwrap(), 2.5);
        assert!(msg(h.to_f64(st)).contains("expected float, got str"));
        assert!(msg(h.unbox_i64(box_f64(1.0))).contains("expected int, got float"));
        assert!(msg(h.unbox_i64(st)).contains("expected int, got str"));
        assert_eq!(h.unbox_i64(TRUE).unwrap(), 1);
    }

    #[test]
    fn output_is_capped() {
        let mut h = heap();
        let t = s(&mut h, "hello");
        h.print(t).unwrap();
        h.print(i(42)).unwrap();
        assert_eq!(h.take_output(), "hello\n42\n");
        let line = "x".repeat(1000);
        for _ in 0..100 {
            h.write_output(&line);
        }
        let out = h.take_output();
        assert!(out.len() <= OUTPUT_CAP + OUTPUT_TRUNCATED.len());
        assert!(out.ends_with("[output truncated]\n"));
        assert!(!h.has_output());
        h.write_output("again");
        assert_eq!(h.take_output(), "again", "taking the output re-arms the cap");
    }

    #[test]
    fn charges_scale_with_the_work() {
        let mut h = heap();
        let big = "z".repeat(64 * 1000);
        let a = h.alloc_str(&big).unwrap();
        assert!(h.take_charge() >= 1000);
        assert_eq!(h.take_charge(), 0);
        h.str_len(a).unwrap();
        assert!(h.take_charge() >= 1000);
    }

    #[test]
    fn dict_removal_reindexes() {
        let mut h = heap();
        let d = h.dict_new(0).unwrap();
        for k in 0..50 {
            h.dict_set(d, i(k), i(k * 2)).unwrap();
        }
        for k in (0..50).step_by(3) {
            assert!(h.dict_remove(d, i(k)).unwrap());
        }
        for k in 0..50 {
            let want = if k % 3 == 0 { None } else { Some(i(k * 2)) };
            assert_eq!(h.dict_get(d, i(k), NULL).unwrap(), want.unwrap_or(NULL), "key {k}");
        }
        assert_eq!(h.dict_len(d).unwrap(), 33);
        // size accounting returns to the base after everything is removed
        for k in 0..50 {
            let _ = h.dict_remove(d, i(k));
        }
        assert_eq!(h.stats().bytes, 2 * OBJ_BASE);
    }

    #[test]
    fn int_and_float_conversions() {
        let mut h = heap();
        let t = s(&mut h, " 12 ");
        let r = h.convert_int(t).unwrap();
        assert_eq!(h.unbox_i64(r).unwrap(), 12);
        let t = s(&mut h, "-9223372036854775808");
        let r = h.convert_int(t).unwrap();
        assert_eq!(h.unbox_i64(r).unwrap(), i64::MIN);
        assert_eq!(h.convert_int(box_f64(-2.9)).map(|r| h.unbox_i64(r).unwrap()).unwrap(), -2);
        assert_eq!(h.convert_int(TRUE).map(|r| h.unbox_i64(r).unwrap()).unwrap(), 1);
        assert_eq!(h.convert_int(i(5)).unwrap(), i(5));
        let bad = s(&mut h, "twelve");
        assert!(msg(h.convert_int(bad)).contains("cannot convert \"twelve\" to int"));
        let big = s(&mut h, "9223372036854775808");
        assert!(msg(h.convert_int(big)).contains("cannot convert"));
        assert!(msg(h.convert_int(box_f64(f64::NAN))).contains("cannot convert nan"));
        assert!(msg(h.convert_int(box_f64(1e300))).contains("out of range"));
        assert!(msg(h.convert_int(NULL)).contains("got null"));
        let l = h.list_new(0).unwrap();
        assert!(msg(h.convert_int(l)).contains("got list"));
        let t = s(&mut h, "2.5");
        assert_eq!(decode(h.convert_float(t).unwrap()), Value::F64(2.5));
        assert_eq!(decode(h.convert_float(i(3)).unwrap()), Value::F64(3.0));
        assert_eq!(decode(h.convert_float(TRUE).unwrap()), Value::F64(1.0));
        let bad = s(&mut h, "2,5");
        assert!(msg(h.convert_float(bad)).contains("cannot convert \"2,5\" to float"));
        assert!(msg(h.convert_float(NULL)).contains("got null"));
        // long strings are clipped in the message
        let long = s(&mut h, &"x".repeat(100));
        let m = msg(h.convert_int(long));
        assert!(m.contains("...") && m.len() < 120, "{m}");
    }

    #[test]
    fn list_copy_remove_value_and_dict_keys() {
        let mut h = heap();
        let l = h.list_new(0).unwrap();
        for x in [5, 6, 5, 7] {
            h.list_push(l, i(x)).unwrap();
        }
        let c = h.list_copy(l).unwrap();
        assert_ne!(c, l);
        h.list_remove_value(l, i(5)).unwrap();
        assert_eq!(h.repr(l), "[6, 5, 7]");
        assert_eq!(h.repr(c), "[5, 6, 5, 7]", "the copy is independent");
        let st = s(&mut h, "k");
        let ls = h.list_new(0).unwrap();
        h.list_push(ls, st).unwrap();
        let again = s(&mut h, "k");
        h.list_remove_value(ls, again).unwrap();
        assert_eq!(h.list_len(ls).unwrap(), 0, "removal is by equality, not identity");
        assert!(msg(h.list_remove_value(ls, i(1))).contains("not in the list"));
        assert!(msg(h.list_copy(i(1))).contains("not a list"));
        let d = h.dict_new(0).unwrap();
        for (k, v) in [("b", 1), ("a", 2), ("c", 3)] {
            let k = s(&mut h, k);
            h.dict_set(d, k, i(v)).unwrap();
        }
        let ks = h.dict_keys(d).unwrap();
        assert_eq!(h.repr(ks), "['b', 'a', 'c']");
        assert_eq!(h.dict_len(d).unwrap(), 3);
        assert!(msg(h.dict_keys(l)).contains("not a dict"));
    }
}
