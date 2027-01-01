//! Shared metadata lookup, ancestry, arity and type-label helpers for object operations.

use buke::abi::Value;
use buke::metadata::{CallTarget, ClassDesc, ClassId, ContextKind, RuntimeMeta, RuntimeType, SymbolId, TargetId};

use super::super::{HeapObj, R, err};
use super::tables::MAX_INHERITANCE_DEPTH;

pub(super) enum LiveSlot<'a> {
    Prim(Value),
    Obj(u32, u32, &'a HeapObj),
}

pub(super) fn instance_parts(obj: &HeapObj) -> Option<(ClassId, &[u64])> {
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

pub(super) fn display_class_name(meta: &RuntimeMeta, class: ClassId) -> &str {
    let idx = usize::try_from(class.0).ok();
    idx.and_then(|i| meta.classes.get(i))
        .and_then(|c| usize::try_from(c.name.0).ok())
        .and_then(|s| meta.symbols.get(s))
        .map_or("unknown", String::as_str)
}

pub(super) fn lookup_symbol(meta: &RuntimeMeta, sym: SymbolId) -> R<&str> {
    let Some(name) = usize::try_from(sym.0).ok().and_then(|i| meta.symbols.get(i)) else {
        return err(format!("unknown symbol {}", sym.0));
    };
    Ok(name.as_str())
}

pub(super) fn lookup_class(meta: &RuntimeMeta, class: ClassId) -> R<&ClassDesc> {
    let Some(desc) = usize::try_from(class.0).ok().and_then(|i| meta.classes.get(i)) else {
        return err(format!("unknown class {}", class.0));
    };
    Ok(desc)
}

pub(super) fn lookup_target(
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

pub(super) fn arity_err(target: TargetId, got: u16, expected: u16) -> R<()> {
    err(format!("forged function arity for target {}: expected {expected}, got {got}", target.0))
}

pub(super) fn is_subclass_in_meta(meta: &RuntimeMeta, actual: ClassId, target: ClassId) -> R<bool> {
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

pub(super) fn runtime_type_label(ty: RuntimeType, meta: &RuntimeMeta) -> String {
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
            .map_or_else(|| format!("value {}", id.0), |l| super::super::value::short_layout_name(&l.name).to_string()),
        RuntimeType::OptValue(id) => {
            let name = usize::try_from(id.0)
                .ok()
                .and_then(|i| meta.layouts.get(i))
                .map_or_else(|| format!("value {}", id.0), |l| super::super::value::short_layout_name(&l.name).to_string());
            format!("{name}?")
        }
        RuntimeType::Class(id) => display_class_name(meta, id).to_string(),
    }
}
