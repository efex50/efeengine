//! `@component` and `@event` record class lowering.

use super::MAX_RECORD_FIELDS;
use crate::ast::*;
use crate::diag::Diagnostic;
use efevm::Prim;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DataKind {
    Component,
    Event,
}

pub(super) fn data_decorator(c: &ClassDecl) -> Option<DataKind> {
    c.decorators.iter().find_map(|d| match d.name.name.as_str() {
        "component" => Some(DataKind::Component),
        "event" => Some(DataKind::Event),
        _ => None,
    })
}

/// `(element type, count)` of a `@component` / `@event` field type.
fn record_type(t: &TypeKind) -> Option<(Prim, u32)> {
    Some(match t {
        TypeKind::Int => (Prim::I64, 1),
        TypeKind::Float => (Prim::F64, 1),
        TypeKind::Bool => (Prim::Bool, 1),
        TypeKind::Entity => (Prim::Entity, 1),
        TypeKind::Vec2 => (Prim::F32, 2),
        TypeKind::Vec3 => (Prim::F32, 3),
        TypeKind::Vec4 => (Prim::F32, 4),
        TypeKind::Named(n) => match n.as_str() {
            "i32" => (Prim::I32, 1),
            "i64" => (Prim::I64, 1),
            "u32" => (Prim::U32, 1),
            "f32" => (Prim::F32, 1),
            "f64" => (Prim::F64, 1),
            _ => return None,
        },
        TypeKind::Str | TypeKind::Bytes | TypeKind::Any | TypeKind::List(_) | TypeKind::Dict(_) => return None,
    })
}

/// The `tracked` flag of `@component(...)`.
fn tracked_arg(d: &Decorator, diags: &mut Vec<Diagnostic>) -> bool {
    match d.args.as_deref() {
        None | Some([]) => true,
        Some([Arg { name: Some(n), value: Expr { kind: ExprKind::Bool(b), .. } }]) if n.name == "tracked" => *b,
        Some(_) => {
            diags.push(Diagnostic::error(d.span, "the only argument of `@component` is `tracked = true` or `tracked = false`"));
            true
        }
    }
}

/// A `@component` or `@event` class as a record, plus the `tracked` flag of a component.
pub(super) fn lower_record(c: ClassDecl, kind: DataKind, mod_id: Option<&str>, diags: &mut Vec<Diagnostic>) -> Option<(RecordInfo, bool)> {
    let errs_before = diags.len();
    let what = match kind {
        DataKind::Component => "@component",
        DataKind::Event => "@event",
    };
    let mut tracked = true;
    let mut seen = HashSet::new();
    for d in &c.decorators {
        let name = d.name.name.as_str();
        if !seen.insert(name) {
            diags.push(Diagnostic::error(d.span, format!("`@{name}` is given twice")));
        } else if name != &what[1..] {
            diags.push(Diagnostic::error(d.span, format!("`@{name}` cannot be combined with `{what}`")));
        } else if kind == DataKind::Component {
            tracked = tracked_arg(d, diags);
        } else if d.args.is_some() {
            diags.push(Diagnostic::error(d.span, "`@event` takes no arguments"));
        }
        if name == &what[1..] {
            match mod_id {
                None => diags.push(Diagnostic::error(d.span, format!("`{what}` can only be used in a mod"))),
                Some(id) if !efevm::api::is_ident(id) => {
                    diags.push(Diagnostic::error(d.span, format!("`{id}` is not a valid mod id")));
                }
                Some(_) => {}
            }
        }
    }
    if let Some(base) = &c.base {
        diags.push(Diagnostic::error(base.span, format!("`{what}` classes do not support inheritance")));
    }
    if diags.len() > errs_before {
        return None;
    }

    let class = &c.name.name;
    if !efevm::api::is_ident(class)
        || matches!(class.as_str(), "int" | "float" | "bool" | "str" | "Entity" | "Vec2" | "Vec3" | "Vec4" | "Any" | "List" | "Dict")
    {
        diags
            .push(Diagnostic::error(c.name.span, format!("`{class}` cannot name a `{what}` class (use an ASCII name that is not a type)")));
    }
    for m in &c.methods {
        diags.push(Diagnostic::error(m.name.span, format!("a `{what}` class cannot have methods")));
    }
    if kind == DataKind::Component && c.fields.is_empty() {
        diags.push(Diagnostic::error(c.name.span, "a `@component` needs at least one field"));
    }
    if c.fields.len() > MAX_RECORD_FIELDS {
        diags.push(Diagnostic::error(c.name.span, format!("{} fields, at most {MAX_RECORD_FIELDS}", c.fields.len())));
    }
    let mut fields: Vec<RecordField> = Vec::new();
    for f in &c.fields {
        let name = &f.name.name;
        if fields.iter().any(|g| &g.name == name) {
            diags.push(Diagnostic::error(f.name.span, format!("field `{name}` is declared twice")));
        } else if !efevm::api::is_ident(name) {
            diags.push(Diagnostic::error(f.name.span, format!("field name `{name}` is not an ASCII identifier")));
        }
        if let Some(e) = &f.init {
            diags.push(Diagnostic::error(
                e.span,
                format!("field `{name}`: `{what}` fields cannot have initializers (there are no defaults)"),
            ));
        }
        let known = "int, i32, i64, u32, f32, f64, float, bool, Entity, Vec2, Vec3, Vec4";
        match &f.ty {
            None => {
                if f.init.is_none() {
                    diags.push(Diagnostic::error(f.name.span, format!("field `{name}` needs a type (one of {known})")));
                }
            }
            Some(t) => match record_type(&t.kind) {
                Some((prim, count)) => fields.push(RecordField { name: name.clone(), prim, count, span: f.name.span }),
                None => diags.push(Diagnostic::error(t.span, format!("field `{name}`: unsupported type in a `{what}` (known: {known})"))),
            },
        }
    }
    if diags.len() > errs_before {
        return None;
    }
    let name = c.name.name;
    let struct_name = match (kind, mod_id) {
        (DataKind::Component, Some(id)) => format!("mod:{id}/{name}"),
        _ => name.clone(),
    };
    Some((RecordInfo { name, struct_name, doc: c.doc, fields, span: c.name.span }, tracked))
}
