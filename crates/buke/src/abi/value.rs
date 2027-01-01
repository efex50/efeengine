//! NaN-boxed `Any` tag constants, type and operator codes, handle helpers and decoder.

/// Shift of the tag (the top 16 bits).
pub const TAG_SHIFT: u32 = 48;
/// Mask of the 48-bit payload.
pub const PAYLOAD_MASK: u64 = (1u64 << TAG_SHIFT) - 1;

/// Smallest top16 that is a tag rather than an `f64`.
pub const TAG_MIN: u16 = 0xFFF8;
pub const TAG_NULL: u16 = 0xFFF8;
pub const TAG_BOOL: u16 = 0xFFF9;
pub const TAG_INT: u16 = 0xFFFA;
pub const TAG_SYM: u16 = 0xFFFB;
pub const TAG_FUNC: u16 = 0xFFFC;
pub const TAG_RESERVED: u16 = 0xFFFD;
pub const TAG_WEAK: u16 = 0xFFFE;
pub const TAG_OBJ: u16 = 0xFFFF;

#[expect(clippy::as_conversions, reason = "`u16` to `u64` is lossless and `From` is not const")]
const fn tag_bits(tag: u16) -> u64 {
    (tag as u64) << TAG_SHIFT
}

/// The canonical NaN every NaN is boxed as.
pub const CANON_NAN: u64 = 0x7FF8_0000_0000_0000;
pub const NULL: u64 = tag_bits(TAG_NULL);
pub const FALSE: u64 = tag_bits(TAG_BOOL);
pub const TRUE: u64 = FALSE | 1;

/// Range of a small int (48-bit two's complement).
pub const INT48_MIN: i64 = -(1i64 << 47);
pub const INT48_MAX: i64 = (1i64 << 47) - 1;

/// Bits of the slot index in a handle payload.
pub const SLOT_BITS: u32 = 20;
/// Bits of the generation in a handle payload.
pub const GEN_BITS: u32 = 28;
/// Number of addressable slots.
pub const MAX_SLOTS: u32 = 1 << SLOT_BITS;
/// Largest generation; a slot that would exceed it is retired.
pub const MAX_GEN: u32 = (1 << GEN_BITS) - 1;
const GEN_MASK: u64 = (1u64 << GEN_BITS) - 1;

/// Type codes returned by `buke.type_of`.
pub const T_NULL: i32 = 0;
pub const T_BOOL: i32 = 1;
pub const T_INT: i32 = 2;
pub const T_FLOAT: i32 = 3;
pub const T_STR: i32 = 4;
pub const T_BYTES: i32 = 5;
pub const T_LIST: i32 = 6;
pub const T_DICT: i32 = 7;
pub const T_ENTITY: i32 = 8;
pub const T_SYMBOL: i32 = 9;
pub const T_FUNC: i32 = 10;
/// A weak handle (a dead weak reads as null).
pub const T_WEAK: i32 = 11;
/// A boxed struct or vector value (its layout id is returned by `buke.value_layout`).
pub const T_VALUE: i32 = 12;
/// A plain or `@script` class instance.
pub const T_INSTANCE: i32 = 13;
/// An internal mutable capture cell.
pub const T_CELL: i32 = 14;

/// Type-test kind codes for `buke.is_type(value, kind, id)` (matches `metadata::RuntimeType`).
pub const TY_ANY: i32 = 0;
pub const TY_NULL: i32 = 1;
pub const TY_BOOL: i32 = 2;
pub const TY_INT: i32 = 3;
pub const TY_FLOAT: i32 = 4;
pub const TY_STR: i32 = 5;
pub const TY_BYTES: i32 = 6;
pub const TY_LIST: i32 = 7;
pub const TY_DICT: i32 = 8;
pub const TY_ENTITY: i32 = 9;
pub const TY_CALLABLE: i32 = 10;
pub const TY_VALUE: i32 = 11;
pub const TY_OPT_VALUE: i32 = 12;
pub const TY_CLASS: i32 = 13;

/// Start of the 8 KiB raw lane transfer buffer: `0x0500 ..= 0x24FF`.
pub const LANE_BUF_PTR: u64 = 0x0500;
/// Size of the raw lane transfer buffer in bytes (1024 lanes of 8 bytes).
pub const LANE_BUF_CAP: u64 = 8192;
/// Maximum number of 64-bit scalar lanes in a boxed value layout.
pub const MAX_VALUE_LANES: u32 = 1024;

/// `buke.binop` operator codes.
pub const BINOP_ADD: i32 = 0;
pub const BINOP_SUB: i32 = 1;
pub const BINOP_MUL: i32 = 2;
pub const BINOP_DIV: i32 = 3;
pub const BINOP_FLOORDIV: i32 = 4;
pub const BINOP_MOD: i32 = 5;
pub const BINOP_POW: i32 = 6;
pub const BINOP_EQ: i32 = 7;
pub const BINOP_NE: i32 = 8;
pub const BINOP_LT: i32 = 9;
pub const BINOP_LE: i32 = 10;
pub const BINOP_GT: i32 = 11;
pub const BINOP_GE: i32 = 12;
pub const BINOP_IN: i32 = 13;
pub const BINOP_BIT_AND: i32 = 14;
pub const BINOP_BIT_OR: i32 = 15;
pub const BINOP_BIT_XOR: i32 = 16;
pub const BINOP_SHL: i32 = 17;
pub const BINOP_SHR: i32 = 18;

/// `buke.unop` operator codes.
pub const UNOP_NEG: i32 = 0;
pub const UNOP_NOT: i32 = 1;
pub const UNOP_POS: i32 = 2;
pub const UNOP_BIT_NOT: i32 = 3;

/// Boxes an `f64`; every NaN becomes [`CANON_NAN`] so it can never look like a tagged value.
#[inline]
pub fn box_f64(v: f64) -> u64 {
    if v.is_nan() { CANON_NAN } else { v.to_bits() }
}

/// Boxes a small int; `None` if `v` is outside `INT48_MIN..=INT48_MAX`.
#[inline]
pub fn box_int48(v: i64) -> Option<u64> {
    if (INT48_MIN..=INT48_MAX).contains(&v) { Some((u64::from(TAG_INT) << TAG_SHIFT) | (v.cast_unsigned() & PAYLOAD_MASK)) } else { None }
}

#[inline]
pub fn box_bool(b: bool) -> u64 {
    if b { TRUE } else { FALSE }
}

#[inline]
pub fn box_sym(id: u32) -> u64 {
    (u64::from(TAG_SYM) << TAG_SHIFT) | u64::from(id)
}

#[inline]
pub fn box_func(table: u32, arity: u16) -> u64 {
    (u64::from(TAG_FUNC) << TAG_SHIFT) | (u64::from(arity) << 32) | u64::from(table)
}

/// The handle payload `(slot << GEN_BITS) | generation`; out-of-range inputs are masked.
#[inline]
pub fn handle(slot: u32, generation: u32) -> u64 {
    ((u64::from(slot) & u64::from(MAX_SLOTS).saturating_sub(1)) << GEN_BITS) | (u64::from(generation) & GEN_MASK)
}

/// A strong (owning) reference to object `slot` of generation `generation`.
#[inline]
pub fn box_obj(slot: u32, generation: u32) -> u64 {
    (u64::from(TAG_OBJ) << TAG_SHIFT) | handle(slot, generation)
}

/// A weak reference to object `slot` of generation `generation`.
#[inline]
pub fn box_weak(slot: u32, generation: u32) -> u64 {
    (u64::from(TAG_WEAK) << TAG_SHIFT) | handle(slot, generation)
}

/// The top 16 bits.
#[inline]
pub fn tag(bits: u64) -> u16 {
    crate::num::u16_of(bits >> TAG_SHIFT)
}

/// True if `bits` is an `f64` (not a tagged value).
#[inline]
pub fn is_f64(bits: u64) -> bool {
    tag(bits) < TAG_MIN
}

/// Sign-extends the 48-bit payload.
#[inline]
fn sext48(bits: u64) -> i64 {
    (bits << 16).cast_signed() >> 16
}

/// A decoded `Any`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    F64(f64),
    Null,
    Bool(bool),
    Int(i64),
    Sym(u32),
    Func {
        table: u32,
        arity: u16,
    },
    /// Tag `0xFFFD`; the raw payload.
    Reserved(u64),
    Weak {
        slot: u32,
        gen_: u32,
    },
    Obj {
        slot: u32,
        gen_: u32,
    },
}

/// Decodes a NaN-box. Total: every bit pattern decodes to something.
pub fn decode(bits: u64) -> Value {
    let p = bits & PAYLOAD_MASK;
    let handle_parts = || (crate::num::u32_of(p >> GEN_BITS), crate::num::u32_of(p & GEN_MASK));
    match tag(bits) {
        t if t < TAG_MIN => Value::F64(f64::from_bits(bits)),
        TAG_NULL => Value::Null,
        TAG_BOOL => Value::Bool(p != 0),
        TAG_INT => Value::Int(sext48(bits)),
        TAG_SYM => Value::Sym(crate::num::u32_of(p & 0xFFFF_FFFF)),
        TAG_FUNC => Value::Func { table: crate::num::u32_of(p & 0xFFFF_FFFF), arity: crate::num::u16_of((p >> 32) & 0xFFFF) },
        TAG_RESERVED => Value::Reserved(p),
        TAG_WEAK => {
            let (slot, gen_) = handle_parts();
            Value::Weak { slot, gen_ }
        }
        _ => {
            let (slot, gen_) = handle_parts();
            Value::Obj { slot, gen_ }
        }
    }
}
