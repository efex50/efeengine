//! One efevm instruction to Cranelift IR.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, types};
use cranelift_frontend::Switch;
use efevm::{Inst, Op};

use super::{F32, F64, Fc, I32, I64, mf};
use crate::compile::JitError;
use crate::ctx::*;

impl Fc<'_, '_> {
    // ---- instructions ----

    pub(super) fn inst(&mut self, f: &efevm::Function, i: Inst, idx: u32) -> Result<(), JitError> {
        use Op::*;
        match i.op {
            Nop => {}
            Unreachable => self.emit_trap(TRAP_UNREACHABLE),
            Yield => {
                let slot = self.spill();
                let (k, fv, p, s) = (
                    self.ic(I32, SUSPEND_YIELD as i64),
                    self.ic(I32, self.fidx as i64),
                    self.ic(I32, idx as i64 + 1),
                    self.ic(I32, self.nregs as i64),
                );
                self.b.ins().call(self.h.save_inner, &[self.ctx, k, fv, p, slot, s]);
                let one = self.ic(I32, 1);
                self.b.ins().return_(&[one]);
            }
            Ret => {
                for k in 0..self.nr {
                    let v = self.get(i.a + k as u32);
                    self.b.ins().store(MemFlagsData::new(), v, self.window, (k * 8) as i32);
                }
                let z = self.ic(I32, 0);
                self.b.ins().return_(&[z]);
            }
            Jmp => {
                let t = self.block_at(i.a);
                self.b.ins().jump(t, &[]);
            }
            BrIf | BrIfz => {
                let c = self.rd(i.a, I32);
                let (t, n) = (self.block_at(i.b), self.block_at(idx + 1));
                if i.op == BrIf {
                    self.b.ins().brif(c, t, &[], n, &[]);
                } else {
                    self.b.ins().brif(c, n, &[], t, &[]);
                }
            }
            BrTable => {
                let tab = &f.br_tables[i.b as usize];
                let c = self.rd(i.a, I32);
                let mut sw = Switch::new();
                for (k, l) in tab.targets.iter().enumerate() {
                    sw.set_entry(k as u128, self.block_at(*l));
                }
                let def = self.block_at(tab.default);
                sw.emit(&mut self.b, c, def);
            }
            Call => self.call_direct(i.a, i.b),
            CallIndirect => self.call_indirect(i.a, i.b, i.c),
            ConstI32 | ConstF32 => {
                let v = self.ic(I64, i.b as i64);
                self.set(i.a, v);
            }
            ConstI64 | ConstF64 => {
                let v = self.ic(I64, i.const_i64_value() as i64);
                self.set(i.a, v);
            }
            Mov => {
                let v = self.get(i.b);
                self.set(i.a, v);
            }
            Select => {
                let (x, y) = i.select_regs();
                let c = self.rd(i.b, I32);
                let cb = self.b.ins().icmp_imm_u(IntCC::NotEqual, c, 0);
                let (xv, yv) = (self.get(x), self.get(y));
                let v = self.b.ins().select(cb, xv, yv);
                self.set(i.a, v);
            }
            GlobalGet => {
                let g = self.ctx_load(I64, JitCtx::OFF_GLOBALS);
                let v = self.b.ins().load(I64, mf(), g, (i.b * 8) as i32);
                self.set(i.a, v);
            }
            GlobalSet => {
                let g = self.ctx_load(I64, JitCtx::OFF_GLOBALS);
                let v = self.get(i.b);
                self.b.ins().store(mf(), v, g, (i.a * 8) as i32);
            }
            MemorySize => {
                let len = self.b.use_var(self.mem_len);
                let s = self.ic(I64, 16);
                let v = self.b.ins().ushr(len, s);
                self.set(i.a, v);
            }
            MemoryGrow => {
                let d = self.get(i.b);
                let call = self.b.ins().call(self.h.grow, &[self.ctx, d]);
                let r = self.b.inst_results(call)[0];
                self.set(i.a, r);
                self.reload_mem();
            }
            MemoryCopy | MemoryFill => {
                let (a, b, c) = (self.get(i.a), self.get(i.b), self.get(i.c));
                let h = if i.op == MemoryCopy { self.h.copy } else { self.h.fill };
                let call = self.b.ins().call(h, &[self.ctx, a, b, c]);
                let st = self.b.inst_results(call)[0];
                self.mem_status_guard(st);
            }

            // ---- i32 ----
            I32Add => self.bin(i, I32, |b, x, y| b.ins().iadd(x, y)),
            I32Sub => self.bin(i, I32, |b, x, y| b.ins().isub(x, y)),
            I32Mul => self.bin(i, I32, |b, x, y| b.ins().imul(x, y)),
            I32DivS => self.div_rem(i, I32, true, false),
            I32DivU => self.div_rem(i, I32, false, false),
            I32RemS => self.div_rem(i, I32, true, true),
            I32RemU => self.div_rem(i, I32, false, true),
            I32And => self.bin(i, I32, |b, x, y| b.ins().band(x, y)),
            I32Or => self.bin(i, I32, |b, x, y| b.ins().bor(x, y)),
            I32Xor => self.bin(i, I32, |b, x, y| b.ins().bxor(x, y)),
            I32Shl => self.bin(i, I32, |b, x, y| b.ins().ishl(x, y)),
            I32ShrS => self.bin(i, I32, |b, x, y| b.ins().sshr(x, y)),
            I32ShrU => self.bin(i, I32, |b, x, y| b.ins().ushr(x, y)),
            I32Rotl => self.bin(i, I32, |b, x, y| b.ins().rotl(x, y)),
            I32Rotr => self.bin(i, I32, |b, x, y| b.ins().rotr(x, y)),
            I32Clz => self.un(i, I32, |b, x| b.ins().clz(x)),
            I32Ctz => self.un(i, I32, |b, x| b.ins().ctz(x)),
            I32Popcnt => self.un(i, I32, |b, x| b.ins().popcnt(x)),
            I32Eqz => self.un(i, I32, |b, x| b.ins().icmp_imm_u(IntCC::Equal, x, 0)),
            I32Eq => self.icmp(i, I32, IntCC::Equal),
            I32Ne => self.icmp(i, I32, IntCC::NotEqual),
            I32LtS => self.icmp(i, I32, IntCC::SignedLessThan),
            I32LtU => self.icmp(i, I32, IntCC::UnsignedLessThan),
            I32GtS => self.icmp(i, I32, IntCC::SignedGreaterThan),
            I32GtU => self.icmp(i, I32, IntCC::UnsignedGreaterThan),
            I32LeS => self.icmp(i, I32, IntCC::SignedLessThanOrEqual),
            I32LeU => self.icmp(i, I32, IntCC::UnsignedLessThanOrEqual),
            I32GeS => self.icmp(i, I32, IntCC::SignedGreaterThanOrEqual),
            I32GeU => self.icmp(i, I32, IntCC::UnsignedGreaterThanOrEqual),

            // ---- i64 ----
            I64Add => self.bin(i, I64, |b, x, y| b.ins().iadd(x, y)),
            I64Sub => self.bin(i, I64, |b, x, y| b.ins().isub(x, y)),
            I64Mul => self.bin(i, I64, |b, x, y| b.ins().imul(x, y)),
            I64DivS => self.div_rem(i, I64, true, false),
            I64DivU => self.div_rem(i, I64, false, false),
            I64RemS => self.div_rem(i, I64, true, true),
            I64RemU => self.div_rem(i, I64, false, true),
            I64And => self.bin(i, I64, |b, x, y| b.ins().band(x, y)),
            I64Or => self.bin(i, I64, |b, x, y| b.ins().bor(x, y)),
            I64Xor => self.bin(i, I64, |b, x, y| b.ins().bxor(x, y)),
            I64Shl => self.bin(i, I64, |b, x, y| b.ins().ishl(x, y)),
            I64ShrS => self.bin(i, I64, |b, x, y| b.ins().sshr(x, y)),
            I64ShrU => self.bin(i, I64, |b, x, y| b.ins().ushr(x, y)),
            I64Rotl => self.bin(i, I64, |b, x, y| b.ins().rotl(x, y)),
            I64Rotr => self.bin(i, I64, |b, x, y| b.ins().rotr(x, y)),
            I64Clz => self.un(i, I64, |b, x| b.ins().clz(x)),
            I64Ctz => self.un(i, I64, |b, x| b.ins().ctz(x)),
            I64Popcnt => self.un(i, I64, |b, x| b.ins().popcnt(x)),
            I64Eqz => self.un(i, I64, |b, x| b.ins().icmp_imm_u(IntCC::Equal, x, 0)),
            I64Eq => self.icmp(i, I64, IntCC::Equal),
            I64Ne => self.icmp(i, I64, IntCC::NotEqual),
            I64LtS => self.icmp(i, I64, IntCC::SignedLessThan),
            I64LtU => self.icmp(i, I64, IntCC::UnsignedLessThan),
            I64GtS => self.icmp(i, I64, IntCC::SignedGreaterThan),
            I64GtU => self.icmp(i, I64, IntCC::UnsignedGreaterThan),
            I64LeS => self.icmp(i, I64, IntCC::SignedLessThanOrEqual),
            I64LeU => self.icmp(i, I64, IntCC::UnsignedLessThanOrEqual),
            I64GeS => self.icmp(i, I64, IntCC::SignedGreaterThanOrEqual),
            I64GeU => self.icmp(i, I64, IntCC::UnsignedGreaterThanOrEqual),

            // ---- loads / stores ----
            I32Load | F32Load => self.load(i, 4, |b, p| b.ins().load(I32, mf(), p, 0)),
            I64Load | F64Load => self.load(i, 8, |b, p| b.ins().load(I64, mf(), p, 0)),
            I32Load8S => self.load(i, 1, |b, p| b.ins().sload8(I32, mf(), p, 0)),
            I32Load8U => self.load(i, 1, |b, p| b.ins().uload8(I32, mf(), p, 0)),
            I32Load16S => self.load(i, 2, |b, p| b.ins().sload16(I32, mf(), p, 0)),
            I32Load16U => self.load(i, 2, |b, p| b.ins().uload16(I32, mf(), p, 0)),
            I64Load8S => self.load(i, 1, |b, p| b.ins().sload8(I64, mf(), p, 0)),
            I64Load8U => self.load(i, 1, |b, p| b.ins().uload8(I64, mf(), p, 0)),
            I64Load16S => self.load(i, 2, |b, p| b.ins().sload16(I64, mf(), p, 0)),
            I64Load16U => self.load(i, 2, |b, p| b.ins().uload16(I64, mf(), p, 0)),
            I64Load32S => self.load(i, 4, |b, p| b.ins().sload32(mf(), p, 0)),
            I64Load32U => self.load(i, 4, |b, p| b.ins().uload32(mf(), p, 0)),
            I32Store | F32Store | I64Store32 => self.store(i, 4, |b, v, p| {
                b.ins().istore32(mf(), v, p, 0);
            }),
            I64Store | F64Store => self.store(i, 8, |b, v, p| {
                b.ins().store(mf(), v, p, 0);
            }),
            I32Store8 | I64Store8 => self.store(i, 1, |b, v, p| {
                b.ins().istore8(mf(), v, p, 0);
            }),
            I32Store16 | I64Store16 => self.store(i, 2, |b, v, p| {
                b.ins().istore16(mf(), v, p, 0);
            }),

            // ---- f32 ----
            F32Add => self.bin(i, F32, |b, x, y| b.ins().fadd(x, y)),
            F32Sub => self.bin(i, F32, |b, x, y| b.ins().fsub(x, y)),
            F32Mul => self.bin(i, F32, |b, x, y| b.ins().fmul(x, y)),
            F32Div => self.bin(i, F32, |b, x, y| b.ins().fdiv(x, y)),
            F32Min => self.bin(i, F32, |b, x, y| b.ins().fmin(x, y)),
            F32Max => self.bin(i, F32, |b, x, y| b.ins().fmax(x, y)),
            F32Copysign => self.bin(i, F32, |b, x, y| b.ins().fcopysign(x, y)),
            F32Abs => {
                let x = self.get(i.b);
                let m = self.ic(I64, 0x7FFF_FFFF);
                let v = self.b.ins().band(x, m);
                self.set(i.a, v);
            }
            F32Neg => {
                let x = self.get(i.b);
                let m = self.ic(I64, 0x8000_0000);
                let v = self.b.ins().bxor(x, m);
                let m2 = self.ic(I64, 0xFFFF_FFFF);
                let v = self.b.ins().band(v, m2);
                self.set(i.a, v);
            }
            F32Sqrt => self.un(i, F32, |b, x| b.ins().sqrt(x)),
            F32Ceil => self.un(i, F32, |b, x| b.ins().ceil(x)),
            F32Floor => self.un(i, F32, |b, x| b.ins().floor(x)),
            F32Trunc => self.un(i, F32, |b, x| b.ins().trunc(x)),
            F32Nearest => self.un(i, F32, |b, x| b.ins().nearest(x)),
            F32Eq => self.fcmp(i, F32, FloatCC::Equal),
            F32Ne => self.fcmp(i, F32, FloatCC::NotEqual),
            F32Lt => self.fcmp(i, F32, FloatCC::LessThan),
            F32Gt => self.fcmp(i, F32, FloatCC::GreaterThan),
            F32Le => self.fcmp(i, F32, FloatCC::LessThanOrEqual),
            F32Ge => self.fcmp(i, F32, FloatCC::GreaterThanOrEqual),

            // ---- f64 ----
            F64Add => self.bin(i, F64, |b, x, y| b.ins().fadd(x, y)),
            F64Sub => self.bin(i, F64, |b, x, y| b.ins().fsub(x, y)),
            F64Mul => self.bin(i, F64, |b, x, y| b.ins().fmul(x, y)),
            F64Div => self.bin(i, F64, |b, x, y| b.ins().fdiv(x, y)),
            F64Min => self.bin(i, F64, |b, x, y| b.ins().fmin(x, y)),
            F64Max => self.bin(i, F64, |b, x, y| b.ins().fmax(x, y)),
            F64Copysign => self.bin(i, F64, |b, x, y| b.ins().fcopysign(x, y)),
            F64Abs => {
                let x = self.get(i.b);
                let m = self.ic(I64, 0x7FFF_FFFF_FFFF_FFFF);
                let v = self.b.ins().band(x, m);
                self.set(i.a, v);
            }
            F64Neg => {
                let x = self.get(i.b);
                let m = self.ic(I64, i64::MIN);
                let v = self.b.ins().bxor(x, m);
                self.set(i.a, v);
            }
            F64Sqrt => self.un(i, F64, |b, x| b.ins().sqrt(x)),
            F64Ceil => self.un(i, F64, |b, x| b.ins().ceil(x)),
            F64Floor => self.un(i, F64, |b, x| b.ins().floor(x)),
            F64Trunc => self.un(i, F64, |b, x| b.ins().trunc(x)),
            F64Nearest => self.un(i, F64, |b, x| b.ins().nearest(x)),
            F64Eq => self.fcmp(i, F64, FloatCC::Equal),
            F64Ne => self.fcmp(i, F64, FloatCC::NotEqual),
            F64Lt => self.fcmp(i, F64, FloatCC::LessThan),
            F64Gt => self.fcmp(i, F64, FloatCC::GreaterThan),
            F64Le => self.fcmp(i, F64, FloatCC::LessThanOrEqual),
            F64Ge => self.fcmp(i, F64, FloatCC::GreaterThanOrEqual),

            // ---- width conversions ----
            I32WrapI64 => {
                let x = self.get(i.b);
                let m = self.ic(I64, 0xFFFF_FFFF);
                let v = self.b.ins().band(x, m);
                self.set(i.a, v);
            }
            I64ExtendI32S => self.un(i, I32, |b, x| b.ins().sextend(I64, x)),
            I64ExtendI32U => self.un(i, I32, |b, x| b.ins().uextend(I64, x)),
            I32Extend8S => self.un(i, I32, |b, x| {
                let y = b.ins().ireduce(types::I8, x);
                b.ins().sextend(I32, y)
            }),
            I32Extend16S => self.un(i, I32, |b, x| {
                let y = b.ins().ireduce(types::I16, x);
                b.ins().sextend(I32, y)
            }),
            I64Extend8S => self.un(i, I64, |b, x| {
                let y = b.ins().ireduce(types::I8, x);
                b.ins().sextend(I64, y)
            }),
            I64Extend16S => self.un(i, I64, |b, x| {
                let y = b.ins().ireduce(types::I16, x);
                b.ins().sextend(I64, y)
            }),
            I64Extend32S => self.un(i, I64, |b, x| {
                let y = b.ins().ireduce(I32, x);
                b.ins().sextend(I64, y)
            }),

            // ---- trunc ----
            I32TruncF32S => self.trunc_trap(i, F32, I32, true),
            I32TruncF32U => self.trunc_trap(i, F32, I32, false),
            I32TruncF64S => self.trunc_trap(i, F64, I32, true),
            I32TruncF64U => self.trunc_trap(i, F64, I32, false),
            I64TruncF32S => self.trunc_trap(i, F32, I64, true),
            I64TruncF32U => self.trunc_trap(i, F32, I64, false),
            I64TruncF64S => self.trunc_trap(i, F64, I64, true),
            I64TruncF64U => self.trunc_trap(i, F64, I64, false),
            I32TruncSatF32S => self.trunc_sat(i, F32, I32, true),
            I32TruncSatF32U => self.trunc_sat(i, F32, I32, false),
            I32TruncSatF64S => self.trunc_sat(i, F64, I32, true),
            I32TruncSatF64U => self.trunc_sat(i, F64, I32, false),
            I64TruncSatF32S => self.trunc_sat(i, F32, I64, true),
            I64TruncSatF32U => self.trunc_sat(i, F32, I64, false),
            I64TruncSatF64S => self.trunc_sat(i, F64, I64, true),
            I64TruncSatF64U => self.trunc_sat(i, F64, I64, false),

            // ---- convert / demote / promote / reinterpret ----
            F32ConvertI32S => self.un(i, I32, |b, x| b.ins().fcvt_from_sint(F32, x)),
            F32ConvertI32U => self.un(i, I32, |b, x| b.ins().fcvt_from_uint(F32, x)),
            F32ConvertI64S => self.un(i, I64, |b, x| b.ins().fcvt_from_sint(F32, x)),
            F32ConvertI64U => self.un(i, I64, |b, x| b.ins().fcvt_from_uint(F32, x)),
            F64ConvertI32S => self.un(i, I32, |b, x| b.ins().fcvt_from_sint(F64, x)),
            F64ConvertI32U => self.un(i, I32, |b, x| b.ins().fcvt_from_uint(F64, x)),
            F64ConvertI64S => self.un(i, I64, |b, x| b.ins().fcvt_from_sint(F64, x)),
            F64ConvertI64U => self.un(i, I64, |b, x| b.ins().fcvt_from_uint(F64, x)),
            F32DemoteF64 => self.un(i, F64, |b, x| b.ins().fdemote(F32, x)),
            F64PromoteF32 => self.un(i, F32, |b, x| b.ins().fpromote(F64, x)),
            I32ReinterpretF32 | F32ReinterpretI32 => {
                let x = self.get(i.b);
                let m = self.ic(I64, 0xFFFF_FFFF);
                let v = self.b.ins().band(x, m);
                self.set(i.a, v);
            }
            I64ReinterpretF64 | F64ReinterpretI64 => {
                let v = self.get(i.b);
                self.set(i.a, v);
            }
        }
        Ok(())
    }
}
