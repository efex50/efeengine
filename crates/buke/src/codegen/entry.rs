//! Per-function driver and entry-point lowering (`user`, `init`, `frame`, `@script`, `@provide`, REPL eval).

use super::*;

impl FnGen<'_, '_, '_, '_> {
    // ---- the function driver -------------------------------------------------------------------

    #[expect(clippy::indexing_slicing, reason = "function indices are handed out by the checker for this list")]
    pub(super) fn run(mut self) -> CResult<(FuncOut, Measure)> {
        let ck = self.ck;
        let (locals, nparams, name, type_idx): (&[LocalInfo], usize, String, u32) = match self.body {
            Body::User(i) => {
                let f = &ck.funcs[i];
                self.ret_ty = f.ret.clone();
                self.span = f.span;
                (&f.locals, f.params.len(), f.name.clone(), self.sh.types.uniform(f.params.len()))
            }
            Body::Init { .. } => (&ck.top_locals, 0, "$init".into(), self.sh.types.add(FuncType::new([], []))),
            Body::Frame { .. } => (&[], 0, "$frame".into(), self.sh.types.add(FuncType::new([ValType::F32], []))),
            Body::Eval => (&ck.top_locals, 0, "$repl_eval".into(), self.sh.types.add(FuncType::new([], [ValType::I64]))),
            Body::Script(k) => {
                let name = ck.program.scripts.get(k).map(|s| format!("{}$entry", s.class)).unwrap_or_default();
                let ty = FuncType::new([ValType::I64, ValType::F32, ValType::I64], [ValType::I64]);
                // entity (r0) and dt (r1) are raw arrivals; only state (r2) is an Any root.
                (&[], 1, name, self.sh.types.add(ty))
            }
            Body::Provide(k) => {
                let Some(p) = ck.program.provides.get(k) else {
                    return internal(self.span, "unknown provide");
                };
                self.span = p.span;
                let params: Vec<ValType> = p.params.iter().flat_map(|(_, t)| t.api().lower().iter().copied()).collect();
                let results: Vec<ValType> = p.ret.iter().flat_map(|t| t.api().lower().iter().copied()).collect();
                // All provide arrival registers are raw (never in Any pool).
                (&[], 0, format!("{}$provide", p.name), self.sh.types.add(FuncType::new(params, results)))
            }
            Body::ClassCtor(cid) => {
                let Some(cls) = ck.classes.get(cid) else {
                    return internal(self.span, "unknown class constructor");
                };
                self.span = cls.span;
                let n = cls.init.as_ref().map_or(0, |i| i.params.len());
                (&[], n, cls.constructor_name.clone(), self.sh.types.uniform(n))
            }
            Body::ClassFields(cid) => {
                let Some(cls) = ck.classes.get(cid) else {
                    return internal(self.span, "unknown class fields helper");
                };
                self.span = cls.span;
                (&[], 1, format!("{}$$fields", cls.name), self.sh.types.uniform(1))
            }
            Body::ClassInit(cid) => {
                let Some(cls) = ck.classes.get(cid) else {
                    return internal(self.span, "unknown class init");
                };
                let Some(init) = cls.init.as_ref().filter(|i| i.has_own_init) else {
                    return internal(self.span, "missing own class init");
                };
                self.ret_ty = Type::Any;
                self.span = init.span;
                let n = init.params.len().saturating_add(1);
                (&init.locals, n, init.mangled.clone(), self.sh.types.uniform(n))
            }
            Body::ClassMethod { class, slot } => {
                let Some(cls) = ck.classes.get(class) else {
                    return internal(self.span, "unknown class method");
                };
                let Some(rm) = cls.methods.get(crate::num::usize_of(slot)) else {
                    return internal(self.span, "unknown class method slot");
                };
                self.ret_ty = rm.ret.clone();
                self.span = rm.span;
                let n = rm.params.len().saturating_add(1);
                (&rm.locals, n, rm.mangled.clone(), self.sh.types.uniform(n))
            }
            Body::Trampoline(idx) => {
                let Some(spec) = self.link.trampolines.get(idx) else {
                    return internal(self.span, "unknown trampoline");
                };
                let ty = self.sh.types.add(super::dispatch::dyn_func_type());
                (&[], 2, format!("{}$dyn", spec.name), ty)
            }
        };
        self.setup_locals(locals, nparams)?;
        let synthetic = !matches!(self.body, Body::User(_) | Body::ClassInit(_) | Body::ClassMethod { .. });
        self.debug_begin_func(&name, synthetic, locals, nparams);
        match self.body {
            Body::User(i) => self.gen_user(i)?,
            Body::Init { user_init } => self.gen_init(user_init)?,
            Body::Frame { user } => self.gen_frame(user)?,
            Body::Eval => self.gen_eval()?,
            Body::Script(k) => self.gen_script(k)?,
            Body::Provide(k) => self.gen_provide(k)?,
            Body::ClassCtor(cid) => self.gen_class_ctor(cid)?,
            Body::ClassFields(cid) => self.gen_class_fields_fn(cid)?,
            Body::ClassInit(cid) => self.gen_class_init(cid)?,
            Body::ClassMethod { class, slot } => self.gen_class_method(class, slot)?,
            Body::Trampoline(idx) => self.gen_trampoline(idx)?,
        }
        let mut debug = self.debug_end_func();
        self.flush_deferred()?;
        let nregs = u32::from(self.lay.win_base).saturating_add(u32::from(self.win_max));
        if self.lay.win_base < PROBE_RAW && nregs > MAX_REGS {
            return err(self.span, format!("this function needs {nregs} registers, the limit is {MAX_REGS}"));
        }
        self.b.set_nregs(crate::num::u16_of(nregs.min(u32::from(u16::MAX))));
        let measure = Measure { any: self.any_max, raw: self.raw_max, win: self.win_max };
        let any_regs: Vec<u16> = (0..self.any_max).map(|i| self.lay.any_base.saturating_add(i)).collect();
        let (func, lines) =
            self.b.finish(type_idx).map_err(|e| Diagnostic::error(Span::default(), format!("internal compiler error: {e}")))?;
        if let Some(d) = &mut debug {
            d.code_len = crate::num::u32_of(func.code.len());
        }
        Ok((FuncOut { name, func, lines, sites: self.sites, any_regs, regs: self.reg_names, debug }, measure))
    }

    #[expect(clippy::indexing_slicing, reason = "indices were produced from this list, or it was sized to match")]
    fn setup_locals(&mut self, locals: &[LocalInfo], nparams: usize) -> CResult<()> {
        // arrival registers of the parameters: the first Any registers
        for _ in 0..nparams {
            self.any()?;
        }
        for (slot, l) in locals.iter().enumerate() {
            let home = match &l.ty {
                Type::Int | Type::Entity | Type::Float | Type::Bool => Home::Raw(self.raw()?),
                Type::Vec2 => {
                    let x = self.raw()?;
                    let y = self.raw()?;
                    Home::Vec2(x, y)
                }
                Type::VecN(n) => Home::Multi(self.raw_n(crate::num::usize_of(*n))?, *n),
                Type::Struct(name) | Type::OptStruct(name) => {
                    let n = self.layout(name, l.span)?.len();
                    let base = self.raw_n(n)?;
                    let flag = if matches!(l.ty, Type::OptStruct(_)) { self.raw()? } else { NOFLAG };
                    Home::Struct(base, crate::num::u16_of(n), flag)
                }
                Type::Any | Type::Null | Type::Void | Type::Str | Type::List(_) | Type::Dict(..) | Type::Class(_) | Type::Callable => {
                    if l.is_param && slot < nparams {
                        Home::Any(self.lay.any_base.saturating_add(crate::num::u16_of(slot)))
                    } else {
                        Home::Any(self.any()?)
                    }
                }
            };
            match home {
                Home::Any(r) | Home::Raw(r) => self.reg_names.push((r, l.name.clone())),
                Home::Vec2(x, y) => {
                    self.reg_names.push((x, format!("{}.x", l.name)));
                    self.reg_names.push((y, format!("{}.y", l.name)));
                }
                Home::Multi(b, n) => {
                    for (i, c) in ["x", "y", "z", "w"].iter().enumerate().take(crate::num::usize_of(n)) {
                        self.reg_names.push((b.saturating_add(crate::num::u16_of(i)), format!("{}.{c}", l.name)));
                    }
                }
                Home::Struct(b, n, flag) => {
                    if let Type::Struct(sn) | Type::OptStruct(sn) = &l.ty
                        && let Some(lay) = structs::layout_of(self.sh.api, sn)
                    {
                        for f in &lay.fields {
                            for k in 0..crate::num::usize_of(f.count) {
                                let suffix = if f.count == 1 { String::new() } else { format!("[{k}]") };
                                self.reg_names.push((
                                    b.saturating_add(crate::num::u16_of(f.first.saturating_add(k))),
                                    format!("{}.{}{suffix}", l.name, f.name),
                                ));
                            }
                        }
                    }
                    let _ = n;
                    if flag != NOFLAG {
                        self.reg_names.push((flag, format!("{}?", l.name)));
                    }
                }
            }
            self.homes.push(home);
        }
        // typed parameters: unbox (checked) into their raw home / check the handle kind
        for (slot, l) in locals.iter().enumerate().take(nparams) {
            let arrival = self.lay.any_base.saturating_add(crate::num::u16_of(slot));
            let m = self.mark();
            match (&l.ty, self.homes[slot]) {
                (Type::Any | Type::Null, _) => {}
                (ty, Home::Raw(h)) => {
                    let ty = ty.clone();
                    let v = self.coerce(V::A(arrival), &Type::Any, &ty)?;
                    let r = v.reg(l.span)?;
                    self.b.mov(h, r);
                }
                (ty, Home::Vec2(..) | Home::Multi(..) | Home::Struct(..)) => {
                    let ty = ty.clone();
                    let v = self.coerce(V::A(arrival), &Type::Any, &ty)?;
                    self.store_home(crate::num::u32_of(slot), v, &ty)?;
                    // Drop the boxed handle now that raw lanes hold the value.
                    self.b.const_i64(arrival, abi::NULL.cast_signed());
                }
                (ty @ (Type::Str | Type::List(_) | Type::Dict(..) | Type::Class(_) | Type::Callable), _) => {
                    let ty = ty.clone();
                    self.coerce(V::A(arrival), &Type::Any, &ty)?;
                }
                _ => {}
            }
            self.release(m);
        }
        Ok(())
    }

    fn gen_user(&mut self, i: usize) -> CResult<()> {
        let ck = self.ck;
        let Some(decl) = ck.func_decl(i) else {
            return internal(self.span, "missing function declaration");
        };
        for s in &decl.body.stmts {
            self.gen_stmt(s)?;
        }
        let n = self.any()?;
        self.b.const_i64(n, abi::NULL.cast_signed());
        self.b.ret(n);
        Ok(())
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    fn gen_init(&mut self, user_init: Option<usize>) -> CResult<()> {
        let ck = self.ck;
        // handle typed globals start as empty values, so reading one before its initializer
        // ran is harmless
        for (g, gi) in ck.globals.iter().enumerate() {
            let m = self.mark();
            let v = match &gi.ty {
                Type::Str => Some(self.str_const("")?),
                Type::List(_) => Some(self.host_any("list_new", &[HArg::I64(0)])?),
                Type::Dict(..) => Some(self.host_any("dict_new", &[HArg::I64(0)])?),
                Type::Vec2 | Type::VecN(_) | Type::Struct(_) => {
                    let z = self.zero_value(&gi.ty)?;
                    Some(self.box_v(z, &gi.ty)?)
                }
                _ => None,
            };
            if let Some(r) = v {
                self.b.global_set(crate::num::u32_of(g), r);
            }
            self.release(m);
        }
        for s in &ck.program.stmts {
            if matches!(s.kind, StmtKind::Func(_)) {
                continue;
            }
            self.gen_stmt(s)?;
        }
        if let Some(u) = user_init {
            let r = self.call_func(crate::num::u32_of(u), &[])?;
            let _ = r;
        }
        self.b.ret(0);
        Ok(())
    }

    fn gen_frame(&mut self, user: usize) -> CResult<()> {
        // register 0 holds the raw f32 dt (below `any_base`, never in a root map).
        let dt64 = self.un(Op::F64PromoteF32, 0)?;
        let boxed = self.box_float(dt64)?;
        self.call_func(crate::num::u32_of(user), &[boxed])?;
        self.b.ret(0);
        Ok(())
    }

    /// The `@script` entry `Class(entity, dt, state) -> state`.
    ///
    /// Registers 0 (`entity`) and 1 (`dt`) are raw arrivals below `any_base` so they never enter
    /// a GC root map even if the entity bits resemble a heap handle (§2.4). `state` arrives in
    /// register 2 (the first Any pool register).
    ///
    /// `state == 0`: creates the `ScriptInstance` via `Class$$new`, calls `ready(self, entity)`
    /// if defined, and returns the handle; `update` is NOT called on creation.
    /// `state != 0`: calls `update(self, entity, dt)` if defined and returns the handle unchanged.
    fn gen_script(&mut self, k: usize) -> CResult<()> {
        let ck = self.ck;
        let Some(info) = ck.program.scripts.get(k) else {
            return internal(self.span, "unknown script class");
        };
        let Some(cid) = ck.classes.script_id(&info.class) else {
            return internal(self.span, "missing resolved @script class");
        };
        let Some(&new_pos) = self.link.class_ctor_pos.get(&cid) else {
            return internal(self.span, "missing @script class constructor");
        };
        let ready_pos = self.link.script_method_pos(ck, cid, "ready");
        let update_pos = self.link.script_method_pos(ck, cid, "update");
        let (raw_ent, raw_dt, state) = (0u16, 1u16, self.lay.any_base);
        let ent = self.box_entity(raw_ent)?;
        let dt64 = self.un(Op::F64PromoteF32, raw_dt)?;
        let dt = self.box_float(dt64)?;
        let is_new = self.un(Op::I64Eqz, state)?;
        let later = self.b.new_label();
        self.b.br_ifz(is_new, later);
        let obj = self.call_func(new_pos, &[])?;
        self.b.mov(state, obj);
        if let Some(r) = ready_pos {
            self.call_func(r, &[state, ent])?;
        }
        self.b.ret(state);
        self.b.bind(later);
        if let Some(u) = update_pos {
            self.call_func(u, &[state, ent, dt])?;
        }
        self.b.ret(state);
        Ok(())
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "positions are bounded by the list `slots` was sized from; indices were produced from this list, or it was sized to match"
    )]
    /// The `@provide` wrapper: boxes the typed arguments, calls the Buke function and unboxes
    /// its result. `str` arguments arrive as `(ptr, len)` into the scratch region, which the
    /// function's own struct marshalling reuses, so they are copied into the heap first.
    fn gen_provide(&mut self, k: usize) -> CResult<()> {
        let ck = self.ck;
        let Some(info) = ck.program.provides.get(k) else {
            return internal(self.span, "unknown provide");
        };
        let Some(pos) = ck.func_by_name(&info.name) else {
            return internal(self.span, "missing provided function");
        };
        self.loc(info.span);
        // Arrival registers `0..nslots` are below `any_base` (raw, never in any GC root map).
        let nslots: usize = info.params.iter().map(|(_, t)| t.api().lower().len()).sum();
        let slots: Vec<u16> = (0..nslots).map(crate::num::u16_of).collect();
        let mut boxed = vec![0u16; info.params.len()];
        for strings in [true, false] {
            let mut s: usize = 0;
            for (i, (_, ty)) in info.params.iter().enumerate() {
                let at = s;
                s = s.saturating_add(ty.api().lower().len());
                if (*ty == AbiTy::Str) != strings {
                    continue;
                }
                let r = slots[at];
                boxed[i] = match ty {
                    AbiTy::Str => self.host_any("str_lit", &[HArg::R(r), HArg::R(slots[at.saturating_add(1)])])?,
                    AbiTy::I64 => self.box_int(r)?,
                    AbiTy::I32 => {
                        let x = self.un(Op::I64ExtendI32S, r)?;
                        self.box_int(x)?
                    }
                    AbiTy::U32 => {
                        let x = self.un(Op::I64ExtendI32U, r)?;
                        self.box_int(x)?
                    }
                    AbiTy::F64 => self.box_float(r)?,
                    AbiTy::F32 => {
                        let x = self.un(Op::F64PromoteF32, r)?;
                        self.box_float(x)?
                    }
                    AbiTy::Bool => {
                        let zero = self.c32(0)?;
                        let x = self.bin(Op::I32Ne, r, zero)?;
                        self.box_bool(x)?
                    }
                    AbiTy::Entity => self.box_entity(r)?,
                };
            }
        }
        let res = self.call_func(crate::num::u32_of(pos), &boxed)?;
        let out = match info.ret {
            None => 0,
            Some(AbiTy::I64) => self.unbox_int(res)?,
            Some(t @ (AbiTy::I32 | AbiTy::U32)) => {
                let v = self.unbox_int(res)?;
                let low = self.un(Op::I32WrapI64, v)?;
                let extend = if t == AbiTy::I32 { Op::I64ExtendI32S } else { Op::I64ExtendI32U };
                let back = self.un(extend, low)?;
                let differs = self.bin(Op::I64Ne, back, v)?;
                let l = self.defer(TrapKind::Code(abi::TRAP_PROVIDE_RANGE), 0, 0);
                self.b.br_if(differs, l);
                low
            }
            Some(AbiTy::F64) => self.unbox_float(res)?,
            Some(AbiTy::F32) => {
                let v = self.unbox_float(res)?;
                self.un(Op::F32DemoteF64, v)?
            }
            Some(AbiTy::Bool) => self.unbox_bool(res)?,
            Some(AbiTy::Entity) => self.unbox_entity(res)?,
            Some(AbiTy::Str) => return internal(self.span, "a provide cannot return a str"),
        };
        self.b.ret(out);
        Ok(())
    }

    fn gen_eval(&mut self) -> CResult<()> {
        let ck = self.ck;
        // hoisted: every function of this input is bound in the session dict first
        let session = self.sh.repl.as_ref().map_or(0, |r| r.session);
        for (i, f) in ck.funcs.iter().enumerate() {
            let Some(&tid) = self.link.func_targets.get(&crate::num::u32_of(i)) else {
                return internal(f.span, "missing REPL target id for function");
            };
            let m = self.mark();
            let key = self.intern(&f.name);
            let k = self.any()?;
            self.b.const_i64(k, key.cast_signed());
            let s = self.any()?;
            self.b.const_i64(s, session.cast_signed());
            let fr = self.any()?;
            self.b.const_i64(fr, abi::box_func(tid.0, crate::num::u16_of(f.params.len())).cast_signed());
            self.host("dict_set", &[HArg::R(s), HArg::R(k), HArg::R(fr)])?;
            self.release(m);
        }
        let stmts: Vec<&Stmt> = ck.program.stmts.iter().filter(|s| !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_))).collect();
        let mut result: Option<u16> = None;
        let n = stmts.len();
        // the result register must outlive the release of the last statement's temporaries
        let res = self.any()?;
        for (i, s) in stmts.iter().enumerate() {
            if i.saturating_add(1) == n
                && let StmtKind::Expr(e) = &s.kind
            {
                self.loc(s.span);
                let ds = self.debug_stmt_enter_span(s.span);
                let m = self.mark();
                let t = ck.ty(e.id).clone();
                let v = self.lower(e)?;
                if v != V::Void {
                    let r = self.box_v(v, &t)?;
                    self.b.mov(res, r);
                    result = Some(res);
                }
                self.release(m);
                self.debug_stmt_leave(ds);
                continue;
            }
            self.gen_stmt(s)?;
        }
        if result.is_none() {
            self.b.const_i64(res, abi::NULL.cast_signed());
        }
        self.b.ret(res);
        Ok(())
    }
}
