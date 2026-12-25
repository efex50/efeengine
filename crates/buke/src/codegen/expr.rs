//! Expression lowering.

use super::ops::binop_code;
use super::*;
use crate::abi;
use crate::ast::Arg as AstArg;
use crate::check::{ArgSource, Builtin, Method, Symbol};
use crate::structs;
use efevm::ApiType;

impl<'c> FnGen<'_, '_, 'c> {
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
        let v = self.gen_as(e, to)?;
        self.box_v(v, to)
    }

    #[expect(clippy::indexing_slicing, reason = "function indices are handed out by the checker for this list")]
    fn local_info(&self, slot: u32) -> CResult<&'c LocalInfo> {
        let ck = self.ck;
        let locals: &'c [LocalInfo] = match self.body {
            Body::User(i) => &ck.funcs[i].locals,
            Body::Init { .. } | Body::Frame { .. } | Body::Eval | Body::Script(_) | Body::Provide(_) => &ck.top_locals,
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
    fn session_check(&mut self, s: u16, k: u16) -> CResult<()> {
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    pub fn global_get(&mut self, g: u32) -> CResult<V> {
        let ck = self.ck;
        let Some(gi) = ck.globals.get(crate::num::usize_of(g)) else {
            return internal(self.span, "unknown global");
        };
        Ok(match &gi.ty {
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
            _ => {
                let d = self.any()?;
                self.b.global_get(d, g);
                V::A(d)
            }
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
                    Some(Symbol::Local(slot)) => self.home_v(*slot),
                    Some(Symbol::Global(g)) => self.global_get(*g),
                    Some(Symbol::Session(name)) => self.session_get(name),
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
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Null | ExprKind::Error => {
                internal(e.span, "unexpected literal without a constant value")
            }
        }
    }

    /// `obj.field` on a Vec2/Vec3/Vec4 or a struct: the element registers themselves (no copy);
    /// a field of an optional struct traps while the struct is absent.
    fn gen_attr(&mut self, e: &Expr, obj: &Expr, field: &Ident) -> CResult<V> {
        let ck = self.ck;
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
        match ck.symbol(callee.id) {
            Some(Symbol::Builtin(b)) => self.gen_builtin(e, *b, args),
            Some(Symbol::Method(m)) => self.gen_method(e, callee, *m, args),
            Some(Symbol::EngineFn { namespace, name }) => self.gen_engine(e, namespace, name, args),
            Some(Symbol::StructType(name)) => self.gen_struct_ctor(e, name, args),
            Some(Symbol::Func(i)) => self.gen_user_call(e, crate::num::usize_of(*i), args),
            Some(Symbol::Session(name)) => self.gen_session_call(e, name, args),
            _ => internal(e.span, "unresolved callee"),
        }
    }

    /// The boxed arguments of a call whose argument mapping the checker recorded.
    #[expect(clippy::indexing_slicing, reason = "indices were produced from this list, or it was sized to match")]
    fn mapped_args(&mut self, e: &Expr, args: &[AstArg], params: &[crate::check::ParamInfo]) -> CResult<Vec<u16>> {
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

    fn gen_session_call(&mut self, e: &Expr, name: &str, args: &[AstArg]) -> CResult<V> {
        let ck = self.ck;
        let regs = if ck.calls.contains_key(&e.id) {
            let params: &[crate::check::ParamInfo] = match ck.funcs.iter().rev().find(|f| f.name == name) {
                Some(f) => &f.params,
                None => &[],
            };
            self.mapped_args(e, args, params)?
        } else {
            let mut regs = Vec::new();
            for a in args {
                let t = ck.ty(a.value.id).clone();
                regs.push(self.gen_boxed(&a.value, &t)?);
            }
            let defaults: Vec<Option<ConstValue>> = self.sh.repl.as_ref().and_then(|r| r.defaults.get(name).cloned()).unwrap_or_default();
            for i in args.len()..defaults.len() {
                match defaults.get(i).cloned().flatten() {
                    Some(c) => regs.push(self.boxed_const(&c)?),
                    None => return err(e.span, format!("missing argument {} in the call to `{name}`", i.saturating_add(1))),
                }
            }
            regs
        };
        self.loc(e.span);
        let (s, k) = self.session_regs(name)?;
        self.session_check(s, k)?;
        let f = self.host_any("get_item", &[HArg::R(s), HArg::R(k)])?;
        let m = self.mark();
        // must be a function reference with the right arity
        let l = self.defer(TrapKind::Code(abi::TRAP_NOT_CALLABLE), 0, 0);
        let k48 = self.c64(48)?;
        let t = self.bin(Op::I64ShrU, f, k48)?;
        let c = self.c64(i64::from(abi::TAG_FUNC))?;
        let ne = self.bin(Op::I64Ne, t, c)?;
        self.b.br_if(ne, l);
        let l = self.defer(TrapKind::Code(abi::TRAP_WRONG_ARITY), 0, 0);
        let k32 = self.c64(32)?;
        let a = self.bin(Op::I64ShrU, f, k32)?;
        let mask = self.c64(0xFFFF)?;
        let a = self.bin(Op::I64And, a, mask)?;
        let n = self.c64(crate::num::i64_of(regs.len()))?;
        let ne = self.bin(Op::I64Ne, a, n)?;
        self.b.br_if(ne, l);
        let m32 = self.c64(0xFFFF_FFFF)?;
        let idx = self.bin(Op::I64And, f, m32)?;
        self.loc(e.span);
        let d = self.call_table(idx, &regs)?;
        let _ = m;
        let ret = ck.ty(e.id).clone();
        self.coerce(V::A(d), &Type::Any, &ret)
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

    // ---- strings of values -------------------------------------------------------------------

    /// `Vec2(x, y)` as a string.
    pub fn vec2_str(&mut self, x: u16, y: u16) -> CResult<u16> {
        let d = self.any()?;
        let m = self.mark();
        let head = self.str_const("Vec2(")?;
        let bx = self.box_float(x)?;
        let sx = self.host_any("to_str", &[HArg::R(bx)])?;
        let s1 = self.host_any("str_concat", &[HArg::R(head), HArg::R(sx)])?;
        let sep = self.str_const(", ")?;
        let s2 = self.host_any("str_concat", &[HArg::R(s1), HArg::R(sep)])?;
        let by = self.box_float(y)?;
        let sy = self.host_any("to_str", &[HArg::R(by)])?;
        let s3 = self.host_any("str_concat", &[HArg::R(s2), HArg::R(sy)])?;
        let close = self.str_const(")")?;
        let w = self.host("str_concat", &[HArg::R(s3), HArg::R(close)])?;
        self.b.mov(d, w);
        self.release(m);
        Ok(d)
    }

    /// `str(v)` of a value of static type `ty`.
    pub fn stringify(&mut self, v: V, ty: &Type) -> CResult<u16> {
        match (v, ty) {
            (V::W(x, y), _) => self.vec2_str(x, y),
            (V::M(b, n), _) => {
                let regs: Vec<u16> = (0..u16::from(n)).map(|i| b.saturating_add(i)).collect();
                self.vecn_str(&regs)
            }
            (V::S(b, flag), Type::Struct(n) | Type::OptStruct(n)) => self.struct_str(n, b, flag),
            (V::A(r), Type::Str) => Ok(r),
            _ => {
                let b = self.box_v(v, ty)?;
                self.host_any("to_str", &[HArg::R(b)])
            }
        }
    }

    fn gen_fstr_part(&mut self, part: &FStrPart) -> CResult<u16> {
        let ck = self.ck;
        match part {
            FStrPart::Lit(s) => self.str_const(s),
            FStrPart::Expr { expr, conv, spec, spec_span } => {
                let t = ck.ty(expr.id).clone();
                let v = self.lower(expr)?;
                self.loc(expr.span);
                match spec {
                    None => match conv {
                        FStrConv::None => self.stringify(v, &t),
                        FStrConv::Repr => {
                            if matches!(v, V::W(..) | V::M(..) | V::S(..)) {
                                self.stringify(v, &t)
                            } else {
                                let a = self.box_v(v, &t)?;
                                self.host_any("repr", &[HArg::R(a)])
                            }
                        }
                    },
                    Some(spec_str) => {
                        let val = if matches!(v, V::W(..) | V::M(..) | V::S(..)) {
                            self.stringify(v, &t)?
                        } else if *conv == FStrConv::Repr {
                            let a = self.box_v(v, &t)?;
                            self.host_any("repr", &[HArg::R(a)])?
                        } else {
                            self.box_v(v, &t)?
                        };
                        let spec_reg = self.str_const(spec_str)?;
                        self.loc(*spec_span);
                        self.host_any("str_format", &[HArg::R(val), HArg::R(spec_reg)])
                    }
                }
            }
        }
    }

    /// Lowers an f-string using a binary-counter merge stack so joining stays balanced
    /// (`O(log n)` live registers) while evaluating parts strictly left-to-right.
    fn gen_fstr(&mut self, e: &Expr, parts: &[FStrPart]) -> CResult<V> {
        self.loc(e.span);
        let out = self.any()?;
        self.b.const_i64(out, abi::NULL.cast_signed());
        let outer = self.mark();
        let mut stack: Vec<(u32, u16, Mark)> = Vec::new();
        for part in parts {
            let slot_mark = self.mark();
            let slot = self.any()?;
            self.b.const_i64(slot, abi::NULL.cast_signed());
            let inner = self.mark();
            let piece = self.gen_fstr_part(part)?;
            self.b.mov(slot, piece);
            self.release(inner);
            let mut cur_lvl = 0u32;
            let mut cur_reg = slot;
            let mut cur_mark = slot_mark;
            while let Some(&(top_lvl, top_reg, top_mark)) = stack.last() {
                if top_lvl != cur_lvl {
                    break;
                }
                stack.pop();
                let merged = self.host_any("str_concat", &[HArg::R(top_reg), HArg::R(cur_reg)])?;
                self.b.mov(top_reg, merged);
                self.release(cur_mark);
                cur_reg = top_reg;
                cur_mark = top_mark;
                cur_lvl = cur_lvl.saturating_add(1);
            }
            stack.push((cur_lvl, cur_reg, cur_mark));
        }
        while stack.len() > 1 {
            let Some((_, r_reg, r_mark)) = stack.pop() else { break };
            let Some(&(_, l_reg, _)) = stack.last() else { break };
            let merged = self.host_any("str_concat", &[HArg::R(l_reg), HArg::R(r_reg)])?;
            self.b.mov(l_reg, merged);
            self.release(r_mark);
        }
        if let Some((_, final_reg, _)) = stack.pop() {
            self.b.mov(out, final_reg);
        } else {
            let empty = self.str_const("")?;
            self.b.mov(out, empty);
        }
        self.release(outer);
        Ok(V::A(out))
    }

    // ---- built-ins -----------------------------------------------------------------------------

    #[expect(clippy::indexing_slicing, reason = "the arity was checked before the arguments are indexed")]
    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    fn gen_builtin(&mut self, e: &Expr, b: Builtin, args: &[AstArg]) -> CResult<V> {
        let ck = self.ck;
        let sp = e.span;
        let ty_of = |i: usize| ck.ty(args[i].value.id).clone();
        match b {
            Builtin::Print => {
                let mut acc: Option<u16> = None;
                if args.len() == 1 {
                    let t = ty_of(0);
                    let v = self.lower(&args[0].value)?;
                    let s = match v {
                        V::W(..) | V::M(..) | V::S(..) => self.stringify(v, &t)?,
                        V::Void | V::I(_) | V::F(_) | V::B(_) | V::A(_) => self.box_v(v, &t)?,
                    };
                    self.loc(sp);
                    self.host("print", &[HArg::R(s)])?;
                    return Ok(V::Void);
                }
                for (i, a) in args.iter().enumerate() {
                    let t = ty_of(i);
                    let v = self.lower(&a.value)?;
                    let s = self.stringify(v, &t)?;
                    acc = Some(match acc {
                        None => s,
                        Some(prev) => {
                            let sep = self.str_const(" ")?;
                            let p = self.host_any("str_concat", &[HArg::R(prev), HArg::R(sep)])?;
                            self.host_any("str_concat", &[HArg::R(p), HArg::R(s)])?
                        }
                    });
                }
                self.loc(sp);
                match acc {
                    Some(r) => {
                        self.host("print", &[HArg::R(r)])?;
                    }
                    None => return err(sp, "`print` needs at least one argument"),
                }
                Ok(V::Void)
            }
            Builtin::Repr => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                if matches!(v, V::W(..) | V::M(..) | V::S(..)) {
                    return Ok(V::A(self.stringify(v, &t)?));
                }
                let a = self.box_v(v, &t)?;
                self.loc(sp);
                Ok(V::A(self.host_any("repr", &[HArg::R(a)])?))
            }
            Builtin::Str => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                self.loc(sp);
                Ok(V::A(self.stringify(v, &t)?))
            }
            Builtin::Int => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                self.loc(sp);
                match (&t, v) {
                    (Type::Int, v) => Ok(v),
                    (Type::Float, V::F(r)) => Ok(V::I(self.un(Op::I64TruncF64S, r)?)),
                    (Type::Bool, V::B(r)) => Ok(V::I(self.un(Op::I64ExtendI32U, r)?)),
                    (Type::Str | Type::Any, V::A(a)) => {
                        let b = self.host_any("int_of", &[HArg::R(a)])?;
                        Ok(V::I(self.unbox_int(b)?))
                    }
                    _ => err(sp, format!("`int` of a `{t}` is not supported yet in B1")),
                }
            }
            Builtin::Float => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                self.loc(sp);
                match (&t, v) {
                    (Type::Float, v) => Ok(v),
                    (Type::Int, V::I(r)) => Ok(V::F(self.un(Op::F64ConvertI64S, r)?)),
                    (Type::Bool, V::B(r)) => Ok(V::F(self.un(Op::F64ConvertI32U, r)?)),
                    (Type::Str | Type::Any, V::A(a)) => {
                        let b = self.host_any("float_of", &[HArg::R(a)])?;
                        Ok(V::F(self.unbox_float(b)?))
                    }
                    _ => err(sp, format!("`float` of a `{t}` is not supported yet in B1")),
                }
            }
            Builtin::GcCollect => {
                self.loc(sp);
                self.host("gc_collect", &[])?;
                Ok(V::Void)
            }
            Builtin::Len => {
                let t = ty_of(0);
                let a = self.lower(&args[0].value)?.reg(sp)?;
                self.loc(sp);
                let name = match t {
                    Type::Str => "str_len",
                    Type::List(_) => "list_len",
                    Type::Dict(..) => "dict_len",
                    _ => "len",
                };
                Ok(V::I(self.host_raw(name, &[HArg::R(a)])?))
            }
            Builtin::TypeOf => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                let code = match &t {
                    Type::Null => Some(abi::T_NULL),
                    Type::Bool => Some(abi::T_BOOL),
                    Type::Int => Some(abi::T_INT),
                    Type::Float => Some(abi::T_FLOAT),
                    Type::Str => Some(abi::T_STR),
                    Type::List(_) => Some(abi::T_LIST),
                    Type::Dict(..) => Some(abi::T_DICT),
                    Type::Entity => Some(abi::T_ENTITY),
                    Type::Any | Type::Void | Type::Vec2 | Type::VecN(_) | Type::Struct(_) | Type::OptStruct(_) => None,
                };
                match code {
                    Some(c) => Ok(V::I(self.c64(i64::from(c))?)),
                    None => {
                        let a = v.reg(sp)?;
                        self.loc(sp);
                        let r = self.host_raw("type_of", &[HArg::R(a)])?;
                        Ok(V::I(self.un(Op::I64ExtendI32U, r)?))
                    }
                }
            }
            Builtin::Max | Builtin::Min => {
                let (t0, t1) = (ty_of(0), ty_of(1));
                let is_max = b == Builtin::Max;
                let v0 = self.lower(&args[0].value)?;
                let v1 = self.lower(&args[1].value)?;
                self.loc(sp);
                if t0 == Type::Int && t1 == Type::Int {
                    let (x, y) = (v0.reg(sp)?, v1.reg(sp)?);
                    let c = self.bin(if is_max { Op::I64GtS } else { Op::I64LtS }, x, y)?;
                    let d = self.raw()?;
                    self.b.select(d, c, x, y);
                    Ok(V::I(d))
                } else if t0.is_numeric() && t1.is_numeric() {
                    let x = self.coerce(v0, &t0, &Type::Float)?.reg(sp)?;
                    let y = self.coerce(v1, &t1, &Type::Float)?.reg(sp)?;
                    Ok(V::F(self.bin(if is_max { Op::F64Max } else { Op::F64Min }, x, y)?))
                } else {
                    let x = self.box_v(v0, &t0)?;
                    let y = self.box_v(v1, &t1)?;
                    let code = if is_max { abi::BINOP_GT } else { abi::BINOP_LT };
                    let r = self.binop_any(code, y, x)?;
                    let tr = self.c64(abi::TRUE.cast_signed())?;
                    let c = self.bin(Op::I64Eq, r, tr)?;
                    let d = self.any()?;
                    self.b.select(d, c, y, x);
                    Ok(V::A(d))
                }
            }
            Builtin::Abs => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                self.loc(sp);
                match (&t, v) {
                    (Type::Int, V::I(a)) => {
                        let d = self.raw()?;
                        let m = self.mark();
                        let pos = self.b.new_label();
                        let end = self.b.new_label();
                        let z = self.c64(0)?;
                        let neg = self.bin(Op::I64LtS, a, z)?;
                        self.b.br_ifz(neg, pos);
                        let n = self.int_neg(a)?;
                        self.b.mov(d, n);
                        self.b.jmp(end);
                        self.b.bind(pos);
                        self.b.mov(d, a);
                        self.b.bind(end);
                        self.release(m);
                        Ok(V::I(d))
                    }
                    (Type::Float, V::F(a)) => Ok(V::F(self.un(Op::F64Abs, a)?)),
                    (_, V::A(a)) => {
                        let d = self.any()?;
                        let m = self.mark();
                        let end = self.b.new_label();
                        let zero = self.boxed_const(&ConstValue::Int(0))?;
                        let lt = self.binop_any(abi::BINOP_LT, a, zero)?;
                        let tr = self.c64(abi::TRUE.cast_signed())?;
                        let c = self.bin(Op::I64Eq, lt, tr)?;
                        self.b.mov(d, a);
                        self.b.br_ifz(c, end);
                        let w = self.host("unop", &[HArg::I32(abi::UNOP_NEG), HArg::R(a)])?;
                        self.b.mov(d, w.saturating_add(1));
                        self.b.bind(end);
                        self.release(m);
                        Ok(V::A(d))
                    }
                    _ => err(sp, format!("`abs` of a `{t}` is not supported")),
                }
            }
            Builtin::Vec2 => {
                let x = self.gen_as(&args[0].value, &Type::Float)?.reg(sp)?;
                let y = self.gen_as(&args[1].value, &Type::Float)?.reg(sp)?;
                Ok(V::W(x, y))
            }
            Builtin::Vec3 | Builtin::Vec4 => {
                let n = if b == Builtin::Vec3 { 3 } else { 4 };
                let base = self.raw_n(n)?;
                for (i, a) in args.iter().enumerate().take(n) {
                    let r = self.gen_as(&a.value, &Type::Float)?.reg(sp)?;
                    self.b.mov(base.saturating_add(crate::num::u16_of(i)), r);
                }
                Ok(V::M(base, crate::num::u8_of(n)))
            }
        }
    }

    // ---- methods -----------------------------------------------------------------------------

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other methods share one rule")]
    fn gen_method(&mut self, e: &Expr, callee: &Expr, m: Method, args: &[AstArg]) -> CResult<V> {
        let ck = self.ck;
        let sp = e.span;
        let ExprKind::Attr(obj, _) = &callee.kind else {
            return internal(sp, "method call without a receiver");
        };
        let rt = ck.ty(callee.id).clone();
        let recv = self.lower(obj)?;
        if matches!(m, Method::Vec2Length | Method::Vec2Normalized | Method::Vec2Dot) {
            let V::W(x, y) = recv else {
                return internal(sp, "a Vec2 method on a non-Vec2");
            };
            return match m {
                Method::Vec2Length => {
                    let xx = self.bin(Op::F64Mul, x, x)?;
                    let yy = self.bin(Op::F64Mul, y, y)?;
                    let s = self.bin(Op::F64Add, xx, yy)?;
                    Ok(V::F(self.un(Op::F64Sqrt, s)?))
                }
                Method::Vec2Dot => {
                    let Some(a) = args.first() else { return internal(sp, "missing method argument") };
                    let V::W(ox, oy) = self.lower(&a.value)? else {
                        return internal(sp, "Vec2.dot of a non-Vec2");
                    };
                    let xx = self.bin(Op::F64Mul, x, ox)?;
                    let yy = self.bin(Op::F64Mul, y, oy)?;
                    Ok(V::F(self.bin(Op::F64Add, xx, yy)?))
                }
                _ => {
                    // zero-safe: the zero vector stays zero (0 / 1 = 0)
                    let xx = self.bin(Op::F64Mul, x, x)?;
                    let yy = self.bin(Op::F64Mul, y, y)?;
                    let s = self.bin(Op::F64Add, xx, yy)?;
                    let len = self.un(Op::F64Sqrt, s)?;
                    let zero = self.cf64(0.0)?;
                    let pos = self.bin(Op::F64Gt, len, zero)?;
                    let one = self.cf64(1.0)?;
                    let den = self.raw()?;
                    self.b.select(den, pos, len, one);
                    let nx = self.bin(Op::F64Div, x, den)?;
                    let ny = self.bin(Op::F64Div, y, den)?;
                    Ok(V::W(nx, ny))
                }
            };
        }
        let r = recv.reg(sp)?;
        let elem = match &rt {
            Type::List(t) => (**t).clone(),
            _ => Type::Any,
        };
        let (kt, vt) = match &rt {
            Type::Dict(k, v) => ((**k).clone(), (**v).clone()),
            _ => (Type::Any, Type::Any),
        };
        let arg = |i: usize| -> CResult<&Expr> {
            match args.get(i) {
                Some(a) => Ok(&a.value),
                None => internal(sp, "missing method argument"),
            }
        };
        match m {
            Method::ListPush => {
                let v = self.gen_boxed(arg(0)?, &elem)?;
                self.loc(sp);
                self.host("list_push", &[HArg::R(r), HArg::R(v)])?;
                Ok(V::Void)
            }
            Method::ListPop => {
                let x = if args.is_empty() {
                    self.loc(sp);
                    self.host_any("list_pop", &[HArg::R(r)])?
                } else {
                    let i = self.gen_as(arg(0)?, &Type::Int)?.reg(sp)?;
                    self.loc(sp);
                    self.host_any("list_remove", &[HArg::R(r), HArg::R(i)])?
                };
                self.coerce(V::A(x), &Type::Any, &elem)
            }
            Method::ListRemove => {
                let v = self.gen_boxed(arg(0)?, &elem)?;
                self.loc(sp);
                self.host("list_remove_value", &[HArg::R(r), HArg::R(v)])?;
                Ok(V::Void)
            }
            Method::ListCopy => Ok(V::A(self.host_any("list_copy", &[HArg::R(r)])?)),
            Method::DictKeys => Ok(V::A(self.host_any("dict_keys", &[HArg::R(r)])?)),
            Method::IsEmpty => {
                let name = match &rt {
                    Type::List(_) => "list_len",
                    Type::Dict(..) => "dict_len",
                    Type::Str => "str_len",
                    _ => "len",
                };
                let n = self.host_raw(name, &[HArg::R(r)])?;
                let z = self.c64(0)?;
                Ok(V::B(self.bin(Op::I64Eq, n, z)?))
            }
            Method::ListLen => Ok(V::I(self.host_raw("list_len", &[HArg::R(r)])?)),
            Method::StrLen => Ok(V::I(self.host_raw("str_len", &[HArg::R(r)])?)),
            Method::DictLen => Ok(V::I(self.host_raw("dict_len", &[HArg::R(r)])?)),
            Method::Len => Ok(V::I(self.host_raw("len", &[HArg::R(r)])?)),
            Method::DictGet => {
                let k = self.gen_boxed(arg(0)?, &kt)?;
                let d = if args.len() > 1 { self.gen_boxed(arg(1)?, &vt)? } else { self.boxed_const(&ConstValue::Null)? };
                self.loc(sp);
                let x = self.host_any("dict_get", &[HArg::R(r), HArg::R(k), HArg::R(d)])?;
                let res = ck.ty(e.id).clone();
                self.coerce(V::A(x), &Type::Any, &res)
            }
            Method::DictHas => {
                let k = self.gen_boxed(arg(0)?, &kt)?;
                self.loc(sp);
                Ok(V::B(self.host_raw("dict_has", &[HArg::R(r), HArg::R(k)])?))
            }
            Method::DictRemove => {
                let k = self.gen_boxed(arg(0)?, &kt)?;
                self.loc(sp);
                Ok(V::B(self.host_raw("dict_remove", &[HArg::R(r), HArg::R(k)])?))
            }
            Method::Vec2Length | Method::Vec2Normalized | Method::Vec2Dot => internal(sp, "unreachable"),
        }
    }

    /// Unused helper kept private to this module so the binop mapping stays in one place.
    #[allow(dead_code)]
    fn binop_of(op: BinOp) -> Option<i32> {
        binop_code(op)
    }
}
