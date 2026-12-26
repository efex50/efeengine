//! Plain and `@script` class lowering: descriptors, constructors, initializers, methods, `super`,
//! bound methods, `is T` / `is not T` type tests and class/callable coercions (§4.2–§4.5).

use super::*;
use crate::abi;
use crate::ast::Arg as AstArg;
use crate::check::TypeTestTarget;
use crate::codegen::link::LinkPlan;
use crate::metadata::{ClassDesc, ClassId, ClassKind, FieldDesc, MethodDesc, RuntimeType};

/// Pre-interns all class, field and method names plus value layouts used by typed class fields
/// before probe/real codegen runs so IDs stay identical across both passes.
pub(crate) fn pre_intern_class_meta(sh: &mut Shared<'_>, ck: &Checked, class_base: usize) -> CResult<()> {
    for cls in ck.classes.classes.iter().skip(class_base) {
        sh.intern_symbol(&cls.name);
        for f in &cls.fields {
            sh.intern_symbol(&f.name);
            intern_field_layout(sh, &f.ty, f.span)?;
        }
        for m in &cls.methods {
            sh.intern_symbol(&m.name);
        }
    }
    Ok(())
}

fn intern_field_layout(sh: &mut Shared<'_>, ty: &Type, span: Span) -> CResult<()> {
    match ty {
        Type::Vec2 => {
            sh.intern_layout("Vec2", span)?;
        }
        Type::VecN(n) => {
            sh.intern_layout(&format!("Vec{n}"), span)?;
        }
        Type::Struct(name) | Type::OptStruct(name) => {
            sh.intern_layout(name, span)?;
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
        | Type::List(_)
        | Type::Dict(..)
        | Type::Class(_)
        | Type::Callable => {}
    }
    Ok(())
}

fn runtime_type_of(sh: &mut Shared<'_>, ty: &Type, span: Span) -> CResult<RuntimeType> {
    Ok(match ty {
        Type::Any => RuntimeType::Any,
        Type::Null | Type::Void => RuntimeType::Null,
        Type::Bool => RuntimeType::Bool,
        Type::Int => RuntimeType::Int,
        Type::Float => RuntimeType::Float,
        Type::Str => RuntimeType::Str,
        Type::Bytes => RuntimeType::Bytes,
        Type::Entity => RuntimeType::Entity,
        Type::List(_) => RuntimeType::List,
        Type::Dict(..) => RuntimeType::Dict,
        Type::Callable => RuntimeType::Callable,
        Type::Vec2 => RuntimeType::Value(sh.intern_layout("Vec2", span)?),
        Type::VecN(n) => RuntimeType::Value(sh.intern_layout(&format!("Vec{n}"), span)?),
        Type::Struct(name) => RuntimeType::Value(sh.intern_layout(name, span)?),
        Type::OptStruct(name) => RuntimeType::OptValue(sh.intern_layout(name, span)?),
        Type::Class(cid) => RuntimeType::Class(*cid),
    })
}

/// Emits [`ClassDesc`] records for every class declared in this compile unit (appending after
/// `class_base` for REPL sessions).
pub(crate) fn emit_class_meta(sh: &mut Shared<'_>, ck: &Checked, link: &LinkPlan, class_base: usize) -> CResult<Vec<ClassDesc>> {
    let mut out = Vec::with_capacity(ck.classes.classes.len().saturating_sub(class_base));
    for cls in ck.classes.classes.iter().skip(class_base) {
        let name = sh.intern_symbol(&cls.name);
        let Some(&constructor) = link.class_ctor_targets.get(&cls.id) else {
            return internal(cls.span, format!("missing constructor target for class `{}`", cls.name));
        };
        let mut fields = Vec::with_capacity(cls.fields.len());
        for f in &cls.fields {
            let fname = sh.intern_symbol(&f.name);
            let ty = runtime_type_of(sh, &f.ty, f.span)?;
            fields.push(FieldDesc { name: fname, ty, slot: f.slot });
        }
        let mut methods = Vec::with_capacity(cls.methods.len());
        for m in &cls.methods {
            let mname = sh.intern_symbol(&m.name);
            let Some(&target) = link.class_method_targets.get(&m.target) else {
                return internal(m.span, format!("missing dynamic target for method `{}.{}`", cls.name, m.name));
            };
            methods.push(MethodDesc { name: mname, slot: m.slot, target, declaring_class: m.declaring_class });
        }
        out.push(ClassDesc { name, parent: cls.parent, kind: cls.kind, fields, methods, constructor });
    }
    Ok(out)
}

#[expect(clippy::wildcard_enum_match_arm, reason = "only class declarations match")]
fn class_decl(ck: &Checked, stmt_idx: usize) -> Option<&ClassDecl> {
    match &ck.program.stmts.get(stmt_idx)?.kind {
        StmtKind::Class(c) => Some(c),
        _ => None,
    }
}

impl FnGen<'_, '_, '_, '_> {
    /// Generates `Class$$new`: allocates storage via `new_obj`, runs field initializers (or typed
    /// zero/empty defaults) once base-first in declaration order with fresh mutable defaults, runs
    /// the effective `init` chain if present, and returns the instance handle.
    pub(super) fn gen_class_ctor(&mut self, cid: ClassId) -> CResult<()> {
        let Some(cls) = self.ck.classes.get(cid).cloned() else {
            return internal(self.span, format!("unknown class {}", cid.0));
        };
        self.span = cls.span;
        let nparams = cls.init.as_ref().map_or(0, |i| i.params.len());
        let param_regs: Vec<u16> = (0..nparams).map(|i| self.lay.any_base.saturating_add(crate::num::u16_of(i))).collect();

        let obj = self.host_any("new_obj", &[HArg::I32(crate::num::i32_of(cid.0))])?;
        self.with_perm(abi::EXEC_PERM_NONE, |this| {
            if this.ck.session {
                // Walk base-first and call each class's own `$$fields` helper so inherited REPL
                // classes run prior inputs' field initializers in their original lexical scope.
                let mut chain = Vec::new();
                let mut cur = Some(cid);
                while let Some(c) = cur {
                    chain.push(c);
                    if chain.len() > crate::class::plain::MAX_INHERITANCE_DEPTH.saturating_add(1) {
                        return internal(cls.span, "inheritance depth exceeded while building constructor");
                    }
                    cur = this.ck.classes.get(c).and_then(|rc| rc.parent);
                }
                for anc in chain.into_iter().rev() {
                    let Some(&fpos) = this.link.class_fields_pos.get(&anc) else {
                        return internal(cls.span, format!("missing fields initializer position for class {}", anc.0));
                    };
                    this.call_func(fpos, &[obj])?;
                }
            } else {
                this.init_fields_slice(obj, &cls.fields)?;
            }

            if let Some(init) = &cls.init {
                let Some(&init_pos) = this.link.class_init_pos.get(&init.declaring_class) else {
                    return internal(cls.span, format!("missing init function position for class `{}`", cls.name));
                };
                let mut full = Vec::with_capacity(nparams.saturating_add(1));
                full.push(obj);
                full.extend_from_slice(&param_regs);
                this.call_func(init_pos, &full)?;
            }
            Ok(())
        })?;
        self.b.ret(obj);
        Ok(())
    }

    /// Generates `Class$$fields(self)` initializing only the fields declared directly on `cid`.
    pub(super) fn gen_class_fields_fn(&mut self, cid: ClassId) -> CResult<()> {
        let Some(cls) = self.ck.classes.get(cid).cloned() else {
            return internal(self.span, format!("unknown class {}", cid.0));
        };
        let obj = self.lay.any_base;
        let own_fields: Vec<crate::check::ResolvedField> = cls.fields.into_iter().filter(|f| f.declaring_class == cid).collect();
        self.init_fields_slice(obj, &own_fields)?;
        let n = self.any()?;
        self.b.const_i64(n, abi::NULL.cast_signed());
        self.b.ret(n);
        Ok(())
    }

    fn init_fields_slice(&mut self, obj: u16, fields: &[crate::check::ResolvedField]) -> CResult<()> {
        for f in fields {
            let m = self.mark();
            let init_expr = self
                .ck
                .classes
                .get(f.declaring_class)
                .and_then(|dc| class_decl(self.ck, dc.stmt))
                .and_then(|d| d.fields.get(f.decl_index))
                .and_then(|df| df.init.as_ref());
            let val = match init_expr {
                Some(expr) => {
                    self.loc(expr.span);
                    Some(self.gen_boxed(expr, &f.ty)?)
                }
                None => self.class_field_default(&f.ty, f.span)?,
            };
            if let Some(v) = val {
                self.loc(f.span);
                self.host("set_slot", &[HArg::R(obj), HArg::I32(crate::num::i32_of(f.slot)), HArg::R(v)])?;
            }
            self.release(m);
        }
        Ok(())
    }

    fn class_field_default(&mut self, ty: &Type, span: Span) -> CResult<Option<u16>> {
        self.span = span;
        match ty {
            // `new_obj` already initializes every slot to null; class/callable/opt/Any stay null.
            Type::Any | Type::Null | Type::Void | Type::OptStruct(_) | Type::Class(_) | Type::Callable => Ok(None),
            Type::Int
            | Type::Entity
            | Type::Float
            | Type::Bool
            | Type::Str
            | Type::Bytes
            | Type::List(_)
            | Type::Dict(..)
            | Type::Vec2
            | Type::VecN(_)
            | Type::Struct(_) => {
                let z = self.zero_value(ty)?;
                Ok(Some(self.box_v(z, ty)?))
            }
        }
    }

    /// Generates `Class$init` body (first statement may be `super.init(...)`).
    pub(super) fn gen_class_init(&mut self, cid: ClassId) -> CResult<()> {
        let Some(cls) = self.ck.classes.get(cid) else {
            return internal(self.span, "unknown class in init");
        };
        let Some(init) = cls.init.as_ref().filter(|i| i.has_own_init) else {
            return internal(self.span, "missing own init declaration");
        };
        let Some(decl) = class_decl(self.ck, cls.stmt).and_then(|d| d.methods.get(init.method_index)) else {
            return internal(self.span, "missing init AST");
        };
        self.span = decl.name.span;
        let mut start = 0usize;
        if init.calls_super_init
            && let Some(first) = decl.body.stmts.first()
            && let StmtKind::Expr(e) = &first.kind
            && let ExprKind::Call { args, .. } = &e.kind
        {
            self.gen_super_call(e, args)?;
            start = 1;
        }
        for s in decl.body.stmts.iter().skip(start) {
            self.gen_stmt(s)?;
        }
        let n = self.any()?;
        self.b.const_i64(n, abi::NULL.cast_signed());
        self.b.ret(n);
        Ok(())
    }

    /// Generates `Class$method` body with implicit `self` in local slot 0.
    pub(super) fn gen_class_method(&mut self, cid: ClassId, slot: u32) -> CResult<()> {
        let Some(cls) = self.ck.classes.get(cid) else {
            return internal(self.span, "unknown class in method");
        };
        let Some(rm) = cls.methods.get(crate::num::usize_of(slot)) else {
            return internal(self.span, "unknown method slot");
        };
        let Some(decl) = class_decl(self.ck, cls.stmt).and_then(|d| d.methods.get(rm.method_index)) else {
            return internal(self.span, "missing method AST");
        };
        self.span = decl.name.span;
        for s in &decl.body.stmts {
            self.gen_stmt(s)?;
        }
        let n = self.any()?;
        self.b.const_i64(n, abi::NULL.cast_signed());
        self.b.ret(n);
        Ok(())
    }

    /// Lowers a direct constructor call `ClassName(args)`.
    pub(super) fn gen_class_ctor_call(&mut self, e: &Expr, cid: ClassId, args: &[AstArg]) -> CResult<V> {
        let Some(cls) = self.ck.classes.get(cid) else {
            return internal(e.span, "unknown class constructor");
        };
        let Some(&ctor_pos) = self.link.class_ctor_pos.get(&cid) else {
            return internal(e.span, format!("missing constructor position for class `{}`", cls.name));
        };
        let params: Vec<crate::check::ParamInfo> = cls.init.as_ref().map_or_else(Vec::new, |i| i.params.clone());
        let arg_regs = self.mapped_args(e, args, &params)?;
        self.loc(e.span);
        Ok(V::A(self.call_func(ctor_pos, &arg_regs)?))
    }

    /// Lowers `super.init(args)` or `super.method(args)` as a direct call that never redispatches.
    pub(super) fn gen_super_call(&mut self, e: &Expr, args: &[AstArg]) -> CResult<V> {
        let Some(st) = self.ck.super_calls.get(&e.id).cloned() else {
            return internal(e.span, "missing resolved super call target");
        };
        let self_reg = self.resolve_self_reg(e.span)?;
        let (pos, params, ret) = match st.slot {
            None => {
                let Some(init) = self.ck.classes.get(st.parent_class).and_then(|p| p.init.clone()) else {
                    return internal(e.span, "missing parent init for super.init");
                };
                let Some(&pos) = self.link.class_init_pos.get(&init.declaring_class) else {
                    return internal(e.span, "missing parent init position for super.init");
                };
                (pos, init.params, Type::Void)
            }
            Some(slot) => {
                let Some(pm) = self.ck.classes.get(st.parent_class).and_then(|p| p.methods.get(crate::num::usize_of(slot))).cloned() else {
                    return internal(e.span, "missing parent method for super call");
                };
                let Some(&pos) = self.link.method_pos.get(&st.target) else {
                    return internal(e.span, "missing parent method position for super call");
                };
                (pos, pm.params, pm.ret)
            }
        };
        let arg_regs = self.mapped_args(e, args, &params)?;
        let mut full = Vec::with_capacity(arg_regs.len().saturating_add(1));
        full.push(self_reg);
        full.extend_from_slice(&arg_regs);
        self.loc(e.span);
        let out = self.call_func(pos, &full)?;
        if ret == Type::Void { Ok(V::Void) } else { self.coerce(V::A(out), &Type::Any, &ret) }
    }

    /// Lowers `obj.method` (without call) to `buke.bind_method(obj, sym)`.
    pub(super) fn gen_bind_method(&mut self, obj: &Expr, field: &Ident) -> CResult<V> {
        let recv = self.lower(obj)?.reg(obj.span)?;
        let sym = self.sh.intern_symbol(&field.name);
        self.loc(field.span);
        Ok(V::A(self.host_any("bind_method", &[HArg::R(recv), HArg::I32(crate::num::i32_of(sym.0))])?))
    }

    /// Lowers `value is T` / `value is not T` for every target of §4.4 through `is_type`/`is_instance`.
    pub(super) fn gen_type_test(&mut self, e: &Expr, value: &Expr, negated: bool) -> CResult<V> {
        let Some(target) = self.ck.type_tests.get(&e.id).cloned() else {
            return internal(e.span, "missing resolved type test target");
        };
        let vty = self.ck.ty(value.id).clone();
        let boxed = self.gen_boxed(value, &vty)?;
        self.loc(e.span);
        let raw = match target {
            TypeTestTarget::Any => self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_ANY), HArg::I32(0)])?,
            TypeTestTarget::Int => self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_INT), HArg::I32(0)])?,
            TypeTestTarget::Float => self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_FLOAT), HArg::I32(0)])?,
            TypeTestTarget::Bool => self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_BOOL), HArg::I32(0)])?,
            TypeTestTarget::Str => self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_STR), HArg::I32(0)])?,
            TypeTestTarget::Bytes => self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_BYTES), HArg::I32(0)])?,
            TypeTestTarget::Entity => self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_ENTITY), HArg::I32(0)])?,
            TypeTestTarget::List => self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_LIST), HArg::I32(0)])?,
            TypeTestTarget::Dict => self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_DICT), HArg::I32(0)])?,
            TypeTestTarget::Callable => self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_CALLABLE), HArg::I32(0)])?,
            TypeTestTarget::Vec2 => {
                let lid = self.sh.intern_layout("Vec2", e.span)?;
                self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_VALUE), HArg::I32(crate::num::i32_of(lid.0))])?
            }
            TypeTestTarget::VecN(n) => {
                let lid = self.sh.intern_layout(&format!("Vec{n}"), e.span)?;
                self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_VALUE), HArg::I32(crate::num::i32_of(lid.0))])?
            }
            TypeTestTarget::Struct(name) => {
                let lid = self.sh.intern_layout(&name, e.span)?;
                self.host_raw("is_type", &[HArg::R(boxed), HArg::I32(abi::TY_VALUE), HArg::I32(crate::num::i32_of(lid.0))])?
            }
            TypeTestTarget::Class(cid) => self.host_raw("is_instance", &[HArg::R(boxed), HArg::I32(crate::num::i32_of(cid.0))])?,
        };
        let res = if negated { self.un(Op::I32Eqz, raw)? } else { raw };
        Ok(V::B(res))
    }

    /// Checks that `r` is `List` or (when the module defines `@script` classes) a `@script`
    /// instance, preserving B2 List-compatibility when passing script `self` to `List` params.
    pub(super) fn check_list_or_script(&mut self, r: u16) -> CResult<()> {
        if self.ck.program.scripts.is_empty() {
            return self.check_kind(r, abi::T_LIST);
        }
        let m = self.mark();
        let ok_lbl = self.b.new_label();
        let t = self.host_raw("type_of", &[HArg::R(r)])?;
        let lc = self.c32(abi::T_LIST)?;
        let is_list = self.bin(Op::I32Eq, t, lc)?;
        self.b.br_if(is_list, ok_lbl);
        for cls in &self.ck.classes.classes {
            if cls.kind == ClassKind::Script {
                let is_sc = self.host_raw("is_instance", &[HArg::R(r), HArg::I32(crate::num::i32_of(cls.id.0))])?;
                self.b.br_if(is_sc, ok_lbl);
            }
        }
        let bad = self.defer(TrapKind::Kind(abi::T_LIST), r, 0);
        self.b.jmp(bad);
        self.b.bind(ok_lbl);
        self.release(m);
        Ok(())
    }

    /// Class, callable, optional-struct narrowing and `@script`-as-`List` coercions (kept out of
    /// `ops.rs` so that file stays below the size guardrail).
    pub(super) fn coerce_ext(&mut self, v: V, from: &Type, to: &Type) -> CResult<V> {
        let sp = self.span;
        match (from, to) {
            (Type::Class(_), Type::Class(_)) => Ok(v),
            (Type::Class(cid), Type::List(inner)) if self.ck.classes.is_script(*cid) && **inner == Type::Any => Ok(v),
            (Type::OptStruct(a), Type::Struct(b)) if a == b => {
                let V::S(base, flag) = v else { return internal(sp, "struct value expected") };
                if flag != NOFLAG {
                    self.check_present(flag);
                }
                Ok(V::S(base, NOFLAG))
            }
            (Type::Any | Type::Null, Type::Class(cid)) => {
                let r = v.reg(sp)?;
                let m = self.mark();
                let done = self.b.new_label();
                let null_c = self.c64(abi::NULL.cast_signed())?;
                let is_null = self.bin(Op::I64Eq, r, null_c)?;
                self.b.br_if(is_null, done);
                let ok = self.host_raw("is_instance", &[HArg::R(r), HArg::I32(crate::num::i32_of(cid.0))])?;
                let bad = self.defer(TrapKind::Code(abi::TRAP_TYPE_MISMATCH), 0, 0);
                self.b.br_ifz(ok, bad);
                self.b.bind(done);
                self.release(m);
                Ok(v)
            }
            (Type::Any | Type::Null, Type::Callable) => {
                let r = v.reg(sp)?;
                let m = self.mark();
                let done = self.b.new_label();
                let null_c = self.c64(abi::NULL.cast_signed())?;
                let is_null = self.bin(Op::I64Eq, r, null_c)?;
                self.b.br_if(is_null, done);
                let ok = self.host_raw("is_type", &[HArg::R(r), HArg::I32(abi::TY_CALLABLE), HArg::I32(0)])?;
                let bad = self.defer(TrapKind::Code(abi::TRAP_NOT_CALLABLE), 0, 0);
                self.b.br_ifz(ok, bad);
                self.b.bind(done);
                self.release(m);
                Ok(v)
            }
            _ => internal(sp, format!("cannot convert `{from}` to `{to}`")),
        }
    }
}
