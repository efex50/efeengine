//! Struct values (scalar-replaced into raw registers) and the engine binder:
//! `world.get/set/insert/remove/has/query`, `events.send/count/read`.
//!
//! A struct value is [`V::S`]`(base, flag)`: its element registers are `base..base + n` in
//! field order (a field of `count` N has N registers), and `flag` is the present flag register
//! of an optional struct (`world.get`) or [`NOFLAG`]. Engine calls marshal through the scratch
//! at [`structs::SCRATCH`] with the layout of the `StructDesc`.

use super::*;
use crate::ast::Arg as AstArg;
use crate::structs::{FieldKind, SCRATCH, SCRATCH_CAP};
use efevm::{EventRef, Prim};

impl FnGen<'_, '_, '_, '_> {
    // ---- constructors ----------------------------------------------------------------------

    /// Writes the zero value of element `prim` into register `r`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    fn zero_elem(&mut self, prim: Prim, r: u16) {
        match structs::prim_type(prim) {
            Type::Float => self.b.const_f64(r, 0.0),
            Type::Bool => self.b.const_i32(r, 0),
            _ => self.b.const_i64(r, 0),
        }
    }

    /// Writes zero values into every element register of `lay` starting at `base`.
    pub(super) fn zero_struct_into(&mut self, lay: &StructLayout, base: u16) {
        for (i, el) in lay.elems.iter().enumerate() {
            self.zero_elem(el.prim, base.saturating_add(crate::num::u16_of(i)));
        }
    }

    /// A struct with every element zero (`flag`: the present flag value of an optional one).
    pub fn zero_struct(&mut self, name: &str, flag: Option<bool>) -> CResult<V> {
        let lay = self.layout(name, self.span)?;
        let base = self.raw_n(lay.len())?;
        self.zero_struct_into(&lay, base);
        let f = match flag {
            Some(p) => {
                let r = self.raw()?;
                self.b.const_i32(r, i32::from(p));
                r
            }
            None => NOFLAG,
        };
        Ok(V::S(base, f))
    }

    /// Copies a field value of the shape of `kind` into the registers starting at `dst`.
    fn copy_field(&mut self, kind: &FieldKind, v: V, dst: u16) -> CResult<()> {
        match (kind, v) {
            (FieldKind::Scalar(_), V::I(r) | V::F(r) | V::B(r)) => self.b.mov(dst, r),
            (FieldKind::Vec(2), V::W(x, y)) => {
                self.b.mov(dst, x);
                self.b.mov(dst.saturating_add(1), y);
            }
            (FieldKind::Vec(_), V::M(b, n)) => {
                for i in 0..u16::from(n) {
                    self.b.mov(dst.saturating_add(i), b.saturating_add(i));
                }
            }
            _ => return internal(self.span, "a field value does not fit its field"),
        }
        Ok(())
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "`k` is a position in `lay.fields`; indices were produced from this list, or it was sized to match"
    )]
    /// `Name(args)`: a new struct value; missing fields are zero.
    pub fn gen_struct_ctor(&mut self, e: &Expr, name: &str, args: &[AstArg]) -> CResult<V> {
        let ck = self.ck;
        let lay = self.layout(name, e.span)?;
        let Some(map) = ck.ctors.get(&e.id) else {
            return internal(e.span, "constructor call without a recorded field mapping");
        };
        let base = self.raw_n(lay.len())?;
        // evaluate every argument first (in source order), then fill the registers: an argument
        // that reads from a struct being rebuilt (`t = Transform(position = t.position)`) is safe
        let mut vals: Vec<Option<V>> = vec![None; args.len()];
        for (i, a) in args.iter().enumerate() {
            let Some(k) = map.iter().position(|s| *s == Some(i)) else { continue };
            let fty = match &lay.fields[k].kind {
                FieldKind::Scalar(t) => t.clone(),
                FieldKind::Vec(2) => Type::Vec2,
                FieldKind::Vec(n) => Type::VecN(*n),
                FieldKind::Opaque => return err(a.value.span, "this field cannot be set"),
            };
            vals[i] = Some(self.gen_as(&a.value, &fty)?);
        }
        self.span = e.span;
        for (k, f) in lay.fields.iter().enumerate() {
            let dst = base.saturating_add(crate::num::u16_of(f.first));
            match map[k].and_then(|i| vals[i]) {
                Some(v) => self.copy_field(&f.kind, v, dst)?,
                None => {
                    for j in 0..crate::num::usize_of(f.count) {
                        self.zero_elem(f.prim, dst.saturating_add(crate::num::u16_of(j)));
                    }
                }
            }
        }
        Ok(V::S(base, NOFLAG))
    }

    // ---- marshalling ---------------------------------------------------------------------------

    /// Stores the elements at `base..` into the scratch at [`SCRATCH`] (zeroing padding first).
    pub fn marshal_store(&mut self, lay: &StructLayout, base: u16, span: Span) -> CResult<()> {
        if lay.size > SCRATCH_CAP {
            return err(span, format!("struct `{}` is {} bytes, more than the {SCRATCH_CAP} byte marshal scratch", lay.name, lay.size));
        }
        let p = self.c64(SCRATCH)?;
        self.marshal_store_at_reg(lay, base, p, span)
    }

    /// Stores the elements at `base..` into guest memory at raw `i64` register `p` (zeroing padding first).
    pub fn marshal_store_at_reg(&mut self, lay: &StructLayout, base: u16, p: u16, _span: Span) -> CResult<()> {
        if lay.padded {
            let z64 = self.c64(0)?;
            let z32 = self.c32(0)?;
            let mut off = 0u32;
            while off < lay.size {
                let left = lay.size.saturating_sub(off);
                let (op, z, step) = if left >= 8 {
                    (Op::I64Store, z64, 8)
                } else if left >= 4 {
                    (Op::I32Store, z32, 4)
                } else if left >= 2 {
                    (Op::I32Store16, z32, 2)
                } else {
                    (Op::I32Store8, z32, 1)
                };
                self.b.store(op, z, p, off);
                off = off.saturating_add(step);
            }
        }
        for (i, el) in lay.elems.iter().enumerate() {
            let r = base.saturating_add(crate::num::u16_of(i));
            match el.prim {
                Prim::F32 => {
                    let t = self.un(Op::F32DemoteF64, r)?;
                    self.b.store(Op::F32Store, t, p, el.offset);
                }
                Prim::F64 => self.b.store(Op::F64Store, r, p, el.offset),
                Prim::I8 | Prim::U8 => self.b.store(Op::I64Store8, r, p, el.offset),
                Prim::I16 | Prim::U16 => self.b.store(Op::I64Store16, r, p, el.offset),
                Prim::I32 | Prim::U32 => self.b.store(Op::I64Store32, r, p, el.offset),
                Prim::I64 | Prim::U64 | Prim::Entity => self.b.store(Op::I64Store, r, p, el.offset),
                Prim::Bool => self.b.store(Op::I32Store8, r, p, el.offset),
            }
        }
        Ok(())
    }

    /// Loads the elements from the scratch at [`SCRATCH`] into the registers at `base..`.
    pub fn marshal_load(&mut self, lay: &StructLayout, base: u16, span: Span) -> CResult<()> {
        if lay.size > SCRATCH_CAP {
            return err(span, format!("struct `{}` is {} bytes, more than the {SCRATCH_CAP} byte marshal scratch", lay.name, lay.size));
        }
        let p = self.c64(SCRATCH)?;
        self.marshal_load_at_reg(lay, base, p, span)
    }

    /// Loads the elements from guest memory at raw `i64` register `p` into the registers at `base..`.
    pub fn marshal_load_at_reg(&mut self, lay: &StructLayout, base: u16, p: u16, _span: Span) -> CResult<()> {
        for (i, el) in lay.elems.iter().enumerate() {
            let d = base.saturating_add(crate::num::u16_of(i));
            match el.prim {
                Prim::F32 => {
                    let t = self.raw()?;
                    self.b.load(Op::F32Load, t, p, el.offset);
                    self.b.op2(Op::F64PromoteF32, d, t);
                }
                Prim::F64 => self.b.load(Op::F64Load, d, p, el.offset),
                Prim::I8 => self.b.load(Op::I64Load8S, d, p, el.offset),
                Prim::U8 => self.b.load(Op::I64Load8U, d, p, el.offset),
                Prim::I16 => self.b.load(Op::I64Load16S, d, p, el.offset),
                Prim::U16 => self.b.load(Op::I64Load16U, d, p, el.offset),
                Prim::I32 => self.b.load(Op::I64Load32S, d, p, el.offset),
                Prim::U32 => self.b.load(Op::I64Load32U, d, p, el.offset),
                Prim::I64 | Prim::U64 | Prim::Entity => self.b.load(Op::I64Load, d, p, el.offset),
                Prim::Bool => {
                    let t = self.raw()?;
                    self.b.load(Op::I32Load8U, t, p, el.offset);
                    let z = self.c32(0)?;
                    self.b.op3(Op::I32Ne, d, t, z);
                }
            }
        }
        Ok(())
    }

    // ---- events ----------------------------------------------------------------------------------

    /// The section 14 id of the event whose payload is struct `name` (added on first use).
    pub fn event_id(&mut self, name: &str, span: Span) -> CResult<i32> {
        let ed = match structs::event_for_struct(self.sh.api, name) {
            Ok(e) => e.clone(),
            Err(m) => return err(span, m),
        };
        let lay = self.layout(name, span)?;
        if let Some(i) = self.sh.events.iter().position(|x| x.namespace == ed.namespace && x.name == ed.name) {
            return Ok(crate::num::i32_of(i));
        }
        let payload = (!self.sh.unit_events.contains(name)).then(|| (name.to_string(), lay.size));
        self.sh.events.push(EventRef { namespace: ed.namespace.clone(), name: ed.name.clone(), payload });
        Ok(crate::num::i32_of(self.sh.events.len().saturating_sub(1)))
    }

    // ---- the binder ----------------------------------------------------------------------------------

    fn type_arg_name(&self, a: &AstArg) -> CResult<String> {
        match self.ck.symbol(a.value.id) {
            Some(crate::check::Symbol::StructType(n)) => Ok(n.clone()),
            _ => internal(a.value.span, "binder call without a struct type argument"),
        }
    }

    fn component_id(&self, lay: &StructLayout, span: Span) -> CResult<i32> {
        match lay.component {
            Some(id) => Ok(id.cast_signed()),
            None => err(span, format!("`{}` is not a component", lay.name)),
        }
    }

    /// `world.*` / `events.*` with struct values and type names.
    #[expect(clippy::indexing_slicing, reason = "the arity was checked before the arguments are indexed")]
    pub fn gen_binder(&mut self, e: &Expr, ns: &str, name: &str, args: &[AstArg]) -> CResult<V> {
        let ck = self.ck;
        let sp = e.span;
        match (ns, name) {
            ("engine.world", "get") => {
                let ent = self.gen_as(&args[0].value, &Type::Entity)?.reg(sp)?;
                let sn = self.type_arg_name(&args[1])?;
                let lay = self.layout(&sn, sp)?;
                let id = self.component_id(&lay, sp)?;
                let key = self.sh.imports.api_key(ns, name, sp)?;
                self.loc(sp);
                let w = self.call_import(key, &[HArg::R(ent), HArg::I32(id), HArg::I64(SCRATCH)], 1, &[]);
                let base = self.raw_n(lay.len())?;
                let flag = self.raw()?;
                self.b.op2(Op::I32Eqz, flag, w);
                self.marshal_load(&lay, base, sp)?;
                Ok(V::S(base, flag))
            }
            ("engine.world", "set" | "insert") => {
                let ent = self.gen_as(&args[0].value, &Type::Entity)?.reg(sp)?;
                let t = ck.ty(args[1].value.id).clone();
                let v = self.lower(&args[1].value)?;
                if t == Type::Any {
                    let val = v.reg(sp)?;
                    self.loc(sp);
                    let cid = self.host_raw("value_marshal", &[HArg::R(val), HArg::I64(SCRATCH), HArg::I64(i64::from(SCRATCH_CAP))])?;
                    let key = self.sh.imports.api_key(ns, name, sp)?;
                    let w = self.call_import(key, &[HArg::R(ent), HArg::R(cid), HArg::I64(SCRATCH)], 1, &[]);
                    return Ok(V::I(self.un(Op::I64ExtendI32S, w)?));
                }
                let (Type::Struct(sn) | Type::OptStruct(sn)) = &t else {
                    return internal(sp, "set/insert of a non-struct");
                };
                let lay = self.layout(sn, sp)?;
                let id = self.component_id(&lay, sp)?;
                let V::S(base, flag) = v else { return internal(sp, "set/insert of a non-struct value") };
                self.loc(sp);
                if flag != NOFLAG {
                    self.check_present(flag);
                }
                self.marshal_store(&lay, base, sp)?;
                let key = self.sh.imports.api_key(ns, name, sp)?;
                let w = self.call_import(key, &[HArg::R(ent), HArg::I32(id), HArg::I64(SCRATCH)], 1, &[]);
                Ok(V::I(self.un(Op::I64ExtendI32S, w)?))
            }
            ("engine.world", "remove" | "has") => {
                let ent = self.gen_as(&args[0].value, &Type::Entity)?.reg(sp)?;
                let sn = self.type_arg_name(&args[1])?;
                let lay = self.layout(&sn, sp)?;
                let id = self.component_id(&lay, sp)?;
                let key = self.sh.imports.api_key(ns, name, sp)?;
                self.loc(sp);
                let w = self.call_import(key, &[HArg::R(ent), HArg::I32(id)], 1, &[]);
                if name == "has" {
                    let d = self.raw()?;
                    self.b.mov(d, w);
                    Ok(V::B(d))
                } else {
                    Ok(V::I(self.un(Op::I64ExtendI32S, w)?))
                }
            }
            ("engine.world", "query") => {
                let sn = self.type_arg_name(&args[0])?;
                let lay = self.layout(&sn, sp)?;
                let id = self.component_id(&lay, sp)?;
                let key = self.sh.imports.api_key(ns, name, sp)?;
                self.loc(sp);
                let list = self.host_any("list_new", &[HArg::I64(0)])?;
                let w = self.call_import(key, &[HArg::I32(id), HArg::I64(BRIDGE_PTR), HArg::I64(QUERY_CAP)], 1, &[]);
                let n = self.raw()?;
                self.b.mov(n, w);
                let idx = self.raw()?;
                self.b.const_i64(idx, 0);
                let top = self.b.new_label();
                let exit = self.b.new_label();
                self.b.bind(top);
                let m = self.mark();
                let done = self.bin(Op::I64GeS, idx, n)?;
                self.b.br_if(done, exit);
                let three = self.c64(3)?;
                let off = self.bin(Op::I64Shl, idx, three)?;
                let base = self.c64(BRIDGE_PTR)?;
                let addr = self.bin(Op::I64Add, base, off)?;
                let ent = self.raw()?;
                self.b.load(Op::I64Load, ent, addr, 0);
                let boxed = self.box_entity(ent)?;
                self.host("list_push", &[HArg::R(list), HArg::R(boxed)])?;
                let one = self.c64(1)?;
                self.b.op3(Op::I64Add, idx, idx, one);
                self.release(m);
                self.b.jmp(top);
                self.b.bind(exit);
                Ok(V::A(list))
            }
            ("engine.events", "send") => {
                let t = ck.ty(args[0].value.id).clone();
                let v = self.lower(&args[0].value)?;
                if t == Type::Any {
                    let val = v.reg(sp)?;
                    return self.gen_dynamic_event_send(val, ns, name, sp);
                }
                let (Type::Struct(sn), V::S(base, _)) = (&t, v) else {
                    return internal(sp, "events.send of a non-struct");
                };
                let lay = self.layout(sn, sp)?;
                let ev = self.event_id(sn, sp)?;
                self.loc(sp);
                self.marshal_store(&lay, base, sp)?;
                let key = self.sh.imports.api_key(ns, name, sp)?;
                self.call_import(key, &[HArg::I32(ev), HArg::I64(SCRATCH)], 0, &[]);
                Ok(V::Void)
            }
            ("engine.events", "count") => {
                let sn = self.type_arg_name(&args[0])?;
                let ev = self.event_id(&sn, sp)?;
                let key = self.sh.imports.api_key(ns, name, sp)?;
                self.loc(sp);
                let w = self.call_import(key, &[HArg::I32(ev)], 1, &[]);
                Ok(V::I(self.un(Op::I64ExtendI32S, w)?))
            }
            _ => err(sp, "`events.read(T)` can only be used as `for ev in events.read(T):`"),
        }
    }

    /// `for ev in events.read(T):` — `slot` is the loop variable (a struct local).
    #[expect(clippy::indexing_slicing, reason = "the arity was checked before the arguments are indexed")]
    pub fn gen_events_loop(&mut self, s: &Stmt, slot: u32, iter: &Expr, body: &Block) -> CResult<()> {
        let ExprKind::Call { args, .. } = &iter.kind else {
            return internal(s.span, "events loop without a call");
        };
        let sn = self.type_arg_name(&args[0])?;
        let lay = self.layout(&sn, s.span)?;
        let ev = self.event_id(&sn, s.span)?;
        let count_key = self.sh.imports.api_key("engine.events", "count", s.span)?;
        let read_key = self.sh.imports.api_key("engine.events", "read", s.span)?;
        self.loc(s.span);
        let w = self.call_import(count_key, &[HArg::I32(ev)], 1, &[]);
        let n = self.un(Op::I64ExtendI32S, w)?;
        let idx = self.raw()?;
        self.b.const_i64(idx, 0);
        let top = self.b.new_label();
        let cont = self.b.new_label();
        let exit = self.b.new_label();
        self.b.bind(top);
        let done = self.bin(Op::I64GeS, idx, n)?;
        self.b.br_if(done, exit);
        let i32idx = self.un(Op::I32WrapI64, idx)?;
        self.loc(iter.span);
        self.call_import(read_key, &[HArg::I32(ev), HArg::R(i32idx), HArg::I64(SCRATCH)], 1, &[]);
        let base = self.raw_n(lay.len())?;
        self.marshal_load(&lay, base, s.span)?;
        self.init_local_home(slot, V::S(base, NOFLAG), &Type::Struct(sn))?;
        self.debug_scope_enter();
        self.debug_declare_local(slot);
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

    /// Dispatches `events.send(val: Any)` by layout ID to its unique section 14 event ID,
    /// unpacks and marshals into `SCRATCH`, then calls the ordinary permission-checked import.
    fn gen_dynamic_event_send(&mut self, val: u16, ns: &str, name: &str, sp: Span) -> CResult<V> {
        let mut payload_names: Vec<String> = Vec::new();
        for ed in &self.sh.api.events {
            let Some(sn) = ed.payload.as_deref() else { continue };
            if structs::event_for_struct(self.sh.api, sn).is_ok() && !payload_names.iter().any(|x| x == sn) {
                payload_names.push(sn.to_string());
            }
        }
        payload_names.sort();
        let mut cases = Vec::new();
        for sn in payload_names {
            let lay = self.layout(&sn, sp)?;
            if lay.size > SCRATCH_CAP {
                continue;
            }
            let lid = self.sh.intern_layout(&sn, sp)?;
            let ev = self.event_id(&sn, sp)?;
            cases.push((lid, ev, lay));
        }
        let send_key = self.sh.imports.api_key(ns, name, sp)?;
        self.loc(sp);
        let got_lid = self.host_raw("value_layout", &[HArg::R(val)])?;
        let done = self.b.new_label();
        for (lid, ev, lay) in cases {
            let next = self.b.new_label();
            let lm = self.mark();
            let c = self.c32(crate::num::i32_of(lid.0))?;
            let ne = self.bin(Op::I32Ne, got_lid, c)?;
            self.b.br_if(ne, next);
            let base = self.raw_n(lay.len())?;
            if !lay.elems.is_empty() {
                self.unpack_struct_into(val, &lay.name, base)?;
            }
            self.marshal_store(&lay, base, sp)?;
            self.call_import(send_key, &[HArg::I32(ev), HArg::I64(SCRATCH)], 0, &[]);
            self.release(lm);
            self.b.jmp(done);
            self.b.bind(next);
        }
        let trap_l = self.defer(TrapKind::Code(abi::TRAP_NOT_EVENT), 0, 0);
        self.b.jmp(trap_l);
        self.b.bind(done);
        Ok(V::Void)
    }

    // ---- null tests ----------------------------------------------------------------------------------

    /// `x == null`, `x != null`, `x is null`, `x is not null` on a struct: tests the present flag
    /// (or compares a boxed `Any` handle against `abi::NULL`).
    pub fn gen_null_test(&mut self, op: BinOp, v: V) -> CResult<V> {
        let want_null = matches!(op, BinOp::Eq | BinOp::Is);
        match v {
            V::S(_, flag) if flag != NOFLAG => {
                if want_null {
                    Ok(V::B(self.un(Op::I32Eqz, flag)?))
                } else {
                    let d = self.raw()?;
                    self.b.mov(d, flag);
                    Ok(V::B(d))
                }
            }
            V::A(r) => {
                let n = self.c64(abi::NULL.cast_signed())?;
                let eq = self.bin(Op::I64Eq, r, n)?;
                if want_null { Ok(V::B(eq)) } else { Ok(V::B(self.un(Op::I32Eqz, eq)?)) }
            }
            // a struct that is always present is never null
            V::Void | V::I(_) | V::F(_) | V::B(_) | V::W(..) | V::M(..) | V::S(..) => Ok(V::B(self.c32(i32::from(!want_null))?)),
        }
    }

    // ---- text ----------------------------------------------------------------------------------

    fn cat(&mut self, a: u16, b: u16) -> CResult<u16> {
        self.host_any("str_concat", &[HArg::R(a), HArg::R(b)])
    }

    /// The text of the raw register `r` of static type `t`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    fn raw_text(&mut self, r: u16, t: &Type) -> CResult<u16> {
        let v = match t {
            Type::Float => V::F(r),
            Type::Bool => V::B(r),
            _ => V::I(r),
        };
        let b = self.box_v(v, t)?;
        self.host_any("to_str", &[HArg::R(b)])
    }

    /// `Vec3(1.0, 2.0, 3.0)` / `Vec4(...)` for consecutive f64 registers.
    pub fn vecn_str(&mut self, regs: &[u16]) -> CResult<u16> {
        let d = self.any()?;
        let m = self.mark();
        let mut acc = self.str_const(&format!("Vec{}(", regs.len()))?;
        for (i, r) in regs.iter().enumerate() {
            if i > 0 {
                let sep = self.str_const(", ")?;
                acc = self.cat(acc, sep)?;
            }
            let t = self.raw_text(*r, &Type::Float)?;
            acc = self.cat(acc, t)?;
        }
        let close = self.str_const(")")?;
        acc = self.cat(acc, close)?;
        self.b.mov(d, acc);
        self.release(m);
        Ok(d)
    }

    /// `Transform(position=Vec2(1.0, 2.0), rotation=0.5, ...)`, or `null` while an optional
    /// struct is absent.
    pub fn struct_str(&mut self, name: &str, base: u16, flag: u16) -> CResult<u16> {
        let lay = self.layout(name, self.span)?;
        let d = self.any()?;
        let m = self.mark();
        let null_l = self.b.new_label();
        let end = self.b.new_label();
        if flag != NOFLAG {
            self.b.br_ifz(flag, null_l);
        }
        // a mod component prints under its class name, without `mod:<id>/`
        let short = name.rsplit('/').next().unwrap_or(name);
        let mut acc = self.str_const(&format!("{short}("))?;
        for (i, f) in lay.fields.iter().enumerate() {
            let label = format!("{}{}=", if i > 0 { ", " } else { "" }, f.name);
            let l = self.str_const(&label)?;
            acc = self.cat(acc, l)?;
            let r = base.saturating_add(crate::num::u16_of(f.first));
            let piece = match &f.kind {
                FieldKind::Scalar(t) => self.raw_text(r, t)?,
                FieldKind::Vec(2) => self.vec2_str(r, r.saturating_add(1))?,
                FieldKind::Vec(n) => {
                    let regs: Vec<u16> = (0..u16::from(*n)).map(|k| r.saturating_add(k)).collect();
                    self.vecn_str(&regs)?
                }
                FieldKind::Opaque => {
                    let mut a = self.str_const("[")?;
                    for k in 0..crate::num::usize_of(f.count) {
                        if k > 0 {
                            let sep = self.str_const(", ")?;
                            a = self.cat(a, sep)?;
                        }
                        let t = self.raw_text(r.saturating_add(crate::num::u16_of(k)), &structs::prim_type(f.prim))?;
                        a = self.cat(a, t)?;
                    }
                    let close = self.str_const("]")?;
                    self.cat(a, close)?
                }
            };
            acc = self.cat(acc, piece)?;
        }
        let close = self.str_const(")")?;
        acc = self.cat(acc, close)?;
        self.b.mov(d, acc);
        if flag != NOFLAG {
            self.b.jmp(end);
            self.b.bind(null_l);
            let n = self.str_const("null")?;
            self.b.mov(d, n);
            self.b.bind(end);
        }
        self.release(m);
        Ok(d)
    }

    // ---- stores into value places -----------------------------------------------------------------

    /// Stores the value `new` into the place `place` (both of the same value shape): the
    /// registers of a field or element. Multi-register values go through temporaries, so
    /// `v.position = Vec2(v.position.y, v.position.x)` is safe.
    pub fn store_place(&mut self, place: V, new: V) -> CResult<()> {
        match (place, new) {
            (V::F(d) | V::I(d) | V::B(d), V::F(s) | V::I(s) | V::B(s)) => {
                if d != s {
                    self.b.mov(d, s);
                }
                Ok(())
            }
            (V::W(dx, dy), V::W(sx, sy)) => {
                let tx = self.raw()?;
                self.b.mov(tx, sx);
                let ty = self.raw()?;
                self.b.mov(ty, sy);
                self.b.mov(dx, tx);
                self.b.mov(dy, ty);
                Ok(())
            }
            (V::M(db, n), V::M(sb, _)) => {
                let t = self.raw_n(crate::num::usize_of(n))?;
                for i in 0..u16::from(n) {
                    self.b.mov(t.saturating_add(i), sb.saturating_add(i));
                }
                for i in 0..u16::from(n) {
                    self.b.mov(db.saturating_add(i), t.saturating_add(i));
                }
                Ok(())
            }
            _ => internal(self.span, "value does not fit the place"),
        }
    }
}

/// Entities per `world.query` call (the 8 KiB bridge buffer holds 1024 handles).
pub const QUERY_CAP: i64 = BRIDGE_CAP / 8;
