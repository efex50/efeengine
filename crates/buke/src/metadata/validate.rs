//! Bounds, graph, and module-binding validation for [`RuntimeMeta`] and `BKRM` envelopes.

use super::{
    CallTarget, ClassDesc, ClassKind, ContextKind, DecodedMeta, META_VERSION_V1, META_VERSION_V2, RuntimeMeta, RuntimeType, ValueFieldKind,
    ValueKind, ValueLayout, codec::MAX_STR_LEN,
};
use crate::abi::{RootMaps, host_requires_meta_in};
use efevm::{Module, Prim, ValType};
use std::collections::BTreeSet;

pub(super) const MAX_CLASS_FIELDS: usize = 1024;
pub(super) const MAX_CLASS_METHODS: usize = 1024;
pub(super) const MAX_INHERITANCE_DEPTH: usize = 64;

pub(super) fn validate_meta(meta: &RuntimeMeta) -> Result<(), String> {
    for (i, s) in meta.symbols.iter().enumerate() {
        if s.len() > MAX_STR_LEN {
            return Err(format!("metadata: symbol {i} length {} exceeds {MAX_STR_LEN}", s.len()));
        }
    }
    for (i, layout) in meta.layouts.iter().enumerate() {
        validate_layout(i, layout)?;
    }
    for (i, target) in meta.targets.iter().enumerate() {
        if target.min_args > target.max_args {
            return Err(format!("metadata: target {i} min_args ({}) > max_args ({})", target.min_args, target.max_args));
        }
        if target.context != ContextKind::Closure && target.captures != 0 {
            return Err(format!("metadata: non-closure target {i} has {} captures", target.captures));
        }
    }
    let nsym = crate::num::u32_of(meta.symbols.len());
    let nlay = crate::num::u32_of(meta.layouts.len());
    let ncls = crate::num::u32_of(meta.classes.len());
    let ntgt = crate::num::u32_of(meta.targets.len());
    for (i, cls) in meta.classes.iter().enumerate() {
        validate_class(i, cls, meta, nsym, nlay, ncls, ntgt)?;
    }
    Ok(())
}

/// Returns the first `buke.<name>` import in `module` that appears in `required`, if any.
pub fn missing_required_meta_import(module: &Module, required: &[&str]) -> Option<String> {
    if required.is_empty() {
        return None;
    }
    for imp in &module.data().imports {
        if imp.namespace == "buke" && host_requires_meta_in(&imp.name, required) {
            return Some(format!("buke.{}", imp.name));
        }
    }
    None
}

/// Validates GC root sites and global root indices against the concrete `efevm` module.
pub fn validate_roots_for_module(roots: &RootMaps, module: &Module) -> Result<(), String> {
    let data = module.data();
    let nimp = crate::num::u32_of(data.imports.len());
    for (&(func, pc), regs) in &roots.sites {
        let Some(def_idx) = func.checked_sub(nimp) else {
            return Err(format!("metadata: root site function {func} is an import, not a defined function"));
        };
        let Some(def) = data.functions.get(crate::num::usize_of(def_idx)) else {
            return Err(format!("metadata: root site function {func} out of range"));
        };
        if pc == 0 || crate::num::usize_of(pc) > def.code.len() {
            return Err(format!("metadata: root site pc {pc} in function {func} out of range (1..={})", def.code.len()));
        }
        for &r in regs {
            if r >= def.nregs {
                return Err(format!("metadata: root site ({func}, {pc}) register {r} >= nregs ({})", def.nregs));
            }
        }
    }
    let mut seen_globals = BTreeSet::new();
    for &g in &roots.globals {
        if !seen_globals.insert(g) {
            return Err(format!("metadata: duplicate global root {g}"));
        }
        let Some(glob) = data.globals.get(crate::num::usize_of(g)) else {
            return Err(format!("metadata: global root {g} out of range (globals={})", data.globals.len()));
        };
        if glob.ty != ValType::I64 {
            return Err(format!("metadata: global root {g} has type {:?}, expected I64", glob.ty));
        }
    }
    Ok(())
}

/// Validates all internal metadata invariants plus root maps and dynamic call targets against
/// `module`.
pub fn validate_for_module(meta: &RuntimeMeta, module: &Module) -> Result<(), String> {
    validate_meta(meta)?;
    validate_roots_for_module(&meta.roots, module)?;
    let data = module.data();
    let nimp = crate::num::u32_of(data.imports.len());
    if meta.targets.len() != data.table.len() {
        return Err(format!("metadata: target count {} does not match module table length {}", meta.targets.len(), data.table.len()));
    }
    for (i, target) in meta.targets.iter().enumerate() {
        validate_target_for_module(i, target, data, nimp)?;
    }
    if let Some(func) = meta.task_dispatcher {
        validate_task_dispatcher_for_module(func, data, nimp)?;
    } else if module_calls_buke_import(module, "task_spawn") {
        // Check actual call sites rather than imports alone so eager importers (the REPL) pass.
        return Err("metadata: module calls `buke.task_spawn` but has no $task dispatcher".into());
    }
    Ok(())
}

fn module_calls_buke_import(module: &Module, name: &str) -> bool {
    let data = module.data();
    let Some(imp_idx) = data.imports.iter().position(|i| i.namespace == "buke" && i.name == name) else {
        return false;
    };
    let target = crate::num::u32_of(imp_idx);
    data.functions.iter().any(|f| f.code.iter().any(|inst| inst.op == efevm::Op::Call && inst.a == target))
}

fn validate_task_dispatcher_for_module(func: u32, data: &efevm::ModuleData, nimp: u32) -> Result<(), String> {
    if func < nimp {
        return Err(format!("metadata: task dispatcher function {func} is an import, not a defined function"));
    }
    let Some(fty) = data.func_type(func) else {
        return Err(format!("metadata: task dispatcher function {func} out of range"));
    };
    let is_task_sig = fty.params.as_ref() == [ValType::I64, ValType::I64] && fty.results.is_empty();
    if !is_task_sig {
        return Err(format!("metadata: task dispatcher function {func} has incompatible signature {fty}, expected (i64, i64) -> ()"));
    }
    Ok(())
}

fn validate_target_for_module(i: usize, target: &CallTarget, data: &efevm::ModuleData, nimp: u32) -> Result<(), String> {
    match data.table.get(i).copied().flatten() {
        Some(func_idx) if func_idx == target.function => {}
        Some(func_idx) => {
            return Err(format!("metadata: target {i} function {} does not match table slot ({func_idx})", target.function));
        }
        None => {
            return Err(format!("metadata: target {i} points to an empty table slot"));
        }
    }
    if target.function < nimp {
        return Err(format!("metadata: target {i} function {} is an import, not a defined function", target.function));
    }
    let Some(fty) = data.func_type(target.function) else {
        return Err(format!("metadata: target {i} function {} out of range", target.function));
    };
    let is_dyn_sig = fty.params.as_ref() == [ValType::I64, ValType::I64] && fty.results.as_ref() == [ValType::I64];
    if !is_dyn_sig {
        return Err(format!("metadata: target {i} function {} has incompatible signature {fty}", target.function));
    }
    Ok(())
}

/// Validates a decoded `BKRM` envelope against `module`, an optional computed module digest, and
/// the list of `buke.*` host functions that require `BKRM` v2 metadata.
///
/// - `BKRM` v1 is accepted only when `module` imports no function in `required_meta_funcs`, and
///   validates its root maps against `module`.
/// - `BKRM` v2 checks `module_digest` against `actual_digest` (requiring a digest when
///   `require_v2_digest` is true and `actual_digest` is `Some`), runs full internal checks, and
///   validates all root maps and dynamic call targets against `module`.
pub fn validate_decoded_for_module(
    decoded: &DecodedMeta,
    module: &Module,
    actual_digest: Option<[u8; 32]>,
    require_v2_digest: bool,
    required_meta_funcs: &[&str],
) -> Result<(), String> {
    match decoded.version {
        META_VERSION_V1 => {
            if let Some(imp) = missing_required_meta_import(module, required_meta_funcs) {
                return Err(format!("metadata: module imports `{imp}` which requires BKRM v2 metadata (got v1)"));
            }
            validate_roots_for_module(&decoded.meta.roots, module)
        }
        META_VERSION_V2 => {
            match (decoded.module_digest, actual_digest) {
                (Some(got), Some(expected)) if got != expected => {
                    return Err("metadata: module digest mismatch".into());
                }
                (None, Some(_)) if require_v2_digest => {
                    return Err("metadata: missing module digest".into());
                }
                (Some(_) | None, Some(_) | None) => {}
            }
            validate_for_module(&decoded.meta, module)
        }
        other => Err(format!("metadata: unsupported version {other}")),
    }
}

fn validate_layout(i: usize, l: &ValueLayout) -> Result<(), String> {
    if l.name.len() > MAX_STR_LEN {
        return Err(format!("metadata: layout {i} name length {} exceeds {MAX_STR_LEN}", l.name.len()));
    }
    if !l.align.is_power_of_two() || l.size.checked_rem(l.align) != Some(0) {
        return Err(format!("metadata: layout {i} has invalid size/align ({}/{})", l.size, l.align));
    }
    let expected_vec = match l.kind {
        ValueKind::Struct => None,
        ValueKind::Vec2 => Some(2usize),
        ValueKind::Vec3 => Some(3usize),
        ValueKind::Vec4 => Some(4usize),
    };
    if let Some(n) = expected_vec {
        let f32_sz = Prim::F32.size();
        let expected_size = crate::num::u32_of(n).checked_mul(f32_sz);
        if l.align != f32_sz || Some(l.size) != expected_size || l.fields.len() != n || l.elems.len() != n || l.component.is_some() {
            return Err(format!("metadata: layout {i} does not match Vec{n} shape"));
        }
        for (k, (f, e)) in l.fields.iter().zip(l.elems.iter()).enumerate() {
            let k32 = crate::num::u32_of(k);
            let off = k32.checked_mul(f32_sz);
            if f.kind != ValueFieldKind::Scalar
                || f.prim != Prim::F32
                || f.count != 1
                || f.first != k32
                || Some(f.offset) != off
                || e.prim != Prim::F32
                || Some(e.offset) != off
            {
                return Err(format!("metadata: layout {i} Vec{n} field {k} is malformed"));
            }
        }
        return Ok(());
    }
    let nelems = crate::num::u32_of(l.elems.len());
    for (fi, f) in l.fields.iter().enumerate() {
        if f.name.len() > MAX_STR_LEN {
            return Err(format!("metadata: layout {i} field {fi} name length {} exceeds {MAX_STR_LEN}", f.name.len()));
        }
        match f.kind {
            ValueFieldKind::Scalar => {
                if f.count != 1 {
                    return Err(format!("metadata: layout {i} scalar field {fi} has count {}", f.count));
                }
            }
            ValueFieldKind::Vec(n) => {
                if !(2..=4).contains(&n) || f.prim != Prim::F32 || f.count != u32::from(n) {
                    return Err(format!("metadata: layout {i} vector field {fi} is invalid"));
                }
            }
            ValueFieldKind::Opaque => {}
        }
        let end_elem = f.first.checked_add(f.count).ok_or_else(|| format!("metadata: layout {i} field {fi} lane range overflows"))?;
        if end_elem > nelems {
            return Err(format!("metadata: layout {i} field {fi} lanes exceed element count {nelems}"));
        }
        let byte_len =
            f.prim.size().checked_mul(f.count).ok_or_else(|| format!("metadata: layout {i} field {fi} byte length overflows"))?;
        let end_byte = f.offset.checked_add(byte_len).ok_or_else(|| format!("metadata: layout {i} field {fi} byte range overflows"))?;
        if end_byte > l.size {
            return Err(format!("metadata: layout {i} field {fi} exceeds layout size {}", l.size));
        }
    }
    for (ei, e) in l.elems.iter().enumerate() {
        let end_byte = e.offset.checked_add(e.prim.size()).ok_or_else(|| format!("metadata: layout {i} elem {ei} byte range overflows"))?;
        if end_byte > l.size {
            return Err(format!("metadata: layout {i} elem {ei} exceeds layout size {}", l.size));
        }
    }
    Ok(())
}

fn validate_class(i: usize, cls: &ClassDesc, meta: &RuntimeMeta, nsym: u32, nlay: u32, ncls: u32, ntgt: u32) -> Result<(), String> {
    if cls.name.0 >= nsym {
        return Err(format!("metadata: class {i} name symbol {} out of range", cls.name.0));
    }
    if cls.constructor.0 >= ntgt {
        return Err(format!("metadata: class {i} constructor target {} out of range", cls.constructor.0));
    }
    if cls.fields.len() > MAX_CLASS_FIELDS {
        return Err(format!("metadata: class {i} has too many fields ({})", cls.fields.len()));
    }
    if cls.methods.len() > MAX_CLASS_METHODS {
        return Err(format!("metadata: class {i} has too many methods ({})", cls.methods.len()));
    }
    if cls.kind == ClassKind::Script && cls.parent.is_some() {
        return Err(format!("metadata: @script class {i} cannot have a parent"));
    }
    let self_id = crate::num::u32_of(i);
    let mut depth = 0usize;
    let mut cur = cls.parent;
    while let Some(pid) = cur {
        if pid.0 == self_id && depth == 0 {
            return Err(format!("metadata: class {i} inherits from itself"));
        }
        depth = depth.saturating_add(1);
        if depth > MAX_INHERITANCE_DEPTH {
            return Err(format!("metadata: class {i} inheritance exceeds depth {MAX_INHERITANCE_DEPTH} or contains a cycle"));
        }
        let parent =
            meta.classes.get(crate::num::usize_of(pid.0)).ok_or_else(|| format!("metadata: class {i} parent {} out of range", pid.0))?;
        if parent.kind == ClassKind::Script {
            return Err(format!("metadata: class {i} cannot inherit from @script class {}", pid.0));
        }
        cur = parent.parent;
    }

    let nf = crate::num::u32_of(cls.fields.len());
    let mut fnames = BTreeSet::new();
    for (fi, f) in cls.fields.iter().enumerate() {
        if f.name.0 >= nsym {
            return Err(format!("metadata: class {i} field {fi} name symbol {} out of range", f.name.0));
        }
        if f.slot >= nf || f.slot != crate::num::u32_of(fi) {
            return Err(format!("metadata: class {i} field {fi} has invalid or out-of-order slot {}", f.slot));
        }
        if !fnames.insert(f.name) {
            return Err(format!("metadata: class {i} field {fi} duplicates field name symbol {}", f.name.0));
        }
        validate_runtime_type(i, fi, f.ty, nlay, ncls)?;
    }

    let nm = crate::num::u32_of(cls.methods.len());
    let mut mnames = BTreeSet::new();
    for (mi, m) in cls.methods.iter().enumerate() {
        if m.name.0 >= nsym {
            return Err(format!("metadata: class {i} method {mi} name symbol {} out of range", m.name.0));
        }
        if m.slot >= nm || m.slot != crate::num::u32_of(mi) {
            return Err(format!("metadata: class {i} method {mi} has invalid or out-of-order slot {}", m.slot));
        }
        if !mnames.insert(m.name) {
            return Err(format!("metadata: class {i} method {mi} duplicates method name symbol {}", m.name.0));
        }
        if fnames.contains(&m.name) {
            return Err(format!("metadata: class {i} method {mi} collides with field name symbol {}", m.name.0));
        }
        if m.target.0 >= ntgt {
            return Err(format!("metadata: class {i} method {mi} target {} out of range", m.target.0));
        }
        if m.declaring_class.0 >= ncls {
            return Err(format!("metadata: class {i} method {mi} declaring_class {} out of range", m.declaring_class.0));
        }
    }

    // A child's flattened field and method tables must start with its parent's exact slots,
    // names and (for fields) runtime types so forged metadata cannot confuse layouts.
    if let Some(pid) = cls.parent
        && let Some(parent) = meta.classes.get(crate::num::usize_of(pid.0))
    {
        if cls.fields.len() < parent.fields.len() {
            return Err(format!(
                "metadata: class {i} has {} fields, fewer than parent {} ({})",
                cls.fields.len(),
                pid.0,
                parent.fields.len()
            ));
        }
        for (fi, pf) in parent.fields.iter().enumerate() {
            let Some(cf) = cls.fields.get(fi) else {
                return Err(format!("metadata: class {i} missing inherited field slot {fi}"));
            };
            if pf.slot != crate::num::u32_of(fi) || cf.slot != pf.slot || cf.name != pf.name || cf.ty != pf.ty {
                return Err(format!("metadata: class {i} field slot {fi} does not match parent {} layout", pid.0));
            }
        }
        if cls.methods.len() < parent.methods.len() {
            return Err(format!(
                "metadata: class {i} has {} methods, fewer than parent {} ({})",
                cls.methods.len(),
                pid.0,
                parent.methods.len()
            ));
        }
        for (mi, pm) in parent.methods.iter().enumerate() {
            let Some(cm) = cls.methods.get(mi) else {
                return Err(format!("metadata: class {i} missing inherited method slot {mi}"));
            };
            if pm.slot != crate::num::u32_of(mi) || cm.slot != pm.slot || cm.name != pm.name {
                return Err(format!("metadata: class {i} method slot {mi} does not match parent {} layout", pid.0));
            }
        }
    }
    Ok(())
}

fn validate_runtime_type(cls: usize, field: usize, ty: RuntimeType, nlay: u32, ncls: u32) -> Result<(), String> {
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
            if id.0 >= nlay {
                Err(format!("metadata: class {cls} field {field} layout {} out of range", id.0))
            } else {
                Ok(())
            }
        }
        RuntimeType::Class(id) => {
            if id.0 >= ncls {
                Err(format!("metadata: class {cls} field {field} class {} out of range", id.0))
            } else {
                Ok(())
            }
        }
    }
}
