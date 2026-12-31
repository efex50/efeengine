//! Expressions, operators, field access and places.

use super::*;

impl Checker<'_> {
    /// An expression whose value is used: an expression without a value is an error.
    pub(super) fn value_with(&mut self, e: &Expr, expect: Option<&Type>) -> Type {
        let t = self.expr_with(e, expect);
        if t == Type::Void {
            self.error(e.span, "this expression has no value");
            self.set_ty(e.id, Type::Any);
            return Type::Any;
        }
        t
    }

    pub(super) fn expr_with(&mut self, e: &Expr, expect: Option<&Type>) -> Type {
        let t = self.expr_inner(e, expect);
        self.set_ty(e.id, t.clone());
        t
    }

    pub(super) fn expr_inner(&mut self, e: &Expr, expect: Option<&Type>) -> Type {
        match &e.kind {
            ExprKind::Int(v) => {
                self.set_const(e.id, Some(ConstValue::Int(*v)));
                Type::Int
            }
            ExprKind::Float(v) => {
                self.set_const(e.id, Some(ConstValue::Float(*v)));
                Type::Float
            }
            ExprKind::Str(s) => {
                self.set_const(e.id, Some(ConstValue::Str(s.clone())));
                Type::Str
            }
            ExprKind::FStr(parts) => self.fstr_expr(e, parts),
            ExprKind::Bool(b) => {
                self.set_const(e.id, Some(ConstValue::Bool(*b)));
                Type::Bool
            }
            ExprKind::Null => {
                self.set_const(e.id, Some(ConstValue::Null));
                Type::Null
            }
            ExprKind::Error => Type::Any,
            ExprKind::Name(n) => self.name_expr(e, n),
            ExprKind::List(items) => self.list_literal(items, expect),
            ExprKind::Dict(pairs) => self.dict_literal(pairs, expect),
            ExprKind::Unary(op, inner) => {
                let t = self.value_with(inner, None);
                let c = self.const_of(inner.id);
                self.unary(e, *op, &t, c)
            }
            ExprKind::Binary(op, l, r) => self.binary(e, *op, l, r),
            ExprKind::Call { callee, args } => self.call_expr(e, callee, args),
            ExprKind::Index(obj, idx) => {
                let ot = self.value_with(obj, None);
                let it = self.value_with(idx, None);
                self.index_type(&ot, idx, &it, e.span)
            }
            ExprKind::Attr(obj, field) => self.attr_expr(e, obj, field),
            ExprKind::Super => {
                self.error(e.span, "`super` can only be used in a method call `super.method(...)`");
                Type::Any
            }
            ExprKind::Fn(f) => self.check_fn_expr(e, f),
            ExprKind::TypeTest { value, target, negated: _ } => self.check_type_test(e, value, target),
        }
    }

    pub(super) fn fstr_expr(&mut self, e: &Expr, parts: &[FStrPart]) -> Type {
        let mut all_lit = true;
        let mut lit_bytes = 0usize;
        for part in parts {
            match part {
                FStrPart::Lit(s) => lit_bytes = lit_bytes.saturating_add(s.len()),
                FStrPart::Expr { expr, conv, spec, spec_span } => {
                    all_lit = false;
                    let t = self.value_with(expr, None);
                    if !t.is_value() {
                        self.coerce(expr, &t, &Type::Any);
                    }
                    if let Some(s) = spec {
                        let eff_ty = if *conv == FStrConv::Repr { Type::Str } else { t };
                        self.check_fmt_spec(s, *spec_span, &eff_ty);
                    }
                }
            }
        }
        if all_lit {
            if self.account_const_bytes(lit_bytes, e.span) {
                let mut joined = String::with_capacity(lit_bytes);
                for part in parts {
                    if let FStrPart::Lit(s) = part {
                        joined.push_str(s);
                    }
                }
                if let Some(slot) = self.consts.get_mut(e.id.idx()) {
                    *slot = Some(ConstValue::Str(joined));
                }
            }
        } else if lit_bytes > 0 {
            self.account_const_bytes(lit_bytes, e.span);
        }
        Type::Str
    }

    fn check_fmt_spec(&mut self, spec: &str, span: Span, ty: &Type) {
        let parsed = match crate::fmt_spec::parse_spec(spec) {
            Ok(p) => p,
            Err(msg) => {
                self.error(span, msg);
                return;
            }
        };
        if *ty == Type::Any {
            return;
        }
        match parsed.ty {
            Some(crate::fmt_spec::FmtType::Dec) => {
                if *ty != Type::Int {
                    self.error(span, format!("format specifier `d` expects an `int`, found `{ty}`"));
                }
            }
            Some(crate::fmt_spec::FmtType::Hex) => {
                if *ty != Type::Int {
                    self.error(span, format!("format specifier `x` expects an `int`, found `{ty}`"));
                }
            }
            Some(crate::fmt_spec::FmtType::Float) => {
                if !ty.is_numeric() {
                    self.error(span, format!("format specifier `f` expects an `int` or `float`, found `{ty}`"));
                }
            }
            None => {
                if parsed.zero && !ty.is_numeric() {
                    self.error(span, format!("zero padding in format specifier expects an `int` or `float`, found `{ty}`"));
                }
            }
        }
    }

    pub(super) fn name_expr(&mut self, e: &Expr, name: &str) -> Type {
        let Some((b, owner_frame)) = self.lookup_with_frame(name) else {
            if !self.is_session
                && !self.checking_prelude
                && crate::prelude::is_public(name)
                && let Some(idx) = self.ensure_prelude_func(name)
            {
                self.set_sym(e.id, Symbol::Func(idx));
                if self.value_func_set.insert(idx) {
                    self.value_funcs.push(idx);
                }
                return Type::Callable;
            }
            self.error(e.span, format!("unknown name `{name}`"));
            return Type::Any;
        };
        if !b.declared {
            self.error(e.span, format!("`{name}` is used before its declaration"));
        }
        match &b.kind {
            BKind::Local(slot) => {
                if owner_frame < self.current_frame() {
                    let is_self = name == "self"
                        && self.local_info_in(owner_frame, *slot).is_some_and(|l| matches!(l.ty, Type::Class(_)) && !l.mutable);
                    if let Some((cid, idx, by_cell)) = self.capture_local(owner_frame, *slot, is_self) {
                        self.record_capture_sym(e.id, cid, idx, by_cell);
                    }
                    b.ty
                } else {
                    self.set_sym(e.id, Symbol::Local(*slot));
                    self.narrowed.get(slot).cloned().unwrap_or(b.ty)
                }
            }
            BKind::Global(_) | BKind::SessionVar => {
                if let Some(sym) = self.binding_symbol(name, &b.kind) {
                    self.set_sym(e.id, sym);
                }
                b.ty
            }
            BKind::Const(v) => {
                self.set_sym(e.id, Symbol::Const(v.clone()));
                self.set_const(e.id, Some(v.clone()));
                b.ty
            }
            BKind::PendingConst => Type::Any,
            BKind::Func(i) => {
                if self.is_session {
                    self.set_sym(e.id, Symbol::Session(name.to_string()));
                } else {
                    self.set_sym(e.id, Symbol::Func(*i));
                    if self.value_func_set.insert(*i) {
                        self.value_funcs.push(*i);
                    }
                }
                Type::Callable
            }
            BKind::SessionFunc(..) => {
                self.set_sym(e.id, Symbol::Session(name.to_string()));
                Type::Callable
            }
            BKind::Builtin(_) | BKind::EngineFn(..) => {
                self.error(
                    e.span,
                    format!("`{name}` is a built-in or engine function and cannot be used as a value (call it with `{name}(...)`)"),
                );
                Type::Any
            }
            BKind::Namespace(_) => {
                self.error(e.span, format!("`{name}` is a namespace, not a value"));
                Type::Any
            }
            BKind::StructType(_) => {
                self.error(e.span, format!("`{name}` is a type, not a value (construct one with `{name}(...)`)"));
                Type::Any
            }
            BKind::Class(_) => {
                self.error(e.span, format!("`{name}` is a class, not a value (construct one with `{name}(...)`)"));
                Type::Any
            }
        }
    }

    pub(super) fn list_literal(&mut self, items: &[Expr], expect: Option<&Type>) -> Type {
        let want = match expect {
            Some(Type::List(t)) => Some((**t).clone()),
            _ => None,
        };
        let tys: Vec<Type> = items.iter().map(|it| self.value_with(it, want.as_ref())).collect();
        let elem = want.unwrap_or_else(|| Self::join_types(&tys));
        for (it, t) in items.iter().zip(&tys) {
            self.coerce(it, t, &elem);
        }
        Type::List(Box::new(elem))
    }

    pub(super) fn dict_literal(&mut self, pairs: &[(Expr, Expr)], expect: Option<&Type>) -> Type {
        let (wk, wv) = match expect {
            Some(Type::Dict(k, v)) => (Some((**k).clone()), Some((**v).clone())),
            _ => (None, None),
        };
        let mut kts = Vec::new();
        let mut vts = Vec::new();
        for (k, v) in pairs {
            let kt = self.value_with(k, wk.as_ref());
            if matches!(kt, Type::List(_) | Type::Dict(..)) || kt.is_value() {
                self.error(k.span, format!("`{kt}` cannot be used as a dict key (unhashable)"));
            }
            kts.push(kt);
            let vt = self.value_with(v, wv.as_ref());
            vts.push(vt);
        }
        let kt = wk.unwrap_or_else(|| Self::join_types(&kts));
        let vt = wv.unwrap_or_else(|| Self::join_types(&vts));
        for ((k, v), (a, b)) in pairs.iter().zip(kts.iter().zip(&vts)) {
            self.coerce(k, a, &kt);
            self.coerce(v, b, &vt);
        }
        Type::Dict(Box::new(kt), Box::new(vt))
    }

    pub(super) fn unary(&mut self, e: &Expr, op: UnOp, t: &Type, c: Option<ConstValue>) -> Type {
        match op {
            UnOp::Not => {
                if t.is_value() {
                    self.error(e.span, format!("a {t} has no truth value"));
                }
                if let Some(c) = c {
                    self.set_const(e.id, Some(ConstValue::Bool(!c.truthy())));
                }
                Type::Bool
            }
            UnOp::BitNot => {
                if !matches!(t, Type::Int | Type::Any) {
                    let msg = if *t == Type::Bool {
                        "unary `~` is not supported for `bool` (use `not` for booleans)".to_string()
                    } else {
                        format!("unary `~` is not supported for `{t}` (only `int`)")
                    };
                    self.error(e.span, msg);
                    return Type::Any;
                }
                let folded = match c {
                    Some(ConstValue::Int(i)) => Some(ConstValue::Int(!i)),
                    _ => None,
                };
                self.set_const(e.id, folded);
                t.clone()
            }
            UnOp::Neg | UnOp::Pos => {
                let ok = matches!(t, Type::Int | Type::Float | Type::Any | Type::Vec2);
                if !ok {
                    let sym = if op == UnOp::Neg { "-" } else { "+" };
                    self.error(e.span, format!("unary `{sym}` is not supported for `{t}`"));
                    return Type::Any;
                }
                let folded = match (op, c) {
                    (UnOp::Neg, Some(ConstValue::Int(i))) => match i.checked_neg() {
                        Some(n) => Some(ConstValue::Int(n)),
                        None => {
                            self.error(e.span, "integer overflow in constant expression");
                            None
                        }
                    },
                    (UnOp::Neg, Some(ConstValue::Float(f))) => Some(ConstValue::Float(-f)),
                    (UnOp::Pos, Some(c @ (ConstValue::Int(_) | ConstValue::Float(_)))) => Some(c),
                    _ => None,
                };
                self.set_const(e.id, folded);
                t.clone()
            }
        }
    }

    pub(super) fn binary(&mut self, e: &Expr, op: BinOp, l: &Expr, r: &Expr) -> Type {
        if matches!(op, BinOp::Is | BinOp::IsNot) {
            let lt = self.value_with(l, None);
            self.value_with(r, None);
            if lt.is_value() && !matches!(lt, Type::OptStruct(_)) {
                self.error(l.span, format!("a {lt} is never null"));
            }
            if !matches!(r.kind, ExprKind::Null) {
                self.error(r.span, "the right side of `is` must be `null` or a type name");
            }
            return Type::Bool;
        }
        let lt = self.value_with(l, None);
        let rt = self.value_with(r, None);
        let lc = self.const_of(l.id);
        let rc = self.const_of(r.id);
        let ty = self.binop_type(op, &lt, &rt, e.span, rc.as_ref());
        if let (Some(a), Some(b)) = (&lc, &rc) {
            match fold_binary(op, a, b) {
                Ok(v) => self.set_const(e.id, v),
                Err(msg) => self.error(e.span, msg),
            }
        }
        ty
    }

    /// The result type of `l op r`; reports an error at `span` for unsupported operands.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    pub(super) fn binop_type(&mut self, op: BinOp, l: &Type, r: &Type, span: Span, rconst: Option<&ConstValue>) -> Type {
        match op {
            BinOp::And | BinOp::Or => {
                if let Some(v) = [l, r].into_iter().find(|t| t.is_value()) {
                    self.error(span, format!("a {v} has no truth value"));
                }
                if *l == Type::Bool && *r == Type::Bool { Type::Bool } else { Type::Any }
            }
            BinOp::Eq | BinOp::Ne => {
                let ok = matches!(l, Type::Any | Type::Null)
                    || matches!(r, Type::Any | Type::Null)
                    || (l.is_numeric() && r.is_numeric())
                    || match (l, r) {
                        (Type::Class(a), Type::Class(b)) => self.classes.is_subclass(*a, *b) || self.classes.is_subclass(*b, *a),
                        (Type::Struct(a), Type::OptStruct(b)) | (Type::OptStruct(a), Type::Struct(b)) => a == b,
                        _ => Self::elem_consistent(l, r),
                    };
                if !ok {
                    self.error(span, format!("cannot compare `{}` with `{}` (they are never equal)", self.fmt_type(l), self.fmt_type(r)));
                }
                Type::Bool
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let ok = *l == Type::Any && !r.is_value()
                    || *r == Type::Any && !l.is_value()
                    || (l.is_numeric() && r.is_numeric())
                    || (*l == Type::Str && *r == Type::Str);
                if !ok {
                    self.error(span, format!("`{}` is not supported between `{l}` and `{r}`", op.symbol()));
                }
                Type::Bool
            }
            BinOp::In | BinOp::NotIn => {
                let ok = match r {
                    Type::Any | Type::List(_) => true,
                    Type::Dict(..) => !l.is_value(),
                    Type::Str => matches!(l, Type::Str | Type::Any),
                    _ => false,
                };
                if !ok {
                    self.error(
                        span,
                        format!("`{}` is not supported between `{l}` and `{r}` (the right side must be a str, List or Dict)", op.symbol()),
                    );
                }
                Type::Bool
            }
            BinOp::Is | BinOp::IsNot => Type::Bool,
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => self.bit_type(op, l, r, span),
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod | BinOp::Pow => {
                self.arith_type(op, l, r, span, rconst)
            }
        }
    }

    pub(super) fn bit_type(&mut self, op: BinOp, l: &Type, r: &Type, span: Span) -> Type {
        let ok = |t: &Type| matches!(t, Type::Int | Type::Any);
        if ok(l) && ok(r) {
            return if *l == Type::Int && *r == Type::Int { Type::Int } else { Type::Any };
        }
        let msg = if *l == Type::Bool || *r == Type::Bool {
            format!(
                "bitwise `{}` is not supported between `{l}` and `{r}` (use `and`, `or`, `not` for booleans, or `int(...)`)",
                op.symbol()
            )
        } else {
            format!("bitwise `{}` is not supported between `{l}` and `{r}` (only `int`)", op.symbol())
        };
        self.error(span, msg);
        Type::Any
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other operators share one rule")]
    pub(super) fn arith_type(&mut self, op: BinOp, l: &Type, r: &Type, span: Span, rconst: Option<&ConstValue>) -> Type {
        if *l == Type::Any || *r == Type::Any {
            if let Some(v) = [l, r].into_iter().find(|t| t.is_value()) {
                self.error(span, format!("a {v} cannot be combined with a dynamic value in B1"));
            }
            return Type::Any;
        }
        let add_sub = matches!(op, BinOp::Add | BinOp::Sub);
        let res = match (l, r) {
            (Type::Int, Type::Int) => Some(match op {
                BinOp::Div => Type::Float,
                BinOp::Pow => match rconst {
                    Some(ConstValue::Int(n)) if *n >= 0 => Type::Int,
                    Some(ConstValue::Int(_)) => Type::Float,
                    _ => Type::Any,
                },
                _ => Type::Int,
            }),
            (a, b) if a.is_numeric() && b.is_numeric() => Some(Type::Float),
            (Type::Str, Type::Str) if op == BinOp::Add => Some(Type::Str),
            (Type::Str, Type::Int) | (Type::Int, Type::Str) if op == BinOp::Mul => Some(Type::Str),
            (Type::List(a), Type::List(b)) if op == BinOp::Add && Self::elem_consistent(a, b) => {
                Some(Type::List(Box::new(if **a == Type::Any { (**b).clone() } else { (**a).clone() })))
            }
            (Type::List(a), Type::Int) | (Type::Int, Type::List(a)) if op == BinOp::Mul => Some(Type::List(a.clone())),
            (Type::Vec2, Type::Vec2) if add_sub => Some(Type::Vec2),
            (Type::Vec2, b) | (b, Type::Vec2) if op == BinOp::Mul && b.is_numeric() => Some(Type::Vec2),
            (Type::Vec2, b) if op == BinOp::Div && b.is_numeric() => Some(Type::Vec2),
            _ => None,
        };
        match res {
            Some(t) => t,
            None => {
                self.error(span, format!("unsupported operand types for `{}`: `{l}` and `{r}`", op.symbol()));
                Type::Any
            }
        }
    }

    /// The type of `obj[idx]` (`obj_ty`, `idx_ty` already computed).
    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    pub(super) fn index_type(&mut self, obj_ty: &Type, idx: &Expr, idx_ty: &Type, span: Span) -> Type {
        match obj_ty {
            Type::List(t) => {
                self.coerce(idx, idx_ty, &Type::Int);
                (**t).clone()
            }
            Type::Dict(k, v) => {
                self.coerce(idx, idx_ty, k);
                (**v).clone()
            }
            Type::Str => {
                self.coerce(idx, idx_ty, &Type::Int);
                Type::Str
            }
            Type::Bytes => {
                self.coerce(idx, idx_ty, &Type::Int);
                Type::Int
            }
            Type::Any => {
                self.coerce(idx, idx_ty, &Type::Any);
                Type::Any
            }
            Type::Class(cid) if self.classes.is_script(*cid) => {
                self.coerce(idx, idx_ty, &Type::Int);
                Type::Any
            }
            other => {
                self.error(span, format!("a value of type `{other}` cannot be indexed"));
                Type::Any
            }
        }
    }

    pub(super) fn attr_expr(&mut self, e: &Expr, obj: &Expr, field: &Ident) -> Type {
        if matches!(obj.kind, ExprKind::Super) {
            self.error(e.span, "`super` can only be used in a method call `super.method(...)`");
            return Type::Any;
        }
        if let Some(res) = self.try_path(e) {
            match res {
                PathRes::Missing(msg) => self.error(e.span, msg),
                PathRes::Namespace(_) | PathRes::Func(..) => {
                    self.error(e.span, "a namespace or engine function cannot be used as a value; call it");
                }
            }
            return Type::Any;
        }
        let ot = self.value_with(obj, None);
        if let Type::Class(cid) = ot {
            return self.class_field_type(e, cid, field, false);
        }
        self.field_type(&ot, field)
    }

    /// The type of `obj.field` for an `obj` of type `ot` (reports an error at the field).
    pub(super) fn field_type(&mut self, ot: &Type, field: &Ident) -> Type {
        let elem = |n: &str| ["x", "y", "z", "w"].iter().position(|x| *x == n);
        match (ot, field.name.as_str()) {
            (Type::Vec2, "x" | "y") => Type::Float,
            (Type::VecN(n), f) if elem(f).is_some_and(|i| i < crate::num::usize_of(*n)) => Type::Float,
            (Type::Struct(n) | Type::OptStruct(n), f) => {
                let Some(lay) = structs::layout_of(self.api, n) else {
                    self.error(field.span, format!("unknown struct `{n}`"));
                    return Type::Any;
                };
                match lay.field(f) {
                    None => {
                        let names: Vec<&str> = lay.fields.iter().map(|x| x.name.as_str()).collect();
                        self.error(field.span, format!("struct `{n}` has no field `{f}` (fields: {})", names.join(", ")));
                        Type::Any
                    }
                    Some((_, fl)) => match Self::field_value_type(&fl.kind) {
                        Some(t) => t,
                        None => {
                            self.error(
                                field.span,
                                format!("field `{f}` of `{n}` is an array of {} {} that Buke cannot access yet", fl.count, fl.prim),
                            );
                            Type::Any
                        }
                    },
                }
            }
            (Type::Any, _) => Type::Any,
            _ => {
                self.error(field.span, format!("type `{ot}` has no attribute `{}`", field.name));
                Type::Any
            }
        }
    }

    /// The Buke type of a struct field (`None`: opaque array).
    pub(super) fn field_value_type(kind: &FieldKind) -> Option<Type> {
        match kind {
            FieldKind::Scalar(t) => Some(t.clone()),
            FieldKind::Vec(2) => Some(Type::Vec2),
            FieldKind::Vec(n) => Some(Type::VecN(*n)),
            FieldKind::Opaque => None,
        }
    }

    /// An assignment to `target` (an attribute chain): the root must be writable (a mutable
    /// local, global, session variable, non-string index, or class instance). A write through a
    /// static value temporary is a compile error; a dynamic (`Any`) temporary is decided at
    /// runtime.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    pub(super) fn check_place(&mut self, target: &Expr) {
        let mut cur = target;
        while let ExprKind::Attr(o, _) = &cur.kind {
            // A struct/vector field reached through a class instance lives on the heap object.
            if matches!(self.types.get(o.id.idx()), Some(Type::Class(_))) {
                return;
            }
            cur = o;
        }
        match &cur.kind {
            ExprKind::Name(n) => match self.lookup(n) {
                Some(Binding { kind: BKind::Local(_) | BKind::Global(_) | BKind::SessionVar, mutable: true, .. }) => {}
                Some(
                    Binding { kind: BKind::Local(_) | BKind::Global(_) | BKind::SessionVar, mutable: false, .. }
                    | Binding { kind: BKind::Const(_), .. },
                ) => {
                    self.error(target.span, format!("cannot assign to a field of the constant `{n}`"));
                }
                _ => self.error(target.span, format!("cannot assign to a field of `{n}`")),
            },
            ExprKind::Index(col, _) => {
                if matches!(self.types.get(col.id.idx()), Some(Type::Str)) {
                    self.error(target.span, "strings are immutable; items cannot be assigned");
                }
            }
            _ => {
                // Dynamic receivers may turn out to be mutable instances later; values trap at runtime.
                if matches!(self.types.get(cur.id.idx()), Some(Type::Any)) {
                    return;
                }
                self.error(target.span, "cannot assign to a field of a temporary value (store it in a variable first)");
            }
        }
    }

    // ---- calls --------------------------------------------------------------------------

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    pub(super) fn try_path(&self, e: &Expr) -> Option<PathRes> {
        match &e.kind {
            ExprKind::Name(n) => match self.lookup(n)?.kind {
                BKind::Namespace(p) => Some(PathRes::Namespace(p)),
                _ => None,
            },
            ExprKind::Attr(obj, field) => match self.try_path(obj)? {
                PathRes::Namespace(p) => {
                    let full = format!("{p}.{}", field.name);
                    if self.ns_exists(&full) {
                        Some(PathRes::Namespace(full))
                    } else if self.api.function(&p, &field.name).is_some() {
                        Some(PathRes::Func(p, field.name.clone()))
                    } else {
                        Some(PathRes::Missing(format!("namespace `{p}` has no function or namespace `{}`", field.name)))
                    }
                }
                PathRes::Func(..) => Some(PathRes::Missing("an engine function has no attributes".into())),
                PathRes::Missing(m) => Some(PathRes::Missing(m)),
            },
            _ => None,
        }
    }
}
