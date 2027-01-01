//! Validated per-class symbol-to-slot lookup tables built from `RuntimeMeta`.

use std::collections::HashMap;

use buke::metadata::{ClassDesc, ClassId, ClassKind, ContextKind, RuntimeMeta, RuntimeType, SymbolId};

use super::super::{R, err};

/// Mirrors `buke::metadata::validate` limits (§4.2) so runtime validation stays bounded even if
/// metadata was constructed outside the decoder.
pub(crate) const MAX_CLASS_FIELDS: usize = 1024;
pub(crate) const MAX_CLASS_METHODS: usize = 1024;
pub(crate) const MAX_INHERITANCE_DEPTH: usize = 64;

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
