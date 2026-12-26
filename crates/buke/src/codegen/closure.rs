//! Closure, cell, nested local function and prelude `sort` lowering (§5.1, §5.3).
//!
//! Captured mutable locals and parameters (plus recursive named local functions) live in a
//! `HeapObj::Cell` stored inside their `Home::Any` slot so every access in every function shares
//! the same cell. Loop bindings allocate a fresh cell on each iteration via [`FnGen::init_local_home`].
//! Partially constructed closures hold `null` slots and stay rooted in the `Any` pool across every
//! `closure_set` call.

use super::*;
use crate::abi;
use crate::ast::Arg as AstArg;
use crate::check::{ClosureId, Symbol};

impl FnGen<'_, '_, '_, '_> {
    /// Returns the register holding the hidden `$env` closure handle when generating a closure
    /// body that has captures.
    pub(super) fn env_reg(&self) -> Option<u16> {
        match self.body {
            Body::Closure(cid) if self.ck.closures.get(cid.idx()).is_some_and(|c| !c.captures.is_empty()) => Some(self.lay.any_base),
            Body::Closure(_)
            | Body::User(_)
            | Body::Init { .. }
            | Body::Frame { .. }
            | Body::Eval
            | Body::Script(_)
            | Body::Provide(_)
            | Body::ClassCtor(_)
            | Body::ClassFields(_)
            | Body::ClassInit(_)
            | Body::ClassMethod { .. }
            | Body::Trampoline(_)
            | Body::Task => None,
        }
    }

    /// Returns the `Home::Any` register backing local `slot`.
    pub(super) fn home_any_reg(&self, slot: u32, span: Span) -> CResult<u16> {
        match self.homes.get(crate::num::usize_of(slot)).copied() {
            Some(Home::Any(r)) => Ok(r),
            _ => internal(span, "expected an Any home register for cell/closure local"),
        }
    }

    /// Initializes a local binding (allocating a fresh `HeapObj::Cell` when `in_cell` is true).
    ///
    /// Called on declarations and at the top of every loop iteration so captured loop bindings
    /// each receive their own cell.
    pub(super) fn init_local_home(&mut self, slot: u32, v: V, ty: &Type) -> CResult<()> {
        if self.local_info(slot)?.in_cell {
            let boxed = self.box_v(v, ty)?;
            let cell = self.host_any("cell_new", &[HArg::R(boxed)])?;
            let dst = self.home_any_reg(slot, self.span)?;
            self.b.mov(dst, cell);
            return Ok(());
        }
        self.store_home(slot, v, ty)
    }

    /// Reassigns an existing local binding (mutating the shared cell via `cell_set` when `in_cell`).
    pub(super) fn assign_local_home(&mut self, slot: u32, v: V, ty: &Type) -> CResult<()> {
        if self.local_info(slot)?.in_cell {
            let boxed = self.box_v(v, ty)?;
            let cell_reg = self.home_any_reg(slot, self.span)?;
            self.host("cell_set", &[HArg::R(cell_reg), HArg::R(boxed)])?;
            return Ok(());
        }
        self.store_home(slot, v, ty)
    }

    /// Reads the boxed value stored inside cell-backed local `slot`.
    pub(super) fn read_local_cell_boxed(&mut self, slot: u32) -> CResult<u16> {
        let cell_reg = self.home_any_reg(slot, self.span)?;
        self.host_any("cell_get", &[HArg::R(cell_reg)])
    }

    /// Reads and coerces the value stored inside cell-backed local `slot`.
    pub(super) fn read_local_cell(&mut self, slot: u32, ty: &Type) -> CResult<V> {
        let boxed = self.read_local_cell_boxed(slot)?;
        self.coerce(V::A(boxed), &Type::Any, ty)
    }

    /// Reads raw capture slot `index` from the active closure's `$env` (cell handle or value).
    pub(super) fn read_capture_slot(&mut self, index: u32) -> CResult<u16> {
        let Some(env) = self.env_reg() else {
            return internal(self.span, "capture access outside a closure with captures");
        };
        self.host_any("closure_get", &[HArg::R(env), HArg::I32(crate::num::i32_of(index))])
    }

    /// Reads the boxed value of capture slot `index` (unwrapping `HeapObj::Cell` when `by_cell`).
    pub(super) fn read_capture_boxed(&mut self, index: u32, by_cell: bool) -> CResult<u16> {
        let raw = self.read_capture_slot(index)?;
        if by_cell { self.host_any("cell_get", &[HArg::R(raw)]) } else { Ok(raw) }
    }

    /// Reads and coerces capture slot `index` to `ty`.
    pub(super) fn read_capture(&mut self, index: u32, by_cell: bool, ty: &Type) -> CResult<V> {
        let boxed = self.read_capture_boxed(index, by_cell)?;
        self.coerce(V::A(boxed), &Type::Any, ty)
    }

    /// Returns the receiver register for `super.method(...)` inside either a method/init or a
    /// nested closure capturing `self`.
    pub(super) fn resolve_self_reg(&mut self, span: Span) -> CResult<u16> {
        if let Body::Closure(cid) = self.body {
            let Some(cap_idx) = self.ck.closures.get(cid.idx()).and_then(|c| c.super_self_capture) else {
                return internal(span, "missing captured `self` for `super` inside closure");
            };
            return self.read_capture_boxed(cap_idx, false);
        }
        self.home_v(0)?.reg(span)
    }

    /// Constructs a callable value for closure `cid` (`TAG_FUNC` when capture-free, otherwise a
    /// rooted `HeapObj::Closure` populated slot-by-slot).
    pub(super) fn emit_build_closure(&mut self, cid: ClosureId) -> CResult<u16> {
        let Some(info) = self.ck.closures.get(cid.idx()) else {
            return internal(self.span, format!("unknown closure {}", cid.0));
        };
        let Some(&tid) = self.link.closure_targets.get(&cid) else {
            return internal(info.span, format!("missing dynamic target for closure {}", cid.0));
        };
        if info.captures.is_empty() {
            let d = self.any()?;
            self.b.const_i64(d, abi::box_func(tid.0, crate::num::u16_of(info.params.len())).cast_signed());
            return Ok(d);
        }
        let ncap = info.captures.len();
        self.loc(info.span);
        let clo = self.host_any("closure_new", &[HArg::I32(crate::num::i32_of(tid.0)), HArg::I32(crate::num::i32_of(ncap))])?;
        let captures = info.captures.clone();
        for (i, cap) in captures.iter().enumerate() {
            let m = self.mark();
            let val = match cap.parent_capture {
                Some(parent_idx) => self.read_capture_slot(parent_idx)?,
                None => {
                    if cap.by_cell {
                        self.home_any_reg(cap.origin_slot, info.span)?
                    } else {
                        let hv = self.home_v(cap.origin_slot)?;
                        self.box_v(hv, &cap.ty)?
                    }
                }
            };
            self.host("closure_set", &[HArg::R(clo), HArg::I32(crate::num::i32_of(i)), HArg::R(val)])?;
            self.release(m);
        }
        Ok(clo)
    }

    /// Lowers a nested named `func` declaration inside a function, method, closure or block.
    ///
    /// Recursive local functions reserve a `null`-filled cell before building the closure so the
    /// closure captures the cell, which is then filled via `cell_set`.
    pub(super) fn gen_local_func_stmt(&mut self, d: &FuncDecl) -> CResult<()> {
        let Some(Symbol::Local(slot)) = self.ck.symbol(d.name.id) else {
            return Ok(());
        };
        let slot = *slot;
        let (in_cell, local_func) = {
            let li = self.local_info(slot)?;
            (li.in_cell, li.local_func)
        };
        let Some(cid) = local_func else {
            return internal(d.name.span, "nested `func` without a closure id");
        };
        let dst = self.home_any_reg(slot, d.name.span)?;
        if in_cell {
            let null_r = self.boxed_const(&ConstValue::Null)?;
            let cell = self.host_any("cell_new", &[HArg::R(null_r)])?;
            self.b.mov(dst, cell);
            let clo = self.emit_build_closure(cid)?;
            self.host("cell_set", &[HArg::R(dst), HArg::R(clo)])?;
        } else {
            let clo = self.emit_build_closure(cid)?;
            self.b.mov(dst, clo);
        }
        self.debug_declare_local(slot);
        Ok(())
    }

    /// Lowers a direct call to an immutable nested named `func` (supporting defaults and keywords).
    pub(super) fn gen_local_func_call(&mut self, e: &Expr, callee: &Expr, cid: ClosureId, args: &[AstArg]) -> CResult<V> {
        let Some(info) = self.ck.closures.get(cid.idx()) else {
            return internal(e.span, "unknown local function closure");
        };
        let Some(&pos) = self.link.closure_pos.get(&cid) else {
            return internal(e.span, "missing local function position");
        };
        let env = if info.captures.is_empty() {
            None
        } else {
            Some(match self.ck.symbol(callee.id) {
                Some(Symbol::Local(slot)) => {
                    if self.local_info(*slot)?.in_cell {
                        self.read_local_cell_boxed(*slot)?
                    } else {
                        self.home_any_reg(*slot, callee.span)?
                    }
                }
                Some(Symbol::Capture { closure, index, by_cell }) => {
                    if matches!(self.body, Body::Closure(cur) if cur == *closure && *closure == cid)
                        && let Some(env_r) = self.env_reg()
                    {
                        env_r
                    } else {
                        self.read_capture_boxed(*index, *by_cell)?
                    }
                }
                _ => return internal(callee.span, "unresolved local function callee"),
            })
        };
        let arg_regs = self.mapped_args(e, args, &info.params)?;
        let mut full = Vec::with_capacity(arg_regs.len().saturating_add(usize::from(env.is_some())));
        if let Some(env_r) = env {
            full.push(env_r);
        }
        full.extend_from_slice(&arg_regs);
        self.loc(e.span);
        let d = self.call_func(pos, &full)?;
        self.coerce(V::A(d), &Type::Any, &info.ret)
    }

    /// Generates the body of `Body::Closure(cid)`.
    pub(super) fn gen_closure(&mut self, cid: ClosureId) -> CResult<()> {
        let Some(info) = self.ck.closures.get(cid.idx()) else {
            return internal(self.span, format!("unknown closure {}", cid.0));
        };
        if info.expr_body {
            if let Some(first) = info.body.stmts.first()
                && let StmtKind::Expr(e) = &first.kind
            {
                self.loc(e.span);
                let ds = self.debug_stmt_enter(first);
                let r = if info.ret_declared && info.ret != Type::Any {
                    self.gen_boxed(e, &info.ret)?
                } else {
                    let et = self.ck.ty(e.id).clone();
                    let v = self.lower(e)?;
                    if v == V::Void { self.boxed_const(&ConstValue::Null)? } else { self.box_v(v, &et)? }
                };
                self.debug_stmt_leave(ds);
                self.b.ret(r);
                return Ok(());
            }
        } else {
            for s in &info.body.stmts {
                self.gen_stmt(s)?;
            }
        }
        let n = self.any()?;
        self.b.const_i64(n, abi::NULL.cast_signed());
        self.b.ret(n);
        Ok(())
    }

    /// Invokes the embedded prelude helper `__buke_list_sort(recv, key)` and returns boxed `null`.
    pub(super) fn emit_list_sort(&mut self, recv: u16, key_reg: u16, span: Span) -> CResult<u16> {
        let Some(sort_pos) = self.link.prelude_sort_pos else {
            return internal(span, "missing prelude sort helper position");
        };
        self.loc(span);
        let _ = self.call_func(sort_pos, &[recv, key_reg])?;
        self.boxed_const(&ConstValue::Null)
    }
}
