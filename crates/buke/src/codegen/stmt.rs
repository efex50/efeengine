//! Statement lowering.

use super::*;
use crate::abi;
use crate::check::Symbol;

impl FnGen<'_, '_, '_, '_> {
    pub fn gen_block(&mut self, b: &Block) -> CResult<()> {
        self.debug_scope_enter();
        let mut r = Ok(());
        for s in &b.stmts {
            if let Err(e) = self.gen_stmt(s) {
                r = Err(e);
                break;
            }
        }
        self.debug_scope_leave();
        r
    }

    pub fn gen_stmt(&mut self, s: &Stmt) -> CResult<()> {
        self.loc(s.span);
        let ds = self.debug_stmt_enter(s);
        let m = self.mark();
        let r = self.gen_stmt_inner(s);
        self.release(m);
        self.debug_stmt_leave(ds);
        r
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    fn gen_stmt_inner(&mut self, s: &Stmt) -> CResult<()> {
        let ck = self.ck;
        match &s.kind {
            StmtKind::Var { name, init, .. } => self.gen_var(name, init.as_ref()),
            StmtKind::Const { name, init, .. } => self.gen_var(name, Some(init)),
            StmtKind::Assign { target, op, value } => self.gen_assign(target, *op, value),
            StmtKind::Return(e) => {
                let rt = self.ret_ty.clone();
                let r = match e {
                    Some(e) => self.gen_boxed(e, &rt)?,
                    None => self.boxed_const(&ConstValue::Null)?,
                };
                self.b.ret(r);
                Ok(())
            }
            StmtKind::Await(e) => self.gen_await(e),
            StmtKind::Break => match self.loops.last() {
                Some((brk, _)) => {
                    let l = *brk;
                    self.b.jmp(l);
                    Ok(())
                }
                None => internal(s.span, "`break` outside of a loop"),
            },
            StmtKind::Continue => match self.loops.last() {
                Some((_, cont)) => {
                    let l = *cont;
                    self.b.jmp(l);
                    Ok(())
                }
                None => internal(s.span, "`continue` outside of a loop"),
            },
            StmtKind::Pass | StmtKind::Import { .. } | StmtKind::FromImport { .. } | StmtKind::Class(_) => Ok(()),
            StmtKind::Func(d) => self.gen_local_func_stmt(d),
            StmtKind::Expr(e) => {
                self.lower(e)?;
                Ok(())
            }
            StmtKind::If { arms, else_body } => {
                let end = self.b.new_label();
                for (cond, body) in arms {
                    let next = self.b.new_label();
                    self.jump_if(cond, next, false)?;
                    self.gen_block(body)?;
                    self.b.jmp(end);
                    self.b.bind(next);
                }
                if let Some(b) = else_body {
                    self.gen_block(b)?;
                }
                self.b.bind(end);
                Ok(())
            }
            StmtKind::While { cond, body } => {
                let top = self.b.new_label();
                let end = self.b.new_label();
                self.b.bind(top);
                self.jump_if(cond, end, false)?;
                self.loops.push((end, top));
                let r = self.gen_block(body);
                self.loops.pop();
                r?;
                self.b.jmp(top);
                self.b.bind(end);
                Ok(())
            }
            StmtKind::ForRange { var, start, end, body } => {
                let Some(Symbol::Local(slot)) = ck.symbol(var.id) else {
                    return internal(s.span, "loop variable without a local");
                };
                let slot = *slot;
                let sv = self.gen_as(start, &Type::Int)?.reg(s.span)?;
                let ev = self.gen_as(end, &Type::Int)?.reg(s.span)?;
                let ctr = self.raw()?;
                self.b.mov(ctr, sv);
                let lim = self.raw()?;
                self.b.mov(lim, ev);
                let top = self.b.new_label();
                let cont = self.b.new_label();
                let exit = self.b.new_label();
                self.b.bind(top);
                let done = self.bin(Op::I64GeS, ctr, lim)?;
                self.b.br_if(done, exit);
                self.init_local_home(slot, V::I(ctr), &Type::Int)?;
                self.debug_scope_enter();
                self.debug_declare_local(slot);
                self.loops.push((exit, cont));
                let r = self.gen_block(body);
                self.loops.pop();
                self.debug_scope_leave();
                r?;
                self.b.bind(cont);
                let one = self.c64(1)?;
                self.b.op3(Op::I64Add, ctr, ctr, one);
                self.b.jmp(top);
                self.b.bind(exit);
                Ok(())
            }
            StmtKind::ForIn { var, var2, iter, body } => {
                let Some(Symbol::Local(slot)) = ck.symbol(var.id) else {
                    return internal(s.span, "loop variable without a local");
                };
                let slot = *slot;
                if let ExprKind::Call { callee, .. } = &iter.kind
                    && matches!(ck.symbol(callee.id), Some(Symbol::EngineFn { namespace, name }) if namespace == "engine.events" && name == "read")
                {
                    return self.gen_events_loop(s, slot, iter, body);
                }
                let slot2 = match var2 {
                    Some(v2) => match ck.symbol(v2.id) {
                        Some(Symbol::Local(s2)) => Some(*s2),
                        _ => return internal(s.span, "loop variable without a local"),
                    },
                    None => None,
                };
                let it = ck.ty(iter.id).clone();
                let elem = match &it {
                    Type::List(t) => (**t).clone(),
                    Type::Dict(k, _) => (**k).clone(),
                    Type::Str => Type::Str,
                    Type::Bytes => Type::Int,
                    _ => Type::Any,
                };
                let val_ty = match &it {
                    Type::Dict(_, v) => (**v).clone(),
                    _ => Type::Any,
                };
                let o = self.lower(iter)?.reg(s.span)?;
                // iterate the original object even if the variable is reassigned in the body
                let obj = self.any()?;
                self.b.mov(obj, o);
                let idx = self.raw()?;
                self.b.const_i64(idx, 0);
                let (len_fn, at_fn) = if matches!(it, Type::List(_)) { ("list_len", "list_get") } else { ("iter_len", "iter_at") };
                let top = self.b.new_label();
                let cont = self.b.new_label();
                let exit = self.b.new_label();
                self.b.bind(top);
                self.loc(iter.span);
                let n = self.host_raw(len_fn, &[HArg::R(obj)])?;
                let done = self.bin(Op::I64GeS, idx, n)?;
                self.b.br_if(done, exit);
                if let Some(slot2) = slot2 {
                    // `for k, v in dict`: both from the entry at this insertion position
                    let w = self.host("dict_iter_at", &[HArg::R(obj), HArg::R(idx)])?;
                    let (kr, vr) = (self.any()?, self.any()?);
                    self.b.mov(kr, w.saturating_add(1));
                    self.b.mov(vr, w.saturating_add(2));
                    let k = self.coerce(V::A(kr), &Type::Any, &elem)?;
                    self.init_local_home(slot, k, &elem)?;
                    let v = self.coerce(V::A(vr), &Type::Any, &val_ty)?;
                    self.init_local_home(slot2, v, &val_ty)?;
                } else {
                    let x = self.host_any(at_fn, &[HArg::R(obj), HArg::R(idx)])?;
                    let v = self.coerce(V::A(x), &Type::Any, &elem)?;
                    self.init_local_home(slot, v, &elem)?;
                }
                self.debug_scope_enter();
                self.debug_declare_local(slot);
                if let Some(slot2) = slot2 {
                    self.debug_declare_local(slot2);
                }
                self.loops.push((exit, cont));
                let r = self.gen_block(body);
                self.loops.pop();
                self.debug_scope_leave();
                r?;
                self.b.bind(cont);
                let one = self.c64(1)?;
                self.b.op3(Op::I64Add, idx, idx, one);
                self.b.jmp(top);
                self.b.bind(exit);
                Ok(())
            }
            StmtKind::Match { scrutinee, arms } => {
                let st = ck.ty(scrutinee.id).clone();
                let sv = self.lower(scrutinee)?;
                let end = self.b.new_label();
                let labels: Vec<Label> = arms.iter().map(|_| self.b.new_label()).collect();
                for (arm, l) in arms.iter().zip(&labels) {
                    for p in &arm.patterns {
                        self.loc(p.span);
                        if p.kind == PatKind::Wildcard {
                            self.b.jmp(*l);
                        } else {
                            let c = self.pattern_test(sv, &st, p)?;
                            self.b.br_if(c, *l);
                        }
                    }
                }
                self.b.jmp(end);
                for (arm, l) in arms.iter().zip(&labels) {
                    self.b.bind(*l);
                    self.gen_block(&arm.body)?;
                    self.b.jmp(end);
                }
                self.b.bind(end);
                Ok(())
            }
        }
    }

    /// A raw i32 that is 1 when the scrutinee equals the literal pattern.
    fn pattern_test(&mut self, sv: V, st: &Type, p: &Pattern) -> CResult<u16> {
        let sp = p.span;
        match (&p.kind, st) {
            (PatKind::Int(i), Type::Int) => {
                let c = self.c64(*i)?;
                self.bin(Op::I64Eq, sv.reg(sp)?, c)
            }
            (PatKind::Int(i), Type::Float) => {
                let c = self.cf64(crate::num::f64_of_int(*i))?;
                self.bin(Op::F64Eq, sv.reg(sp)?, c)
            }
            (PatKind::Float(f), Type::Float) => {
                let c = self.cf64(*f)?;
                self.bin(Op::F64Eq, sv.reg(sp)?, c)
            }
            (PatKind::Float(f), Type::Int) => {
                let x = self.un(Op::F64ConvertI64S, sv.reg(sp)?)?;
                let c = self.cf64(*f)?;
                self.bin(Op::F64Eq, x, c)
            }
            (PatKind::Bool(b), Type::Bool) => {
                let c = self.c32(i32::from(*b))?;
                self.bin(Op::I32Eq, sv.reg(sp)?, c)
            }
            (PatKind::Null, _) => {
                let a = self.box_v(sv, st)?;
                let n = self.c64(abi::NULL.cast_signed())?;
                self.bin(Op::I64Eq, a, n)
            }
            (kind, _) => {
                let c = match kind {
                    PatKind::Int(i) => ConstValue::Int(*i),
                    PatKind::Float(f) => ConstValue::Float(*f),
                    PatKind::Str(s) => ConstValue::Str(s.clone()),
                    PatKind::Bool(b) => ConstValue::Bool(*b),
                    PatKind::Null | PatKind::Wildcard => ConstValue::Null,
                };
                let a = self.box_v(sv, st)?;
                let b = self.boxed_const(&c)?;
                self.host_raw("eq", &[HArg::R(a), HArg::R(b)])
            }
        }
    }

    // ---- conditions ----------------------------------------------------------------------

    /// Jumps to `target` when the truthiness of `e` equals `when`; falls through otherwise.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    pub fn jump_if(&mut self, e: &Expr, target: Label, when: bool) -> CResult<()> {
        let ck = self.ck;
        if let Some(c) = ck.const_value(e.id) {
            if c.truthy() == when {
                self.b.jmp(target);
            }
            return Ok(());
        }
        match &e.kind {
            ExprKind::Unary(UnOp::Not, inner) => return self.jump_if(inner, target, !when),
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => {
                let is_and = *op == BinOp::And;
                if is_and == when {
                    let skip = self.b.new_label();
                    self.jump_if(l, skip, !when)?;
                    self.jump_if(r, target, when)?;
                    self.b.bind(skip);
                } else {
                    // and/false or or/true: either operand decides
                    self.jump_if(l, target, when)?;
                    self.jump_if(r, target, when)?;
                }
                return Ok(());
            }
            _ => {}
        }
        let t = ck.ty(e.id).clone();
        let v = self.lower(e)?;
        let tr = self.truth_v(v, &t)?;
        if when {
            self.b.br_if(tr, target);
        } else {
            self.b.br_ifz(tr, target);
        }
        Ok(())
    }

    // ---- variables ---------------------------------------------------------------------------

    /// Moves `v` (already of static type `ty`) into the home of local `slot`.
    pub fn store_home(&mut self, slot: u32, v: V, _ty: &Type) -> CResult<()> {
        let Some(h) = self.homes.get(crate::num::usize_of(slot)).copied() else {
            return internal(self.span, "local without a register");
        };
        match (h, v) {
            (Home::Any(d) | Home::Raw(d), V::A(r) | V::I(r) | V::F(r) | V::B(r)) => {
                if d != r {
                    self.b.mov(d, r);
                }
                Ok(())
            }
            (Home::Vec2(dx, dy), V::W(sx, sy)) => {
                // copy through temporaries: `v = Vec2(v.y, v.x)` must not read a clobbered half
                let tx = self.raw()?;
                self.b.mov(tx, sx);
                let ty = self.raw()?;
                self.b.mov(ty, sy);
                self.b.mov(dx, tx);
                self.b.mov(dy, ty);
                Ok(())
            }
            (Home::Multi(db, n), V::M(sb, _)) => {
                if db != sb {
                    for i in 0..u16::from(n) {
                        self.b.mov(db.saturating_add(i), sb.saturating_add(i));
                    }
                }
                Ok(())
            }
            (Home::Struct(db, n, df), V::S(sb, sf)) => {
                if db != sb {
                    for i in 0..n {
                        self.b.mov(db.saturating_add(i), sb.saturating_add(i));
                    }
                }
                match (df != NOFLAG, sf != NOFLAG) {
                    (true, true) => {
                        if df != sf {
                            self.b.mov(df, sf);
                        }
                    }
                    (true, false) => self.b.const_i32(df, 1),
                    (false, true) => return internal(self.span, "an optional struct does not fit a struct variable"),
                    (false, false) => {}
                }
                Ok(())
            }
            _ => internal(self.span, "value does not fit the variable"),
        }
    }

    pub(super) fn zero_value(&mut self, ty: &Type) -> CResult<V> {
        Ok(match ty {
            Type::Int | Type::Entity => V::I(self.c64(0)?),
            Type::Float => V::F(self.cf64(0.0)?),
            Type::Bool => V::B(self.c32(0)?),
            Type::Str => V::A(self.str_const("")?),
            Type::Bytes => V::A(self.host_any("bytes_new", &[HArg::I64(0)])?),
            Type::List(_) => V::A(self.host_any("list_new", &[HArg::I64(0)])?),
            Type::Dict(..) => V::A(self.host_any("dict_new", &[HArg::I64(0)])?),
            Type::Vec2 => {
                let x = self.cf64(0.0)?;
                let y = self.cf64(0.0)?;
                V::W(x, y)
            }
            Type::VecN(n) => {
                let base = self.raw_n(crate::num::usize_of(*n))?;
                for i in 0..u16::from(*n) {
                    self.b.const_f64(base.saturating_add(i), 0.0);
                }
                V::M(base, *n)
            }
            Type::Struct(n) => self.zero_struct(n, None)?,
            Type::OptStruct(n) => self.zero_struct(n, Some(false))?,
            Type::Any | Type::Null | Type::Void | Type::Class(_) | Type::Callable => V::A(self.boxed_const(&ConstValue::Null)?),
        })
    }

    fn gen_var(&mut self, name: &Ident, init: Option<&Expr>) -> CResult<()> {
        let ck = self.ck;
        match ck.symbol(name.id) {
            // a folded constant has no storage
            Some(Symbol::Const(_)) => Ok(()),
            Some(Symbol::Local(slot)) => {
                let slot = *slot;
                let ty = ck.ty(name.id).clone();
                let v = match init {
                    Some(e) => self.gen_as(e, &ty)?,
                    None => self.zero_value(&ty)?,
                };
                self.init_local_home(slot, v, &ty)?;
                self.debug_declare_local(slot);
                Ok(())
            }
            Some(Symbol::Global(g)) => {
                let g = *g;
                let ty = ck.globals.get(crate::num::usize_of(g)).map_or(Type::Any, |gi| gi.ty.clone());
                let v = match init {
                    Some(e) => self.gen_as(e, &ty)?,
                    None => self.zero_value(&ty)?,
                };
                self.store_global(g, v, &ty)
            }
            Some(Symbol::Session(n)) => {
                let ty = ck.ty(name.id).clone();
                let b = match init {
                    Some(e) => self.gen_boxed(e, &ty)?,
                    None => self.boxed_const(&ConstValue::Null)?,
                };
                self.store_session(n, b)
            }
            _ => internal(name.span, "declaration without a resolved name"),
        }
    }

    pub(super) fn store_global(&mut self, g: u32, v: V, ty: &Type) -> CResult<()> {
        let r = if ty.is_value() { self.box_v(v, ty)? } else { v.reg(self.span)? };
        self.b.global_set(g, r);
        Ok(())
    }

    pub(super) fn store_session(&mut self, name: &str, boxed: u16) -> CResult<()> {
        let m = self.mark();
        let (s, k) = self.session_regs(name)?;
        self.host("dict_set", &[HArg::R(s), HArg::R(k), HArg::R(boxed)])?;
        self.release(m);
        Ok(())
    }

    /// Static type of a generated value (for converting the result of an arithmetic operation).
    pub(super) fn v_ty(v: V, hint: &Type) -> Type {
        match v {
            V::I(_) => Type::Int,
            V::F(_) => Type::Float,
            V::B(_) => Type::Bool,
            V::W(..) => Type::Vec2,
            V::M(_, n) => Type::VecN(n),
            V::S(..) => hint.clone(),
            V::A(_) => {
                if matches!(hint, Type::Str | Type::Bytes | Type::List(_) | Type::Dict(..)) {
                    hint.clone()
                } else {
                    Type::Any
                }
            }
            V::Void => Type::Void,
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    fn gen_assign(&mut self, target: &Expr, op: AssignOp, value: &Expr) -> CResult<()> {
        let ck = self.ck;
        let tt = ck.ty(target.id).clone();
        match &target.kind {
            ExprKind::Name(_) => {
                // Capture the cell handle before evaluating RHS on compound assignment so writes
                // always hit the binding's cell even if the RHS runs arbitrary code.
                let cap_cell = match ck.symbol(target.id) {
                    Some(Symbol::Capture { index, by_cell: true, .. }) => Some(self.read_capture_slot(*index)?),
                    _ => None,
                };
                let new = match op.binop() {
                    None => self.gen_as(value, &tt)?,
                    Some(bop) => {
                        let cur = match (cap_cell, ck.symbol(target.id)) {
                            (Some(cell_r), _) => {
                                let boxed = self.host_any("cell_get", &[HArg::R(cell_r)])?;
                                self.coerce(V::A(boxed), &Type::Any, &tt)?
                            }
                            (None, Some(Symbol::Local(slot))) => self.home_v(*slot)?,
                            (None, Some(Symbol::Global(g))) => self.global_get(*g)?,
                            (None, Some(Symbol::Session(n))) => self.session_get(n)?,
                            _ => return internal(target.span, "assignment to an unresolved name"),
                        };
                        let vt = ck.ty(value.id).clone();
                        let rv = self.lower(value)?;
                        let ct = Self::v_ty(cur, &tt);
                        let res_hint = if matches!(tt, Type::Str | Type::List(_)) { tt.clone() } else { Type::Any };
                        let nv = self.arith(bop, cur, &ct, rv, &vt, &res_hint, target.span)?;
                        let nt = Self::v_ty(nv, &tt);
                        self.coerce(nv, &nt, &tt)?
                    }
                };
                match (cap_cell, ck.symbol(target.id)) {
                    (Some(cell_r), _) => {
                        let b = self.box_v(new, &tt)?;
                        self.host("cell_set", &[HArg::R(cell_r), HArg::R(b)])?;
                        Ok(())
                    }
                    (None, Some(Symbol::Local(slot))) => self.assign_local_home(*slot, new, &tt),
                    (None, Some(Symbol::Global(g))) => self.store_global(*g, new, &tt),
                    (None, Some(Symbol::Session(n))) => {
                        let b = self.box_v(new, &tt)?;
                        self.store_session(n, b)
                    }
                    _ => internal(target.span, "assignment to an unresolved name"),
                }
            }
            ExprKind::Index(obj, idx) => {
                let ot = ck.ty(obj.id).clone();
                let o = self.lower(obj)?.reg(target.span)?;
                let is_list = matches!(ot, Type::List(_)) || matches!(ot, Type::Class(cid) if ck.classes.is_script(cid));
                let key = match &ot {
                    Type::List(_) => self.gen_as(idx, &Type::Int)?.reg(target.span)?,
                    Type::Class(cid) if ck.classes.is_script(*cid) => self.gen_as(idx, &Type::Int)?.reg(target.span)?,
                    Type::Dict(k, _) => self.gen_boxed(idx, k)?,
                    _ => self.gen_boxed(idx, &Type::Any)?,
                };
                let new = match op.binop() {
                    None => self.gen_as(value, &tt)?,
                    Some(bop) => {
                        self.loc(target.span);
                        let x = if is_list {
                            self.host_any("list_get", &[HArg::R(o), HArg::R(key)])?
                        } else {
                            self.host_any("get_item", &[HArg::R(o), HArg::R(key)])?
                        };
                        let cur = self.coerce(V::A(x), &Type::Any, &tt)?;
                        let vt = ck.ty(value.id).clone();
                        let rv = self.lower(value)?;
                        let res_hint = if matches!(tt, Type::Str | Type::List(_)) { tt.clone() } else { Type::Any };
                        let nv = self.arith(bop, cur, &tt, rv, &vt, &res_hint, target.span)?;
                        let nt = Self::v_ty(nv, &tt);
                        self.coerce(nv, &nt, &tt)?
                    }
                };
                let b = self.box_v(new, &tt)?;
                self.loc(target.span);
                if is_list {
                    self.host("list_set", &[HArg::R(o), HArg::R(key), HArg::R(b)])?;
                } else {
                    self.host("set_item", &[HArg::R(o), HArg::R(key), HArg::R(b)])?;
                }
                Ok(())
            }
            ExprKind::Attr(..) => {
                if !self.is_raw_local_attr_chain(target) {
                    return self.gen_place_assign(target, op, value, &tt);
                }
                // a field of a local struct or vector: the place is the element registers
                let place = self.lower(target)?;
                let new = match op.binop() {
                    None => self.gen_as(value, &tt)?,
                    Some(bop) => {
                        let vt = ck.ty(value.id).clone();
                        let rv = self.lower(value)?;
                        let ct = Self::v_ty(place, &tt);
                        let nv = self.arith(bop, place, &ct, rv, &vt, &Type::Any, target.span)?;
                        let nt = Self::v_ty(nv, &tt);
                        self.coerce(nv, &nt, &tt)?
                    }
                };
                self.span = target.span;
                self.store_place(place, new)
            }
            _ => internal(target.span, "invalid assignment target"),
        }
    }
}
