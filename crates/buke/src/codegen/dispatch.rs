//! Dynamic call ABI, `$dyn` trampolines, virtual dispatch and `Any` method calls (§4.3, §5.2).
//!
//! Every entry in the module's function table uses the uniform signature:
//! `DYN_SIG = (i64 context, i64 argv) -> i64`
//! where `argv` is a fresh heap `List` so every live argument stays visible to the precise GC.

use super::*;
use crate::abi;
use crate::ast::Arg as AstArg;
use crate::check::Method;
use crate::metadata::{ClassId, ClassKind, ContextKind, SymbolId, TargetId};

/// The uniform signature of every dynamic call table entry (`$dyn` trampoline).
pub(crate) fn dyn_func_type() -> FuncType {
    FuncType::new([ValType::I64, ValType::I64], [ValType::I64])
}

impl FnGen<'_, '_, '_, '_> {
    /// Emits one `$dyn` trampoline: validates `argc`, fills omitted defaults from the target's
    /// own definition, loads arguments, prepends `context` for receiver/closure targets, and
    /// calls the underlying ordinary function directly.
    pub(super) fn gen_trampoline(&mut self, idx: usize) -> CResult<()> {
        let Some(spec) = self.link.trampolines.get(idx).cloned() else {
            return internal(self.span, format!("missing trampoline spec {idx}"));
        };
        // First two registers are Any pool roots (`context`, `argv`).
        let ctx = self.lay.any_base;
        let argv = self.lay.any_base.saturating_add(1);
        self.reg_names.push((ctx, "$ctx".into()));
        self.reg_names.push((argv, "$argv".into()));

        let count = self.host_raw("list_len", &[HArg::R(argv)])?;
        let bad = self.defer(TrapKind::Code(abi::TRAP_WRONG_ARITY), 0, 0);
        let min_r = self.c64(i64::from(spec.min_args))?;
        let too_few = self.bin(Op::I64LtS, count, min_r)?;
        self.b.br_if(too_few, bad);
        let max_r = self.c64(i64::from(spec.max_args))?;
        let too_many = self.bin(Op::I64GtS, count, max_r)?;
        self.b.br_if(too_many, bad);

        let mut arg_regs: Vec<u16> = Vec::with_capacity(spec.params.len().saturating_add(1));
        match spec.context {
            ContextKind::None => {}
            ContextKind::Receiver | ContextKind::Closure => arg_regs.push(ctx),
        }

        for (i, p) in spec.params.iter().enumerate() {
            let r = self.any()?;
            let m = self.mark();
            let i_reg = self.c64(crate::num::i64_of(i))?;
            if let Some(def) = &p.default {
                let use_def = self.b.new_label();
                let done = self.b.new_label();
                let has = self.bin(Op::I64LtS, i_reg, count)?;
                self.b.br_ifz(has, use_def);
                let w = self.host("list_get", &[HArg::R(argv), HArg::R(i_reg)])?;
                self.b.mov(r, w);
                self.b.jmp(done);
                self.b.bind(use_def);
                let d = self.boxed_const(def)?;
                self.b.mov(r, d);
                self.b.bind(done);
            } else {
                let w = self.host("list_get", &[HArg::R(argv), HArg::R(i_reg)])?;
                self.b.mov(r, w);
            }
            self.release(m);
            arg_regs.push(r);
        }

        let res = self.call_func(spec.target_pos, &arg_regs)?;
        self.b.ret(res);
        Ok(())
    }

    /// Steps 3–7 of §5.2: pack `arg_regs` into a fresh `List`, resolve `(target, context)`, copy
    /// both out of the window immediately, call `call_indirect DYN_SIG`, and copy the result out.
    pub(super) fn emit_dyn_call(&mut self, callable: u16, arg_regs: &[u16]) -> CResult<u16> {
        let argv = self.pack_argv(arg_regs)?;
        let target_reg = self.raw()?;
        let ctx_reg = self.any()?;
        let nargs = crate::num::i32_of(arg_regs.len());
        let w = self.host("resolve_call", &[HArg::R(callable), HArg::I32(nargs)])?;
        self.b.mov(target_reg, w);
        self.b.mov(ctx_reg, w.saturating_add(1));
        if self.in_prelude_fn() {
            self.with_perm(abi::EXEC_PERM_NONE, |this| this.emit_call_indirect_dyn(target_reg, ctx_reg, argv))
        } else {
            self.emit_call_indirect_dyn(target_reg, ctx_reg, argv)
        }
    }

    /// Steps 3–7 of §5.2 for `resolve_attr_call(receiver, symbol, argc)`.
    pub(super) fn emit_dyn_attr_call(&mut self, receiver: u16, sym: SymbolId, arg_regs: &[u16]) -> CResult<u16> {
        let argv = self.pack_argv(arg_regs)?;
        let target_reg = self.raw()?;
        let ctx_reg = self.any()?;
        let nargs = crate::num::i32_of(arg_regs.len());
        let w = self.host("resolve_attr_call", &[HArg::R(receiver), HArg::I32(crate::num::i32_of(sym.0)), HArg::I32(nargs)])?;
        self.b.mov(target_reg, w);
        self.b.mov(ctx_reg, w.saturating_add(1));
        if self.in_prelude_fn() {
            self.with_perm(abi::EXEC_PERM_NONE, |this| this.emit_call_indirect_dyn(target_reg, ctx_reg, argv))
        } else {
            self.emit_call_indirect_dyn(target_reg, ctx_reg, argv)
        }
    }

    pub(super) fn pack_argv(&mut self, arg_regs: &[u16]) -> CResult<u16> {
        let argv = self.host_any("list_new", &[HArg::I64(crate::num::i64_of(arg_regs.len()))])?;
        for &r in arg_regs {
            self.host("list_push", &[HArg::R(argv), HArg::R(r)])?;
        }
        Ok(argv)
    }

    pub(super) fn emit_call_indirect_dyn(&mut self, target_reg: u16, ctx_reg: u16, argv: u16) -> CResult<u16> {
        let ty = self.sh.types.add(dyn_func_type());
        let w = self.fill_window(&[HArg::R(ctx_reg), HArg::R(argv)], 1);
        let pc = self.b.len();
        self.b.call_indirect(ty, target_reg, w);
        self.sites.push((pc.saturating_add(1), vec![w]));
        let out = self.any()?;
        self.b.mov(out, w);
        Ok(out)
    }

    fn eval_boxed_args(&mut self, args: &[AstArg]) -> CResult<Vec<u16>> {
        let mut regs = Vec::with_capacity(args.len());
        for a in args {
            regs.push(self.gen_boxed(&a.value, &Type::Any)?);
        }
        Ok(regs)
    }

    /// Lowers a dynamic call `callee(args)` using §5.2 steps 1–7.
    pub(super) fn gen_dyn_call_expr(&mut self, e: &Expr, callee: &Expr, args: &[AstArg]) -> CResult<V> {
        let recv = self.gen_boxed(callee, &Type::Any)?;
        let arg_regs = self.eval_boxed_args(args)?;
        self.loc(e.span);
        let out = self.emit_dyn_call(recv, &arg_regs)?;
        let ret = self.ck.ty(e.id).clone();
        self.coerce(V::A(out), &Type::Any, &ret)
    }

    /// Lowers a dynamic call on an already-evaluated boxed callable register.
    pub(super) fn gen_dyn_call_from_recv(&mut self, e: &Expr, recv: u16, args: &[AstArg]) -> CResult<V> {
        let arg_regs = self.eval_boxed_args(args)?;
        self.loc(e.span);
        let out = self.emit_dyn_call(recv, &arg_regs)?;
        let ret = self.ck.ty(e.id).clone();
        self.coerce(V::A(out), &Type::Any, &ret)
    }

    /// Late-bound REPL session function call via the session dict and `resolve_call` + `$dyn`.
    pub(super) fn gen_session_call(&mut self, e: &Expr, name: &str, args: &[AstArg]) -> CResult<V> {
        // Keyword arguments are only accepted for a function of this same input, whose parameters are
        // known here; positional calls leave the defaults to the (possibly redefined) target.
        let arg_regs = if args.iter().any(|a| a.name.is_some()) {
            if let Some(f) = self.ck.funcs.iter().rev().find(|f| f.name == name) {
                self.mapped_args(e, args, &f.params)?
            } else if name == "sorted" && self.ck.calls.contains_key(&e.id) {
                let params = [
                    crate::check::ParamInfo { name: "items".into(), ty: Type::Any, default: None, span: e.span },
                    crate::check::ParamInfo { name: "key".into(), ty: Type::Any, default: Some(ConstValue::Null), span: e.span },
                ];
                self.mapped_args(e, args, &params)?
            } else {
                return internal(e.span, "keyword call of an unknown session function");
            }
        } else {
            self.eval_boxed_args(args)?
        };
        self.loc(e.span);
        let (s, k) = self.session_regs(name)?;
        self.session_check(s, k)?;
        let f = self.host_any("get_item", &[HArg::R(s), HArg::R(k)])?;
        let out = self.emit_dyn_call(f, &arg_regs)?;
        let ret = self.ck.ty(e.id).clone();
        self.coerce(V::A(out), &Type::Any, &ret)
    }

    /// Virtual method call on a statically typed `Type::Class(cid)` receiver.
    /// Emits a direct call when the exact class is proven (fresh constructor, sealed `@script`,
    /// or leaf class in a closed file module), otherwise resolves the slot through `resolve_method`
    /// and invokes its `$dyn` trampoline.
    pub(super) fn gen_virtual_call(
        &mut self,
        e: &Expr,
        obj: &Expr,
        cid: ClassId,
        slot: u32,
        target: TargetId,
        args: &[AstArg],
    ) -> CResult<V> {
        let Some(rm) = self.ck.classes.get(cid).and_then(|c| c.methods.get(crate::num::usize_of(slot))).cloned() else {
            return internal(e.span, "missing resolved class method");
        };
        let is_script = self.ck.classes.get(cid).is_some_and(|c| c.kind == ClassKind::Script);
        let is_ctor_expr = matches!(
            &obj.kind,
            ExprKind::Call { callee, .. } if matches!(self.ck.symbol(callee.id), Some(crate::check::Symbol::Class(_)))
        );
        let exact = is_script || is_ctor_expr || (!self.ck.session && !self.ck.classes.has_subclass(cid));

        let recv = self.lower(obj)?.reg(obj.span)?;
        let arg_regs = self.mapped_args(e, args, &rm.params)?;
        self.loc(e.span);
        let out = if exact {
            let Some(&mpos) = self.link.method_pos.get(&target) else {
                return internal(e.span, "missing method function position");
            };
            // The slot lookup rejects null; a direct call has to do it itself.
            if !is_ctor_expr && !matches!(&obj.kind, ExprKind::Name(n) if n == "self") {
                self.check_not_null(recv)?;
            }
            let mut full = Vec::with_capacity(arg_regs.len().saturating_add(1));
            full.push(recv);
            full.extend_from_slice(&arg_regs);
            self.call_func(mpos, &full)?
        } else {
            let packed = self.pack_argv(&arg_regs)?;
            let target_reg = self.host_raw("resolve_method", &[HArg::R(recv), HArg::I32(crate::num::i32_of(slot))])?;
            self.emit_call_indirect_dyn(target_reg, recv, packed)?
        };
        self.coerce(V::A(out), &Type::Any, &rm.ret)
    }

    /// Traps ("expected instance, got null") when the class instance in `r` is null.
    fn check_not_null(&mut self, r: u16) -> CResult<()> {
        let m = self.mark();
        let null_c = self.c64(abi::NULL.cast_signed())?;
        let is_null = self.bin(Op::I64Eq, r, null_c)?;
        let bad = self.defer(TrapKind::Kind(abi::T_INSTANCE), r, 0);
        self.b.br_if(is_null, bad);
        self.release(m);
        Ok(())
    }

    /// Dynamic `x.method(args)` on an `Any` receiver: decides at runtime between user methods /
    /// callable fields on instances (`resolve_attr_call`) and built-in list/dict/str methods.
    pub(super) fn gen_dyn_method(&mut self, e: &Expr, callee: &Expr, builtin: Option<Method>, args: &[AstArg]) -> CResult<V> {
        let ExprKind::Attr(obj, field) = &callee.kind else {
            return internal(e.span, "dynamic method call without receiver");
        };
        let recv = self.gen_boxed(obj, &Type::Any)?;
        let sym = self.sh.intern_symbol(&field.name);
        if builtin == Some(Method::ListSort) {
            let params = [crate::check::ParamInfo { name: "key".into(), ty: Type::Any, default: Some(ConstValue::Null), span: e.span }];
            let mapped = self.mapped_args(e, args, &params)?;
            let Some(&key_reg) = mapped.first() else {
                return internal(e.span, "missing mapped key argument for dynamic sort");
            };
            self.loc(e.span);
            if args.iter().any(|a| a.name.is_some()) {
                let out = self.emit_list_sort(recv, key_reg, e.span)?;
                let ret = self.ck.ty(e.id).clone();
                return self.coerce(V::A(out), &Type::Any, &ret);
            }
            let ty_code = self.host_raw("type_of", &[HArg::R(recv)])?;
            let inst_code = self.c32(abi::T_INSTANCE)?;
            let is_inst = self.bin(Op::I32Eq, ty_code, inst_code)?;
            let on_inst = self.b.new_label();
            let done = self.b.new_label();
            let res = self.any()?;
            self.b.br_if(is_inst, on_inst);

            let m = self.mark();
            let sv = self.emit_list_sort(recv, key_reg, e.span)?;
            self.b.mov(res, sv);
            self.release(m);
            self.b.jmp(done);

            self.b.bind(on_inst);
            let m = self.mark();
            let iv =
                if args.is_empty() { self.emit_dyn_attr_call(recv, sym, &[])? } else { self.emit_dyn_attr_call(recv, sym, &[key_reg])? };
            self.b.mov(res, iv);
            self.release(m);
            self.b.bind(done);

            let ret = self.ck.ty(e.id).clone();
            return self.coerce(V::A(res), &Type::Any, &ret);
        }
        let arg_regs = self.eval_boxed_args(args)?;
        self.loc(e.span);

        let Some(bm) = builtin.filter(|m| Self::builtin_arity_matches(*m, arg_regs.len())) else {
            let out = self.emit_dyn_attr_call(recv, sym, &arg_regs)?;
            let ret = self.ck.ty(e.id).clone();
            return self.coerce(V::A(out), &Type::Any, &ret);
        };

        let ty_code = self.host_raw("type_of", &[HArg::R(recv)])?;
        let inst_code = self.c32(abi::T_INSTANCE)?;
        let is_inst = self.bin(Op::I32Eq, ty_code, inst_code)?;
        let on_inst = self.b.new_label();
        let done = self.b.new_label();
        let res = self.any()?;
        self.b.br_if(is_inst, on_inst);

        // Built-in list/dict/str path.
        let m = self.mark();
        let bv = self.emit_dyn_builtin_method(recv, bm, &arg_regs, e.span)?;
        self.b.mov(res, bv);
        self.release(m);
        self.b.jmp(done);

        // Instance user-method / callable-field path.
        self.b.bind(on_inst);
        let m = self.mark();
        let iv = self.emit_dyn_attr_call(recv, sym, &arg_regs)?;
        self.b.mov(res, iv);
        self.release(m);
        self.b.bind(done);

        let ret = self.ck.ty(e.id).clone();
        self.coerce(V::A(res), &Type::Any, &ret)
    }

    fn builtin_arity_matches(m: Method, argc: usize) -> bool {
        match m {
            Method::ListPush | Method::DictHas => argc == 1,
            Method::ListPop => argc <= 1,
            Method::DictGet => matches!(argc, 1 | 2),
            Method::ListCopy | Method::IsEmpty | Method::DictKeys | Method::Len => argc == 0,
            Method::ListRemove | Method::ListLen | Method::ListSort | Method::DictRemove | Method::DictLen | Method::StrLen => false,
            Method::Vec2Length | Method::Vec2Normalized | Method::Vec2Dot => false,
        }
    }

    #[expect(clippy::indexing_slicing, reason = "builtin_arity_matches verified the exact argument count")]
    #[expect(clippy::wildcard_enum_match_arm, reason = "only the 8 dynamic built-in methods are routed here")]
    fn emit_dyn_builtin_method(&mut self, recv: u16, m: Method, args: &[u16], span: Span) -> CResult<u16> {
        match m {
            Method::ListPush => {
                self.host("list_push", &[HArg::R(recv), HArg::R(args[0])])?;
                self.boxed_const(&ConstValue::Null)
            }
            Method::ListPop => {
                if args.is_empty() {
                    self.host_any("list_pop", &[HArg::R(recv)])
                } else {
                    let i = self.unbox_int(args[0])?;
                    self.host_any("list_remove", &[HArg::R(recv), HArg::R(i)])
                }
            }
            Method::ListCopy => self.host_any("list_copy", &[HArg::R(recv)]),
            Method::DictKeys => self.host_any("dict_keys", &[HArg::R(recv)]),
            Method::IsEmpty => {
                let n = self.host_raw("len", &[HArg::R(recv)])?;
                let z = self.c64(0)?;
                let b = self.bin(Op::I64Eq, n, z)?;
                self.box_bool(b)
            }
            Method::Len => {
                let n = self.host_raw("len", &[HArg::R(recv)])?;
                self.box_int(n)
            }
            Method::DictGet => {
                let def = if args.len() > 1 { args[1] } else { self.boxed_const(&ConstValue::Null)? };
                self.host_any("dict_get", &[HArg::R(recv), HArg::R(args[0]), HArg::R(def)])
            }
            Method::DictHas => {
                let b = self.host_raw("dict_has", &[HArg::R(recv), HArg::R(args[0])])?;
                self.box_bool(b)
            }
            _ => internal(span, "unexpected built-in method on Any receiver"),
        }
    }
}
