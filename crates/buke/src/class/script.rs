//! `@script` class validation (design §4.5).
//!
//! Valid `@script` classes remain in `Program::stmts` as `StmtKind::Class` so `check::classes`
//! and `codegen::classes` compile them through the shared `ClassDesc`, slot and dispatch pipeline
//! while keeping `HeapObj::ScriptInstance` List-compatible storage and the `(i64, f32, i64) -> i64`
//! entry export ABI.

use crate::ast::*;
use crate::class::plain::{mangle_ctor, mangle_method};
use crate::diag::{Diagnostic, Span};
use std::collections::HashSet;

#[expect(clippy::indexing_slicing, reason = "the parameter count was checked")]
pub(super) fn validate_script(c: &ClassDecl, diags: &mut Vec<Diagnostic>) -> Option<(ScriptInfo, Option<(CompiledSide, Span)>)> {
    let errs_before = diags.len();
    let mut is_script = false;
    let mut side: Option<(CompiledSide, Span)> = None;
    for d in &c.decorators {
        let name = d.name.name.as_str();
        if let Some(s) = CompiledSide::from_decorator(name) {
            if let Some((prev, _)) = side {
                let msg = if prev == s {
                    format!("`@{name}` is given twice")
                } else {
                    format!("only one side decorator is allowed on a declaration (already has `@{}`)", prev.decorator_name())
                };
                diags.push(Diagnostic::error(d.span, msg));
                continue;
            }
            if d.args.is_some() {
                diags.push(Diagnostic::error(d.span, format!("`@{name}` takes no arguments")));
            }
            side = Some((s, d.span));
            continue;
        }
        match name {
            "script" => {
                if is_script {
                    diags.push(Diagnostic::error(d.span, "`@script` is given twice"));
                }
                if d.args.is_some() {
                    diags.push(Diagnostic::error(d.span, "`@script` takes no arguments"));
                }
                is_script = true;
            }
            "provide" => diags.push(Diagnostic::error(d.span, "`@provide` can only be used on a top-level `func`")),
            other => diags.push(Diagnostic::error(d.span, format!("unknown decorator `@{other}`"))),
        }
    }
    if !is_script {
        if let Some((s, sp)) = side {
            diags.push(Diagnostic::error(sp, format!("`@{}` can only be used on a free `func` or a `@script` class", s.decorator_name())));
        }
        return None;
    }
    if let Some(base) = &c.base {
        diags.push(Diagnostic::error(base.span, "`@script` classes do not support inheritance"));
    }
    if diags.len() > errs_before {
        return None;
    }

    let class = c.name.name.clone();
    let mut field_names = HashSet::new();
    for f in &c.fields {
        if !field_names.insert(f.name.name.clone()) {
            diags.push(Diagnostic::error(f.name.span, format!("field `{}` is declared twice", f.name.name)));
        }
    }

    let mut method_names = HashSet::new();
    let mut ready_fn = None;
    let mut update_fn = None;
    for m in &c.methods {
        if !method_names.insert(m.name.name.clone()) {
            diags.push(Diagnostic::error(m.name.span, format!("method `{}` is defined twice", m.name.name)));
        }
        if let Some(p) = m.params.iter().find(|p| p.name.name == "self") {
            diags.push(Diagnostic::error(p.name.span, "`self` is implicit; do not declare it as a parameter"));
        }
        for d in &m.decorators {
            diags.push(Diagnostic::error(d.span, format!("`@{}` is not supported on methods", d.name.name)));
        }
        let want = match m.name.name.as_str() {
            "ready" => Some(1usize),
            "update" => Some(2usize),
            _ => None,
        };
        if let Some(n) = want {
            let sig = if n == 1 { "ready(e: Entity)" } else { "update(e: Entity, dt: float)" };
            if m.params.len() == n {
                let bad = |t: &Option<TypeExpr>, want: &TypeKind| t.as_ref().is_some_and(|t| &t.kind != want && t.kind != TypeKind::Any);
                if bad(&m.params[0].ty, &TypeKind::Entity) || (n == 2 && bad(&m.params[1].ty, &TypeKind::Float)) {
                    diags.push(Diagnostic::error(m.name.span, format!("a `@script` method must be declared as `{sig}`")));
                }
            } else {
                diags.push(Diagnostic::error(m.name.span, format!("a `@script` method must be declared as `{sig}`")));
            }
        }
        match m.name.name.as_str() {
            "ready" => ready_fn = Some(mangle_method(&class, "ready")),
            "update" => update_fn = Some(mangle_method(&class, "update")),
            _ => {}
        }
    }
    if diags.len() > errs_before {
        return None;
    }
    Some((ScriptInfo { class: class.clone(), new_fn: mangle_ctor(&class), ready_fn, update_fn, span: c.span }, side))
}
