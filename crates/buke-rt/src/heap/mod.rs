//! Per-module object heap: generational slots, quotas, pins, stats and scalar boxing.

mod bytes;
mod collection;
pub(crate) mod object;
mod operator;
pub(crate) mod text;
pub(crate) mod value;

use std::sync::Arc;

use buke::abi::{
    MAX_SLOTS, T_BOOL, T_BYTES, T_CELL, T_DICT, T_ENTITY, T_FLOAT, T_FUNC, T_INSTANCE, T_INT, T_LIST, T_NULL, T_STR, T_SYMBOL, T_VALUE,
    T_WEAK, Value, box_obj, decode,
};
use buke::metadata::{ClassId, LayoutId, RuntimeMeta, TargetId};
use efevm::Trap;

pub use collection::{DictEntry, DictKey, DictObj};
pub use object::{ClassEntry, ClassTables, InspectTarget};

pub(crate) type R<T> = Result<T, Trap>;

pub(crate) fn err<T>(msg: impl AsRef<str>) -> R<T> {
    Err(Trap::Host(format!("buke: {}", msg.as_ref())))
}

pub(crate) fn stale<T>() -> R<T> {
    err("stale handle")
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
pub(crate) const GC_START_BYTES: usize = 256 * 1024;
pub(crate) const GC_START_OBJECTS: usize = 4096;
/// Cap of the captured `print` output.
pub const OUTPUT_CAP: usize = 64 * 1024;
pub(crate) const OUTPUT_TRUNCATED: &str = "[output truncated]\n";
/// Accounted size of an object header.
pub(crate) const OBJ_BASE: usize = 32;
/// Budget units charged per 64 elements / bytes of an O(n) host operation.
pub(crate) const CHARGE_DIV: usize = 64;
/// Recursion limit of `repr` and `==`.
pub(crate) const MAX_DEPTH: u32 = 64;
/// Element comparisons one `==` may do.
pub(crate) const MAX_EQ_STEPS: u64 = 1_000_000;

/// What a heap slot holds.
#[derive(Debug)]
pub enum HeapObj {
    Int64(i64),
    Entity(u64),
    Str(Box<str>),
    Bytes(Vec<u8>),
    List(Vec<u64>),
    Dict(DictObj),
    /// Immutable boxed struct or vector; `lanes` are raw registers and are never scanned by GC.
    Value {
        layout: LayoutId,
        lanes: Box<[u64]>,
    },
    /// Plain class instance; every field holds a traceable `Any`.
    Instance {
        class: ClassId,
        fields: Box<[u64]>,
    },
    /// `@script` class instance with List-compatible storage (§4.5); every entry holds a traceable `Any`.
    ScriptInstance {
        class: ClassId,
        fields: Vec<u64>,
    },
    /// Mutable lexical capture cell shared between an activation and closures.
    Cell {
        value: u64,
    },
    /// Function closure carrying its dynamic call target and traceable capture slots.
    Closure {
        target: TargetId,
        captures: Box<[u64]>,
    },
    /// Instance method bound to a strong receiver handle.
    BoundMethod {
        receiver: u64,
        target: TargetId,
    },
}

fn obj_size(o: &HeapObj) -> usize {
    match o {
        HeapObj::Int64(_) | HeapObj::Entity(_) => OBJ_BASE,
        HeapObj::Str(s) => OBJ_BASE + s.len(),
        HeapObj::Bytes(b) => OBJ_BASE + b.len(),
        HeapObj::List(l) => OBJ_BASE + 8 * l.len(),
        HeapObj::Dict(d) => 2 * OBJ_BASE + 64 * d.len() + d.key_bytes(),
        HeapObj::Value { lanes, .. } => OBJ_BASE.saturating_add(lanes.len().saturating_mul(8)),
        HeapObj::Instance { fields, .. } => OBJ_BASE.saturating_add(fields.len().saturating_mul(8)),
        HeapObj::ScriptInstance { fields, .. } => OBJ_BASE.saturating_add(fields.len().saturating_mul(8)),
        HeapObj::Cell { .. } => OBJ_BASE.saturating_add(8),
        HeapObj::Closure { captures, .. } => OBJ_BASE.saturating_add(captures.len().saturating_mul(8)),
        HeapObj::BoundMethod { .. } => OBJ_BASE.saturating_add(8),
    }
}

pub(crate) struct Slot {
    pub(crate) gen_: u32,
    pub(crate) obj: Option<HeapObj>,
    pub(crate) size: usize,
    pub(crate) mark: bool,
    pub(crate) retired: bool,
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

pub(super) enum View<'a> {
    Prim(Value),
    Obj(u32, &'a HeapObj),
}

/// The heap of one module.
pub struct BukeHeap {
    pub(crate) slots: Vec<Slot>,
    pub(crate) free: Vec<u32>,
    pub(super) quota: BukeQuota,
    pub(crate) bytes: usize,
    pub(crate) objects: usize,
    pub(crate) gc_bytes: usize,
    pub(crate) gc_objects: usize,
    pub(crate) pending_gc: bool,
    pub(crate) pinned: Vec<u64>,
    output: String,
    truncated: bool,
    capture_output: bool,
    pub(super) charge: u64,
    pub(crate) last_gc_cost: u64,
    pub(crate) collections: u64,
    pub(crate) skipped: u64,
    pub(crate) retired: usize,
    pub(crate) freed_total: u64,
    /// Cached symbol-to-slot class tables keyed by `Arc::ptr_eq` on the installed `RuntimeMeta`.
    pub(crate) meta_cache: Option<(Arc<RuntimeMeta>, Arc<ClassTables>)>,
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
            meta_cache: None,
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
    pub fn take_charge(&mut self) -> u64 {
        std::mem::take(&mut self.charge)
    }

    pub(super) fn charge_n(&mut self, n: usize) {
        self.charge = self.charge.saturating_add((n / CHARGE_DIV) as u64);
    }

    // ---- slots -------------------------------------------------------------------------

    pub(crate) fn rearm(&mut self) {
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

    pub(super) fn ensure_room(&self, extra: usize) -> R<()> {
        if self.bytes.saturating_add(extra) > self.quota.max_heap_bytes {
            return err("heap limit exceeded");
        }
        Ok(())
    }

    pub(super) fn alloc(&mut self, obj: HeapObj) -> R<u64> {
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
    pub(super) fn resync(&mut self, idx: u32) {
        let Some(s) = self.slots.get_mut(idx as usize) else { return };
        let new = s.obj.as_ref().map_or(0, obj_size);
        let old = std::mem::replace(&mut s.size, new);
        self.bytes = self.bytes.saturating_sub(old).saturating_add(new);
        self.check_threshold();
    }

    pub(crate) fn live(&self, slot: u32, gen_: u32) -> Option<&HeapObj> {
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

    fn obj_at_mut(&mut self, idx: u32) -> R<&mut HeapObj> {
        match self.slots.get_mut(idx as usize).and_then(|s| s.obj.as_mut()) {
            Some(o) => Ok(o),
            None => err("internal: dead slot"),
        }
    }

    pub(super) fn list_at_mut(&mut self, idx: u32) -> R<&mut Vec<u64>> {
        match self.obj_at_mut(idx)? {
            HeapObj::List(l) | HeapObj::ScriptInstance { fields: l, .. } => Ok(l),
            _ => err("not a list"),
        }
    }

    pub(super) fn dict_at_mut(&mut self, idx: u32) -> R<&mut DictObj> {
        match self.obj_at_mut(idx)? {
            HeapObj::Dict(d) => Ok(d),
            _ => err("not a dict"),
        }
    }

    pub(super) fn list_ref(&self, bits: u64) -> R<(u32, &Vec<u64>)> {
        match self.view(bits)? {
            View::Obj(i, HeapObj::List(l) | HeapObj::ScriptInstance { fields: l, .. }) => Ok((i, l)),
            _ => err("not a list"),
        }
    }

    pub(super) fn dict_ref(&self, bits: u64) -> R<(u32, &DictObj)> {
        match self.view(bits)? {
            View::Obj(i, HeapObj::Dict(d)) => Ok((i, d)),
            _ => err("not a dict"),
        }
    }

    /// Validates `task_spawn(callable, argv)` arguments without allocating.
    ///
    /// Rejects weak handles, `null`, stale handles, non-callables, non-`List` argument containers
    /// (including `@script` instances) and callables whose target metadata does not match.
    pub fn validate_task_args(&mut self, callable: u64, argv: u64, meta: &RuntimeMeta) -> R<()> {
        use buke::metadata::ContextKind;
        self.charge = self.charge.saturating_add(1);
        match decode(argv) {
            Value::Obj { slot, gen_ } if matches!(self.live(slot, gen_), Some(HeapObj::List(_))) => {}
            Value::Obj { slot, gen_ } if self.live(slot, gen_).is_none() => return stale(),
            _ => return err("task argv must be a list"),
        }
        match decode(callable) {
            Value::Func { table, arity } => {
                let Some(desc) = usize::try_from(table).ok().and_then(|i| meta.targets.get(i)) else {
                    return err(format!("unknown call target {table}"));
                };
                if desc.context != ContextKind::None {
                    return err(format!("call target {table} requires a closure or receiver context"));
                }
                if arity != desc.max_args {
                    return err(format!("forged function arity for target {table}: expected {}, got {arity}", desc.max_args));
                }
                Ok(())
            }
            Value::Obj { slot, gen_ } => match self.live(slot, gen_) {
                Some(HeapObj::Closure { target, captures }) => {
                    let Some(desc) = usize::try_from(target.0).ok().and_then(|i| meta.targets.get(i)) else {
                        return err(format!("unknown call target {}", target.0));
                    };
                    if desc.context != ContextKind::Closure || usize::from(desc.captures) != captures.len() {
                        return err(format!("invalid closure target {}", target.0));
                    }
                    Ok(())
                }
                Some(HeapObj::BoundMethod { receiver, target }) => {
                    let Some(desc) = usize::try_from(target.0).ok().and_then(|i| meta.targets.get(i)) else {
                        return err(format!("unknown call target {}", target.0));
                    };
                    if desc.context != ContextKind::Receiver || desc.captures != 0 {
                        return err(format!("invalid method target {}", target.0));
                    }
                    match decode(*receiver) {
                        Value::Obj { slot: rs, gen_: rg }
                            if matches!(self.live(rs, rg), Some(HeapObj::Instance { .. } | HeapObj::ScriptInstance { .. })) =>
                        {
                            Ok(())
                        }
                        _ => err("bound method receiver is invalid or stale"),
                    }
                }
                Some(_) => err("task callable must be a function, closure or bound method"),
                None => stale(),
            },
            _ => err("task callable must be a function, closure or bound method"),
        }
    }

    // ---- scalars -----------------------------------------------------------------------

    /// Boxes an `i64`: a small int when it fits, else an `Int64` cell.
    pub fn box_i64(&mut self, v: i64) -> R<u64> {
        match buke::abi::box_int48(v) {
            Some(b) => Ok(b),
            None => self.alloc(HeapObj::Int64(v)),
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
            Ok(T_VALUE) => "value",
            Ok(T_INSTANCE) => "instance",
            Ok(T_CELL) => "cell",
            _ => "invalid value",
        }
    }

    /// Display name for the type of `a`, resolving class names from `meta` when available.
    pub fn type_name_with_meta(&self, a: u64, meta: Option<&RuntimeMeta>) -> String {
        if let Ok(View::Obj(_, HeapObj::Instance { class, .. } | HeapObj::ScriptInstance { class, .. })) = self.view(a)
            && let Some(name) = self.class_name(*class, meta)
        {
            return name.to_string();
        }
        self.type_name(a).to_string()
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
            View::Obj(_, HeapObj::Value { .. }) => T_VALUE,
            View::Obj(_, HeapObj::Instance { .. } | HeapObj::ScriptInstance { .. }) => T_INSTANCE,
            View::Obj(_, HeapObj::Cell { .. }) => T_CELL,
            View::Obj(_, HeapObj::Closure { .. } | HeapObj::BoundMethod { .. }) => T_FUNC,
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
            View::Obj(_, HeapObj::Value { .. }) => true,
            View::Obj(_, HeapObj::Instance { .. }) => true,
            View::Obj(_, HeapObj::ScriptInstance { fields, .. }) => !fields.is_empty(),
            View::Obj(_, HeapObj::Cell { .. } | HeapObj::Closure { .. } | HeapObj::BoundMethod { .. }) => true,
        })
    }
}
