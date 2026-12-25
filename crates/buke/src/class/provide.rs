//! `@provide` function validation and ABI-type lowering.

use super::{MAX_PROVIDE_PARAMS, ProvideInfo};
use crate::ast::*;
use crate::diag::{Diagnostic, Span};

/// The type a `@provide` parameter or result is written with.
fn abi_type(t: &TypeKind) -> Option<AbiTy> {
    Some(match t {
        TypeKind::Int => AbiTy::I64,
        TypeKind::Float => AbiTy::F64,
        TypeKind::Bool => AbiTy::Bool,
        TypeKind::Entity => AbiTy::Entity,
        TypeKind::Str => AbiTy::Str,
        TypeKind::Named(n) => match n.as_str() {
            "i32" => AbiTy::I32,
            "i64" => AbiTy::I64,
            "u32" => AbiTy::U32,
            "f32" => AbiTy::F32,
            "f64" => AbiTy::F64,
            _ => return None,
        },
        TypeKind::Vec2 | TypeKind::Vec3 | TypeKind::Vec4 | TypeKind::Any | TypeKind::List(_) | TypeKind::Dict(_) => return None,
    })
}

/// The type the checker sees for an ABI type.
fn checker_type(t: AbiTy) -> TypeKind {
    match t {
        AbiTy::I64 | AbiTy::I32 | AbiTy::U32 => TypeKind::Int,
        AbiTy::F64 | AbiTy::F32 => TypeKind::Float,
        AbiTy::Bool => TypeKind::Bool,
        AbiTy::Entity => TypeKind::Entity,
        AbiTy::Str => TypeKind::Str,
    }
}

fn type_text(t: &TypeKind) -> String {
    match t {
        TypeKind::Named(n) => n.clone(),
        TypeKind::Vec2 => "Vec2".into(),
        TypeKind::Vec3 => "Vec3".into(),
        TypeKind::Vec4 => "Vec4".into(),
        TypeKind::Any => "Any".into(),
        TypeKind::List(_) => "List".into(),
        TypeKind::Dict(_) => "Dict".into(),
        TypeKind::Int => "int".into(),
        TypeKind::Float => "float".into(),
        TypeKind::Bool => "bool".into(),
        TypeKind::Str => "str".into(),
        TypeKind::Entity => "Entity".into(),
    }
}

/// The first `return <value>` of `b`.
#[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
fn value_return(b: &Block) -> Option<Span> {
    b.stmts.iter().find_map(|s| match &s.kind {
        StmtKind::Return(Some(e)) => Some(e.span),
        StmtKind::If { arms, else_body } => {
            arms.iter().find_map(|(_, b)| value_return(b)).or_else(|| else_body.as_ref().and_then(value_return))
        }
        StmtKind::While { body, .. } | StmtKind::ForRange { body, .. } | StmtKind::ForIn { body, .. } => value_return(body),
        StmtKind::Match { arms, .. } => arms.iter().find_map(|a| value_return(&a.body)),
        _ => None,
    })
}

/// Validates the signature of a `@provide` function, rewrites its types for the checker and
/// takes the docstring out of the body.
pub(super) fn lower_provide(f: &mut FuncDecl, mod_id: &str, diags: &mut Vec<Diagnostic>) -> Option<ProvideInfo> {
    let errs_before = diags.len();
    let name = f.name.name.clone();
    if name == "init" || name == "frame" {
        diags.push(Diagnostic::error(f.name.span, format!("`{name}` is an export of the module and cannot be a `@provide` function")));
    } else if !efevm::api::is_ident(&name) {
        diags.push(Diagnostic::error(f.name.span, format!("`@provide` function name `{name}` is not an ASCII identifier")));
    }
    if f.params.len() > MAX_PROVIDE_PARAMS {
        diags.push(Diagnostic::error(
            f.name.span,
            format!("{} parameters, a `@provide` function takes at most {MAX_PROVIDE_PARAMS}", f.params.len()),
        ));
    }
    let allowed = "int, i32, i64, u32, float, f32, f64, bool, Entity";
    let mut params = Vec::with_capacity(f.params.len());
    for p in &mut f.params {
        let pname = p.name.name.clone();
        if !efevm::api::is_ident(&pname) {
            diags.push(Diagnostic::error(p.name.span, format!("`@provide` parameter name `{pname}` is not an ASCII identifier")));
        }
        let Some(t) = &mut p.ty else {
            diags.push(Diagnostic::error(p.name.span, format!("`@provide` parameter `{pname}` needs a type (one of {allowed}, str)")));
            continue;
        };
        match abi_type(&t.kind) {
            Some(a) => {
                t.kind = checker_type(a);
                params.push((pname, a));
            }
            None => {
                let ty = type_text(&t.kind);
                diags.push(Diagnostic::error(
                    t.span,
                    format!("`@provide` parameter `{pname}`: `{ty}` cannot cross mods (allowed: {allowed}, str; `bytes` and struct parameters are not supported yet)"),
                ));
            }
        }
    }
    let void = f.ret.as_ref().is_none_or(|t| matches!(&t.kind, TypeKind::Named(n) if n == "None"));
    let ret = match &mut f.ret {
        Some(t) if !void => match abi_type(&t.kind).filter(|a| *a != AbiTy::Str) {
            Some(a) => {
                t.kind = checker_type(a);
                Some(a)
            }
            None => {
                let ty = type_text(&t.kind);
                diags.push(Diagnostic::error(t.span, format!("`@provide` returns scalars only ({allowed}) or nothing, not `{ty}`")));
                None
            }
        },
        _ => None,
    };
    if void {
        f.ret = None;
        if let Some(span) = value_return(&f.body) {
            diags.push(Diagnostic::error(
                span,
                format!("`@provide` function `{name}` has no return type; declare `-> T` to return a value"),
            ));
        }
    }
    if diags.len() > errs_before {
        return None;
    }
    let doc = match f.body.stmts.first() {
        Some(Stmt { kind: StmtKind::Expr(Expr { kind: ExprKind::Str(s), .. }), .. }) => {
            let doc = s.trim().to_string();
            f.body.stmts.remove(0);
            doc
        }
        _ => String::new(),
    };
    let doc = if doc.is_empty() { format!("Function `{name}` of mod `{mod_id}`.") } else { doc };
    Some(ProvideInfo { name, params, ret, doc, span: f.name.span })
}
