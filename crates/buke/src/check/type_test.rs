//! Type tests (`is T` / `is not T`) and flow-sensitive local narrowing (design §4.4).

use super::*;
use std::collections::HashSet;

impl Checker<'_> {
    /// Checks `value is T` / `value is not T` (design §4.4).
    pub(super) fn check_type_test(&mut self, e: &Expr, value: &Expr, target: &TypeExpr) -> Type {
        self.value_with(value, None);
        let resolved = match &target.kind {
            TypeKind::Int => Some(TypeTestTarget::Int),
            TypeKind::Float => Some(TypeTestTarget::Float),
            TypeKind::Bool => Some(TypeTestTarget::Bool),
            TypeKind::Str => Some(TypeTestTarget::Str),
            TypeKind::Bytes => Some(TypeTestTarget::Bytes),
            TypeKind::Entity => Some(TypeTestTarget::Entity),
            TypeKind::Vec2 => Some(TypeTestTarget::Vec2),
            TypeKind::Vec3 => Some(TypeTestTarget::VecN(3)),
            TypeKind::Vec4 => Some(TypeTestTarget::VecN(4)),
            TypeKind::Any => Some(TypeTestTarget::Any),
            TypeKind::List(None) => Some(TypeTestTarget::List),
            TypeKind::Dict(None) => Some(TypeTestTarget::Dict),
            TypeKind::List(Some(_)) => {
                self.error(target.span, "cannot test against parameterized `List[...]` (element types are erased at runtime)");
                None
            }
            TypeKind::Dict(Some(_)) => {
                self.error(target.span, "cannot test against parameterized `Dict[...]` (element types are erased at runtime)");
                None
            }
            TypeKind::Named(n) => {
                if n == "Callable" {
                    Some(TypeTestTarget::Callable)
                } else if let Some(cid) = self.classes.id_of(n) {
                    Some(TypeTestTarget::Class(cid))
                } else if let Some(own) = self.own_types.get(n) {
                    Some(TypeTestTarget::Struct(own.clone()))
                } else if self.api.struct_type(n).is_some() {
                    Some(TypeTestTarget::Struct(n.clone()))
                } else if self.script_names.contains(n) {
                    self.error(target.span, format!("`@script` class `{n}` cannot be used in a type test"));
                    None
                } else if self.lookup(n).is_some() {
                    self.error(target.span, format!("`{n}` is not a type"));
                    None
                } else {
                    self.error(target.span, format!("unknown type `{n}`"));
                    None
                }
            }
        };
        if let Some(t) = resolved {
            self.type_tests.insert(e.id, t);
        }
        Type::Bool
    }

    fn type_of_test_target(&self, t: &TypeTestTarget) -> Option<Type> {
        Some(match t {
            TypeTestTarget::Any => return None,
            TypeTestTarget::Bytes => Type::Bytes,
            TypeTestTarget::Int => Type::Int,
            TypeTestTarget::Float => Type::Float,
            TypeTestTarget::Bool => Type::Bool,
            TypeTestTarget::Str => Type::Str,
            TypeTestTarget::Entity => Type::Entity,
            TypeTestTarget::Vec2 => Type::Vec2,
            TypeTestTarget::VecN(n) => Type::VecN(*n),
            TypeTestTarget::List => Type::List(Box::new(Type::Any)),
            TypeTestTarget::Dict => Type::Dict(Box::new(Type::Any), Box::new(Type::Any)),
            TypeTestTarget::Callable => Type::Callable,
            TypeTestTarget::Struct(name) => Type::Struct(name.clone()),
            TypeTestTarget::Class(cid) => Type::Class(*cid),
        })
    }

    fn is_strict_narrow(&self, current: &Type, target: &Type) -> bool {
        match (current, target) {
            (Type::Any, t) => *t != Type::Any,
            (Type::Class(cur), Type::Class(tgt)) => *cur != *tgt && self.classes.is_subclass(*tgt, *cur),
            (Type::OptStruct(a), Type::Struct(b)) => a == b,
            _ => false,
        }
    }

    /// Collects `(local_slot, narrowed_type)` facts for a branch entered when `cond` is `want`.
    /// Only bare local names are narrowed; globals, session entries, attributes and captured
    /// variables mutated by closures are excluded (§4.4, §8.2) so a local narrowing stays valid
    /// across `await` while globals and captured variables may change while suspended.
    pub(super) fn extract_narrowing(&self, cond: &Expr, want: bool, out: &mut Vec<(u32, Type)>) {
        match &cond.kind {
            ExprKind::TypeTest { value, negated, .. } if *negated != want => {
                let ExprKind::Name(name) = &value.kind else { return };
                let Some((Binding { kind: BKind::Local(slot), ty, .. }, owner_frame)) = self.lookup_with_frame(name) else { return };
                if owner_frame != self.current_frame() || self.closure_mutated.contains(&(owner_frame, slot)) {
                    return;
                }
                let cur = self.narrowed.get(&slot).unwrap_or(&ty);
                if let Some(tt) = self.type_tests.get(&cond.id)
                    && let Some(target_ty) = self.type_of_test_target(tt)
                    && self.is_strict_narrow(cur, &target_ty)
                {
                    out.push((slot, target_ty));
                }
            }
            ExprKind::Binary(BinOp::And, l, r) if want => {
                self.extract_narrowing(l, true, out);
                self.extract_narrowing(r, true, out);
            }
            ExprKind::Unary(UnOp::Not, inner) => self.extract_narrowing(inner, !want, out),
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::FStr(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::Name(_)
            | ExprKind::List(_)
            | ExprKind::Dict(_)
            | ExprKind::Unary(..)
            | ExprKind::Binary(..)
            | ExprKind::Call { .. }
            | ExprKind::Index(..)
            | ExprKind::Attr(..)
            | ExprKind::Super
            | ExprKind::Fn(_)
            | ExprKind::TypeTest { .. }
            | ExprKind::Error => {}
        }
    }

    /// Removes narrowing for any local variable assigned anywhere inside `block` (used before
    /// checking loop bodies so back-edges never rely on a stale narrowing).
    pub(super) fn invalidate_mutated_locals(&mut self, block: &Block) {
        if self.narrowed.is_empty() {
            return;
        }
        let mut names = HashSet::new();
        collect_assigned_names(block, &mut names);
        for name in names {
            if let Some(Binding { kind: BKind::Local(slot), .. }) = self.lookup(&name) {
                self.narrowed.remove(&slot);
            }
        }
    }
}

#[expect(clippy::wildcard_enum_match_arm, reason = "only statements that assign or nest blocks/closures matter")]
fn collect_assigned_names(block: &Block, out: &mut HashSet<String>) {
    for s in &block.stmts {
        match &s.kind {
            StmtKind::Var { init: Some(e), .. }
            | StmtKind::Const { init: e, .. }
            | StmtKind::Return(Some(e))
            | StmtKind::Await(e)
            | StmtKind::Expr(e) => {
                collect_expr_assigned_names(e, out);
            }
            StmtKind::Assign { target, value, .. } => {
                let mut root = target;
                while let ExprKind::Attr(o, _) = &root.kind {
                    root = o;
                }
                if let ExprKind::Name(n) = &root.kind {
                    out.insert(n.clone());
                }
                collect_expr_assigned_names(target, out);
                collect_expr_assigned_names(value, out);
            }
            StmtKind::Func(f) => collect_assigned_names(&f.body, out),
            StmtKind::If { arms, else_body } => {
                for (c, b) in arms {
                    collect_expr_assigned_names(c, out);
                    collect_assigned_names(b, out);
                }
                if let Some(b) = else_body {
                    collect_assigned_names(b, out);
                }
            }
            StmtKind::While { cond, body } => {
                collect_expr_assigned_names(cond, out);
                collect_assigned_names(body, out);
            }
            StmtKind::ForRange { start, end, body, .. } => {
                collect_expr_assigned_names(start, out);
                collect_expr_assigned_names(end, out);
                collect_assigned_names(body, out);
            }
            StmtKind::ForIn { iter, body, .. } => {
                collect_expr_assigned_names(iter, out);
                collect_assigned_names(body, out);
            }
            StmtKind::Match { scrutinee, arms } => {
                collect_expr_assigned_names(scrutinee, out);
                for a in arms {
                    collect_assigned_names(&a.body, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_expr_assigned_names(e: &Expr, out: &mut HashSet<String>) {
    match &e.kind {
        ExprKind::Fn(f) => collect_assigned_names(&f.body, out),
        ExprKind::Call { callee, args } => {
            collect_expr_assigned_names(callee, out);
            for a in args {
                collect_expr_assigned_names(&a.value, out);
            }
        }
        ExprKind::Unary(_, a) | ExprKind::Attr(a, _) | ExprKind::TypeTest { value: a, .. } => collect_expr_assigned_names(a, out),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
            collect_expr_assigned_names(a, out);
            collect_expr_assigned_names(b, out);
        }
        ExprKind::List(items) => {
            for it in items {
                collect_expr_assigned_names(it, out);
            }
        }
        ExprKind::Dict(pairs) => {
            for (k, v) in pairs {
                collect_expr_assigned_names(k, out);
                collect_expr_assigned_names(v, out);
            }
        }
        ExprKind::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr { expr, .. } = p {
                    collect_expr_assigned_names(expr, out);
                }
            }
        }
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::Name(_)
        | ExprKind::Super
        | ExprKind::Error => {}
    }
}
