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
                } else if n == "bytes" {
                    Some(TypeTestTarget::Bytes)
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
            TypeTestTarget::Any | TypeTestTarget::Bytes => return None,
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
    /// Only bare local names are narrowed; globals, session entries and attributes are excluded (§4.4).
    pub(super) fn extract_narrowing(&self, cond: &Expr, want: bool, out: &mut Vec<(u32, Type)>) {
        match &cond.kind {
            ExprKind::TypeTest { value, negated, .. } if *negated != want => {
                let ExprKind::Name(name) = &value.kind else { return };
                let Some(Binding { kind: BKind::Local(slot), ty, .. }) = self.lookup(name) else { return };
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

#[expect(clippy::wildcard_enum_match_arm, reason = "only statements that assign or nest blocks matter")]
fn collect_assigned_names(block: &Block, out: &mut HashSet<String>) {
    for s in &block.stmts {
        match &s.kind {
            StmtKind::Assign { target, .. } => {
                if let ExprKind::Name(n) = &target.kind {
                    out.insert(n.clone());
                }
            }
            StmtKind::If { arms, else_body } => {
                for (_, b) in arms {
                    collect_assigned_names(b, out);
                }
                if let Some(b) = else_body {
                    collect_assigned_names(b, out);
                }
            }
            StmtKind::While { body, .. } | StmtKind::ForRange { body, .. } | StmtKind::ForIn { body, .. } => {
                collect_assigned_names(body, out);
            }
            StmtKind::Match { arms, .. } => {
                for a in arms {
                    collect_assigned_names(&a.body, out);
                }
            }
            _ => {}
        }
    }
}
