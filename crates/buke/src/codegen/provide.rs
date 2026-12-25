//! Code generation for `@provide` section 13 wrappers (design §6.2–§6.3).
//!
//! Each wrapper has the physical section 13 signature:
//! * scalar parameters and results cross directly (with `i32`/`u32` range checks on return);
//! * `str` parameters are copied into `BukeHeap` via `buke.str_lit`;
//! * `bytes` parameters are copied into `BukeHeap` via `buke.bytes_import` and exported back into
//!   their original provider scratch slot after a normal return;
//! * struct and wire-vector (`BukeVec2`/`BukeVec3`/`BukeVec4`) parameters are loaded from provider
//!   scratch into raw registers and boxed without modifying scratch (preserving original bytes for
//!   copy-back);
//! * non-scalar results are written into the trailing `__buke_out_str`, `__buke_out_bytes` or
//!   `__buke_out_struct` buffer (returning the exact written byte length for `str`/`bytes`).

use super::*;

impl FnGen<'_, '_, '_> {
    /// Physical section 13 function type of `program.provides[k]`.
    pub(super) fn provide_func_type(&self, k: usize) -> CResult<(String, FuncType)> {
        let Some(p) = self.ck.program.provides.get(k) else {
            return internal(self.span, "unknown provide");
        };
        let mut params: Vec<ValType> = p.params.iter().flat_map(|(_, t)| t.api().lower().iter().copied()).collect();
        if let Some(ret) = &p.ret
            && let Some(out_p) = ret.out_param()
        {
            params.extend(out_p.ty.lower().iter().copied());
        }
        let results: Vec<ValType> = match &p.ret {
            None => Vec::new(),
            Some(ret) if ret.is_out_ret() => match ret {
                AbiTy::Str | AbiTy::Bytes => vec![ValType::I64],
                AbiTy::Struct(_) | AbiTy::Vec(_) => Vec::new(),
                AbiTy::I64 | AbiTy::I32 | AbiTy::U32 | AbiTy::F64 | AbiTy::F32 | AbiTy::Bool | AbiTy::Entity => Vec::new(),
            },
            Some(ret) => ret.api().lower().to_vec(),
        };
        Ok((format!("{}$provide", p.name), FuncType::new(params, results)))
    }

    /// Loads `n` (`2..=4`) consecutive `f64` coordinates from `ptr` into fresh raw registers.
    pub(super) fn load_wire_vec(&mut self, n: u8, ptr: u16) -> CResult<V> {
        let base = self.raw_n(crate::num::usize_of(n))?;
        for i in 0..u16::from(n) {
            let off = u32::from(i).saturating_mul(8);
            self.b.load(Op::F64Load, base.saturating_add(i), ptr, off);
        }
        if n == 2 { Ok(V::W(base, base.saturating_add(1))) } else { Ok(V::M(base, n)) }
    }

    /// Stores a `Vec2` / `VecN` (`2..=4` `f64` coordinates) into memory at `ptr`.
    pub(super) fn store_wire_vec(&mut self, n: u8, v: V, ptr: u16) -> CResult<()> {
        match (n, v) {
            (2, V::W(x, y)) => {
                self.b.store(Op::F64Store, x, ptr, 0);
                self.b.store(Op::F64Store, y, ptr, 8);
                Ok(())
            }
            (_, V::M(base, m)) if m == n => {
                for i in 0..u16::from(n) {
                    let off = u32::from(i).saturating_mul(8);
                    self.b.store(Op::F64Store, base.saturating_add(i), ptr, off);
                }
                Ok(())
            }
            _ => internal(self.span, "expected vector value for wire vector store"),
        }
    }

    /// Trapping guard: jumps to `TRAP_PROVIDE_RESULT_SIZE` when `cap < 0` or `written < 0` or
    /// `written > cap`.
    pub(super) fn check_out_len(&mut self, written: u16, cap: u16) -> CResult<()> {
        let m = self.mark();
        let zero = self.c64(0)?;
        let bad_cap = self.bin(Op::I64LtS, cap, zero)?;
        let l1 = self.defer(TrapKind::Code(abi::TRAP_PROVIDE_RESULT_SIZE), 0, 0);
        self.b.br_if(bad_cap, l1);
        let bad_neg = self.bin(Op::I64LtS, written, zero)?;
        let l2 = self.defer(TrapKind::Code(abi::TRAP_PROVIDE_RESULT_SIZE), 0, 0);
        self.b.br_if(bad_neg, l2);
        let bad_big = self.bin(Op::I64GtU, written, cap)?;
        let l3 = self.defer(TrapKind::Code(abi::TRAP_PROVIDE_RESULT_SIZE), 0, 0);
        self.b.br_if(bad_big, l3);
        self.release(m);
        Ok(())
    }

    /// Generates the body of `program.provides[k]`'s section 13 wrapper.
    #[expect(
        clippy::indexing_slicing,
        reason = "positions are bounded by the list `slots` was sized from; indices were produced from this list, or it was sized to match"
    )]
    pub(super) fn gen_provide(&mut self, k: usize) -> CResult<()> {
        let ck = self.ck;
        let Some(info) = ck.program.provides.get(k) else {
            return internal(self.span, "unknown provide");
        };
        let Some(pos) = ck.func_by_name(&info.name) else {
            return internal(self.span, "missing provided function");
        };
        self.loc(info.span);
        let user_slots: usize = info.params.iter().map(|(_, t)| t.api().lower().len()).sum();
        let out_slots: usize = info.ret.as_ref().and_then(AbiTy::out_param).map_or(0, |p| p.ty.lower().len());
        let nslots = user_slots.saturating_add(out_slots);

        // Move every raw arrival value out of the root-scanned Any pool before any host call.
        let mut slots = Vec::with_capacity(nslots);
        for i in 0..nslots {
            let arrival = self.lay.any_base.saturating_add(crate::num::u16_of(i));
            let r = self.raw()?;
            self.b.mov(r, arrival);
            self.b.const_i64(arrival, abi::NULL.cast_signed());
            slots.push(r);
        }

        // Import reference parameters before boxing scalars so all heap handles stay rooted.
        let mut boxed = vec![0u16; info.params.len()];
        let mut bytes_back: Vec<(usize, u16, u16)> = Vec::new();
        for refs_pass in [true, false] {
            let mut s: usize = 0;
            for (i, (_, ty)) in info.params.iter().enumerate() {
                let at = s;
                s = s.saturating_add(ty.api().lower().len());
                let is_ref = matches!(ty, AbiTy::Str | AbiTy::Bytes | AbiTy::Struct(_) | AbiTy::Vec(_));
                if is_ref != refs_pass {
                    continue;
                }
                let r = slots[at];
                boxed[i] = match ty {
                    AbiTy::Str => self.host_any("str_lit", &[HArg::R(r), HArg::R(slots[at.saturating_add(1)])])?,
                    AbiTy::Bytes => {
                        let len_r = slots[at.saturating_add(1)];
                        let h = self.host_any("bytes_import", &[HArg::R(r), HArg::R(len_r)])?;
                        bytes_back.push((i, r, len_r));
                        h
                    }
                    AbiTy::Struct(name) => {
                        let lay = self.layout(name, info.span)?;
                        let h = self.any()?;
                        let m = self.mark();
                        let base = self.raw_n(lay.len())?;
                        self.marshal_load_at_reg(&lay, base, r, info.span)?;
                        let tmp = self.box_struct(name, base, NOFLAG)?;
                        self.b.mov(h, tmp);
                        self.release(m);
                        h
                    }
                    AbiTy::Vec(n) => {
                        let h = self.any()?;
                        let m = self.mark();
                        let v = self.load_wire_vec(*n, r)?;
                        let tmp = match v {
                            V::W(x, y) => self.box_vec2(x, y)?,
                            V::M(base, len) => self.box_vecn(base, len)?,
                            V::Void | V::I(_) | V::F(_) | V::B(_) | V::A(_) | V::S(..) => {
                                return internal(self.span, "unexpected wire vector shape");
                            }
                        };
                        self.b.mov(h, tmp);
                        self.release(m);
                        h
                    }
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

        // Export any mutable `bytes` parameters back to their original provider scratch ranges.
        // Struct and vector parameters are value-copied, leaving scratch untouched.
        for (i, ptr_r, len_r) in bytes_back {
            let written = self.host_raw("bytes_export", &[HArg::R(boxed[i]), HArg::R(ptr_r), HArg::R(len_r)])?;
            let differs = self.bin(Op::I64Ne, written, len_r)?;
            let l = self.defer(TrapKind::Code(abi::TRAP_PROVIDE_RESULT_SIZE), 0, 0);
            self.b.br_if(differs, l);
        }

        let out = match &info.ret {
            None => 0,
            Some(AbiTy::I64) => self.unbox_int(res)?,
            Some(t @ (AbiTy::I32 | AbiTy::U32)) => {
                let v = self.unbox_int(res)?;
                let low = self.un(Op::I32WrapI64, v)?;
                let extend = if *t == AbiTy::I32 { Op::I64ExtendI32S } else { Op::I64ExtendI32U };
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
            Some(AbiTy::Str) => {
                let (out_ptr, out_cap) = (slots[user_slots], slots[user_slots.saturating_add(1)]);
                self.check_kind(res, abi::T_STR)?;
                let zero = self.c64(0)?;
                let neg_cap = self.bin(Op::I64LtS, out_cap, zero)?;
                let l = self.defer(TrapKind::Code(abi::TRAP_PROVIDE_RESULT_SIZE), 0, 0);
                self.b.br_if(neg_cap, l);
                let written = self.host_raw("str_export", &[HArg::R(res), HArg::R(out_ptr), HArg::R(out_cap)])?;
                self.check_out_len(written, out_cap)?;
                written
            }
            Some(AbiTy::Bytes) => {
                let (out_ptr, out_cap) = (slots[user_slots], slots[user_slots.saturating_add(1)]);
                self.check_kind(res, abi::T_BYTES)?;
                let written = self.host_raw("bytes_export", &[HArg::R(res), HArg::R(out_ptr), HArg::R(out_cap)])?;
                self.check_out_len(written, out_cap)?;
                written
            }
            Some(AbiTy::Struct(name)) => {
                let out_ptr = slots[user_slots];
                let lay = self.layout(name, info.span)?;
                let V::S(base, _) = self.unpack_struct(res, name)? else {
                    return internal(self.span, "expected struct result");
                };
                self.marshal_store_at_reg(&lay, base, out_ptr, info.span)?;
                0
            }
            Some(AbiTy::Vec(n)) => {
                let out_ptr = slots[user_slots];
                let v = if *n == 2 { self.unpack_vec2(res)? } else { self.unpack_vecn(res, *n)? };
                self.store_wire_vec(*n, v, out_ptr)?;
                0
            }
        };
        self.b.ret(out);
        Ok(())
    }
}
