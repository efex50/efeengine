//! Boxing, unboxing, conversions, arithmetic and comparisons.

use super::*;
use crate::abi;

pub(crate) fn binop_code(op: BinOp) -> Option<i32> {
    Some(match op {
        BinOp::Add => abi::BINOP_ADD,
        BinOp::Sub => abi::BINOP_SUB,
        BinOp::Mul => abi::BINOP_MUL,
        BinOp::Div => abi::BINOP_DIV,
        BinOp::FloorDiv => abi::BINOP_FLOORDIV,
        BinOp::Mod => abi::BINOP_MOD,
        BinOp::Pow => abi::BINOP_POW,
        BinOp::BitAnd => abi::BINOP_BIT_AND,
        BinOp::BitOr => abi::BINOP_BIT_OR,
        BinOp::BitXor => abi::BINOP_BIT_XOR,
        BinOp::Shl => abi::BINOP_SHL,
        BinOp::Shr => abi::BINOP_SHR,
        BinOp::Eq => abi::BINOP_EQ,
        BinOp::Ne => abi::BINOP_NE,
        BinOp::Lt => abi::BINOP_LT,
        BinOp::Le => abi::BINOP_LE,
        BinOp::Gt => abi::BINOP_GT,
        BinOp::Ge => abi::BINOP_GE,
        BinOp::In | BinOp::NotIn => abi::BINOP_IN,
        BinOp::Is | BinOp::IsNot | BinOp::And | BinOp::Or => return None,
    })
}

impl FnGen<'_, '_, '_, '_> {
    // ---- boxing --------------------------------------------------------------------------

    /// Boxes a raw i64 as an `Any` int (inline when it fits in 48 bits).
    pub fn box_int(&mut self, r: u16) -> CResult<u16> {
        let d = self.any()?;
        let m = self.mark();
        let slow = self.b.new_label();
        let done = self.b.new_label();
        let k47 = self.c64(1i64 << 47)?;
        let t = self.bin(Op::I64Add, r, k47)?;
        let k48 = self.c64(1i64 << 48)?;
        let t = self.bin(Op::I64LtU, t, k48)?;
        self.b.br_ifz(t, slow);
        let mask = self.c64(0x0000_FFFF_FFFF_FFFF)?;
        let x = self.bin(Op::I64And, r, mask)?;
        let tag = self.c64((u64::from(abi::TAG_INT) << abi::TAG_SHIFT).cast_signed())?;
        self.b.op3(Op::I64Or, d, x, tag);
        self.b.jmp(done);
        self.b.bind(slow);
        let w = self.host("box_i64", &[HArg::R(r)])?;
        self.b.mov(d, w);
        self.b.bind(done);
        self.release(m);
        Ok(d)
    }

    /// Boxes a raw f64, canonicalizing NaN (spec 3.3.1).
    pub fn box_float(&mut self, r: u16) -> CResult<u16> {
        let d = self.any()?;
        let m = self.mark();
        self.b.op2(Op::I64ReinterpretF64, d, r);
        let t = self.bin(Op::F64Ne, r, r)?;
        let c = self.c64(abi::CANON_NAN.cast_signed())?;
        self.b.select(d, t, c, d);
        self.release(m);
        Ok(d)
    }

    /// Boxes a raw i32 0/1.
    pub fn box_bool(&mut self, r: u16) -> CResult<u16> {
        let d = self.any()?;
        let m = self.mark();
        self.b.op2(Op::I64ExtendI32U, d, r);
        let c = self.c64(abi::FALSE.cast_signed())?;
        self.b.op3(Op::I64Or, d, d, c);
        self.release(m);
        Ok(d)
    }

    pub fn box_entity(&mut self, r: u16) -> CResult<u16> {
        let d = self.any()?;
        let m = self.mark();
        let w = self.host("box_entity", &[HArg::R(r)])?;
        self.b.mov(d, w);
        self.release(m);
        Ok(d)
    }

    /// Stores one raw scalar register into the lane transfer buffer at lane `idx` without
    /// demoting `f32` elements (preserves full `f64` precision).
    fn store_lane(&mut self, ptr: u16, idx: usize, prim: efevm::Prim, src: u16) -> CResult<()> {
        let off = crate::num::u32_of(idx).saturating_mul(8);
        match prim {
            efevm::Prim::F32 | efevm::Prim::F64 => self.b.store(Op::F64Store, src, ptr, off),
            efevm::Prim::Bool => {
                let lm = self.mark();
                let ext = self.un(Op::I64ExtendI32U, src)?;
                self.b.store(Op::I64Store, ext, ptr, off);
                self.release(lm);
            }
            efevm::Prim::I8
            | efevm::Prim::U8
            | efevm::Prim::I16
            | efevm::Prim::U16
            | efevm::Prim::I32
            | efevm::Prim::U32
            | efevm::Prim::I64
            | efevm::Prim::U64
            | efevm::Prim::Entity => self.b.store(Op::I64Store, src, ptr, off),
        }
        Ok(())
    }

    /// Loads one raw scalar register from the lane transfer buffer at lane `idx`.
    fn load_lane(&mut self, ptr: u16, idx: usize, prim: efevm::Prim, dst: u16) -> CResult<()> {
        let off = crate::num::u32_of(idx).saturating_mul(8);
        match prim {
            efevm::Prim::F32 | efevm::Prim::F64 => self.b.load(Op::F64Load, dst, ptr, off),
            efevm::Prim::Bool => {
                let lm = self.mark();
                let tmp = self.raw()?;
                self.b.load(Op::I64Load, tmp, ptr, off);
                let z = self.c64(0)?;
                self.b.op3(Op::I64Ne, dst, tmp, z);
                self.release(lm);
            }
            efevm::Prim::I8
            | efevm::Prim::U8
            | efevm::Prim::I16
            | efevm::Prim::U16
            | efevm::Prim::I32
            | efevm::Prim::U32
            | efevm::Prim::I64
            | efevm::Prim::U64
            | efevm::Prim::Entity => self.b.load(Op::I64Load, dst, ptr, off),
        }
        Ok(())
    }

    /// Boxes a raw `Vec2` (`x`, `y` as `f64`) via the lane transfer buffer.
    pub fn box_vec2(&mut self, x: u16, y: u16) -> CResult<u16> {
        let lid = self.sh.intern_layout("Vec2", self.span)?;
        let d = self.any()?;
        let m = self.mark();
        let p = self.c64(abi::LANE_BUF_PTR.cast_signed())?;
        self.b.store(Op::F64Store, x, p, 0);
        self.b.store(Op::F64Store, y, p, 8);
        let w =
            self.host("value_box", &[HArg::I32(crate::num::i32_of(lid.0)), HArg::I64(abi::LANE_BUF_PTR.cast_signed()), HArg::I32(2)])?;
        self.b.mov(d, w);
        self.release(m);
        Ok(d)
    }

    /// Boxes `n` (3 or 4) consecutive raw `f64` vector registers via the lane transfer buffer.
    pub fn box_vecn(&mut self, base: u16, n: u8) -> CResult<u16> {
        let name = format!("Vec{n}");
        let lid = self.sh.intern_layout(&name, self.span)?;
        let d = self.any()?;
        let m = self.mark();
        let p = self.c64(abi::LANE_BUF_PTR.cast_signed())?;
        for i in 0..usize::from(n) {
            let src = base.saturating_add(crate::num::u16_of(i));
            self.b.store(Op::F64Store, src, p, crate::num::u32_of(i).saturating_mul(8));
        }
        let w = self.host(
            "value_box",
            &[HArg::I32(crate::num::i32_of(lid.0)), HArg::I64(abi::LANE_BUF_PTR.cast_signed()), HArg::I32(i32::from(n))],
        )?;
        self.b.mov(d, w);
        self.release(m);
        Ok(d)
    }

    /// Boxes a present struct's raw lanes (`base..`) into an immutable `HeapObj::Value`.
    pub fn box_struct_lanes(&mut self, name: &str, base: u16) -> CResult<u16> {
        let lid = self.sh.intern_layout(name, self.span)?;
        let lay = self.layout(name, self.span)?;
        let count = lay.elems.len();
        let d = self.any()?;
        let m = self.mark();
        let p = self.c64(abi::LANE_BUF_PTR.cast_signed())?;
        // No intervening call may happen between filling the transfer buffer and `value_box`.
        for (i, el) in lay.elems.iter().enumerate() {
            let src = base.saturating_add(crate::num::u16_of(i));
            self.store_lane(p, i, el.prim, src)?;
        }
        let w = self.host(
            "value_box",
            &[HArg::I32(crate::num::i32_of(lid.0)), HArg::I64(abi::LANE_BUF_PTR.cast_signed()), HArg::I32(crate::num::i32_of(count))],
        )?;
        self.b.mov(d, w);
        self.release(m);
        Ok(d)
    }

    /// Boxes a struct or optional struct (`flag == 0` becomes `abi::NULL`).
    pub fn box_struct(&mut self, name: &str, base: u16, flag: u16) -> CResult<u16> {
        if flag == NOFLAG {
            return self.box_struct_lanes(name, base);
        }
        let d = self.any()?;
        let m = self.mark();
        let absent = self.b.new_label();
        let done = self.b.new_label();
        self.b.br_ifz(flag, absent);
        let boxed = self.box_struct_lanes(name, base)?;
        self.b.mov(d, boxed);
        self.b.jmp(done);
        self.b.bind(absent);
        self.b.const_i64(d, abi::NULL.cast_signed());
        self.b.bind(done);
        self.release(m);
        Ok(d)
    }

    /// Unpacks a boxed `Vec2` into two fresh raw `f64` registers (traps on mismatch or null).
    pub fn unpack_vec2(&mut self, a: u16) -> CResult<V> {
        let lid = self.sh.intern_layout("Vec2", self.span)?;
        let x = self.raw()?;
        let y = self.raw()?;
        let m = self.mark();
        self.host("value_unpack", &[HArg::R(a), HArg::I32(crate::num::i32_of(lid.0)), HArg::I64(abi::LANE_BUF_PTR.cast_signed())])?;
        let p = self.c64(abi::LANE_BUF_PTR.cast_signed())?;
        self.b.load(Op::F64Load, x, p, 0);
        self.b.load(Op::F64Load, y, p, 8);
        self.release(m);
        Ok(V::W(x, y))
    }

    /// Unpacks a boxed `Vec3`/`Vec4` into `n` consecutive raw `f64` registers.
    pub fn unpack_vecn(&mut self, a: u16, n: u8) -> CResult<V> {
        let name = format!("Vec{n}");
        let lid = self.sh.intern_layout(&name, self.span)?;
        let base = self.raw_n(usize::from(n))?;
        let m = self.mark();
        self.host("value_unpack", &[HArg::R(a), HArg::I32(crate::num::i32_of(lid.0)), HArg::I64(abi::LANE_BUF_PTR.cast_signed())])?;
        let p = self.c64(abi::LANE_BUF_PTR.cast_signed())?;
        for i in 0..usize::from(n) {
            let dst = base.saturating_add(crate::num::u16_of(i));
            self.b.load(Op::F64Load, dst, p, crate::num::u32_of(i).saturating_mul(8));
        }
        self.release(m);
        Ok(V::M(base, n))
    }

    /// Unpacks a boxed struct of exact layout `name` into preallocated raw registers `base..`.
    pub fn unpack_struct_into(&mut self, a: u16, name: &str, base: u16) -> CResult<()> {
        let lid = self.sh.intern_layout(name, self.span)?;
        let lay = self.layout(name, self.span)?;
        let m = self.mark();
        // Consume the transfer buffer immediately with no intervening call.
        self.host("value_unpack", &[HArg::R(a), HArg::I32(crate::num::i32_of(lid.0)), HArg::I64(abi::LANE_BUF_PTR.cast_signed())])?;
        let p = self.c64(abi::LANE_BUF_PTR.cast_signed())?;
        for (i, el) in lay.elems.iter().enumerate() {
            let dst = base.saturating_add(crate::num::u16_of(i));
            self.load_lane(p, i, el.prim, dst)?;
        }
        self.release(m);
        Ok(())
    }

    /// Unpacks a boxed struct of exact layout `name` (rejecting null) into fresh raw registers.
    pub fn unpack_struct(&mut self, a: u16, name: &str) -> CResult<V> {
        let lay = self.layout(name, self.span)?;
        let base = self.raw_n(lay.len())?;
        self.unpack_struct_into(a, name, base)?;
        Ok(V::S(base, NOFLAG))
    }

    /// Unpacks a boxed optional struct: `abi::NULL` yields zeroed raw lanes with `flag = 0`.
    pub fn unpack_opt_struct(&mut self, a: u16, name: &str) -> CResult<V> {
        let lay = self.layout(name, self.span)?;
        let base = self.raw_n(lay.len())?;
        let flag = self.raw()?;
        let m = self.mark();
        let is_null_lbl = self.b.new_label();
        let done = self.b.new_label();
        let null_c = self.c64(abi::NULL.cast_signed())?;
        let is_null = self.bin(Op::I64Eq, a, null_c)?;
        self.b.br_if(is_null, is_null_lbl);
        self.unpack_struct_into(a, name, base)?;
        self.b.const_i32(flag, 1);
        self.b.jmp(done);
        self.b.bind(is_null_lbl);
        self.zero_struct_into(&lay, base);
        self.b.const_i32(flag, 0);
        self.b.bind(done);
        self.release(m);
        Ok(V::S(base, flag))
    }

    /// Any value of static type `ty` as a boxed `Any` register.
    pub fn box_v(&mut self, v: V, ty: &Type) -> CResult<u16> {
        match v {
            V::A(r) => Ok(r),
            V::I(r) => {
                if *ty == Type::Entity {
                    self.box_entity(r)
                } else {
                    self.box_int(r)
                }
            }
            V::F(r) => self.box_float(r),
            V::B(r) => self.box_bool(r),
            V::W(x, y) => self.box_vec2(x, y),
            V::M(base, n) => self.box_vecn(base, n),
            V::S(base, flag) => match ty {
                Type::Struct(name) | Type::OptStruct(name) => self.box_struct(name, base, flag),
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
                | Type::List(_)
                | Type::Dict(..)
                | Type::Class(_)
                | Type::Callable => internal(self.span, "struct value without a struct type"),
            },
            V::Void => err(self.span, "this expression has no value"),
        }
    }

    // ---- unboxing (checked) --------------------------------------------------------------

    pub fn unbox_int(&mut self, a: u16) -> CResult<u16> {
        let d = self.raw()?;
        let m = self.mark();
        let slow = self.b.new_label();
        let done = self.b.new_label();
        let k48 = self.c64(48)?;
        let t = self.bin(Op::I64ShrU, a, k48)?;
        let c = self.c64(i64::from(abi::TAG_INT))?;
        let t = self.bin(Op::I64Ne, t, c)?;
        self.b.br_if(t, slow);
        let k16 = self.c64(16)?;
        let x = self.bin(Op::I64Shl, a, k16)?;
        self.b.op3(Op::I64ShrS, d, x, k16);
        self.b.jmp(done);
        self.b.bind(slow);
        let w = self.host("unbox_i64", &[HArg::R(a)])?;
        self.b.mov(d, w);
        self.b.bind(done);
        self.release(m);
        Ok(d)
    }

    pub fn unbox_float(&mut self, a: u16) -> CResult<u16> {
        let d = self.raw()?;
        let m = self.mark();
        let slow = self.b.new_label();
        let done = self.b.new_label();
        let k48 = self.c64(48)?;
        let t = self.bin(Op::I64ShrU, a, k48)?;
        let c = self.c64(i64::from(abi::TAG_MIN))?;
        let t = self.bin(Op::I64LtU, t, c)?;
        self.b.br_ifz(t, slow);
        self.b.op2(Op::F64ReinterpretI64, d, a);
        self.b.jmp(done);
        self.b.bind(slow);
        let w = self.host("to_f64", &[HArg::R(a)])?;
        self.b.mov(d, w);
        self.b.bind(done);
        self.release(m);
        Ok(d)
    }

    pub fn unbox_bool(&mut self, a: u16) -> CResult<u16> {
        let d = self.raw()?;
        let m = self.mark();
        let slow = self.b.new_label();
        let done = self.b.new_label();
        let k48 = self.c64(48)?;
        let t = self.bin(Op::I64ShrU, a, k48)?;
        let c = self.c64(i64::from(abi::TAG_BOOL))?;
        let t = self.bin(Op::I64Ne, t, c)?;
        self.b.br_if(t, slow);
        let one = self.c64(1)?;
        self.b.op3(Op::I64And, d, a, one);
        self.b.jmp(done);
        self.b.bind(slow);
        // not a bool: `unbox_i64` traps for non-numbers; a number is a type error as well
        self.host("unbox_i64", &[HArg::R(a)])?;
        self.host("trap", &[HArg::I32(abi::TRAP_NOT_BOOL)])?;
        self.b.unreachable();
        self.b.bind(done);
        self.release(m);
        Ok(d)
    }

    pub fn unbox_entity(&mut self, a: u16) -> CResult<u16> {
        self.host_raw("unbox_entity", &[HArg::R(a)])
    }

    /// Traps unless `a` is a value of kind `code` (`T_STR`, `T_LIST`, `T_DICT`).
    pub fn check_kind(&mut self, a: u16, code: i32) -> CResult<()> {
        let m = self.mark();
        let t = self.host_raw("type_of", &[HArg::R(a)])?;
        let c = self.c32(code)?;
        let ne = self.bin(Op::I32Ne, t, c)?;
        let l = self.defer(TrapKind::Kind(code), a, 0);
        self.b.br_if(ne, l);
        self.release(m);
        Ok(())
    }

    // ---- conversion between static types -------------------------------------------------

    /// Converts `v` of static type `from` into a value of static type `to` (the checker allowed
    /// it): int -> float, boxing into `Any`, checked unboxing out of `Any`.
    pub fn coerce(&mut self, v: V, from: &Type, to: &Type) -> CResult<V> {
        if from == to {
            return Ok(v);
        }
        let sp = self.span;
        match (from, to) {
            (Type::Void, _) => err(sp, "this expression has no value"),
            (Type::Int, Type::Float) => {
                let r = v.reg(sp)?;
                Ok(V::F(self.un(Op::F64ConvertI64S, r)?))
            }
            (Type::Vec2, Type::Vec2) => Ok(v),
            (Type::Struct(a), Type::OptStruct(b)) if a == b => {
                let V::S(base, _) = v else { return internal(sp, "struct value expected") };
                let flag = self.c32(1)?;
                Ok(V::S(base, flag))
            }
            (Type::Null, Type::OptStruct(n)) => self.zero_struct(n, Some(false)),
            (_, Type::Any | Type::Null) => Ok(V::A(self.box_v(v, from)?)),
            (Type::Any | Type::Null, Type::Vec2) => self.unpack_vec2(v.reg(sp)?),
            (Type::Any | Type::Null, Type::VecN(n)) => self.unpack_vecn(v.reg(sp)?, *n),
            (Type::Any | Type::Null, Type::Struct(n)) => self.unpack_struct(v.reg(sp)?, n),
            (Type::Any, Type::OptStruct(n)) => self.unpack_opt_struct(v.reg(sp)?, n),
            (Type::Any | Type::Null, Type::Int) => Ok(V::I(self.unbox_int(v.reg(sp)?)?)),
            (Type::Any | Type::Null, Type::Float) => Ok(V::F(self.unbox_float(v.reg(sp)?)?)),
            (Type::Any | Type::Null, Type::Bool) => Ok(V::B(self.unbox_bool(v.reg(sp)?)?)),
            (Type::Any | Type::Null, Type::Entity) => Ok(V::I(self.unbox_entity(v.reg(sp)?)?)),
            (Type::Any | Type::Null, Type::Str) => {
                let r = v.reg(sp)?;
                self.check_kind(r, abi::T_STR)?;
                Ok(v)
            }
            (Type::Any | Type::Null, Type::Bytes) => {
                let r = v.reg(sp)?;
                self.check_kind(r, abi::T_BYTES)?;
                Ok(v)
            }
            (Type::Any | Type::Null, Type::List(_)) => {
                self.check_list_or_script(v.reg(sp)?)?;
                Ok(v)
            }
            (Type::Any | Type::Null, Type::Dict(..)) => {
                let r = v.reg(sp)?;
                self.check_kind(r, abi::T_DICT)?;
                Ok(v)
            }
            (Type::List(_), Type::List(_)) | (Type::Dict(..), Type::Dict(..)) => Ok(v),
            _ => self.coerce_ext(v, from, to),
        }
    }

    // ---- constants -------------------------------------------------------------------------

    /// A constant as a boxed `Any` register.
    pub fn boxed_const(&mut self, c: &ConstValue) -> CResult<u16> {
        match c {
            ConstValue::Null => {
                let d = self.any()?;
                self.b.const_i64(d, abi::NULL.cast_signed());
                Ok(d)
            }
            ConstValue::Bool(b) => {
                let d = self.any()?;
                self.b.const_i64(d, abi::box_bool(*b).cast_signed());
                Ok(d)
            }
            ConstValue::Int(i) => match abi::box_int48(*i) {
                Some(bits) => {
                    let d = self.any()?;
                    self.b.const_i64(d, bits.cast_signed());
                    Ok(d)
                }
                None => {
                    let d = self.any()?;
                    let m = self.mark();
                    let r = self.c64(*i)?;
                    let x = self.box_int(r)?;
                    self.b.mov(d, x);
                    self.release(m);
                    Ok(d)
                }
            },
            ConstValue::Float(f) => {
                let d = self.any()?;
                self.b.const_i64(d, abi::box_f64(*f).cast_signed());
                Ok(d)
            }
            ConstValue::Str(s) => self.str_const(s),
        }
    }

    /// A constant as a value of static type `ty` (`Any`-class types get it boxed).
    pub fn const_v(&mut self, c: &ConstValue, ty: &Type) -> CResult<V> {
        Ok(match (ty, c) {
            (Type::Int, ConstValue::Int(i)) => V::I(self.c64(*i)?),
            (Type::Float, ConstValue::Int(i)) => V::F(self.cf64(crate::num::f64_of_int(*i))?),
            (Type::Float, ConstValue::Float(f)) => V::F(self.cf64(*f)?),
            (Type::Bool, ConstValue::Bool(b)) => V::B(self.c32(i32::from(*b))?),
            _ => V::A(self.boxed_const(c)?),
        })
    }

    // ---- integer arithmetic (overflow traps) ---------------------------------------------

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other operators share one rule")]
    pub fn int_arith(&mut self, op: BinOp, a: u16, b: u16) -> CResult<V> {
        let d = self.raw()?;
        let m = self.mark();
        match op {
            BinOp::Add => {
                self.b.op3(Op::I64Add, d, a, b);
                let t1 = self.bin(Op::I64Xor, a, d)?;
                let t2 = self.bin(Op::I64Xor, b, d)?;
                let t = self.bin(Op::I64And, t1, t2)?;
                let z = self.c64(0)?;
                let neg = self.bin(Op::I64LtS, t, z)?;
                let l = self.defer(TrapKind::IntBin(abi::BINOP_ADD), a, b);
                self.b.br_if(neg, l);
            }
            BinOp::Sub => {
                self.b.op3(Op::I64Sub, d, a, b);
                let t1 = self.bin(Op::I64Xor, a, b)?;
                let t2 = self.bin(Op::I64Xor, a, d)?;
                let t = self.bin(Op::I64And, t1, t2)?;
                let z = self.c64(0)?;
                let neg = self.bin(Op::I64LtS, t, z)?;
                let l = self.defer(TrapKind::IntBin(abi::BINOP_SUB), a, b);
                self.b.br_if(neg, l);
            }
            _ => {
                // Mul
                let ok = self.b.new_label();
                let special = self.b.new_label();
                let l = self.defer(TrapKind::IntBin(abi::BINOP_MUL), a, b);
                self.b.op3(Op::I64Mul, d, a, b);
                let z = self.c64(0)?;
                let t = self.bin(Op::I64Eq, a, z)?;
                self.b.br_if(t, ok);
                let m1 = self.c64(-1)?;
                let t = self.bin(Op::I64Eq, a, m1)?;
                self.b.br_if(t, special);
                let q = self.bin(Op::I64DivS, d, a)?;
                let t = self.bin(Op::I64Ne, q, b)?;
                self.b.br_if(t, l);
                self.b.jmp(ok);
                self.b.bind(special);
                let min = self.c64(i64::MIN)?;
                let t = self.bin(Op::I64Eq, b, min)?;
                self.b.br_if(t, l);
                self.b.bind(ok);
            }
        }
        self.release(m);
        Ok(V::I(d))
    }

    /// `-a` on an int; traps on `i64::MIN`.
    pub fn int_neg(&mut self, a: u16) -> CResult<u16> {
        let d = self.raw()?;
        let m = self.mark();
        let min = self.c64(i64::MIN)?;
        let t = self.bin(Op::I64Eq, a, min)?;
        let l = self.defer(TrapKind::IntUn(abi::UNOP_NEG), a, 0);
        self.b.br_if(t, l);
        let z = self.c64(0)?;
        self.b.op3(Op::I64Sub, d, z, a);
        self.release(m);
        Ok(d)
    }

    /// Python floor division / modulo on ints; division by zero and `MIN // -1` trap.
    pub fn int_floordiv_mod(&mut self, op: BinOp, a: u16, b: u16) -> CResult<V> {
        let code = if op == BinOp::FloorDiv { abi::BINOP_FLOORDIV } else { abi::BINOP_MOD };
        let d = self.raw()?;
        let m = self.mark();
        let l = self.defer(TrapKind::IntBin(code), a, b);
        let z = self.c64(0)?;
        let t = self.bin(Op::I64Eq, b, z)?;
        self.b.br_if(t, l);
        let neg_case = self.b.new_label();
        let end = self.b.new_label();
        let m1 = self.c64(-1)?;
        let t = self.bin(Op::I64Eq, b, m1)?;
        self.b.br_if(t, neg_case);
        let r = self.bin(Op::I64RemS, a, b)?;
        let x = self.bin(Op::I64Xor, r, b)?;
        let ng = self.bin(Op::I64LtS, x, z)?;
        let nz = self.bin(Op::I64Ne, r, z)?;
        let adj = self.bin(Op::I32And, ng, nz)?;
        if op == BinOp::FloorDiv {
            let q = self.bin(Op::I64DivS, a, b)?;
            self.b.mov(d, q);
            self.b.br_ifz(adj, end);
            let one = self.c64(1)?;
            self.b.op3(Op::I64Sub, d, q, one);
            self.b.jmp(end);
            self.b.bind(neg_case);
            let min = self.c64(i64::MIN)?;
            let t = self.bin(Op::I64Eq, a, min)?;
            self.b.br_if(t, l);
            self.b.op3(Op::I64Sub, d, z, a);
        } else {
            self.b.mov(d, r);
            self.b.br_ifz(adj, end);
            self.b.op3(Op::I64Add, d, r, b);
            self.b.jmp(end);
            self.b.bind(neg_case);
            self.b.const_i64(d, 0);
        }
        self.b.bind(end);
        self.release(m);
        Ok(V::I(d))
    }

    /// Float `//` and `%` (Python floor semantics); a zero divisor traps.
    fn float_floordiv_mod(&mut self, op: BinOp, a: u16, b: u16) -> CResult<V> {
        let code = if op == BinOp::FloorDiv { abi::BINOP_FLOORDIV } else { abi::BINOP_MOD };
        let d = self.raw()?;
        let m = self.mark();
        let z = self.cf64(0.0)?;
        let t = self.bin(Op::F64Eq, b, z)?;
        let l = self.defer(TrapKind::FloatBin(code), a, b);
        self.b.br_if(t, l);
        let q = self.bin(Op::F64Div, a, b)?;
        let fq = self.un(Op::F64Floor, q)?;
        if op == BinOp::FloorDiv {
            self.b.mov(d, fq);
        } else {
            let p = self.bin(Op::F64Mul, b, fq)?;
            self.b.op3(Op::F64Sub, d, a, p);
        }
        self.release(m);
        Ok(V::F(d))
    }

    fn float_reg(&mut self, v: V, t: &Type) -> CResult<u16> {
        let r = v.reg(self.span)?;
        if *t == Type::Int { self.un(Op::F64ConvertI64S, r) } else { Ok(r) }
    }

    /// Bitwise operators on signed 64-bit ints; shift counts outside `0..64` trap.
    #[expect(clippy::wildcard_enum_match_arm, reason = "only bitwise operators reach int_bit")]
    fn int_bit(&mut self, op: BinOp, a: u16, b: u16) -> CResult<V> {
        match op {
            BinOp::BitAnd => Ok(V::I(self.bin(Op::I64And, a, b)?)),
            BinOp::BitOr => Ok(V::I(self.bin(Op::I64Or, a, b)?)),
            BinOp::BitXor => Ok(V::I(self.bin(Op::I64Xor, a, b)?)),
            BinOp::Shl | BinOp::Shr => {
                let code = if op == BinOp::Shl { abi::BINOP_SHL } else { abi::BINOP_SHR };
                let d = self.raw()?;
                let m = self.mark();
                // Unsigned compare catches both negative counts and counts >= 64 in one check.
                let lim = self.c64(64)?;
                let bad = self.bin(Op::I64GeU, b, lim)?;
                let lbl = self.defer(TrapKind::IntBin(code), a, b);
                self.b.br_if(bad, lbl);
                self.b.op3(if op == BinOp::Shl { Op::I64Shl } else { Op::I64ShrS }, d, a, b);
                self.release(m);
                Ok(V::I(d))
            }
            _ => internal(self.span, "unexpected bitwise operator"),
        }
    }

    /// `l op r` for the arithmetic and bitwise operators; `res` is the checker's result type.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the other operators share one rule")]
    #[allow(clippy::too_many_arguments)] // both operands travel with their static types
    pub fn arith(&mut self, op: BinOp, l: V, lt: &Type, r: V, rt: &Type, res: &Type, span: Span) -> CResult<V> {
        if *lt == Type::Vec2 || *rt == Type::Vec2 {
            self.loc(span);
            return self.vec2_arith(op, l, lt, r, rt);
        }
        match (lt, rt) {
            (Type::Int, Type::Int) if !matches!(op, BinOp::Pow) => {
                let (a, b) = (l.reg(span)?, r.reg(span)?);
                self.loc(span);
                match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul => self.int_arith(op, a, b),
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => self.int_bit(op, a, b),
                    BinOp::Div => {
                        let d = self.raw()?;
                        let m = self.mark();
                        let z = self.c64(0)?;
                        let t = self.bin(Op::I64Eq, b, z)?;
                        let lbl = self.defer(TrapKind::IntBin(abi::BINOP_DIV), a, b);
                        self.b.br_if(t, lbl);
                        let fa = self.un(Op::F64ConvertI64S, a)?;
                        let fb = self.un(Op::F64ConvertI64S, b)?;
                        self.b.op3(Op::F64Div, d, fa, fb);
                        self.release(m);
                        Ok(V::F(d))
                    }
                    _ => self.int_floordiv_mod(op, a, b),
                }
            }
            (a, b) if a.is_numeric() && b.is_numeric() && !matches!(op, BinOp::Pow) => {
                let fa = self.float_reg(l, lt)?;
                let fb = self.float_reg(r, rt)?;
                self.loc(span);
                match op {
                    BinOp::Add => Ok(V::F(self.bin(Op::F64Add, fa, fb)?)),
                    BinOp::Sub => Ok(V::F(self.bin(Op::F64Sub, fa, fb)?)),
                    BinOp::Mul => Ok(V::F(self.bin(Op::F64Mul, fa, fb)?)),
                    BinOp::Div => Ok(V::F(self.bin(Op::F64Div, fa, fb)?)),
                    _ => self.float_floordiv_mod(op, fa, fb),
                }
            }
            (Type::Str, Type::Str) if op == BinOp::Add => {
                let (a, b) = (l.reg(span)?, r.reg(span)?);
                self.loc(span);
                Ok(V::A(self.host_any("str_concat", &[HArg::R(a), HArg::R(b)])?))
            }
            _ => {
                let Some(code) = binop_code(op) else {
                    return internal(span, "unsupported operator");
                };
                let a = self.box_v(l, lt)?;
                let b = self.box_v(r, rt)?;
                self.loc(span);
                let x = self.binop_any(code, a, b)?;
                self.coerce(V::A(x), &Type::Any, res)
            }
        }
    }

    // ---- Vec2 ------------------------------------------------------------------------------

    fn vec2_arith(&mut self, op: BinOp, l: V, lt: &Type, r: V, rt: &Type) -> CResult<V> {
        let sp = self.span;
        match (l, r, op) {
            (V::W(ax, ay), s, BinOp::Div) if !matches!(s, V::W(..)) => {
                let k = self.float_reg(s, rt)?;
                let x = self.bin(Op::F64Div, ax, k)?;
                let y = self.bin(Op::F64Div, ay, k)?;
                Ok(V::W(x, y))
            }
            (V::W(ax, ay), V::W(bx, by), BinOp::Add | BinOp::Sub) => {
                let o = if op == BinOp::Add { Op::F64Add } else { Op::F64Sub };
                let x = self.bin(o, ax, bx)?;
                let y = self.bin(o, ay, by)?;
                Ok(V::W(x, y))
            }
            (V::W(ax, ay), s, BinOp::Mul) | (s, V::W(ax, ay), BinOp::Mul) => {
                let st = if matches!(l, V::W(..)) { rt } else { lt };
                let k = self.float_reg(s, st)?;
                let x = self.bin(Op::F64Mul, ax, k)?;
                let y = self.bin(Op::F64Mul, ay, k)?;
                Ok(V::W(x, y))
            }
            _ => err(sp, format!("unsupported Vec2 operation `{}`", op.symbol())),
        }
    }

    // ---- comparisons ---------------------------------------------------------------------

    /// `l op r` for `== != < <= > >= in not in`; the result is a raw i32 bool.
    pub fn compare(&mut self, op: BinOp, l: V, lt: &Type, r: V, rt: &Type, span: Span) -> CResult<V> {
        use BinOp::{Eq, Ge, Gt, In, Le, Lt, Ne, NotIn};
        if matches!(op, In | NotIn) {
            let a = self.box_v(l, lt)?;
            let b = self.box_v(r, rt)?;
            self.loc(span);
            let x = self.binop_any(abi::BINOP_IN, a, b)?;
            let t = self.c64(abi::TRUE.cast_signed())?;
            let mut res = self.bin(Op::I64Eq, x, t)?;
            if op == NotIn {
                res = self.un(Op::I32Eqz, res)?;
            }
            return Ok(V::B(res));
        }
        let eqne = matches!(op, Eq | Ne);
        // numbers
        if lt.is_numeric() && rt.is_numeric() {
            let both_int = *lt == Type::Int && *rt == Type::Int;
            let (a, b) = if both_int { (l.reg(span)?, r.reg(span)?) } else { (self.float_reg(l, lt)?, self.float_reg(r, rt)?) };
            let o = match (op, both_int) {
                (Eq, true) => Op::I64Eq,
                (Ne, true) => Op::I64Ne,
                (Lt, true) => Op::I64LtS,
                (Le, true) => Op::I64LeS,
                (Gt, true) => Op::I64GtS,
                (Ge, true) => Op::I64GeS,
                (Eq, false) => Op::F64Eq,
                (Ne, false) => Op::F64Ne,
                (Lt, false) => Op::F64Lt,
                (Le, false) => Op::F64Le,
                (Gt, false) => Op::F64Gt,
                _ => Op::F64Ge,
            };
            return Ok(V::B(self.bin(o, a, b)?));
        }
        if eqne {
            match (lt, rt) {
                (Type::Bool, Type::Bool) => {
                    let o = if op == Eq { Op::I32Eq } else { Op::I32Ne };
                    return Ok(V::B(self.bin(o, l.reg(span)?, r.reg(span)?)?));
                }
                (Type::Entity, Type::Entity) => {
                    let o = if op == Eq { Op::I64Eq } else { Op::I64Ne };
                    return Ok(V::B(self.bin(o, l.reg(span)?, r.reg(span)?)?));
                }
                (Type::Vec2, Type::Vec2) => {
                    if let (V::W(ax, ay), V::W(bx, by)) = (l, r) {
                        let ex = self.bin(Op::F64Eq, ax, bx)?;
                        let ey = self.bin(Op::F64Eq, ay, by)?;
                        let both = self.bin(Op::I32And, ex, ey)?;
                        let res = if op == Eq { both } else { self.un(Op::I32Eqz, both)? };
                        return Ok(V::B(res));
                    }
                }
                _ => {}
            }
            let a = self.box_v(l, lt)?;
            let b = self.box_v(r, rt)?;
            self.loc(span);
            let e = self.host_raw("eq", &[HArg::R(a), HArg::R(b)])?;
            let res = if op == Eq { e } else { self.un(Op::I32Eqz, e)? };
            return Ok(V::B(res));
        }
        // ordering on strings / dynamic values
        let code = binop_code(op).unwrap_or(abi::BINOP_LT);
        let a = self.box_v(l, lt)?;
        let b = self.box_v(r, rt)?;
        self.loc(span);
        let x = self.binop_any(code, a, b)?;
        let t = self.c64(abi::TRUE.cast_signed())?;
        Ok(V::B(self.bin(Op::I64Eq, x, t)?))
    }

    /// Python truthiness of a value as a raw i32 register.
    pub fn truth_v(&mut self, v: V, ty: &Type) -> CResult<u16> {
        match v {
            V::B(r) => Ok(r),
            V::I(r) => {
                if *ty == Type::Entity {
                    let a = self.box_entity(r)?;
                    self.host_raw("truthy", &[HArg::R(a)])
                } else {
                    let z = self.c64(0)?;
                    self.bin(Op::I64Ne, r, z)
                }
            }
            V::F(r) => {
                let z = self.cf64(0.0)?;
                self.bin(Op::F64Ne, r, z)
            }
            V::A(r) => self.host_raw("truthy", &[HArg::R(r)]),
            V::W(..) | V::M(..) | V::S(..) => err(self.span, "a vector or struct has no truth value"),
            V::Void => err(self.span, "this expression has no value"),
        }
    }
}
