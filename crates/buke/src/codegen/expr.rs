//! Expression lowering.

use super::ops::binop_code;
use super::*;
use crate::abi;
use crate::ast::Arg as AstArg;
use crate::check::{ArgSource, Symbol};
use crate::structs;
use efevm::ApiType;

impl<'c> FnGen<'_, '_, 'c, '_> {
    // ---- entry points ----------------------------------------------------------------------

    /// Generates `e` and converts it to static type `to`.
    pub fn gen_as(&mut self, e: &Expr, to: &Type) -> CResult<V> {
        let ck = self.ck;
        let from = ck.ty(e.id).clone();
        if matches!(to, Type::Any)
            && let Some(c) = ck.const_value(e.id)
        {
            self.loc(e.span);
            return Ok(V::A(self.boxed_const(c)?));
        }
        let v = self.lower(e)?;
        self.span = e.span;
        self.coerce(v, &from, to)
    }

    /// Generates `e`, converts it to `to` and boxes it into an `Any` register.
    pub fn gen_boxed(&mut self, e: &Expr, to: &Type) -> CResult<u16> {
        // Value globals are already stored boxed; skip unpack+rebox when the handle fits `to`.
        if let ExprKind::Name(_) = &e.kind
            && let Some(Symbol::Global(g)) = self.ck.symbol(e.id)
            && let Some(gi) = self.ck.globals.get(crate::num::usize_of(*g))
            && gi.ty.is_value()
            && (matches!(to, Type::Any) || *to == gi.ty || matches!((&gi.ty, to), (Type::Struct(a), Type::OptStruct(b)) if a == b))
        {
            return self.global_get_any(*g);
        }
        let v = self.gen_as(e, to)?;
        self.box_v(v, to)
    }

    #[expect(clippy::indexing_slicing, reason = "function indices are handed out by the checker for this list")]
    fn local_info(&self, slot: u32) -> CResult<&'c LocalInfo> {
        let ck = self.ck;
        let locals: &'c [LocalInfo] = match self.body {
            Body::User(i) => &ck.funcs[i].locals,
            Body::ClassInit(cid) => match ck.classes.get(cid).and_then(|c| c.init.as_ref()) {
                Some(i) => &i.locals,
                None => &[],
            },
            Body::ClassMethod { class, slot: mslot } => {
                match ck.classes.get(class).and_then(|c| c.methods.get(crate::num::usize_of(mslot))) {
                    Some(m) => &m.locals,
                    None => &[],
                }
            }
            Body::Init { .. }
            | Body::Frame { .. }
            | Body::Eval
            | Body::Script(_)
            | Body::Provide(_)
            | Body::ClassCtor(_)
            | Body::ClassFields(_)
            | Body::Trampoline(_) => &ck.top_locals,
        };
        match locals.get(crate::num::usize_of(slot)) {
            Some(l) => Ok(l),
            None => internal(self.span, "unknown local"),
        }
    }

    /// The value held by local `slot` (its home register(s), no copy).
    pub fn home_v(&mut self, slot: u32) -> CResult<V> {
        let ty = self.local_info(slot)?.ty.clone();
        let Some(h) = self.homes.get(crate::num::usize_of(slot)).copied() else {
            return internal(self.span, "local without a register");
        };
        Ok(match (h, &ty) {
            (Home::Any(r), _) => V::A(r),
            (Home::Raw(r), Type::Float) => V::F(r),
            (Home::Raw(r), Type::Bool) => V::B(r),
            (Home::Raw(r), _) => V::I(r),
            (Home::Vec2(x, y), _) => V::W(x, y),
            (Home::Multi(b, n), _) => V::M(b, n),
            (Home::Struct(b, _, f), _) => V::S(b, f),
        })
    }

    /// `(session, key)` registers for session name `name`.
    pub fn session_regs(&mut self, name: &str) -> CResult<(u16, u16)> {
        let session = self.sh.repl.as_ref().map_or(0, |r| r.session);
        let key = self.intern(name);
        let s = self.any()?;
        self.b.const_i64(s, session.cast_signed());
        let k = self.any()?;
        self.b.const_i64(k, key.cast_signed());
        Ok((s, k))
    }

    /// Traps with `TRAP_UNDEFINED_NAME` unless the session dict has key `k`.
    pub(super) fn session_check(&mut self, s: u16, k: u16) -> CResult<()> {
        let m = self.mark();
        let has = self.host_raw("dict_has", &[HArg::R(s), HArg::R(k)])?;
        let l = self.defer(TrapKind::Code(abi::TRAP_UNDEFINED_NAME), 0, 0);
        self.b.br_ifz(has, l);
        self.release(m);
        Ok(())
    }

    pub fn session_get(&mut self, name: &str) -> CResult<V> {
        let d = self.any()?;
        let m = self.mark();
        let (s, k) = self.session_regs(name)?;
        self.session_check(s, k)?;
        let w = self.host("get_item", &[HArg::R(s), HArg::R(k)])?;
        self.b.mov(d, w);
        self.release(m);
        Ok(V::A(d))
    }

    /// Reads a boxed/Any global directly into a fresh `Any` register (no unpacking).
    pub fn global_get_any(&mut self, g: u32) -> CResult<u16> {
        let d = self.any()?;
        self.b.global_get(d, g);
        Ok(d)
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    pub fn global_get(&mut self, g: u32) -> CResult<V> {
        let ck = self.ck;
        let Some(gi) = ck.globals.get(crate::num::usize_of(g)) else {
            return internal(self.span, "unknown global");
        };
        let ty = gi.ty.clone();
        Ok(match &ty {
            Type::Int | Type::Entity => {
                let d = self.raw()?;
                self.b.global_get(d, g);
                V::I(d)
            }
            Type::Float => {
                let d = self.raw()?;
                self.b.global_get(d, g);
                V::F(d)
            }
            Type::Bool => {
                let d = self.raw()?;
                self.b.global_get(d, g);
                V::B(d)
            }
            Type::Vec2 | Type::VecN(_) | Type::Struct(_) | Type::OptStruct(_) => {
                let d = self.global_get_any(g)?;
                self.coerce(V::A(d), &Type::Any, &ty)?
            }
            _ => V::A(self.global_get_any(g)?),
        })
    }

    // ---- the expression switch ---------------------------------------------------------------

    pub fn lower(&mut self, e: &Expr) -> CResult<V> {
        let ck = self.ck;
        if let Some(c) = ck.const_value(e.id) {
            let ty = ck.ty(e.id).clone();
            self.span = e.span;
            return self.const_v(c, &ty);
        }
        match &e.kind {
            ExprKind::Name(_) => {
                self.span = e.span;
                match ck.symbol(e.id) {
                    Some(Symbol::Local(slot)) => {
                        let hv = self.home_v(*slot)?;
                        let hty = self.local_info(*slot)?.ty.clone();
                        let ety = ck.ty(e.id).clone();
                        if hty != ety && !matches!(ety, Type::Any) { self.coerce(hv, &hty, &ety) } else { Ok(hv) }
                    }
                    Some(Symbol::Global(g)) => self.global_get(*g),
                    Some(Symbol::Session(name)) => self.session_get(name),
                    Some(Symbol::Func(i)) => {
                        let Some(&tid) = self.link.func_targets.get(i) else {
                            return internal(e.span, "missing dynamic target for function value");
                        };
                        let arity = ck.funcs.get(crate::num::usize_of(*i)).map_or(0, |f| crate::num::u16_of(f.params.len()));
                        let d = self.any()?;
                        self.b.const_i64(d, abi::box_func(tid.0, arity).cast_signed());
                        Ok(V::A(d))
                    }
                    _ => internal(e.span, "unresolved name"),
                }
            }
            ExprKind::List(items) => self.gen_list(e, items),
            ExprKind::Dict(pairs) => self.gen_dict(e, pairs),
            ExprKind::Unary(op, inner) => self.gen_unary(e, *op, inner),
            ExprKind::Binary(op, l, r) => self.gen_binary(e, *op, l, r),
            ExprKind::Call { callee, args } => self.gen_call(e, callee, args),
            ExprKind::Index(obj, idx) => self.gen_index(e, obj, idx),
            ExprKind::Attr(obj, field) => self.gen_attr(e, obj, field),
            ExprKind::FStr(parts) => self.gen_fstr(e, parts),
            ExprKind::Super => err(e.span, "`super` can only be used in a method call `super.method(...)`"),
            ExprKind::TypeTest { value, negated, .. } => self.gen_type_test(e, value, *negated),
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Null | ExprKind::Error => {
                internal(e.span, "unexpected literal without a constant value")
            }
        }
    }

    /// `obj.field` on a Vec2/Vec3/Vec4 or a struct: the element registers themselves (no copy);
    /// a field of an optional struct traps while the struct is absent.
    fn gen_attr(&mut self, e: &Expr, obj: &Expr, field: &Ident) -> CResult<V> {
        let ck = self.ck;
        match ck.symbol(e.id) {
            Some(Symbol::ClassField { slot, .. }) => {
                let recv = self.lower(obj)?.reg(obj.span)?;
                self.loc(e.span);
                let val = self.host_any("get_slot", &[HArg::R(recv), HArg::I32(crate::num::i32_of(*slot))])?;
                let fty = ck.ty(e.id).clone();
                return self.coerce(V::A(val), &Type::Any, &fty);
            }
            Some(Symbol::BoundMethod { .. }) => {
                return self.gen_bind_method(obj, field);
            }
            _ => {}
        }
        let ot = ck.ty(obj.id).clone();
        let v = self.lower(obj)?;
        self.span = e.span;
        let name = field.name.as_str();
        match (v, name) {
            (V::W(x, _), "x") => Ok(V::F(x)),
            (V::W(_, y), "y") => Ok(V::F(y)),
            (V::M(b, n), c @ ("x" | "y" | "z" | "w")) => {
                let i = crate::num::u8_of(["x", "y", "z", "w"].iter().position(|x| *x == c).unwrap_or(0));
                if i < n {
                    Ok(V::F(b.saturating_add(u16::from(i))))
                } else {
                    err(e.span, format!("attribute `{name}` of `{ot}` is not supported"))
                }
            }
            (V::S(b, flag), _) => {
                let (Type::Struct(sn) | Type::OptStruct(sn)) = &ot else {
                    return internal(e.span, "struct value without a struct type");
                };
                let lay = self.layout(sn, e.span)?;
                let Some((_, f)) = lay.field(name) else {
                    return err(field.span, format!("struct `{sn}` has no field `{name}`"));
                };
                if flag != NOFLAG {
                    self.check_present(flag);
                }
                let r = b.saturating_add(crate::num::u16_of(f.first));
                match &f.kind {
                    structs::FieldKind::Scalar(Type::Float) => Ok(V::F(r)),
                    structs::FieldKind::Scalar(Type::Bool) => Ok(V::B(r)),
                    structs::FieldKind::Scalar(_) => Ok(V::I(r)),
                    structs::FieldKind::Vec(2) => Ok(V::W(r, r.saturating_add(1))),
                    structs::FieldKind::Vec(n) => Ok(V::M(r, *n)),
                    structs::FieldKind::Opaque => err(e.span, format!("field `{name}` of `{sn}` cannot be accessed")),
                }
            }
            (V::A(r), _) if ot == Type::Any => {
                let sym = self.sh.intern_symbol(name);
                self.loc(e.span);
                Ok(V::A(self.host_any("get_attr", &[HArg::R(r), HArg::I32(crate::num::i32_of(sym.0))])?))
            }
            _ => err(e.span, format!("attribute `{name}` of `{ot}` is not supported")),
        }
    }

    /// Traps (`TRAP_ABSENT_STRUCT`) unless the present flag register `flag` is non-zero.
    pub fn check_present(&mut self, flag: u16) {
        let l = self.defer(TrapKind::Code(abi::TRAP_ABSENT_STRUCT), 0, 0);
        self.b.br_ifz(flag, l);
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    fn gen_list(&mut self, e: &Expr, items: &[Expr]) -> CResult<V> {
        let ck = self.ck;
        let elem = match ck.ty(e.id) {
            Type::List(t) => (**t).clone(),
            _ => Type::Any,
        };
        let d = self.any()?;
        let w = self.host("list_new", &[HArg::I64(crate::num::i64_of(items.len()))])?;
        self.b.mov(d, w);
        for it in items {
            let m = self.mark();
            let v = self.gen_boxed(it, &elem)?;
            self.host("list_push", &[HArg::R(d), HArg::R(v)])?;
            self.release(m);
        }
        Ok(V::A(d))
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    fn gen_dict(&mut self, e: &Expr, pairs: &[(Expr, Expr)]) -> CResult<V> {
        let ck = self.ck;
        let (kt, vt) = match ck.ty(e.id) {
            Type::Dict(k, v) => ((**k).clone(), (**v).clone()),
            _ => (Type::Any, Type::Any),
        };
        let d = self.any()?;
        let w = self.host("dict_new", &[HArg::I64(crate::num::i64_of(pairs.len()))])?;
        self.b.mov(d, w);
        for (k, v) in pairs {
            let m = self.mark();
            let kb = self.gen_boxed(k, &kt)?;
            let vb = self.gen_boxed(v, &vt)?;
            self.host("dict_set", &[HArg::R(d), HArg::R(kb), HArg::R(vb)])?;
            self.release(m);
        }
        Ok(V::A(d))
    }

    fn gen_unary(&mut self, e: &Expr, op: UnOp, inner: &Expr) -> CResult<V> {
        let ck = self.ck;
        let t = ck.ty(inner.id).clone();
        let v = self.lower(inner)?;
        self.loc(e.span);
        match op {
            UnOp::Not => {
                let tr = self.truth_v(v, &t)?;
                Ok(V::B(self.un(Op::I32Eqz, tr)?))
            }
            UnOp::Pos => match v {
                V::A(r) if t == Type::Any => {
                    let d = self.any()?;
                    let w = self.host("unop", &[HArg::I32(abi::UNOP_POS), HArg::R(r)])?;
                    self.b.mov(d, w.saturating_add(1));
                    Ok(V::A(d))
                }
                v @ (V::Void | V::I(_) | V::F(_) | V::B(_) | V::A(_) | V::W(..) | V::M(..) | V::S(..)) => Ok(v),
            },
            UnOp::Neg => match (v, &t) {
                (V::I(r), _) => Ok(V::I(self.int_neg(r)?)),
                (V::F(r), _) => Ok(V::F(self.un(Op::F64Neg, r)?)),
                (V::W(x, y), _) => {
                    let nx = self.un(Op::F64Neg, x)?;
                    let ny = self.un(Op::F64Neg, y)?;
                    Ok(V::W(nx, ny))
                }
                (V::A(r), _) => {
                    let d = self.any()?;
                    let w = self.host("unop", &[HArg::I32(abi::UNOP_NEG), HArg::R(r)])?;
                    self.b.mov(d, w.saturating_add(1));
                    Ok(V::A(d))
                }
                _ => err(e.span, "cannot negate this value"),
            },
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other operators share one rule")]
    fn gen_binary(&mut self, e: &Expr, op: BinOp, l: &Expr, r: &Expr) -> CResult<V> {
        let ck = self.ck;
        let (lt, rt) = (ck.ty(l.id).clone(), ck.ty(r.id).clone());
        match op {
            BinOp::And | BinOp::Or => return self.gen_andor(e, op, l, r),
            BinOp::Eq | BinOp::Ne | BinOp::Is | BinOp::IsNot
                if (matches!(lt, Type::OptStruct(_) | Type::Struct(_)) && rt == Type::Null)
                    || (matches!(rt, Type::OptStruct(_) | Type::Struct(_)) && lt == Type::Null) =>
            {
                let (side, sty) = if rt == Type::Null { (l, &lt) } else { (r, &rt) };
                let _ = sty;
                let v = self.lower(side)?;
                self.span = e.span;
                return self.gen_null_test(op, v);
            }
            BinOp::Is | BinOp::IsNot => {
                let a = self.gen_boxed(l, &lt)?;
                self.lower(r)?;
                let n = self.c64(abi::NULL.cast_signed())?;
                let t = self.bin(Op::I64Eq, a, n)?;
                let t = if op == BinOp::IsNot { self.un(Op::I32Eqz, t)? } else { t };
                return Ok(V::B(t));
            }
            _ => {}
        }
        let lv = self.lower(l)?;
        let rv = self.lower(r)?;
        self.span = e.span;
        let res = ck.ty(e.id).clone();
        if op.is_comparison() || matches!(op, BinOp::In | BinOp::NotIn) {
            self.compare(op, lv, &lt, rv, &rt, e.span)
        } else {
            self.arith(op, lv, &lt, rv, &rt, &res, e.span)
        }
    }

    fn gen_andor(&mut self, e: &Expr, op: BinOp, l: &Expr, r: &Expr) -> CResult<V> {
        let ck = self.ck;
        let res = ck.ty(e.id).clone();
        let end = self.b.new_label();
        if res == Type::Bool {
            let d = self.raw()?;
            let lv = self.gen_as(l, &Type::Bool)?.reg(e.span)?;
            self.b.mov(d, lv);
            if op == BinOp::And {
                self.b.br_ifz(d, end);
            } else {
                self.b.br_if(d, end);
            }
            let rv = self.gen_as(r, &Type::Bool)?.reg(e.span)?;
            self.b.mov(d, rv);
            self.b.bind(end);
            Ok(V::B(d))
        } else {
            let (lt, rt) = (ck.ty(l.id).clone(), ck.ty(r.id).clone());
            let d = self.any()?;
            let lb = self.gen_boxed(l, &lt)?;
            self.b.mov(d, lb);
            let t = self.host_raw("truthy", &[HArg::R(d)])?;
            if op == BinOp::And {
                self.b.br_ifz(t, end);
            } else {
                self.b.br_if(t, end);
            }
            let rb = self.gen_boxed(r, &rt)?;
            self.b.mov(d, rb);
            self.b.bind(end);
            Ok(V::A(d))
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    fn gen_index(&mut self, e: &Expr, obj: &Expr, idx: &Expr) -> CResult<V> {
        let ck = self.ck;
        let ot = ck.ty(obj.id).clone();
        let o = self.lower(obj)?.reg(e.span)?;
        match &ot {
            Type::List(t) => {
                let i = self.gen_as(idx, &Type::Int)?.reg(e.span)?;
                self.loc(e.span);
                let x = self.host_any("list_get", &[HArg::R(o), HArg::R(i)])?;
                self.coerce(V::A(x), &Type::Any, t)
            }
            Type::Dict(k, v) => {
                let kb = self.gen_boxed(idx, k)?;
                self.loc(e.span);
                let x = self.host_any("get_item", &[HArg::R(o), HArg::R(kb)])?;
                self.coerce(V::A(x), &Type::Any, v)
            }
            Type::Str => {
                let kb = self.gen_boxed(idx, &Type::Int)?;
                self.loc(e.span);
                Ok(V::A(self.host_any("get_item", &[HArg::R(o), HArg::R(kb)])?))
            }
            Type::Class(cid) if ck.classes.is_script(*cid) => {
                let i = self.gen_as(idx, &Type::Int)?.reg(e.span)?;
                self.loc(e.span);
                Ok(V::A(self.host_any("list_get", &[HArg::R(o), HArg::R(i)])?))
            }
            _ => {
                let kb = self.gen_boxed(idx, &Type::Any)?;
                self.loc(e.span);
                Ok(V::A(self.host_any("get_item", &[HArg::R(o), HArg::R(kb)])?))
            }
        }
    }

    // ---- calls -------------------------------------------------------------------------------

    fn gen_call(&mut self, e: &Expr, callee: &Expr, args: &[AstArg]) -> CResult<V> {
        let ck = self.ck;
        self.span = e.span;
        if ck.super_calls.contains_key(&e.id) {
            return self.gen_super_call(e, args);
        }
        match ck.symbol(callee.id) {
            Some(Symbol::Builtin(b)) => self.gen_builtin(e, *b, args),
            Some(Symbol::Method(m)) => self.gen_method(e, callee, *m, args),
            Some(Symbol::DynMethod { builtin }) => self.gen_dyn_method(e, callee, *builtin, args),
            Some(Symbol::EngineFn { namespace, name }) => self.gen_engine(e, namespace, name, args),
            Some(Symbol::StructType(name)) => self.gen_struct_ctor(e, name, args),
            Some(Symbol::Class(cid)) => self.gen_class_ctor_call(e, *cid, args),
            Some(Symbol::ClassMethod { class, slot, target, .. }) => {
                if let ExprKind::Attr(obj, _) = &callee.kind {
                    self.gen_virtual_call(e, obj, *class, *slot, *target, args)
                } else {
                    internal(e.span, "class method call without receiver")
                }
            }
            Some(Symbol::ClassField { slot, .. }) => {
                if let ExprKind::Attr(obj, _) = &callee.kind {
                    let recv = self.lower(obj)?.reg(obj.span)?;
                    self.loc(e.span);
                    let f = self.host_any("get_slot", &[HArg::R(recv), HArg::I32(crate::num::i32_of(*slot))])?;
                    self.gen_dyn_call_from_recv(e, f, args)
                } else {
                    internal(e.span, "class field call without receiver")
                }
            }
            Some(Symbol::Func(i)) => self.gen_user_call(e, crate::num::usize_of(*i), args),
            Some(Symbol::Session(name)) => self.gen_session_call(e, name, args),
            Some(Symbol::Local(_) | Symbol::Global(_) | Symbol::BoundMethod { .. }) | None => {
                if matches!(ck.ty(callee.id), Type::Any | Type::Callable) {
                    self.gen_dyn_call_expr(e, callee, args)
                } else {
                    internal(e.span, "unresolved callee")
                }
            }
            Some(Symbol::Namespace(_) | Symbol::Const(_)) => internal(e.span, "unresolved callee"),
        }
    }

    /// The boxed arguments of a call whose argument mapping the checker recorded.
    #[expect(clippy::indexing_slicing, reason = "indices were produced from this list, or it was sized to match")]
    pub(super) fn mapped_args(&mut self, e: &Expr, args: &[AstArg], params: &[crate::check::ParamInfo]) -> CResult<Vec<u16>> {
        let ck = self.ck;
        let Some(sources) = ck.calls.get(&e.id) else {
            return internal(e.span, "call without a recorded argument mapping");
        };
        let mut vals: Vec<Option<u16>> = vec![None; args.len()];
        for (ai, a) in args.iter().enumerate() {
            let pi = sources.iter().position(|s| matches!(s, ArgSource::Arg(x) if *x == ai));
            let pty = pi.and_then(|p| params.get(p)).map_or(Type::Any, |p| p.ty.clone());
            vals[ai] = Some(self.gen_boxed(&a.value, &pty)?);
        }
        let mut regs = Vec::with_capacity(sources.len());
        for s in sources {
            match s {
                ArgSource::Arg(ai) => match vals.get(*ai).copied().flatten() {
                    Some(r) => regs.push(r),
                    None => return internal(e.span, "argument mapping out of range"),
                },
                ArgSource::Default(c) => regs.push(self.boxed_const(c)?),
            }
        }
        Ok(regs)
    }

    #[expect(clippy::indexing_slicing, reason = "function indices are handed out by the checker for this list")]
    fn gen_user_call(&mut self, e: &Expr, i: usize, args: &[AstArg]) -> CResult<V> {
        let ck = self.ck;
        let f = &ck.funcs[i];
        let regs = self.mapped_args(e, args, &f.params)?;
        self.loc(e.span);
        let d = self.call_func(crate::num::u32_of(i), &regs)?;
        self.coerce(V::A(d), &Type::Any, &f.ret)
    }

    fn gen_engine(&mut self, e: &Expr, ns: &str, name: &str, args: &[AstArg]) -> CResult<V> {
        let Some(f) = self.sh.api.function(ns, name) else {
            return err(e.span, format!("unknown engine function `{ns}.{name}`"));
        };
        let f: HostFn = f.clone();
        if structs::is_binder(ns, name) {
            return self.gen_binder(e, ns, name, args);
        }
        let key = self.sh.imports.api_key(ns, name, e.span)?;
        let nstr = crate::num::i64_of(f.params.iter().filter(|p| p.ty == ApiType::Str).count().max(1));
        let cap = BRIDGE_CAP.checked_div(nstr).unwrap_or(0);
        let mut str_seen = 0i64;
        let mut slots: Vec<HArg> = Vec::new();
        for (p, a) in f.params.iter().zip(args) {
            let ex = &a.value;
            match &p.ty {
                ApiType::I32 => {
                    let r = self.gen_as(ex, &Type::Int)?.reg(e.span)?;
                    slots.push(HArg::R(self.un(Op::I32WrapI64, r)?));
                }
                ApiType::I64 => slots.push(HArg::R(self.gen_as(ex, &Type::Int)?.reg(e.span)?)),
                ApiType::Entity => slots.push(HArg::R(self.gen_as(ex, &Type::Entity)?.reg(e.span)?)),
                ApiType::Bool => slots.push(HArg::R(self.gen_as(ex, &Type::Bool)?.reg(e.span)?)),
                ApiType::F32 => {
                    let r = self.gen_as(ex, &Type::Float)?.reg(e.span)?;
                    slots.push(HArg::R(self.un(Op::F32DemoteF64, r)?));
                }
                ApiType::F64 => slots.push(HArg::R(self.gen_as(ex, &Type::Float)?.reg(e.span)?)),
                ApiType::Str => {
                    let s = self.gen_as(ex, &Type::Str)?.reg(e.span)?;
                    let base = BRIDGE_PTR.saturating_add(str_seen.saturating_mul(cap));
                    str_seen = str_seen.saturating_add(1);
                    self.loc(e.span);
                    let n = self.host_raw("str_export", &[HArg::R(s), HArg::I64(base), HArg::I64(cap)])?;
                    let m = self.mark();
                    let capr = self.c64(cap)?;
                    let big = self.bin(Op::I64GtU, n, capr)?;
                    let l = self.defer(TrapKind::Code(abi::TRAP_STR_TOO_LONG), 0, 0);
                    self.b.br_if(big, l);
                    self.release(m);
                    slots.push(HArg::I64(base));
                    slots.push(HArg::R(n));
                }
                ApiType::Ptr | ApiType::Bytes | ApiType::Struct(_) => {
                    return err(e.span, format!("parameter `{}` of `{ns}.{name}` is not supported in B1", p.name));
                }
            }
        }
        self.loc(e.span);
        let nres: usize = f.results.iter().map(|r| r.ty.lower().len()).sum();
        let w = self.call_import(key, &slots, nres, &[]);
        match f.results.first() {
            None => Ok(V::Void),
            Some(r) => match &r.ty {
                ApiType::I32 => Ok(V::I(self.un(Op::I64ExtendI32S, w)?)),
                ApiType::F32 => Ok(V::F(self.un(Op::F64PromoteF32, w)?)),
                ApiType::F64 => {
                    let d = self.raw()?;
                    self.b.mov(d, w);
                    Ok(V::F(d))
                }
                ApiType::Bool => {
                    let d = self.raw()?;
                    self.b.mov(d, w);
                    Ok(V::B(d))
                }
                ApiType::I64 | ApiType::Entity => {
                    let d = self.raw()?;
                    self.b.mov(d, w);
                    Ok(V::I(d))
                }
                ApiType::Ptr | ApiType::Str | ApiType::Bytes | ApiType::Struct(_) => {
                    err(e.span, format!("`{ns}.{name}` returns a type that is not supported in B1"))
                }
            },
        }
    }

    /// Unused helper kept private to this module so the binop mapping stays in one place.
    #[allow(dead_code)]
    fn binop_of(op: BinOp) -> Option<i32> {
        binop_code(op)
    }
}
