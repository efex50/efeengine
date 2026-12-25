//! Outgoing copy-ABI call lowering for `engine.*` and cross-mod `@provide` functions
//! (design §6.2–§6.3).
//!
//! All outgoing argument expressions are evaluated strictly left-to-right *before* anything is
//! written into the 8 KiB bridge buffer (`BRIDGE_PTR..BRIDGE_PTR + BRIDGE_CAP`), so nested calls
//! inside later arguments cannot clobber earlier marshalled data. Reference arguments and any
//! trailing hidden `__buke_out_*` result buffer receive disjoint 8-byte-aligned ranges.
//!
//! On return, hidden results are validated and imported before mutable `bytes` (and writable
//! external struct places) are copied back, so traps never leave partial updates behind.

use super::*;
use crate::ast::Arg as AstArg;
use crate::check::Symbol;
use crate::structs::{self, OutResultKind, PROVIDE_OUT_CAP, PROVIDE_SCRATCH_CAP};
use efevm::ApiType;

enum EvalArg {
    Scalar(u16),
    Str(u16),
    Bytes(u16),
    Struct { name: String, base: u16, writeback: Option<PlaceTarget> },
    Vec { arity: u8, val: V, writeback: Option<PlaceTarget> },
}

enum PlaceTarget {
    Local(u32, Type),
    Global(u32, Type),
    /// Cell-backed capture slot of the running closure.
    Capture(u32, Type),
    /// Session variable of the REPL (always `Any`).
    Session(String),
}

struct BytesBack {
    handle: u16,
    ptr: u16,
    len: u16,
}

enum StructBack {
    /// `sent`: the lanes the caller marshalled.
    Struct {
        name: String,
        sent: u16,
        ptr: u16,
        target: PlaceTarget,
    },
    Vec {
        arity: u8,
        ptr: u16,
        target: PlaceTarget,
    },
}

struct HiddenOut {
    kind: OutResultKind,
    ptr: u16,
    cap: Option<u16>,
}

impl FnGen<'_, '_, '_, '_> {
    /// The variable `expr` names, with its declared type (which may be `Any` or optional).
    fn writable_place(&self, expr: &Expr) -> Option<PlaceTarget> {
        let ExprKind::Name(_) = &expr.kind else {
            return None;
        };
        match self.ck.symbol(expr.id) {
            Some(Symbol::Local(slot)) => {
                let info = self.local_info(*slot).ok()?;
                info.mutable.then(|| PlaceTarget::Local(*slot, info.ty.clone()))
            }
            Some(Symbol::Global(g)) => {
                let info = self.ck.globals.get(crate::num::usize_of(*g))?;
                info.mutable.then(|| PlaceTarget::Global(*g, info.ty.clone()))
            }
            Some(Symbol::Capture { closure, index, by_cell: true }) => {
                let cap = self.ck.closures.get(closure.idx())?.captures.get(crate::num::usize_of(*index))?;
                Some(PlaceTarget::Capture(*index, cap.ty.clone()))
            }
            Some(Symbol::Session(name)) => Some(PlaceTarget::Session(name.clone())),
            _ => None,
        }
    }

    /// A struct crosses with `f32` elements while its lanes are `f64`: an element that comes back
    /// as it was sent keeps the caller's exact value instead of the rounded one.
    fn keep_unchanged_floats(&mut self, lay: &StructLayout, base: u16, sent: u16) -> CResult<()> {
        for (i, el) in lay.elems.iter().enumerate() {
            if el.prim != efevm::Prim::F32 {
                continue;
            }
            let i = crate::num::u16_of(i);
            let (now, was) = (base.saturating_add(i), sent.saturating_add(i));
            let m = self.mark();
            let low = self.un(Op::F32DemoteF64, was)?;
            let rounded = self.un(Op::F64PromoteF32, low)?;
            let same = self.bin(Op::F64Eq, now, rounded)?;
            self.b.select(now, same, was, now);
            self.release(m);
        }
        Ok(())
    }

    fn align8_reg(&mut self, cursor: u16) -> CResult<u16> {
        let aligned = self.raw()?;
        let m = self.mark();
        let c7 = self.c64(7)?;
        let mask = self.c64(!7i64)?;
        let bumped = self.bin(Op::I64Add, cursor, c7)?;
        self.b.op3(Op::I64And, aligned, bumped, mask);
        self.release(m);
        Ok(aligned)
    }

    /// Zero-initializes `len` bytes starting at `ptr` (both raw `i64` registers).
    fn zero_mem_reg(&mut self, ptr: u16, len: u16) -> CResult<()> {
        let m = self.mark();
        let cur = self.raw()?;
        self.b.mov(cur, ptr);
        let rem = self.raw()?;
        self.b.mov(rem, len);
        let zero64 = self.c64(0)?;
        let zero32 = self.c32(0)?;
        let c8 = self.c64(8)?;
        let c4 = self.c64(4)?;
        let c1 = self.c64(1)?;
        let loop8 = self.b.new_label();
        let tail4 = self.b.new_label();
        let tail1 = self.b.new_label();
        let done = self.b.new_label();
        self.b.bind(loop8);
        let lt8 = self.bin(Op::I64LtU, rem, c8)?;
        self.b.br_if(lt8, tail4);
        self.b.store(Op::I64Store, zero64, cur, 0);
        self.b.op3(Op::I64Add, cur, cur, c8);
        self.b.op3(Op::I64Sub, rem, rem, c8);
        self.b.jmp(loop8);
        self.b.bind(tail4);
        let lt4 = self.bin(Op::I64LtU, rem, c4)?;
        self.b.br_if(lt4, tail1);
        self.b.store(Op::I32Store, zero32, cur, 0);
        self.b.op3(Op::I64Add, cur, cur, c4);
        self.b.op3(Op::I64Sub, rem, rem, c4);
        self.b.bind(tail1);
        let is0 = self.un(Op::I64Eqz, rem)?;
        self.b.br_if(is0, done);
        self.b.store(Op::I32Store8, zero32, cur, 0);
        self.b.op3(Op::I64Add, cur, cur, c1);
        self.b.op3(Op::I64Sub, rem, rem, c1);
        self.b.jmp(tail1);
        self.b.bind(done);
        self.release(m);
        Ok(())
    }

    fn trap_if_no_room(&mut self, rem: u16, need: u16, code: i32) -> CResult<()> {
        let m = self.mark();
        let too_small = self.bin(Op::I64LtU, rem, need)?;
        let l = self.defer(TrapKind::Code(code), 0, 0);
        self.b.br_if(too_small, l);
        self.release(m);
        Ok(())
    }

    /// Lowers a non-binder `engine.*` or cross-mod `@provide` call using the copy ABI.
    pub(super) fn gen_engine_call(&mut self, e: &Expr, ns: &str, name: &str, args: &[AstArg]) -> CResult<V> {
        let Some(f) = self.sh.api.function(ns, name).cloned() else {
            return err(e.span, format!("unknown engine function `{ns}.{name}`"));
        };
        let lsig = structs::logical_provide_sig(self.sh.api, &f);
        let key = self.sh.imports.api_key(ns, name, e.span)?;

        // Phase 1: evaluate every outgoing argument before touching the bridge buffer.
        let mut evaluated: Vec<EvalArg> = Vec::with_capacity(lsig.params.len());
        for (p, a) in lsig.params.iter().zip(args) {
            let ex = &a.value;
            let item = match &p.ty {
                ApiType::I32 => {
                    let r = self.gen_as(ex, &Type::Int)?.reg(e.span)?;
                    EvalArg::Scalar(self.un(Op::I32WrapI64, r)?)
                }
                ApiType::I64 => EvalArg::Scalar(self.gen_as(ex, &Type::Int)?.reg(e.span)?),
                ApiType::Entity => EvalArg::Scalar(self.gen_as(ex, &Type::Entity)?.reg(e.span)?),
                ApiType::Bool => EvalArg::Scalar(self.gen_as(ex, &Type::Bool)?.reg(e.span)?),
                ApiType::F32 => {
                    let r = self.gen_as(ex, &Type::Float)?.reg(e.span)?;
                    EvalArg::Scalar(self.un(Op::F32DemoteF64, r)?)
                }
                ApiType::F64 => EvalArg::Scalar(self.gen_as(ex, &Type::Float)?.reg(e.span)?),
                ApiType::Str => EvalArg::Str(self.gen_as(ex, &Type::Str)?.reg(e.span)?),
                ApiType::Bytes => EvalArg::Bytes(self.gen_as(ex, &Type::Bytes)?.reg(e.span)?),
                ApiType::Struct(sn) => {
                    let Some(desc) = self.sh.api.struct_type(sn).cloned() else {
                        return err(e.span, format!("unknown struct `{sn}`"));
                    };
                    if let Some(n) = structs::is_canonical_wire_vec(&desc) {
                        let vty = if n == 2 { Type::Vec2 } else { Type::VecN(n) };
                        let val = self.gen_as(ex, &vty)?;
                        let writeback = self.writable_place(ex);
                        EvalArg::Vec { arity: n, val, writeback }
                    } else {
                        let sty = Type::Struct(sn.clone());
                        let V::S(base, flag) = self.gen_as(ex, &sty)? else {
                            return internal(e.span, "expected struct value for cross-mod call");
                        };
                        if flag != NOFLAG {
                            self.check_present(flag);
                        }
                        let writeback = self.writable_place(ex);
                        EvalArg::Struct { name: sn.clone(), base, writeback }
                    }
                }
                ApiType::Ptr => {
                    return err(e.span, format!("parameter `{}` of `{ns}.{name}` is not supported in B1", p.name));
                }
            };
            evaluated.push(item);
        }

        // Phase 2: marshal reference arguments into disjoint 8-byte-aligned bridge ranges.
        self.loc(e.span);
        let bridge_start = self.c64(BRIDGE_PTR)?;
        let bridge_end = self.c64(BRIDGE_PTR.saturating_add(BRIDGE_CAP))?;
        let cursor = self.raw()?;
        self.b.mov(cursor, bridge_start);

        let mut slots: Vec<HArg> = Vec::with_capacity(f.params.len().saturating_mul(2));
        let mut bytes_back: Vec<BytesBack> = Vec::new();
        let mut struct_back: Vec<StructBack> = Vec::new();

        for arg in evaluated {
            match arg {
                EvalArg::Scalar(r) => slots.push(HArg::R(r)),
                EvalArg::Str(s_reg) => {
                    let ptr = self.align8_reg(cursor)?;
                    let cap = self.bin(Op::I64Sub, bridge_end, ptr)?;
                    let n = self.host_raw("str_export", &[HArg::R(s_reg), HArg::R(ptr), HArg::R(cap)])?;
                    let bad = self.bin(Op::I64GtU, n, cap)?;
                    let l = self.defer(TrapKind::Code(abi::TRAP_STR_TOO_LONG), 0, 0);
                    self.b.br_if(bad, l);
                    self.b.op3(Op::I64Add, cursor, ptr, n);
                    slots.push(HArg::R(ptr));
                    slots.push(HArg::R(n));
                }
                EvalArg::Bytes(b_reg) => {
                    let ptr = self.align8_reg(cursor)?;
                    let cap = self.bin(Op::I64Sub, bridge_end, ptr)?;
                    let n = self.host_raw("bytes_export", &[HArg::R(b_reg), HArg::R(ptr), HArg::R(cap)])?;
                    let bad = self.bin(Op::I64GtU, n, cap)?;
                    let l = self.defer(TrapKind::Code(abi::TRAP_BRIDGE_OVERFLOW), 0, 0);
                    self.b.br_if(bad, l);
                    self.b.op3(Op::I64Add, cursor, ptr, n);
                    slots.push(HArg::R(ptr));
                    slots.push(HArg::R(n));
                    bytes_back.push(BytesBack { handle: b_reg, ptr, len: n });
                }
                EvalArg::Struct { name, base, writeback } => {
                    let lay = self.layout(&name, e.span)?;
                    let ptr = self.align8_reg(cursor)?;
                    let rem = self.bin(Op::I64Sub, bridge_end, ptr)?;
                    let size = self.c64(i64::from(lay.size))?;
                    self.trap_if_no_room(rem, size, abi::TRAP_BRIDGE_OVERFLOW)?;
                    self.marshal_store_at_reg(&lay, base, ptr, e.span)?;
                    self.b.op3(Op::I64Add, cursor, ptr, size);
                    slots.push(HArg::R(ptr));
                    if let Some(target) = writeback {
                        struct_back.push(StructBack::Struct { name, sent: base, ptr, target });
                    }
                }
                EvalArg::Vec { arity, val, writeback } => {
                    let ptr = self.align8_reg(cursor)?;
                    let rem = self.bin(Op::I64Sub, bridge_end, ptr)?;
                    let size = self.c64(i64::from(arity).saturating_mul(8))?;
                    self.trap_if_no_room(rem, size, abi::TRAP_BRIDGE_OVERFLOW)?;
                    self.store_wire_vec(arity, val, ptr)?;
                    self.b.op3(Op::I64Add, cursor, ptr, size);
                    slots.push(HArg::R(ptr));
                    if let Some(target) = writeback {
                        struct_back.push(StructBack::Vec { arity, ptr, target });
                    }
                }
            }
        }

        // Allocate and zero-initialize the trailing hidden output buffer if present.
        let hidden_out = match lsig.hidden_out {
            None => None,
            Some(kind @ (OutResultKind::Str | OutResultKind::Bytes)) => {
                let out_ptr = self.align8_reg(cursor)?;
                let used = self.bin(Op::I64Sub, out_ptr, bridge_start)?;
                let scratch_cap = self.c64(i64::from(PROVIDE_SCRATCH_CAP))?;
                let no_scratch = self.bin(Op::I64GeU, used, scratch_cap)?;
                let l = self.defer(TrapKind::Code(abi::TRAP_BRIDGE_OVERFLOW), 0, 0);
                self.b.br_if(no_scratch, l);
                let scratch_rem = self.bin(Op::I64Sub, scratch_cap, used)?;
                let bridge_rem = self.bin(Op::I64Sub, bridge_end, out_ptr)?;
                let use_scratch = self.bin(Op::I64LtU, scratch_rem, bridge_rem)?;
                let rem = self.raw()?;
                self.b.select(rem, use_scratch, scratch_rem, bridge_rem);
                let max_out = self.c64(PROVIDE_OUT_CAP)?;
                let use_rem = self.bin(Op::I64LtU, rem, max_out)?;
                let out_cap = self.raw()?;
                self.b.select(out_cap, use_rem, rem, max_out);
                self.zero_mem_reg(out_ptr, out_cap)?;
                slots.push(HArg::R(out_ptr));
                slots.push(HArg::R(out_cap));
                Some(HiddenOut { kind, ptr: out_ptr, cap: Some(out_cap) })
            }
            Some(OutResultKind::Struct(sn)) => {
                let lay = self.layout(&sn, e.span)?;
                let out_ptr = self.align8_reg(cursor)?;
                let rem = self.bin(Op::I64Sub, bridge_end, out_ptr)?;
                let size = self.c64(i64::from(lay.size))?;
                self.trap_if_no_room(rem, size, abi::TRAP_BRIDGE_OVERFLOW)?;
                self.zero_mem_reg(out_ptr, size)?;
                slots.push(HArg::R(out_ptr));
                Some(HiddenOut { kind: OutResultKind::Struct(sn), ptr: out_ptr, cap: None })
            }
            Some(kind @ OutResultKind::Vec(n)) => {
                let out_ptr = self.align8_reg(cursor)?;
                let rem = self.bin(Op::I64Sub, bridge_end, out_ptr)?;
                let size = self.c64(i64::from(n).saturating_mul(8))?;
                self.trap_if_no_room(rem, size, abi::TRAP_BRIDGE_OVERFLOW)?;
                self.zero_mem_reg(out_ptr, size)?;
                slots.push(HArg::R(out_ptr));
                Some(HiddenOut { kind, ptr: out_ptr, cap: None })
            }
        };

        // Phase 3: invoke the engine or provider function.
        self.loc(e.span);
        let nres: usize = f.results.iter().map(|r| r.ty.lower().len()).sum();
        let w = self.call_import(key, &slots, nres, &[]);

        // Copy scalar return out of the call window before any follow-up host calls overwrite it.
        let saved_res = if nres > 0 {
            let r = self.raw()?;
            self.b.mov(r, w);
            Some(r)
        } else {
            None
        };

        // Phase 4: validate and import the hidden result first so invalid UTF-8 or bad lengths
        // trap before mutable `bytes` or struct places are updated.
        let out_val = match hidden_out {
            Some(HiddenOut { kind: OutResultKind::Str, ptr, cap: Some(out_cap) }) => {
                let Some(ret_len) = saved_res else {
                    return internal(e.span, "missing byte length result for str return");
                };
                self.check_out_len(ret_len, out_cap)?;
                V::A(self.host_any("str_lit", &[HArg::R(ptr), HArg::R(ret_len)])?)
            }
            Some(HiddenOut { kind: OutResultKind::Bytes, ptr, cap: Some(out_cap) }) => {
                let Some(ret_len) = saved_res else {
                    return internal(e.span, "missing byte length result for bytes return");
                };
                self.check_out_len(ret_len, out_cap)?;
                V::A(self.host_any("bytes_import", &[HArg::R(ptr), HArg::R(ret_len)])?)
            }
            Some(HiddenOut { kind: OutResultKind::Struct(sn), ptr, cap: None }) => {
                let lay = self.layout(&sn, e.span)?;
                let base = self.raw_n(lay.len())?;
                self.marshal_load_at_reg(&lay, base, ptr, e.span)?;
                V::S(base, NOFLAG)
            }
            Some(HiddenOut { kind: OutResultKind::Vec(n), ptr, cap: None }) => self.load_wire_vec(n, ptr)?,
            Some(_) => return internal(e.span, "inconsistent hidden output buffer"),
            None => match (f.results.first(), saved_res) {
                (None, _) => V::Void,
                (Some(r), Some(sr)) => match &r.ty {
                    ApiType::I32 => V::I(self.un(Op::I64ExtendI32S, sr)?),
                    ApiType::F32 => V::F(self.un(Op::F64PromoteF32, sr)?),
                    ApiType::F64 => V::F(sr),
                    ApiType::Bool => V::B(sr),
                    ApiType::I64 | ApiType::Entity => V::I(sr),
                    ApiType::Ptr | ApiType::Str | ApiType::Bytes | ApiType::Struct(_) => {
                        return err(e.span, format!("`{ns}.{name}` returns a type that is not supported in B1"));
                    }
                },
                (Some(_), None) => return internal(e.span, "missing return value"),
            },
        };

        for back in bytes_back {
            self.host("bytes_update", &[HArg::R(back.handle), HArg::R(back.ptr), HArg::R(back.len)])?;
        }
        for back in struct_back {
            let (v, target, ty) = match back {
                StructBack::Struct { name, sent, ptr, target } => {
                    let lay = self.layout(&name, e.span)?;
                    let base = self.raw_n(lay.len())?;
                    self.marshal_load_at_reg(&lay, base, ptr, e.span)?;
                    self.keep_unchanged_floats(&lay, base, sent)?;
                    (V::S(base, NOFLAG), target, Type::Struct(name))
                }
                StructBack::Vec { arity, ptr, target } => {
                    let ty = if arity == 2 { Type::Vec2 } else { Type::VecN(arity) };
                    (self.load_wire_vec(arity, ptr)?, target, ty)
                }
            };
            match target {
                PlaceTarget::Local(slot, declared) => {
                    let v = self.coerce(v, &ty, &declared)?;
                    self.assign_local_home(slot, v, &declared)?;
                }
                PlaceTarget::Capture(index, declared) => {
                    let v = self.coerce(v, &ty, &declared)?;
                    let boxed = self.box_v(v, &declared)?;
                    let cell = self.read_capture_slot(index)?;
                    self.host("cell_set", &[HArg::R(cell), HArg::R(boxed)])?;
                }
                PlaceTarget::Session(name) => {
                    let boxed = self.box_v(v, &ty)?;
                    self.store_session(&name, boxed)?;
                }
                PlaceTarget::Global(g, declared) => {
                    let v = self.coerce(v, &ty, &declared)?;
                    self.store_global(g, v, &declared)?;
                }
            }
        }

        Ok(out_val)
    }
}
