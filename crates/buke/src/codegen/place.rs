//! Writable `Place` lowering for boxed values and dynamic (`Any`) attribute chains (design 3.2).
//!
//! Nested value assignments evaluate receivers and indices once, save intermediate boxed values in
//! rooted `Any` registers, evaluate the right-hand side once (preserving source order for compound
//! assignments), rebuild immutable parents from the leaf outward with `buke.with_attr`, and finish
//! with one write to the root storage location. Raw scalar-replaced locals keep their fast path in
//! `stmt.rs`. `Cell` and class `Field` variants arrive with P7/P8.

use super::*;
use crate::abi;
use crate::check::Symbol;
use crate::metadata::SymbolId;

/// Root storage or field projection of a writeback assignment chain.
enum Place<'e> {
    Local(u32),
    Global(u32),
    Session(String),
    Item {
        collection: &'e Expr,
        key: &'e Expr,
        col_ty: Type,
    },
    /// A dynamic temporary expression; traps at runtime if writeback is needed.
    TempAny(&'e Expr),
    ValueField {
        parent: Box<Place<'e>>,
        field: SymbolId,
        parent_ty: Type,
    },
}

/// Evaluated root storage handle kept alive across intermediate reads, RHS and writeback.
#[derive(Clone, Copy)]
enum RootHandle {
    Local(u16),
    Global(u32),
    Session(u16, u16),
    Item { col: u16, key: u16, is_list: bool },
    TempAny,
}

impl FnGen<'_, '_, '_> {
    /// True when `target` is an attribute chain rooted at a raw scalar-replaced local
    /// (`Vec2`, `Vec3`/`Vec4`, `Struct`, `OptStruct`), which keeps its direct register path.
    pub(super) fn is_raw_local_attr_chain(&self, target: &Expr) -> bool {
        let mut cur = target;
        while let ExprKind::Attr(o, _) = &cur.kind {
            cur = o;
        }
        let ExprKind::Name(_) = &cur.kind else { return false };
        let Some(Symbol::Local(slot)) = self.ck.symbol(cur.id) else { return false };
        matches!(self.homes.get(crate::num::usize_of(*slot)), Some(Home::Vec2(..) | Home::Multi(..) | Home::Struct(..)))
    }

    /// Lowers an assignment to a boxed-value or dynamic attribute chain using [`Place`].
    pub(super) fn gen_place_assign(&mut self, target: &Expr, op: AssignOp, value: &Expr, leaf_ty: &Type) -> CResult<()> {
        let ck = self.ck;
        // Collect fields from leaf to root, then fold iteratively from root to leaf.
        let mut fields: Vec<(&Ident, Type)> = Vec::new();
        let mut cur = target;
        while let ExprKind::Attr(obj, field) = &cur.kind {
            fields.push((field, ck.ty(obj.id).clone()));
            cur = obj;
        }
        let root_place = match &cur.kind {
            ExprKind::Name(_) => match ck.symbol(cur.id) {
                Some(Symbol::Local(slot)) => Place::Local(*slot),
                Some(Symbol::Global(g)) => Place::Global(*g),
                Some(Symbol::Session(name)) => Place::Session(name.clone()),
                _ => return internal(cur.span, "assignment to an unresolved name"),
            },
            ExprKind::Index(col, key) => Place::Item { collection: col, key, col_ty: ck.ty(col.id).clone() },
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::FStr(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::List(_)
            | ExprKind::Dict(_)
            | ExprKind::Unary(..)
            | ExprKind::Binary(..)
            | ExprKind::Call { .. }
            | ExprKind::Attr(..)
            | ExprKind::Super
            | ExprKind::TypeTest { .. }
            | ExprKind::Error => Place::TempAny(cur),
        };
        let mut place = root_place;
        for (field, parent_ty) in fields.into_iter().rev() {
            let sym = self.sh.intern_symbol(&field.name);
            place = Place::ValueField { parent: Box::new(place), field: sym, parent_ty };
        }

        // Unwrap iteratively into root + root-to-leaf field chain (no unbounded recursion).
        let mut chain: Vec<(SymbolId, Type)> = Vec::new();
        let mut node = place;
        while let Place::ValueField { parent, field, parent_ty } = node {
            chain.push((field, parent_ty));
            node = *parent;
        }
        chain.reverse();

        let (root_handle, mut cur_val) = self.eval_place_root(node, target.span)?;
        let is_compound = op.binop().is_some();
        let mut parents: Vec<(u16, SymbolId)> = Vec::with_capacity(chain.len());
        let last_idx = chain.len().saturating_sub(1);
        for (i, (sym, parent_ty)) in chain.into_iter().enumerate() {
            if matches!(parent_ty, Type::OptStruct(_)) {
                self.loc(target.span);
                self.check_boxed_present(cur_val)?;
            }
            parents.push((cur_val, sym));
            if i < last_idx || is_compound {
                self.loc(target.span);
                cur_val = self.host_any("get_attr", &[HArg::R(cur_val), HArg::I32(crate::num::i32_of(sym.0))])?;
            }
        }

        // Evaluate the RHS exactly once after all receivers, indices and old values are saved.
        let mut new_val = match op.binop() {
            None => self.gen_boxed(value, leaf_ty)?,
            Some(bop) => {
                let old = self.coerce(V::A(cur_val), &Type::Any, leaf_ty)?;
                let vt = ck.ty(value.id).clone();
                let rv = self.lower(value)?;
                let res_hint = if matches!(leaf_ty, Type::Str | Type::List(_)) { leaf_ty.clone() } else { Type::Any };
                let nv = self.arith(bop, old, leaf_ty, rv, &vt, &res_hint, target.span)?;
                let nt = Self::v_ty(nv, leaf_ty);
                let coerced = self.coerce(nv, &nt, leaf_ty)?;
                self.box_v(coerced, leaf_ty)?
            }
        };

        // Rebuild immutable value parents from the leaf outward.
        self.loc(target.span);
        for (parent_reg, sym) in parents.into_iter().rev() {
            new_val = self.host_any("with_attr", &[HArg::R(parent_reg), HArg::I32(crate::num::i32_of(sym.0)), HArg::R(new_val)])?;
        }
        self.store_place_root(root_handle, new_val)
    }

    fn eval_place_root(&mut self, root: Place<'_>, span: Span) -> CResult<(RootHandle, u16)> {
        match root {
            Place::Local(slot) => match self.homes.get(crate::num::usize_of(slot)).copied() {
                Some(Home::Any(r)) => Ok((RootHandle::Local(r), r)),
                _ => internal(span, "expected an Any local for value writeback"),
            },
            Place::Global(g) => {
                let r = self.global_get_any(g)?;
                Ok((RootHandle::Global(g), r))
            }
            Place::Session(name) => {
                let (s, k) = self.session_regs(&name)?;
                self.session_check(s, k)?;
                let r = self.host_any("get_item", &[HArg::R(s), HArg::R(k)])?;
                Ok((RootHandle::Session(s, k), r))
            }
            Place::Item { collection, key, col_ty } => {
                let col = self.lower(collection)?.reg(collection.span)?;
                let is_list = matches!(col_ty, Type::List(_));
                let k = match &col_ty {
                    Type::List(_) => self.gen_as(key, &Type::Int)?.reg(key.span)?,
                    Type::Dict(kt, _) => {
                        let kt = (**kt).clone();
                        self.gen_boxed(key, &kt)?
                    }
                    Type::Any
                    | Type::Null
                    | Type::Void
                    | Type::Int
                    | Type::Float
                    | Type::Bool
                    | Type::Str
                    | Type::Bytes
                    | Type::Entity
                    | Type::Vec2
                    | Type::VecN(_)
                    | Type::Struct(_)
                    | Type::OptStruct(_)
                    | Type::Class(_) => self.gen_boxed(key, &Type::Any)?,
                };
                self.loc(span);
                let r = if is_list {
                    self.host_any("list_get", &[HArg::R(col), HArg::R(k)])?
                } else {
                    self.host_any("get_item", &[HArg::R(col), HArg::R(k)])?
                };
                Ok((RootHandle::Item { col, key: k, is_list }, r))
            }
            Place::TempAny(expr) => {
                let r = self.gen_boxed(expr, &Type::Any)?;
                Ok((RootHandle::TempAny, r))
            }
            Place::ValueField { .. } => internal(span, "nested ValueField left after unwrapping"),
        }
    }

    fn store_place_root(&mut self, root: RootHandle, val: u16) -> CResult<()> {
        match root {
            RootHandle::Local(r) => {
                if r != val {
                    self.b.mov(r, val);
                }
                Ok(())
            }
            RootHandle::Global(g) => {
                self.b.global_set(g, val);
                Ok(())
            }
            RootHandle::Session(s, k) => {
                self.host("dict_set", &[HArg::R(s), HArg::R(k), HArg::R(val)])?;
                Ok(())
            }
            RootHandle::Item { col, key, is_list } => {
                if is_list {
                    self.host("list_set", &[HArg::R(col), HArg::R(key), HArg::R(val)])?;
                } else {
                    self.host("set_item", &[HArg::R(col), HArg::R(key), HArg::R(val)])?;
                }
                Ok(())
            }
            RootHandle::TempAny => {
                // `with_attr` already validated the dynamic target is a value; writeback has no home.
                self.host("trap", &[HArg::I32(abi::TRAP_TEMP_WRITEBACK)])?;
                self.b.unreachable();
                Ok(())
            }
        }
    }

    /// Traps (`TRAP_ABSENT_STRUCT`) if a boxed optional struct register holds `abi::NULL`.
    fn check_boxed_present(&mut self, r: u16) -> CResult<()> {
        let m = self.mark();
        let null_c = self.c64(abi::NULL.cast_signed())?;
        let is_null = self.bin(Op::I64Eq, r, null_c)?;
        let l = self.defer(TrapKind::Code(abi::TRAP_ABSENT_STRUCT), 0, 0);
        self.b.br_if(is_null, l);
        self.release(m);
        Ok(())
    }
}
