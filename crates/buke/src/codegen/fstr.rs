//! F-string and value-formatting lowering.

use super::*;

impl FnGen<'_, '_, '_, '_> {
    // ---- strings of values -------------------------------------------------------------------

    /// `Vec2(x, y)` as a string.
    pub fn vec2_str(&mut self, x: u16, y: u16) -> CResult<u16> {
        let d = self.any()?;
        let m = self.mark();
        let head = self.str_const("Vec2(")?;
        let bx = self.box_float(x)?;
        let sx = self.host_any("to_str", &[HArg::R(bx)])?;
        let s1 = self.host_any("str_concat", &[HArg::R(head), HArg::R(sx)])?;
        let sep = self.str_const(", ")?;
        let s2 = self.host_any("str_concat", &[HArg::R(s1), HArg::R(sep)])?;
        let by = self.box_float(y)?;
        let sy = self.host_any("to_str", &[HArg::R(by)])?;
        let s3 = self.host_any("str_concat", &[HArg::R(s2), HArg::R(sy)])?;
        let close = self.str_const(")")?;
        let w = self.host("str_concat", &[HArg::R(s3), HArg::R(close)])?;
        self.b.mov(d, w);
        self.release(m);
        Ok(d)
    }

    /// `str(v)` of a value of static type `ty`.
    pub fn stringify(&mut self, v: V, ty: &Type) -> CResult<u16> {
        match (v, ty) {
            (V::W(x, y), _) => self.vec2_str(x, y),
            (V::M(b, n), _) => {
                let regs: Vec<u16> = (0..u16::from(n)).map(|i| b.saturating_add(i)).collect();
                self.vecn_str(&regs)
            }
            (V::S(b, flag), Type::Struct(n) | Type::OptStruct(n)) => self.struct_str(n, b, flag),
            (V::A(r), Type::Str) => Ok(r),
            _ => {
                let b = self.box_v(v, ty)?;
                self.host_any("to_str", &[HArg::R(b)])
            }
        }
    }

    fn gen_fstr_part(&mut self, part: &FStrPart) -> CResult<u16> {
        let ck = self.ck;
        match part {
            FStrPart::Lit(s) => self.str_const(s),
            FStrPart::Expr { expr, conv, spec, spec_span } => {
                let t = ck.ty(expr.id).clone();
                let v = self.lower(expr)?;
                self.loc(expr.span);
                match spec {
                    None => match conv {
                        FStrConv::None => self.stringify(v, &t),
                        FStrConv::Repr => {
                            if matches!(v, V::W(..) | V::M(..) | V::S(..)) {
                                self.stringify(v, &t)
                            } else {
                                let a = self.box_v(v, &t)?;
                                self.host_any("repr", &[HArg::R(a)])
                            }
                        }
                    },
                    Some(spec_str) => {
                        let val = if matches!(v, V::W(..) | V::M(..) | V::S(..)) {
                            self.stringify(v, &t)?
                        } else if *conv == FStrConv::Repr {
                            let a = self.box_v(v, &t)?;
                            self.host_any("repr", &[HArg::R(a)])?
                        } else {
                            self.box_v(v, &t)?
                        };
                        let spec_reg = self.str_const(spec_str)?;
                        self.loc(*spec_span);
                        self.host_any("str_format", &[HArg::R(val), HArg::R(spec_reg)])
                    }
                }
            }
        }
    }

    /// Lowers an f-string using a binary-counter merge stack so joining stays balanced
    /// (`O(log n)` live registers) while evaluating parts strictly left-to-right.
    pub(super) fn gen_fstr(&mut self, e: &Expr, parts: &[FStrPart]) -> CResult<V> {
        self.loc(e.span);
        let out = self.any()?;
        self.b.const_i64(out, abi::NULL.cast_signed());
        let outer = self.mark();
        let mut stack: Vec<(u32, u16, Mark)> = Vec::new();
        for part in parts {
            let slot_mark = self.mark();
            let slot = self.any()?;
            self.b.const_i64(slot, abi::NULL.cast_signed());
            let inner = self.mark();
            let piece = self.gen_fstr_part(part)?;
            self.b.mov(slot, piece);
            self.release(inner);
            let mut cur_lvl = 0u32;
            let mut cur_reg = slot;
            let mut cur_mark = slot_mark;
            while let Some(&(top_lvl, top_reg, top_mark)) = stack.last() {
                if top_lvl != cur_lvl {
                    break;
                }
                stack.pop();
                let merged = self.host_any("str_concat", &[HArg::R(top_reg), HArg::R(cur_reg)])?;
                self.b.mov(top_reg, merged);
                self.release(cur_mark);
                cur_reg = top_reg;
                cur_mark = top_mark;
                cur_lvl = cur_lvl.saturating_add(1);
            }
            stack.push((cur_lvl, cur_reg, cur_mark));
        }
        while stack.len() > 1 {
            let Some((_, r_reg, r_mark)) = stack.pop() else { break };
            let Some(&(_, l_reg, _)) = stack.last() else { break };
            let merged = self.host_any("str_concat", &[HArg::R(l_reg), HArg::R(r_reg)])?;
            self.b.mov(l_reg, merged);
            self.release(r_mark);
        }
        if let Some((_, final_reg, _)) = stack.pop() {
            self.b.mov(out, final_reg);
        } else {
            let empty = self.str_const("")?;
            self.b.mov(out, empty);
        }
        self.release(outer);
        Ok(V::A(out))
    }
}
