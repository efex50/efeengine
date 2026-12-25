//! Class instances, `@script` List-compatible instances, cells, closures, bound methods,
//! cached metadata lookup tables, dynamic call resolution and read-only inspection helpers.

use std::collections::HashMap;
use std::sync::Arc;

use buke::abi::{
    NULL, TY_ANY, TY_BOOL, TY_BYTES, TY_CALLABLE, TY_CLASS, TY_DICT, TY_ENTITY, TY_FLOAT, TY_INT, TY_LIST, TY_NULL, TY_OPT_VALUE, TY_STR,
    TY_VALUE, Value, box_obj, decode,
};
use buke::metadata::{CallTarget, ClassDesc, ClassId, ClassKind, ContextKind, LayoutId, RuntimeMeta, RuntimeType, SymbolId, TargetId};

use super::{BukeHeap, HeapObj, R, err, stale};

/// Mirrors `buke::metadata::validate` limits (§4.2) so runtime validation stays bounded even if
/// metadata was constructed outside the decoder.
pub(crate) const MAX_CLASS_FIELDS: usize = 1024;
pub(crate) const MAX_CLASS_METHODS: usize = 1024;
pub(crate) const MAX_INHERITANCE_DEPTH: usize = 64;
/// Upper bound on children returned by one [`BukeHeap::inspect_children`] call.
const MAX_INSPECT_CHILDREN_CAP: usize = 1024;

/// Precomputed symbol-to-slot lookup tables for one validated class descriptor.
#[derive(Clone, Debug)]
pub struct ClassEntry {
    field_slots: HashMap<SymbolId, u32>,
    method_slots: HashMap<SymbolId, u32>,
}

impl ClassEntry {
    /// Flattened field slot for `sym`, if the class declares or inherits that field.
    pub fn field_slot(&self, sym: SymbolId) -> Option<u32> {
        self.field_slots.get(&sym).copied()
    }

    /// Flattened virtual method slot for `sym`, if the class declares or inherits that method.
    pub fn method_slot(&self, sym: SymbolId) -> Option<u32> {
        self.method_slots.get(&sym).copied()
    }
}

/// Runtime lookup tables built once from a [`RuntimeMeta`] (symbol-to-slot maps per class).
#[derive(Clone, Debug, Default)]
pub struct ClassTables {
    classes: Vec<ClassEntry>,
}

impl ClassTables {
    /// Validates class and call-target tables in `meta` and builds symbol-to-slot lookup maps.
    pub fn from_meta(meta: &RuntimeMeta) -> R<Self> {
        for (i, t) in meta.targets.iter().enumerate() {
            if t.min_args > t.max_args {
                return err(format!("malformed target {i}: min_args ({}) > max_args ({})", t.min_args, t.max_args));
            }
            if t.context != ContextKind::Closure && t.captures != 0 {
                return err(format!("malformed target {i}: non-closure target has {} captures", t.captures));
            }
        }
        let nsym = meta.symbols.len();
        let nlay = meta.layouts.len();
        let ncls = meta.classes.len();
        let ntgt = meta.targets.len();
        let mut entries = Vec::with_capacity(ncls);
        for (i, cls) in meta.classes.iter().enumerate() {
            entries.push(validate_and_index_class(i, cls, meta, nsym, nlay, ncls, ntgt)?);
        }
        Ok(ClassTables { classes: entries })
    }

    /// Lookup entry for `id`, if it is in range.
    pub fn get(&self, id: ClassId) -> Option<&ClassEntry> {
        self.classes.get(id.0 as usize)
    }

    pub fn len(&self) -> usize {
        self.classes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }
}

fn validate_and_index_class(
    i: usize,
    cls: &ClassDesc,
    meta: &RuntimeMeta,
    nsym: usize,
    nlay: usize,
    ncls: usize,
    ntgt: usize,
) -> R<ClassEntry> {
    if usize::try_from(cls.name.0).ok().is_none_or(|s| s >= nsym) {
        return err(format!("class {i} name symbol {} out of range", cls.name.0));
    }
    if usize::try_from(cls.constructor.0).ok().is_none_or(|t| t >= ntgt) {
        return err(format!("class {i} constructor target {} out of range", cls.constructor.0));
    }
    if cls.fields.len() > MAX_CLASS_FIELDS {
        return err(format!("class {i} has too many fields ({})", cls.fields.len()));
    }
    if cls.methods.len() > MAX_CLASS_METHODS {
        return err(format!("class {i} has too many methods ({})", cls.methods.len()));
    }
    if cls.kind == ClassKind::Script && cls.parent.is_some() {
        return err(format!("@script class {i} cannot have a parent"));
    }

    let mut depth = 0usize;
    let mut cur = cls.parent;
    while let Some(pid) = cur {
        let p_idx =
            usize::try_from(pid.0).ok().ok_or_else(|| efevm::Trap::Host(format!("buke: class {i} parent {} out of range", pid.0)))?;
        if p_idx == i && depth == 0 {
            return err(format!("class {i} inherits from itself"));
        }
        depth = depth.saturating_add(1);
        if depth > MAX_INHERITANCE_DEPTH {
            return err(format!("class {i} inheritance exceeds depth {MAX_INHERITANCE_DEPTH} or contains a cycle"));
        }
        let Some(parent) = meta.classes.get(p_idx) else {
            return err(format!("class {i} parent {} out of range", pid.0));
        };
        if parent.kind == ClassKind::Script {
            return err(format!("class {i} cannot inherit from @script class {}", pid.0));
        }
        cur = parent.parent;
    }

    let mut field_slots = HashMap::with_capacity(cls.fields.len());
    for (fi, f) in cls.fields.iter().enumerate() {
        if usize::try_from(f.name.0).ok().is_none_or(|s| s >= nsym) {
            return err(format!("class {i} field {fi} name symbol {} out of range", f.name.0));
        }
        if usize::try_from(f.slot).ok() != Some(fi) {
            return err(format!("class {i} field {fi} has invalid slot {}", f.slot));
        }
        if field_slots.insert(f.name, f.slot).is_some() {
            return err(format!("class {i} field {fi} duplicates field name symbol {}", f.name.0));
        }
        validate_field_type_meta(i, fi, f.ty, nlay, ncls)?;
    }

    let mut method_slots = HashMap::with_capacity(cls.methods.len());
    for (mi, m) in cls.methods.iter().enumerate() {
        if usize::try_from(m.name.0).ok().is_none_or(|s| s >= nsym) {
            return err(format!("class {i} method {mi} name symbol {} out of range", m.name.0));
        }
        if usize::try_from(m.slot).ok() != Some(mi) {
            return err(format!("class {i} method {mi} has invalid slot {}", m.slot));
        }
        if method_slots.insert(m.name, m.slot).is_some() {
            return err(format!("class {i} method {mi} duplicates method name symbol {}", m.name.0));
        }
        if field_slots.contains_key(&m.name) {
            return err(format!("class {i} method {mi} collides with field name symbol {}", m.name.0));
        }
        if usize::try_from(m.target.0).ok().is_none_or(|t| t >= ntgt) {
            return err(format!("class {i} method {mi} target {} out of range", m.target.0));
        }
        if usize::try_from(m.declaring_class.0).ok().is_none_or(|c| c >= ncls) {
            return err(format!("class {i} method {mi} declaring_class {} out of range", m.declaring_class.0));
        }
    }

    if let Some(pid) = cls.parent
        && let Some(p_idx) = usize::try_from(pid.0).ok()
        && let Some(parent) = meta.classes.get(p_idx)
    {
        if cls.fields.len() < parent.fields.len() {
            return err(format!("class {i} has fewer fields than parent {}", pid.0));
        }
        for (fi, pf) in parent.fields.iter().enumerate() {
            let Some(cf) = cls.fields.get(fi) else {
                return err(format!("class {i} missing inherited field slot {fi}"));
            };
            if cf.slot != pf.slot || cf.name != pf.name || cf.ty != pf.ty {
                return err(format!("class {i} field slot {fi} does not match parent {} layout", pid.0));
            }
        }
        if cls.methods.len() < parent.methods.len() {
            return err(format!("class {i} has fewer methods than parent {}", pid.0));
        }
        for (mi, pm) in parent.methods.iter().enumerate() {
            let Some(cm) = cls.methods.get(mi) else {
                return err(format!("class {i} missing inherited method slot {mi}"));
            };
            if cm.slot != pm.slot || cm.name != pm.name {
                return err(format!("class {i} method slot {mi} does not match parent {} layout", pid.0));
            }
        }
    }

    Ok(ClassEntry { field_slots, method_slots })
}

fn validate_field_type_meta(cls: usize, field: usize, ty: RuntimeType, nlay: usize, ncls: usize) -> R<()> {
    match ty {
        RuntimeType::Any
        | RuntimeType::Null
        | RuntimeType::Bool
        | RuntimeType::Int
        | RuntimeType::Float
        | RuntimeType::Str
        | RuntimeType::Bytes
        | RuntimeType::List
        | RuntimeType::Dict
        | RuntimeType::Entity
        | RuntimeType::Callable => Ok(()),
        RuntimeType::Value(id) | RuntimeType::OptValue(id) => {
            if usize::try_from(id.0).ok().is_none_or(|x| x >= nlay) {
                err(format!("class {cls} field {field} layout {} out of range", id.0))
            } else {
                Ok(())
            }
        }
        RuntimeType::Class(id) => {
            if usize::try_from(id.0).ok().is_none_or(|x| x >= ncls) {
                err(format!("class {cls} field {field} class {} out of range", id.0))
            } else {
                Ok(())
            }
        }
    }
}

/// Read-only view of an `Any` value for debugger inspection (never mutates the heap or traps).
#[derive(Debug)]
pub enum InspectTarget<'a> {
    Prim(Value),
    Live { slot: u32, gen_: u32, weak: bool, obj: &'a HeapObj },
    DeadWeak { slot: u32, gen_: u32 },
    Stale { slot: u32, gen_: u32 },
}

enum LiveSlot<'a> {
    Prim(Value),
    Obj(u32, u32, &'a HeapObj),
}

fn instance_parts(obj: &HeapObj) -> Option<(ClassId, &[u64])> {
    match obj {
        HeapObj::Instance { class, fields } => Some((*class, fields)),
        HeapObj::ScriptInstance { class, fields } => Some((*class, fields)),
        HeapObj::Int64(_)
        | HeapObj::Entity(_)
        | HeapObj::Str(_)
        | HeapObj::Bytes(_)
        | HeapObj::List(_)
        | HeapObj::Dict(_)
        | HeapObj::Value { .. }
        | HeapObj::Cell { .. }
        | HeapObj::Closure { .. }
        | HeapObj::BoundMethod { .. } => None,
    }
}

fn display_class_name(meta: &RuntimeMeta, class: ClassId) -> &str {
    let idx = usize::try_from(class.0).ok();
    idx.and_then(|i| meta.classes.get(i))
        .and_then(|c| usize::try_from(c.name.0).ok())
        .and_then(|s| meta.symbols.get(s))
        .map_or("unknown", String::as_str)
}

fn lookup_symbol(meta: &RuntimeMeta, sym: SymbolId) -> R<&str> {
    let Some(name) = usize::try_from(sym.0).ok().and_then(|i| meta.symbols.get(i)) else {
        return err(format!("unknown symbol {}", sym.0));
    };
    Ok(name.as_str())
}

fn lookup_class(meta: &RuntimeMeta, class: ClassId) -> R<&ClassDesc> {
    let Some(desc) = usize::try_from(class.0).ok().and_then(|i| meta.classes.get(i)) else {
        return err(format!("unknown class {}", class.0));
    };
    Ok(desc)
}

fn lookup_target(
    meta: &RuntimeMeta,
    target: TargetId,
    want_ctx: ContextKind,
    want_captures: Option<usize>,
    argc: Option<u16>,
) -> R<(i32, &CallTarget)> {
    let Some(desc) = usize::try_from(target.0).ok().and_then(|i| meta.targets.get(i)) else {
        return err(format!("unknown call target {}", target.0));
    };
    if desc.min_args > desc.max_args {
        return err(format!("malformed call target {}: min_args ({}) > max_args ({})", target.0, desc.min_args, desc.max_args));
    }
    if desc.context != want_ctx {
        return err(format!("call target {} has wrong context kind (expected {want_ctx:?}, got {:?})", target.0, desc.context));
    }
    if want_ctx != ContextKind::Closure && desc.captures != 0 {
        return err(format!("non-closure call target {} has {} captures", target.0, desc.captures));
    }
    if let Some(ncap) = want_captures
        && usize::from(desc.captures) != ncap
    {
        return err(format!("call target {} expects {} captures, got {ncap}", target.0, desc.captures));
    }
    if let Some(n) = argc
        && !(desc.min_args..=desc.max_args).contains(&n)
    {
        if desc.min_args == desc.max_args {
            return err(format!("expected {} arguments, got {n}", desc.min_args));
        }
        return err(format!("expected {}..={} arguments, got {n}", desc.min_args, desc.max_args));
    }
    let idx = i32::try_from(target.0).map_err(|_| efevm::Trap::Host(format!("buke: call target {} exceeds i32 range", target.0)))?;
    Ok((idx, desc))
}

fn arity_err(target: TargetId, got: u16, expected: u16) -> R<()> {
    err(format!("forged function arity for target {}: expected {expected}, got {got}", target.0))
}

fn is_subclass_in_meta(meta: &RuntimeMeta, actual: ClassId, target: ClassId) -> R<bool> {
    if usize::try_from(target.0).ok().is_none_or(|i| i >= meta.classes.len()) {
        return err(format!("unknown class {}", target.0));
    }
    let mut cur = Some(actual);
    let mut depth = 0usize;
    while let Some(cid) = cur {
        if cid == target {
            return Ok(true);
        }
        let Some(cls) = usize::try_from(cid.0).ok().and_then(|i| meta.classes.get(i)) else {
            return err(format!("unknown class {}", cid.0));
        };
        depth = depth.saturating_add(1);
        if depth > MAX_INHERITANCE_DEPTH {
            return err(format!("class ancestry exceeds depth {MAX_INHERITANCE_DEPTH}"));
        }
        cur = cls.parent;
    }
    Ok(false)
}

fn runtime_type_label(ty: RuntimeType, meta: &RuntimeMeta) -> String {
    match ty {
        RuntimeType::Any => "any".into(),
        RuntimeType::Null => "null".into(),
        RuntimeType::Bool => "bool".into(),
        RuntimeType::Int => "int".into(),
        RuntimeType::Float => "float".into(),
        RuntimeType::Str => "str".into(),
        RuntimeType::Bytes => "bytes".into(),
        RuntimeType::List => "list".into(),
        RuntimeType::Dict => "dict".into(),
        RuntimeType::Entity => "entity".into(),
        RuntimeType::Callable => "function".into(),
        RuntimeType::Value(id) => usize::try_from(id.0)
            .ok()
            .and_then(|i| meta.layouts.get(i))
            .map_or_else(|| format!("value {}", id.0), |l| super::value::short_layout_name(&l.name).to_string()),
        RuntimeType::OptValue(id) => {
            let name = usize::try_from(id.0)
                .ok()
                .and_then(|i| meta.layouts.get(i))
                .map_or_else(|| format!("value {}", id.0), |l| super::value::short_layout_name(&l.name).to_string());
            format!("{name}?")
        }
        RuntimeType::Class(id) => display_class_name(meta, id).to_string(),
    }
}

impl BukeHeap {
    /// Builds (once per `Arc<RuntimeMeta>`) and caches the validated class lookup tables.
    ///
    /// A failed build does not replace any previously cached valid tables.
    pub fn install_meta(&mut self, meta: &Arc<RuntimeMeta>) -> R<Arc<ClassTables>> {
        if let Some((cached, tables)) = &self.meta_cache
            && Arc::ptr_eq(cached, meta)
        {
            return Ok(Arc::clone(tables));
        }
        let tables = Arc::new(ClassTables::from_meta(meta)?);
        self.meta_cache = Some((Arc::clone(meta), Arc::clone(&tables)));
        Ok(tables)
    }

    fn require_tables<'a>(&mut self, meta: Option<&'a Arc<RuntimeMeta>>) -> R<(&'a RuntimeMeta, Arc<ClassTables>)> {
        let Some(meta) = meta else {
            self.meta_cache = None;
            return err("missing runtime metadata");
        };
        let tables = self.install_meta(meta)?;
        Ok((meta.as_ref(), tables))
    }

    fn view_gen(&self, bits: u64) -> R<LiveSlot<'_>> {
        match decode(bits) {
            Value::Obj { slot, gen_ } => match self.live(slot, gen_) {
                Some(o) => Ok(LiveSlot::Obj(slot, gen_, o)),
                None => stale(),
            },
            Value::Weak { slot, gen_ } => Ok(match self.live(slot, gen_) {
                Some(o) => LiveSlot::Obj(slot, gen_, o),
                None => LiveSlot::Prim(Value::Null),
            }),
            Value::Reserved(_) => err("reserved value"),
            v => Ok(LiveSlot::Prim(v)),
        }
    }

    fn check_storable(&self, val: u64) -> R<()> {
        match self.view_gen(val)? {
            LiveSlot::Prim(_) | LiveSlot::Obj(_, _, _) => Ok(()),
        }
    }

    fn instance_info(&self, obj: u64) -> R<(u32, u32, ClassId, &[u64])> {
        match self.view_gen(obj)? {
            LiveSlot::Obj(slot, gen_, o) => match instance_parts(o) {
                Some((class, fields)) => Ok((slot, gen_, class, fields)),
                None => err(format!("expected instance, got {}", self.type_name(obj))),
            },
            LiveSlot::Prim(_) => err(format!("expected instance, got {}", self.type_name(obj))),
        }
    }

    fn fields_at_mut(&mut self, idx: u32) -> R<&mut [u64]> {
        match self.slots.get_mut(idx as usize).and_then(|s| s.obj.as_mut()) {
            Some(HeapObj::Instance { fields, .. }) => Ok(fields),
            Some(HeapObj::ScriptInstance { fields, .. }) => Ok(fields.as_mut_slice()),
            Some(_) => err("not an instance"),
            None => err("internal: dead slot"),
        }
    }

    fn cell_at_mut(&mut self, idx: u32) -> R<&mut u64> {
        match self.slots.get_mut(idx as usize).and_then(|s| s.obj.as_mut()) {
            Some(HeapObj::Cell { value }) => Ok(value),
            Some(_) => err("not a cell"),
            None => err("internal: dead slot"),
        }
    }

    fn closure_captures_mut(&mut self, idx: u32) -> R<&mut [u64]> {
        match self.slots.get_mut(idx as usize).and_then(|s| s.obj.as_mut()) {
            Some(HeapObj::Closure { captures, .. }) => Ok(captures),
            Some(_) => err("not a closure"),
            None => err("internal: dead slot"),
        }
    }

    fn check_field_value(&self, val: u64, ty: RuntimeType, meta: &RuntimeMeta) -> R<()> {
        let live = self.view_gen(val)?;
        let ok = match ty {
            RuntimeType::Any => true,
            RuntimeType::Null => matches!(live, LiveSlot::Prim(Value::Null)),
            RuntimeType::Bool => matches!(live, LiveSlot::Prim(Value::Bool(_))),
            RuntimeType::Int => matches!(live, LiveSlot::Prim(Value::Int(_)) | LiveSlot::Obj(_, _, HeapObj::Int64(_))),
            RuntimeType::Float => matches!(live, LiveSlot::Prim(Value::F64(_))),
            RuntimeType::Str => matches!(live, LiveSlot::Obj(_, _, HeapObj::Str(_))),
            RuntimeType::Bytes => matches!(live, LiveSlot::Obj(_, _, HeapObj::Bytes(_))),
            RuntimeType::List => matches!(live, LiveSlot::Obj(_, _, HeapObj::List(_))),
            RuntimeType::Dict => matches!(live, LiveSlot::Obj(_, _, HeapObj::Dict(_))),
            RuntimeType::Entity => matches!(live, LiveSlot::Obj(_, _, HeapObj::Entity(_))),
            // Class and callable fields initialize to null (§4.2); reads perform the non-null check.
            RuntimeType::Callable => matches!(
                live,
                LiveSlot::Prim(Value::Null | Value::Func { .. })
                    | LiveSlot::Obj(_, _, HeapObj::Closure { .. } | HeapObj::BoundMethod { .. })
            ),
            RuntimeType::Value(lid) => {
                if usize::try_from(lid.0).ok().is_none_or(|i| i >= meta.layouts.len()) {
                    return err(format!("unknown value layout {}", lid.0));
                }
                matches!(live, LiveSlot::Obj(_, _, HeapObj::Value { layout, .. }) if *layout == lid)
            }
            RuntimeType::OptValue(lid) => {
                if usize::try_from(lid.0).ok().is_none_or(|i| i >= meta.layouts.len()) {
                    return err(format!("unknown value layout {}", lid.0));
                }
                matches!(live, LiveSlot::Prim(Value::Null))
                    || matches!(live, LiveSlot::Obj(_, _, HeapObj::Value { layout, .. }) if *layout == lid)
            }
            RuntimeType::Class(cid) => {
                if usize::try_from(cid.0).ok().is_none_or(|i| i >= meta.classes.len()) {
                    return err(format!("unknown class {}", cid.0));
                }
                match live {
                    LiveSlot::Prim(Value::Null) => true,
                    LiveSlot::Obj(_, _, obj) => match instance_parts(obj) {
                        Some((actual, _)) => is_subclass_in_meta(meta, actual, cid)?,
                        None => false,
                    },
                    LiveSlot::Prim(_) => false,
                }
            }
        };
        if ok {
            Ok(())
        } else {
            err(format!("field expects {}, got {}", runtime_type_label(ty, meta), self.type_name_with_meta(val, Some(meta))))
        }
    }

    fn write_validated_slot(&mut self, obj: u64, slot: u32, value: u64, meta: &RuntimeMeta) -> R<()> {
        let (obj_idx, _, class, fields) = self.instance_info(obj)?;
        let cls = lookup_class(meta, class)?;
        let slot_idx = usize::try_from(slot).map_err(|_| efevm::Trap::Host(format!("buke: field slot {slot} out of range")))?;
        let Some(field) = cls.fields.get(slot_idx) else {
            return err(format!("field slot {slot} out of range for class `{}`", display_class_name(meta, class)));
        };
        if slot_idx >= fields.len() {
            return err(format!("field slot {slot} out of range for class `{}`", display_class_name(meta, class)));
        }
        self.check_field_value(value, field.ty, meta)?;
        let Some(dst) = self.fields_at_mut(obj_idx)?.get_mut(slot_idx) else {
            return err("field slot out of range");
        };
        *dst = value;
        Ok(())
    }

    // ---- objects & classes (§4.3, §4.4, §4.5) ------------------------------------------

    /// Allocates uninitialized (`null`-filled) storage for validated class `class`.
    pub fn new_obj(&mut self, class: ClassId, meta: Option<&Arc<RuntimeMeta>>) -> R<u64> {
        let (meta, _tables) = self.require_tables(meta)?;
        let cls = lookup_class(meta, class)?;
        let nfields = cls.fields.len();
        if nfields > MAX_CLASS_FIELDS {
            return err(format!("class `{}` exceeds {MAX_CLASS_FIELDS} fields", display_class_name(meta, class)));
        }
        let kind = cls.kind;
        self.charge_n(nfields);
        let obj = match kind {
            ClassKind::Plain => HeapObj::Instance { class, fields: vec![NULL; nfields].into_boxed_slice() },
            ClassKind::Script => HeapObj::ScriptInstance { class, fields: vec![NULL; nfields] },
        };
        self.alloc(obj)
    }

    /// Reads field `slot` of an instance (plain or `@script`).
    pub fn get_slot(&mut self, obj: u64, slot: u32, meta: Option<&Arc<RuntimeMeta>>) -> R<u64> {
        let (meta, _tables) = self.require_tables(meta)?;
        let (_, _, class, fields) = self.instance_info(obj)?;
        let cls = lookup_class(meta, class)?;
        let slot_idx = usize::try_from(slot).map_err(|_| efevm::Trap::Host(format!("buke: field slot {slot} out of range")))?;
        if slot_idx >= cls.fields.len() {
            return err(format!("field slot {slot} out of range for class `{}`", display_class_name(meta, class)));
        }
        let Some(&val) = fields.get(slot_idx) else {
            return err(format!("field slot {slot} out of range for class `{}`", display_class_name(meta, class)));
        };
        Ok(val)
    }

    /// Validates `slot` and `value`'s runtime type, then stores `value` into the instance field.
    pub fn set_slot(&mut self, obj: u64, slot: u32, value: u64, meta: Option<&Arc<RuntimeMeta>>) -> R<()> {
        let (meta, _tables) = self.require_tables(meta)?;
        self.write_validated_slot(obj, slot, value, meta)
    }

    /// Dynamic mutable-field write by interned symbol (no dynamic field creation).
    pub fn set_attr(&mut self, obj: u64, sym: SymbolId, value: u64, meta: Option<&Arc<RuntimeMeta>>) -> R<()> {
        let (meta, tables) = self.require_tables(meta)?;
        let sym_name = lookup_symbol(meta, sym)?;
        let (_, _, class, _) = self.instance_info(obj)?;
        let Some(entry) = tables.get(class) else {
            return err(format!("unknown class {}", class.0));
        };
        if let Some(slot) = entry.field_slot(sym) {
            self.write_validated_slot(obj, slot, value, meta)
        } else if entry.method_slot(sym).is_some() {
            err(format!("cannot assign to method `{sym_name}` of `{}`", display_class_name(meta, class)))
        } else {
            err(format!("class `{}` has no field `{sym_name}`", display_class_name(meta, class)))
        }
    }

    /// Dynamic attribute read for both boxed values (§3) and class instances (§4.3).
    /// Reading a method attribute on an instance allocates and returns a `BoundMethod`.
    pub fn get_attr(&mut self, obj: u64, sym: SymbolId, meta: Option<&Arc<RuntimeMeta>>) -> R<u64> {
        if meta.is_none() {
            self.meta_cache = None;
            return err("missing runtime metadata");
        }
        let kind_check = self.view_gen(obj)?;
        match kind_check {
            LiveSlot::Obj(_, _, HeapObj::Value { .. }) => self.value_get_attr(obj, sym, meta.map(Arc::as_ref)),
            LiveSlot::Obj(slot, gen_, o) if instance_parts(o).is_some() => {
                let (meta, tables) = self.require_tables(meta)?;
                let sym_name = lookup_symbol(meta, sym)?;
                let (_, _, class, fields) = self.instance_info(obj)?;
                let Some(entry) = tables.get(class) else {
                    return err(format!("unknown class {}", class.0));
                };
                if let Some(fslot) = entry.field_slot(sym) {
                    let fidx = usize::try_from(fslot).map_err(|_| efevm::Trap::Host(format!("buke: field slot {fslot} out of range")))?;
                    let Some(&val) = fields.get(fidx) else {
                        return err(format!("field slot {fslot} out of range for class `{}`", display_class_name(meta, class)));
                    };
                    Ok(val)
                } else if let Some(mslot) = entry.method_slot(sym) {
                    let (_, target) = self.method_target_by_slot(meta, class, mslot, None)?;
                    self.alloc(HeapObj::BoundMethod { receiver: box_obj(slot, gen_), target })
                } else {
                    err(format!("class `{}` has no attribute `{sym_name}`", display_class_name(meta, class)))
                }
            }
            _ => err(format!("expected value, got {} (only values and instances support attribute access)", self.type_name(obj))),
        }
    }

    /// Bounded class ancestry test (`false` for non-instances and `null`; traps for invalid `class`).
    pub fn is_instance(&mut self, obj: u64, class: ClassId, meta: Option<&Arc<RuntimeMeta>>) -> R<bool> {
        let (meta, _tables) = self.require_tables(meta)?;
        let _ = lookup_class(meta, class)?;
        match self.view_gen(obj)? {
            LiveSlot::Obj(_, _, o) => match instance_parts(o) {
                Some((actual, _)) => is_subclass_in_meta(meta, actual, class),
                None => Ok(false),
            },
            LiveSlot::Prim(_) => Ok(false),
        }
    }

    /// Built-in, class or exact layout type test (`buke.is_type`).
    pub fn is_type(&mut self, val: u64, kind: i32, id: i32, meta: Option<&Arc<RuntimeMeta>>) -> R<bool> {
        match kind {
            TY_ANY..=TY_CALLABLE => {
                let live = self.view_gen(val)?;
                Ok(match kind {
                    TY_ANY => true,
                    TY_NULL => matches!(live, LiveSlot::Prim(Value::Null)),
                    TY_BOOL => matches!(live, LiveSlot::Prim(Value::Bool(_))),
                    TY_INT => matches!(live, LiveSlot::Prim(Value::Int(_)) | LiveSlot::Obj(_, _, HeapObj::Int64(_))),
                    TY_FLOAT => matches!(live, LiveSlot::Prim(Value::F64(_))),
                    TY_STR => matches!(live, LiveSlot::Obj(_, _, HeapObj::Str(_))),
                    TY_BYTES => matches!(live, LiveSlot::Obj(_, _, HeapObj::Bytes(_))),
                    TY_LIST => matches!(live, LiveSlot::Obj(_, _, HeapObj::List(_))),
                    TY_DICT => matches!(live, LiveSlot::Obj(_, _, HeapObj::Dict(_))),
                    TY_ENTITY => matches!(live, LiveSlot::Obj(_, _, HeapObj::Entity(_))),
                    _ => matches!(
                        live,
                        LiveSlot::Prim(Value::Func { .. }) | LiveSlot::Obj(_, _, HeapObj::Closure { .. } | HeapObj::BoundMethod { .. })
                    ),
                })
            }
            TY_VALUE | TY_OPT_VALUE => {
                let Some(meta_arc) = meta else {
                    self.meta_cache = None;
                    return err("missing runtime metadata");
                };
                let lid = LayoutId(u32::try_from(id).map_err(|_| efevm::Trap::Host(format!("buke: unknown value layout {id}")))?);
                if usize::try_from(lid.0).ok().is_none_or(|i| i >= meta_arc.layouts.len()) {
                    return err(format!("unknown value layout {}", lid.0));
                }
                let live = self.view_gen(val)?;
                Ok(match live {
                    LiveSlot::Prim(Value::Null) => kind == TY_OPT_VALUE,
                    LiveSlot::Obj(_, _, HeapObj::Value { layout, .. }) => *layout == lid,
                    LiveSlot::Prim(_) | LiveSlot::Obj(_, _, _) => false,
                })
            }
            TY_CLASS => {
                let cid = ClassId(u32::try_from(id).map_err(|_| efevm::Trap::Host(format!("buke: unknown class {id}")))?);
                self.is_instance(val, cid, meta)
            }
            other => err(format!("unknown type kind {other}")),
        }
    }

    fn method_target_by_slot(&self, meta: &RuntimeMeta, class: ClassId, slot: u32, argc: Option<u16>) -> R<(i32, TargetId)> {
        let cls = lookup_class(meta, class)?;
        let slot_idx = usize::try_from(slot).map_err(|_| efevm::Trap::Host(format!("buke: method slot {slot} out of range")))?;
        let Some(m) = cls.methods.get(slot_idx) else {
            return err(format!("method slot {slot} out of range for class `{}`", display_class_name(meta, class)));
        };
        let (target_i32, _) = lookup_target(meta, m.target, ContextKind::Receiver, Some(0), argc)?;
        Ok((target_i32, m.target))
    }

    fn method_target_by_sym(
        &self,
        meta: &RuntimeMeta,
        tables: &ClassTables,
        class: ClassId,
        sym: SymbolId,
        argc: Option<u16>,
    ) -> R<(i32, TargetId)> {
        let sym_name = lookup_symbol(meta, sym)?;
        let Some(entry) = tables.get(class) else {
            return err(format!("unknown class {}", class.0));
        };
        let Some(mslot) = entry.method_slot(sym) else {
            return err(format!("class `{}` has no method `{sym_name}`", display_class_name(meta, class)));
        };
        self.method_target_by_slot(meta, class, mslot, argc)
    }

    /// Resolves virtual method `slot` on `obj` to its validated dynamic target ID.
    pub fn resolve_method(&mut self, obj: u64, slot: u32, meta: Option<&Arc<RuntimeMeta>>) -> R<i32> {
        let (meta, _tables) = self.require_tables(meta)?;
        let (_, _, class, _) = self.instance_info(obj)?;
        Ok(self.method_target_by_slot(meta, class, slot, None)?.0)
    }

    /// Resolves method `sym` on `obj` and allocates a `BoundMethod` holding a strong handle to `obj`.
    pub fn bind_method(&mut self, obj: u64, sym: SymbolId, meta: Option<&Arc<RuntimeMeta>>) -> R<u64> {
        let (meta, tables) = self.require_tables(meta)?;
        let (slot, gen_, class, _) = self.instance_info(obj)?;
        let (_, target) = self.method_target_by_sym(meta, &tables, class, sym, None)?;
        self.alloc(HeapObj::BoundMethod { receiver: box_obj(slot, gen_), target })
    }

    // ---- cells & closures (§5.1) -------------------------------------------------------

    /// Allocates a mutable capture cell holding `value`.
    pub fn cell_new(&mut self, value: u64) -> R<u64> {
        self.check_storable(value)?;
        self.alloc(HeapObj::Cell { value })
    }

    /// Reads the current value of a capture cell.
    pub fn cell_get(&self, cell: u64) -> R<u64> {
        match self.view_gen(cell)? {
            LiveSlot::Obj(_, _, HeapObj::Cell { value }) => Ok(*value),
            _ => err(format!("expected cell, got {}", self.type_name(cell))),
        }
    }

    /// Updates the value stored in a capture cell.
    pub fn cell_set(&mut self, cell: u64, value: u64) -> R<()> {
        let LiveSlot::Obj(idx, _, HeapObj::Cell { .. }) = self.view_gen(cell)? else {
            return err(format!("expected cell, got {}", self.type_name(cell)));
        };
        self.check_storable(value)?;
        let slot = self.cell_at_mut(idx)?;
        *slot = value;
        Ok(())
    }

    /// Allocates a `null`-filled closure for validated closure `target` with exact capture `count`.
    pub fn closure_new(&mut self, target: TargetId, count: u32, meta: Option<&Arc<RuntimeMeta>>) -> R<u64> {
        let (meta, _tables) = self.require_tables(meta)?;
        let ncap = usize::try_from(count).map_err(|_| efevm::Trap::Host(format!("buke: invalid capture count {count}")))?;
        let _ = lookup_target(meta, target, ContextKind::Closure, Some(ncap), None)?;
        self.charge_n(ncap);
        self.alloc(HeapObj::Closure { target, captures: vec![NULL; ncap].into_boxed_slice() })
    }

    /// Writes `value` into capture slot `index` of `closure`.
    pub fn closure_set(&mut self, closure: u64, index: u32, value: u64) -> R<()> {
        let (idx, len) = match self.view_gen(closure)? {
            LiveSlot::Obj(slot, _, HeapObj::Closure { captures, .. }) => (slot, captures.len()),
            _ => return err(format!("expected closure, got {}", self.type_name(closure))),
        };
        let cap_idx = usize::try_from(index).map_err(|_| efevm::Trap::Host(format!("buke: capture index {index} out of range")))?;
        if cap_idx >= len {
            return err(format!("capture index {index} out of range (len {len})"));
        }
        self.check_storable(value)?;
        let Some(dst) = self.closure_captures_mut(idx)?.get_mut(cap_idx) else {
            return err("capture index out of range");
        };
        *dst = value;
        Ok(())
    }

    /// Reads capture slot `index` of `closure`.
    pub fn closure_get(&self, closure: u64, index: u32) -> R<u64> {
        let LiveSlot::Obj(_, _, HeapObj::Closure { captures, .. }) = self.view_gen(closure)? else {
            return err(format!("expected closure, got {}", self.type_name(closure)));
        };
        let cap_idx = usize::try_from(index).map_err(|_| efevm::Trap::Host(format!("buke: capture index {index} out of range")))?;
        let Some(&val) = captures.get(cap_idx) else {
            return err(format!("capture index {index} out of range (len {})", captures.len()));
        };
        Ok(val)
    }

    // ---- dynamic call resolvers (§5.2) -------------------------------------------------

    fn resolve_call_in_meta(&self, callable: u64, argc: u16, meta: &RuntimeMeta) -> R<(i32, u64)> {
        match self.view_gen(callable)? {
            LiveSlot::Prim(Value::Func { table, arity }) => {
                let target = TargetId(table);
                let (idx, desc) = lookup_target(meta, target, ContextKind::None, Some(0), Some(argc))?;
                if arity != desc.max_args {
                    arity_err(target, arity, desc.max_args)?;
                }
                Ok((idx, NULL))
            }
            LiveSlot::Obj(slot, gen_, HeapObj::Closure { target, captures }) => {
                let (idx, _) = lookup_target(meta, *target, ContextKind::Closure, Some(captures.len()), Some(argc))?;
                Ok((idx, box_obj(slot, gen_)))
            }
            LiveSlot::Obj(_, _, HeapObj::BoundMethod { receiver, target }) => {
                let (idx, _) = lookup_target(meta, *target, ContextKind::Receiver, Some(0), Some(argc))?;
                let (recv_slot, recv_gen, _, _) = self.instance_info(*receiver)?;
                Ok((idx, box_obj(recv_slot, recv_gen)))
            }
            _ => err(format!("call of a value of type `{}` that is not a function", self.type_name_with_meta(callable, Some(meta)))),
        }
    }

    /// Validates a dynamic callable and `argc`, returning `(target, context_root)`.
    /// Never invokes VM code.
    pub fn resolve_call(&mut self, callable: u64, argc: u16, meta: Option<&Arc<RuntimeMeta>>) -> R<(i32, u64)> {
        let (meta, _tables) = self.require_tables(meta)?;
        self.resolve_call_in_meta(callable, argc, meta)
    }

    /// Validates a method or callable-field invocation on `receiver` and returns `(target, context_root)`.
    /// Never invokes VM code.
    pub fn resolve_attr_call(&mut self, receiver: u64, sym: SymbolId, argc: u16, meta: Option<&Arc<RuntimeMeta>>) -> R<(i32, u64)> {
        let (meta, tables) = self.require_tables(meta)?;
        let sym_name = lookup_symbol(meta, sym)?;
        let (slot, gen_, class, fields) = self.instance_info(receiver)?;
        let Some(entry) = tables.get(class) else {
            return err(format!("unknown class {}", class.0));
        };
        if let Some(mslot) = entry.method_slot(sym) {
            let (idx, _) = self.method_target_by_slot(meta, class, mslot, Some(argc))?;
            Ok((idx, box_obj(slot, gen_)))
        } else if let Some(fslot) = entry.field_slot(sym) {
            let fidx = usize::try_from(fslot).map_err(|_| efevm::Trap::Host(format!("buke: field slot {fslot} out of range")))?;
            let Some(&callable) = fields.get(fidx) else {
                return err(format!("field slot {fslot} out of range for class `{}`", display_class_name(meta, class)));
            };
            self.resolve_call_in_meta(callable, argc, meta)
        } else {
            err(format!("class `{}` has no attribute `{sym_name}`", display_class_name(meta, class)))
        }
    }

    // ---- read-only inspection helpers for P13 ------------------------------------------

    /// Resolves `bits` for read-only inspection without mutating the heap or trapping.
    pub fn inspect_any(&self, bits: u64) -> InspectTarget<'_> {
        match decode(bits) {
            Value::Obj { slot, gen_ } => match self.live(slot, gen_) {
                Some(obj) => InspectTarget::Live { slot, gen_, weak: false, obj },
                None => InspectTarget::Stale { slot, gen_ },
            },
            Value::Weak { slot, gen_ } => match self.live(slot, gen_) {
                Some(obj) => InspectTarget::Live { slot, gen_, weak: true, obj },
                None => InspectTarget::DeadWeak { slot, gen_ },
            },
            v => InspectTarget::Prim(v),
        }
    }

    /// Name of `class` in `meta`, if present.
    pub fn class_name<'a>(&self, class: ClassId, meta: Option<&'a RuntimeMeta>) -> Option<&'a str> {
        let meta = meta?;
        let cls = meta.classes.get(usize::try_from(class.0).ok()?)?;
        meta.symbols.get(usize::try_from(cls.name.0).ok()?).map(String::as_str)
    }

    /// Name of field `slot` in `class`, if present in `meta`.
    pub fn field_name<'a>(&self, class: ClassId, slot: u32, meta: Option<&'a RuntimeMeta>) -> Option<&'a str> {
        let meta = meta?;
        let cls = meta.classes.get(usize::try_from(class.0).ok()?)?;
        let field = cls.fields.get(usize::try_from(slot).ok()?)?;
        meta.symbols.get(usize::try_from(field.name.0).ok()?).map(String::as_str)
    }

    /// Name of the method on `receiver_class` whose dynamic target equals `target`, if any.
    pub fn target_method_name<'a>(&self, receiver_class: ClassId, target: TargetId, meta: Option<&'a RuntimeMeta>) -> Option<&'a str> {
        let meta = meta?;
        let cls = meta.classes.get(usize::try_from(receiver_class.0).ok()?)?;
        let m = cls.methods.iter().find(|m| m.target == target)?;
        meta.symbols.get(usize::try_from(m.name.0).ok()?).map(String::as_str)
    }

    /// Returns up to `limit` (capped) named child edges of `bits` and whether more were omitted.
    /// Read-only and cycle-free (does not recurse).
    pub fn inspect_children(&self, bits: u64, meta: Option<&RuntimeMeta>, limit: usize) -> (Vec<(String, u64)>, bool) {
        let cap = limit.min(MAX_INSPECT_CHILDREN_CAP);
        let InspectTarget::Live { obj, .. } = self.inspect_any(bits) else {
            return (Vec::new(), false);
        };
        let mut out = Vec::new();
        let mut truncated = false;
        match obj {
            HeapObj::List(items) => {
                for (i, &val) in items.iter().enumerate() {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    out.push((i.to_string(), val));
                }
            }
            HeapObj::Dict(d) => {
                for (i, entry) in d.entries().iter().enumerate() {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    let label = self.repr_limited_with_meta(entry.kbits, 64, meta).unwrap_or_else(|_| format!("entry[{i}]"));
                    out.push((label, entry.val));
                }
            }
            HeapObj::Instance { class, fields } => {
                for (i, &val) in fields.iter().enumerate() {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    let label = u32::try_from(i)
                        .ok()
                        .and_then(|s| self.field_name(*class, s, meta))
                        .map_or_else(|| format!("slot[{i}]"), str::to_string);
                    out.push((label, val));
                }
            }
            HeapObj::ScriptInstance { class, fields } => {
                for (i, &val) in fields.iter().enumerate() {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    let label =
                        u32::try_from(i).ok().and_then(|s| self.field_name(*class, s, meta)).map_or_else(|| i.to_string(), str::to_string);
                    out.push((label, val));
                }
            }
            HeapObj::Cell { value } => {
                if cap == 0 {
                    truncated = true;
                } else {
                    out.push(("value".into(), *value));
                }
            }
            HeapObj::Closure { captures, .. } => {
                for (i, &val) in captures.iter().enumerate() {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    out.push((format!("capture[{i}]"), val));
                }
            }
            HeapObj::BoundMethod { receiver, .. } => {
                if cap == 0 {
                    truncated = true;
                } else {
                    out.push(("receiver".into(), *receiver));
                }
            }
            HeapObj::Int64(_) | HeapObj::Entity(_) | HeapObj::Str(_) | HeapObj::Bytes(_) | HeapObj::Value { .. } => {}
        }
        (out, truncated)
    }
}
