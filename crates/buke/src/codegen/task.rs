//! Cooperative task lowering: `$task` dispatcher, `await`, `spawn_task` and permission guards (§8).

use super::*;
use crate::abi;
use crate::ast::Arg as AstArg;
use crate::check::AwaitKind;

impl FnGen<'_, '_, '_, '_> {
    /// Whether the function currently being emitted belongs to `prelude.buke`.
    pub(super) fn in_prelude_fn(&self) -> bool {
        match self.body {
            Body::User(i) => self.ck.funcs.get(i).is_some_and(|f| f.is_prelude),
            Body::Closure(cid) => self.ck.closures.get(cid.idx()).is_some_and(|c| c.is_prelude),
            Body::Init { .. }
            | Body::Frame { .. }
            | Body::Eval
            | Body::Script(_)
            | Body::Provide(_)
            | Body::ClassCtor(_)
            | Body::ClassFields(_)
            | Body::ClassInit(_)
            | Body::ClassMethod { .. }
            | Body::Trampoline(_)
            | Body::Task => false,
        }
    }

    /// Runs `f` inside a `buke.perm_push(mask)` / `buke.perm_pop()` scope when the module uses
    /// cooperative tasks. Modules without tasks emit zero extra instructions or imports.
    ///
    /// On a trap inside `f`, the VM unwinds out of the fiber and the driver clears the saved
    /// permission stack when restoring the invocation context.
    pub(super) fn with_perm<R>(&mut self, mask: u8, f: impl FnOnce(&mut Self) -> CResult<R>) -> CResult<R> {
        if !self.ck.uses_tasks {
            return f(self);
        }
        self.host("perm_push", &[HArg::I32(i32::from(mask))])?;
        let out = f(self)?;
        self.host("perm_pop", &[])?;
        Ok(out)
    }

    /// Emits the non-exported task dispatcher `$task(callable: i64, argv: i64) -> ()`.
    ///
    /// Both parameters are Any-pool GC roots. Resolves `(target, context)` via `buke.resolve_call`,
    /// invokes the dynamic trampoline, and discards the result.
    pub(super) fn gen_task(&mut self) -> CResult<()> {
        let callable = self.lay.any_base;
        let argv = self.lay.any_base.saturating_add(1);
        self.reg_names.push((callable, "$callable".into()));
        self.reg_names.push((argv, "$argv".into()));

        let count = self.host_raw("list_len", &[HArg::R(argv)])?;
        let max_r = self.c64(i64::from(i32::MAX))?;
        let too_many = self.bin(Op::I64GtS, count, max_r)?;
        let bad = self.defer(TrapKind::Code(abi::TRAP_WRONG_ARITY), 0, 0);
        self.b.br_if(too_many, bad);
        let arg_count = self.un(Op::I32WrapI64, count)?;

        let target_reg = self.raw()?;
        let ctx_reg = self.any()?;
        let w = self.host("resolve_call", &[HArg::R(callable), HArg::R(arg_count)])?;
        self.b.mov(target_reg, w);
        self.b.mov(ctx_reg, w.saturating_add(1));
        let _ignored = self.emit_call_indirect_dyn(target_reg, ctx_reg, argv)?;
        self.b.ret(0);
        Ok(())
    }

    /// Lowers `await time.sleep(seconds)`, `await next_frame()` or `await time.next_frame()`.
    pub(super) fn gen_await(&mut self, e: &Expr) -> CResult<()> {
        let Some(&kind) = self.ck.awaits.get(&e.id) else {
            return internal(e.span, "missing resolved await kind");
        };
        match kind {
            AwaitKind::NextFrame => {
                self.loc(e.span);
                self.host("next_frame", &[])?;
                Ok(())
            }
            AwaitKind::Sleep => {
                let ExprKind::Call { args, .. } = &e.kind else {
                    return internal(e.span, "expected call expression in await time.sleep");
                };
                let Some(arg) = args.first() else {
                    return internal(e.span, "missing duration argument in await time.sleep");
                };
                let sec = self.gen_as(&arg.value, &Type::Float)?.reg(arg.value.span)?;
                self.loc(e.span);
                self.host("sleep", &[HArg::R(sec)])?;
                Ok(())
            }
        }
    }

    /// Lowers `spawn_task(callable, ...args)`: boxes `callable` and trailing arguments into a
    /// fresh `List`, calls `buke.task_spawn(callable, argv)` and produces `null`.
    pub(super) fn gen_spawn_task(&mut self, e: &Expr, args: &[AstArg]) -> CResult<V> {
        let Some(callable_arg) = args.first() else {
            return internal(e.span, "spawn_task called without a callable");
        };
        let callable = self.gen_boxed(&callable_arg.value, &Type::Any)?;
        let mut arg_regs = Vec::with_capacity(args.len().saturating_sub(1));
        for a in args.iter().skip(1) {
            arg_regs.push(self.gen_boxed(&a.value, &Type::Any)?);
        }
        let packed = self.pack_argv(&arg_regs)?;
        self.loc(e.span);
        self.host("task_spawn", &[HArg::R(callable), HArg::R(packed)])?;
        Ok(V::A(self.boxed_const(&ConstValue::Null)?))
    }
}
