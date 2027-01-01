//! Class instances, `@script` List-compatible instances, cells, closures, bound methods,
//! cached metadata lookup tables, dynamic call resolution and read-only inspection helpers.

mod helpers;
mod inspect;
mod tables;

use std::sync::Arc;

use buke::abi::{
    NULL, TY_ANY, TY_BOOL, TY_BYTES, TY_CALLABLE, TY_CLASS, TY_DICT, TY_ENTITY, TY_FLOAT, TY_INT, TY_LIST, TY_NULL, TY_OPT_VALUE, TY_STR,
    TY_VALUE, Value, box_obj, decode,
};
use buke::metadata::{ClassId, ClassKind, ContextKind, LayoutId, RuntimeMeta, RuntimeType, SymbolId, TargetId};

use self::helpers::{
    LiveSlot, arity_err, display_class_name, instance_parts, is_subclass_in_meta, lookup_class, lookup_symbol, lookup_target,
    runtime_type_label,
};
pub use self::inspect::InspectTarget;
use self::tables::MAX_CLASS_FIELDS;
pub use self::tables::{ClassEntry, ClassTables};
use super::{BukeHeap, HeapObj, R, err, stale};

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
}
