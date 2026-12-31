//! The Buke value ABI: 64-bit NaN-boxing, type codes, operator codes, GC root maps and the
//! lowered signatures of the `buke.*` host functions.
//!
//! Layout of an `Any` (an `i64` at the VM level, handled here as `u64` bits), by the top 16 bits:
//!
//! | top16            | meaning                                                          |
//! |------------------|------------------------------------------------------------------|
//! | `< 0xFFF8`       | an `f64` (canonical NaN is `0x7FF8_0000_0000_0000`)              |
//! | `0xFFF8`         | null (payload 0)                                                 |
//! | `0xFFF9`         | bool (payload 0 or 1)                                            |
//! | `0xFFFA`         | small int, i48 two's complement in the low 48 bits               |
//! | `0xFFFB`         | symbol (u32 in the low 32 bits)                                  |
//! | `0xFFFC`         | function reference (table index in bits 0..32, arity in 32..48)  |
//! | `0xFFFD`         | reserved                                                         |
//! | `0xFFFE`         | weak handle                                                      |
//! | `0xFFFF`         | strong handle                                                    |
//!
//! A handle payload is `(slot << GEN_BITS) | generation`: 20 bits of slot, 28 bits of
//! generation. Generations start at 1; generation 0 is never valid. When a slot's generation
//! would wrap past [`MAX_GEN`] the slot is retired (never reused), so a stale handle can never
//! alias a new object.

use efevm::ValType;
use std::collections::BTreeMap;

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

/// Precise GC roots of a compiled module, supplied next to it (never stored in `.efvm`).
///
/// A site key is `(function index in the whole index space, pc)` where `pc` is the instruction
/// index AFTER a call (`Frame::pc` of a caller; the innermost `pc` after a host yield). The
/// value lists the frame-relative registers that hold an `Any` at that site.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RootMaps {
    pub sites: BTreeMap<(u32, u32), Vec<u16>>,
    /// Indices of the globals that hold an `Any`.
    pub globals: Vec<u32>,
}

const A: ValType = ValType::I64;
const I: ValType = ValType::I32;

/// Lowered signature and GC result-root mask of one `buke.*` host function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostFuncDesc {
    pub name: &'static str,
    pub params: &'static [ValType],
    pub results: &'static [ValType],
    /// Bit `j` is set when result `j` holds a boxed `Any` (a GC root right after the call).
    pub result_root_mask: u32,
}

impl HostFuncDesc {
    /// Whether result `j` holds a boxed `Any`.
    #[inline]
    pub fn result_is_any(self, j: usize) -> bool {
        u32::try_from(j).ok().and_then(|shift| 1u32.checked_shl(shift)).is_some_and(|bit| (self.result_root_mask & bit) != 0)
    }
}

macro_rules! define_host_funcs {
    ($($name:literal, $params:expr, $results:expr, $mask:expr;)*) => {
        /// Every `buke.*` host function with its lowered efevm signature and result-root mask.
        /// `Any`, `i64`, entities, pointers and `str` (ptr, len) lower to `I64`; `i32` and `bool` to `I32`.
        /// Append-only so earlier indices remain stable.
        pub const HOST_FUNCS: &[HostFuncDesc] = &[
            $(HostFuncDesc { name: $name, params: $params, results: $results, result_root_mask: $mask },)*
        ];

        /// Tuple signature view `(name, params, results)` generated from [`HOST_FUNCS`].
        pub const HOST_FUNC_SIGS: &[(&str, &[ValType], &[ValType])] = &[
            $(($name, $params, $results),)*
        ];
    };
}

/// Names of `buke.*` host functions that require decoded `BKRM` v2 runtime metadata.
///
/// Modules importing any function listed here without valid v2 metadata are refused before
/// installation; extend alongside [`HOST_FUNCS`].
pub const META_REQUIRED_FUNCS: &[&str] = &[
    "value_box",
    "value_unpack",
    "value_marshal",
    "get_attr",
    "with_attr",
    "new_obj",
    "get_slot",
    "set_slot",
    "set_attr",
    "is_instance",
    "is_type",
    "resolve_method",
    "bind_method",
    "closure_new",
    "resolve_call",
    "resolve_attr_call",
    "task_spawn",
];

/// Whether `buke.<name>` requires `BKRM` v2 runtime metadata (checks [`META_REQUIRED_FUNCS`]).
#[inline]
pub fn host_requires_meta(name: &str) -> bool {
    host_requires_meta_in(name, META_REQUIRED_FUNCS)
}

/// Checks whether `buke.<name>` is in `required` (used by [`host_requires_meta`] and tests with
/// synthetic entries).
#[inline]
pub fn host_requires_meta_in(name: &str, required: &[&str]) -> bool {
    required.contains(&name)
}

define_host_funcs! {
    "box_i64", &[A], &[A], 0b001;
    "unbox_i64", &[A], &[A], 0;
    "box_entity", &[A], &[A], 0b001;
    "unbox_entity", &[A], &[A], 0;
    "to_f64", &[A], &[ValType::F64], 0;
    "type_of", &[A], &[I], 0;
    "truthy", &[A], &[I], 0;
    // str: (ptr, len)
    "str_lit", &[A, A], &[A], 0b001;
    "str_concat", &[A, A], &[A], 0b001;
    "str_len", &[A], &[A], 0;
    "str_slice", &[A, A, A], &[A], 0b001;
    "str_export", &[A, A, A], &[A], 0;
    "to_str", &[A], &[A], 0b001;
    "repr", &[A], &[A], 0b001;
    "print", &[A], &[], 0;
    "eq", &[A, A], &[I], 0;
    "binop", &[I, A, A], &[I, A], 0b010;
    "unop", &[I, A], &[I, A], 0b010;
    "len", &[A], &[A], 0;
    "get_item", &[A, A], &[A], 0b001;
    "set_item", &[A, A, A], &[], 0;
    "iter_len", &[A], &[A], 0;
    "iter_at", &[A, A], &[A], 0b001;
    "list_new", &[A], &[A], 0b001;
    "list_len", &[A], &[A], 0;
    "list_get", &[A, A], &[A], 0b001;
    "list_set", &[A, A, A], &[], 0;
    "list_push", &[A, A], &[], 0;
    "list_pop", &[A], &[A], 0b001;
    "list_remove", &[A, A], &[A], 0b001;
    "dict_new", &[A], &[A], 0b001;
    "dict_len", &[A], &[A], 0;
    "dict_get", &[A, A, A], &[A], 0b001;
    "dict_set", &[A, A, A], &[], 0;
    "dict_has", &[A, A], &[I], 0;
    "dict_remove", &[A, A], &[I], 0;
    "dict_iter_at", &[A, A], &[I, A, A], 0b110;
    "gc_collect", &[], &[], 0;
    // B2 (D0): appended so the earlier indices stay put
    "trap", &[I], &[], 0;
    "int_of", &[A], &[A], 0b001;
    "float_of", &[A], &[A], 0b001;
    "list_copy", &[A], &[A], 0b001;
    "list_remove_value", &[A, A], &[], 0;
    "dict_keys", &[A], &[A], 0b001;
    // f-string formatting (appended so earlier indices stay put)
    "str_format", &[A, A], &[A], 0b001;
    // B3.1 boxed values (appended so earlier indices stay put)
    "value_box", &[I, A, I], &[A], 0b001;
    "value_unpack", &[A, I, A], &[], 0;
    "value_layout", &[A], &[I], 0;
    "value_marshal", &[A, A, A], &[I], 0;
    "get_attr", &[A, I], &[A], 0b001;
    "with_attr", &[A, I, A], &[A], 0b001;
    // B3.2/B3.3 objects, closures and dynamic calls (appended so earlier indices stay put)
    "new_obj", &[I], &[A], 0b001;
    "get_slot", &[A, I], &[A], 0b001;
    "set_slot", &[A, I, A], &[], 0;
    "set_attr", &[A, I, A], &[], 0;
    "is_instance", &[A, I], &[I], 0;
    "is_type", &[A, I, I], &[I], 0;
    "resolve_method", &[A, I], &[I], 0;
    "bind_method", &[A, I], &[A], 0b001;
    "cell_new", &[A], &[A], 0b001;
    "cell_get", &[A], &[A], 0b001;
    "cell_set", &[A, A], &[], 0;
    "closure_new", &[I, I], &[A], 0b001;
    "closure_set", &[A, I, A], &[], 0;
    "closure_get", &[A, I], &[A], 0b001;
    "resolve_call", &[A, I], &[I, A], 0b010;
    "resolve_attr_call", &[A, I, I], &[I, A], 0b010;
    // B3.4 bytes and cross-module copy ABI (appended so earlier indices stay put)
    "bytes_new", &[A], &[A], 0b001;
    "bytes_from_str", &[A], &[A], 0b001;
    "bytes_import", &[A, A], &[A], 0b001;
    "bytes_export", &[A, A, A], &[A], 0;
    "bytes_update", &[A, A, A], &[], 0;
    // B5.1 cooperative tasks (appended so earlier indices stay put)
    "task_spawn", &[A, A], &[], 0;
    "sleep", &[ValType::F64], &[], 0;
    "next_frame", &[], &[], 0;
    "perm_push", &[I], &[], 0;
    "perm_pop", &[], &[], 0;
}

/// Bitmask values for `buke.perm_push` (shared with `buke_rt::ExecPerm`).
pub const EXEC_PERM_NONE: u8 = 0;
pub const EXEC_PERM_AWAIT: u8 = 1 << 0;
pub const EXEC_PERM_SPAWN: u8 = 1 << 1;
pub const EXEC_PERM_BOTH: u8 = EXEC_PERM_AWAIT | EXEC_PERM_SPAWN;

/// `buke.trap` codes: failures of generated code that have no host function with a fitting
/// message of their own.
pub const TRAP_NOT_CALLABLE: i32 = 1;
pub const TRAP_WRONG_ARITY: i32 = 2;
pub const TRAP_STR_TOO_LONG: i32 = 3;
pub const TRAP_NOT_BOOL: i32 = 4;
pub const TRAP_UNDEFINED_NAME: i32 = 5;
/// A field of an optional struct (`world.get` result) was used while it was absent.
pub const TRAP_ABSENT_STRUCT: i32 = 6;
/// A `@provide` function returned an `int` outside the range of its declared `i32`/`u32`.
pub const TRAP_PROVIDE_RANGE: i32 = 7;
/// A field write through a dynamic temporary value required writeback.
pub const TRAP_TEMP_WRITEBACK: i32 = 8;
/// `events.send` received a dynamic value that is not a unique, scratch-fitting event payload.
pub const TRAP_NOT_EVENT: i32 = 9;
/// A bytes, struct or result buffer did not fit the 8 KiB bridge buffer (or remaining provider scratch).
pub const TRAP_BRIDGE_OVERFLOW: i32 = 10;
/// A provider returned a negative, oversized or mismatched length for a `str` or `bytes` buffer.
pub const TRAP_PROVIDE_RESULT_SIZE: i32 = 11;
/// A provider returned invalid UTF-8 bytes for a `str` result.
pub const TRAP_PROVIDE_UTF8: i32 = 12;
/// A dynamic value did not match a declared class type.
pub const TRAP_TYPE_MISMATCH: i32 = 13;
/// A standalone `main` function returned a value other than `null` or an `int` fitting signed `i32`.
pub const TRAP_MAIN_RESULT: i32 = 14;

/// The trap message of `buke.trap(code)`.
pub fn trap_message(code: i32) -> String {
    match code {
        TRAP_NOT_CALLABLE => "buke: call of a value that is not a function".into(),
        TRAP_WRONG_ARITY => "buke: wrong number of arguments in the call".into(),
        TRAP_STR_TOO_LONG => "buke: string is too long to pass to the engine (the limit is the 8 KiB bridge buffer)".into(),
        TRAP_NOT_BOOL => "buke: expected a bool".into(),
        TRAP_UNDEFINED_NAME => "buke: undefined name (not defined in this session)".into(),
        TRAP_ABSENT_STRUCT => "buke: the struct is absent (world.get found no such component; compare the result with `null` first)".into(),
        TRAP_PROVIDE_RANGE => "buke: the result of a @provide function does not fit its declared i32/u32 type".into(),
        TRAP_TEMP_WRITEBACK => "buke: cannot assign to a field of a temporary value (store it in a variable first)".into(),
        TRAP_NOT_EVENT => "buke: value is not the payload of a registered event".into(),
        TRAP_BRIDGE_OVERFLOW => "buke: value does not fit the 8 KiB bridge buffer or remaining provider scratch".into(),
        TRAP_PROVIDE_RESULT_SIZE => "buke: provider returned a negative, oversized or inconsistent str/bytes length".into(),
        TRAP_PROVIDE_UTF8 => "buke: provider returned invalid UTF-8 for a str result".into(),
        TRAP_TYPE_MISMATCH => "buke: value does not match the expected class type".into(),
        TRAP_MAIN_RESULT => "buke: main must return null or an int fitting signed i32".into(),
        other => format!("buke: trap (code {other})"),
    }
}

/// The descriptor of `buke.<name>`, if it exists.
pub fn host_desc(name: &str) -> Option<&'static HostFuncDesc> {
    HOST_FUNCS.iter().find(|d| d.name == name)
}

/// The lowered signature of `buke.<name>`, if it exists.
pub fn host_sig(name: &str) -> Option<(&'static [ValType], &'static [ValType])> {
    host_desc(name).map(|d| (d.params, d.results))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    #[test]
    fn floats_round_trip() {
        for v in [0.0, 1.5, -2.25, f64::MAX, f64::MIN_POSITIVE, 5e-324, f64::INFINITY, f64::NEG_INFINITY] {
            let b = box_f64(v);
            assert!(is_f64(b));
            assert_eq!(decode(b), Value::F64(v));
            assert_eq!(f64::from_bits(b).to_bits(), v.to_bits());
        }
    }

    #[test]
    fn negative_zero_and_infinities_are_floats() {
        let nz = box_f64(-0.0);
        assert_eq!(nz, 0x8000_0000_0000_0000);
        assert!(is_f64(nz));
        match decode(nz) {
            Value::F64(v) => assert!(v == 0.0 && v.is_sign_negative()),
            o => panic!("{o:?}"),
        }
        assert_eq!(box_f64(f64::NEG_INFINITY), 0xFFF0_0000_0000_0000);
        assert!(is_f64(box_f64(f64::NEG_INFINITY)));
    }

    #[test]
    fn nan_is_canonical() {
        assert_eq!(box_f64(f64::NAN), CANON_NAN);
        // payloads, including ones that would collide with tags if left alone
        for bits in [
            0x7FF8_0000_0000_0001u64,
            0x7FF0_0000_0000_0001,
            0xFFF8_0000_0000_0000, // would look like null
            0xFFF9_0000_0000_0001, // would look like true
            0xFFFA_0000_0000_0005, // would look like int 5
            0xFFFF_FFFF_FFFF_FFFF, // would look like a strong handle
            0xFFF8_0000_DEAD_BEEF,
        ] {
            let v = f64::from_bits(bits);
            assert!(v.is_nan());
            assert_eq!(box_f64(v), CANON_NAN, "{bits:#x}");
        }
        assert!(is_f64(CANON_NAN));
    }

    #[test]
    fn singletons() {
        assert_eq!(NULL, 0xFFF8_0000_0000_0000);
        assert_eq!(FALSE, 0xFFF9_0000_0000_0000);
        assert_eq!(TRUE, 0xFFF9_0000_0000_0001);
        assert_eq!(decode(NULL), Value::Null);
        assert_eq!(decode(TRUE), Value::Bool(true));
        assert_eq!(decode(FALSE), Value::Bool(false));
        assert_eq!(box_bool(true), TRUE);
        assert_eq!(box_bool(false), FALSE);
        assert!(!is_f64(NULL) && !is_f64(TRUE));
    }

    #[test]
    fn int48_round_trip_and_bounds() {
        for v in [0i64, 1, -1, 42, -42, 1 << 40, -(1 << 40), INT48_MAX, INT48_MIN, INT48_MAX - 1, INT48_MIN + 1] {
            let b = box_int48(v).expect("in range");
            assert_eq!(tag(b), TAG_INT);
            assert_eq!(decode(b), Value::Int(v));
        }
        assert_eq!(INT48_MAX, 140_737_488_355_327);
        assert_eq!(INT48_MIN, -140_737_488_355_328);
        assert_eq!(box_int48(INT48_MAX + 1), None);
        assert_eq!(box_int48(INT48_MIN - 1), None);
        assert_eq!(box_int48(i64::MAX), None);
        assert_eq!(box_int48(i64::MIN), None);
        assert_eq!(box_int48(-1), Some(0xFFFA_FFFF_FFFF_FFFF));
    }

    #[test]
    fn symbols_and_funcs() {
        for s in [0u32, 1, u32::MAX] {
            assert_eq!(decode(box_sym(s)), Value::Sym(s));
        }
        for (t, a) in [(0u32, 0u16), (7, 3), (u32::MAX, u16::MAX)] {
            assert_eq!(decode(box_func(t, a)), Value::Func { table: t, arity: a });
        }
    }

    #[test]
    fn handle_layout() {
        assert_eq!(SLOT_BITS + GEN_BITS, 48);
        assert_eq!(MAX_SLOTS, 1_048_576);
        assert_eq!(MAX_GEN, 0x0FFF_FFFF);
        assert_eq!(handle(1, 1), (1 << 28) | 1);
        assert_eq!(handle(0xABCDE, 0x123_4567), (0xABCDE << 28) | 0x123_4567);
        let slot = MAX_SLOTS - 1;
        let b = box_obj(slot, MAX_GEN);
        assert_eq!(b, u64::MAX);
        assert_eq!(decode(b), Value::Obj { slot, gen_: MAX_GEN });
        let w = box_weak(5, 9);
        assert_eq!(tag(w), TAG_WEAK);
        assert_eq!(decode(w), Value::Weak { slot: 5, gen_: 9 });
        assert_eq!(decode(box_obj(5, 9)), Value::Obj { slot: 5, gen_: 9 });
        // out-of-range inputs are masked, never spill into the tag
        assert_eq!(tag(box_obj(u32::MAX, u32::MAX)), TAG_OBJ);
        assert_eq!(handle(MAX_SLOTS, 0), 0);
        assert_eq!(handle(0, MAX_GEN + 1), 0);
    }

    #[test]
    fn decode_is_total() {
        assert_eq!(decode(0xFFFD_0000_0000_0007), Value::Reserved(7));
        for top in 0u64..=0xFFFF {
            let _ = decode((top << 48) | 0x1234_5678_9ABC);
        }
    }

    #[test]
    fn host_table() {
        assert_eq!(HOST_FUNCS.len(), 77);
        let mut names: Vec<_> = HOST_FUNCS.iter().map(|d| d.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), HOST_FUNCS.len(), "duplicate names");
        assert_eq!(host_sig("binop"), Some((&[I, A, A][..], &[I, A][..])));
        assert_eq!(host_sig("to_f64"), Some((&[A][..], &[ValType::F64][..])));
        assert_eq!(host_sig("dict_iter_at").map(|s| s.1.len()), Some(3));
        assert_eq!(host_sig("value_box"), Some((&[I, A, I][..], &[A][..])));
        assert_eq!(host_sig("value_unpack"), Some((&[A, I, A][..], &[][..])));
        assert_eq!(host_sig("value_layout"), Some((&[A][..], &[I][..])));
        assert_eq!(host_sig("value_marshal"), Some((&[A, A, A][..], &[I][..])));
        assert_eq!(host_sig("get_attr"), Some((&[A, I][..], &[A][..])));
        assert_eq!(host_sig("with_attr"), Some((&[A, I, A][..], &[A][..])));
        assert_eq!(host_sig("bytes_new"), Some((&[A][..], &[A][..])));
        assert_eq!(host_sig("bytes_from_str"), Some((&[A][..], &[A][..])));
        assert_eq!(host_sig("bytes_import"), Some((&[A, A][..], &[A][..])));
        assert_eq!(host_sig("bytes_export"), Some((&[A, A, A][..], &[A][..])));
        assert_eq!(host_sig("bytes_update"), Some((&[A, A, A][..], &[][..])));
        assert_eq!(host_sig("task_spawn"), Some((&[A, A][..], &[][..])));
        assert_eq!(host_sig("sleep"), Some((&[ValType::F64][..], &[][..])));
        assert_eq!(host_sig("next_frame"), Some((&[][..], &[][..])));
        assert_eq!(host_sig("perm_push"), Some((&[I][..], &[][..])));
        assert_eq!(host_sig("perm_pop"), Some((&[][..], &[][..])));
        assert_eq!(host_sig("nope"), None);
    }

    #[test]
    fn abi_descriptor_parity() {
        const EXPECTED_ORDER: &[&str] = &[
            "box_i64",
            "unbox_i64",
            "box_entity",
            "unbox_entity",
            "to_f64",
            "type_of",
            "truthy",
            "str_lit",
            "str_concat",
            "str_len",
            "str_slice",
            "str_export",
            "to_str",
            "repr",
            "print",
            "eq",
            "binop",
            "unop",
            "len",
            "get_item",
            "set_item",
            "iter_len",
            "iter_at",
            "list_new",
            "list_len",
            "list_get",
            "list_set",
            "list_push",
            "list_pop",
            "list_remove",
            "dict_new",
            "dict_len",
            "dict_get",
            "dict_set",
            "dict_has",
            "dict_remove",
            "dict_iter_at",
            "gc_collect",
            "trap",
            "int_of",
            "float_of",
            "list_copy",
            "list_remove_value",
            "dict_keys",
            "str_format",
            "value_box",
            "value_unpack",
            "value_layout",
            "value_marshal",
            "get_attr",
            "with_attr",
            "new_obj",
            "get_slot",
            "set_slot",
            "set_attr",
            "is_instance",
            "is_type",
            "resolve_method",
            "bind_method",
            "cell_new",
            "cell_get",
            "cell_set",
            "closure_new",
            "closure_set",
            "closure_get",
            "resolve_call",
            "resolve_attr_call",
            "bytes_new",
            "bytes_from_str",
            "bytes_import",
            "bytes_export",
            "bytes_update",
            "task_spawn",
            "sleep",
            "next_frame",
            "perm_push",
            "perm_pop",
        ];
        fn expected_result_is_any(name: &str, j: usize) -> bool {
            matches!(
                (name, j),
                (
                    "box_i64"
                        | "box_entity"
                        | "str_lit"
                        | "str_concat"
                        | "str_slice"
                        | "str_format"
                        | "to_str"
                        | "repr"
                        | "get_item"
                        | "iter_at"
                        | "list_new"
                        | "list_get"
                        | "list_pop"
                        | "list_remove"
                        | "dict_new"
                        | "dict_get"
                        | "int_of"
                        | "float_of"
                        | "list_copy"
                        | "dict_keys"
                        | "value_box"
                        | "get_attr"
                        | "with_attr"
                        | "new_obj"
                        | "get_slot"
                        | "bind_method"
                        | "cell_new"
                        | "cell_get"
                        | "closure_new"
                        | "closure_get"
                        | "bytes_new"
                        | "bytes_from_str"
                        | "bytes_import",
                    0
                ) | ("binop" | "unop" | "resolve_call" | "resolve_attr_call", 1)
                    | ("dict_iter_at", 1 | 2)
            )
        }
        assert_eq!(HOST_FUNCS.len(), EXPECTED_ORDER.len());
        assert_eq!(HOST_FUNC_SIGS.len(), HOST_FUNCS.len());
        for (i, (desc, &(name, params, results))) in HOST_FUNCS.iter().zip(HOST_FUNC_SIGS.iter()).enumerate() {
            assert_eq!(desc.name, EXPECTED_ORDER[i], "append-only order changed at {i}");
            assert_eq!(desc.name, name);
            assert_eq!(desc.params, params);
            assert_eq!(desc.results, results);
            assert_eq!(host_desc(name), Some(desc));
            assert_eq!(host_sig(name), Some((params, results)));
            for (j, &res_ty) in results.iter().enumerate() {
                let any = expected_result_is_any(name, j);
                assert_eq!(desc.result_is_any(j), any, "result root bit mismatch for {name}[{j}]");
                if any {
                    assert_eq!(res_ty, ValType::I64, "non-i64 result root for {name}[{j}]");
                }
            }
            // No stray root bits beyond `results.len()` (including past bit 31).
            let valid_mask = if results.len() >= 32 { u32::MAX } else { (1u32 << results.len()) - 1 };
            assert_eq!(desc.result_root_mask & !valid_mask, 0, "out-of-range mask bit for {name}");
            assert!(!desc.result_is_any(results.len()));
            assert!(!desc.result_is_any(64));
        }
        assert_eq!(host_desc("nope"), None);
    }

    #[test]
    fn meta_required_table_and_helper() {
        for &name in META_REQUIRED_FUNCS {
            assert!(host_desc(name).is_some(), "META_REQUIRED_FUNCS entry `{name}` missing from HOST_FUNCS");
            assert!(host_requires_meta(name));
        }
        assert!(!host_requires_meta("box_i64"));
        assert!(!host_requires_meta("nope"));
        let synthetic = ["synthetic_meta_fn"];
        assert!(host_requires_meta_in("synthetic_meta_fn", &synthetic));
        assert!(!host_requires_meta_in("box_i64", &synthetic));
    }

    #[test]
    fn trap_messages_are_distinct_and_prefixed() {
        let mut seen = std::collections::BTreeSet::new();
        for c in 1..=5 {
            let m = trap_message(c);
            assert!(m.starts_with("buke: "), "{m}");
            assert!(seen.insert(m), "duplicate message for code {c}");
        }
        assert_eq!(trap_message(99), "buke: trap (code 99)");
        assert_eq!(host_sig("trap"), Some((&[I][..], &[][..])));
    }

    #[test]
    fn root_maps_default() {
        let r = RootMaps::default();
        assert!(r.sites.is_empty() && r.globals.is_empty());
        let mut r2 = r.clone();
        r2.sites.insert((1, 2), vec![0, 3]);
        assert_eq!(r2.sites[&(1, 2)], vec![0, 3]);
    }
}

// ---------------------------------------------------------------------------------------------
// RootMaps binary encoding (stored as the optional `module.roots` entry of an `.efmod` package
// and in the compile cache).
//
// Format, all little-endian:
//   magic  "BKRM" | version u16 (=1)
//   nsites u32 | nsites * { func u32, pc u32, nregs u16, nregs * reg u16 }   (sorted by (func, pc))
//   nglobals u32 | nglobals * u32
// `decode` is total: every count is checked against the remaining bytes and a hard cap, and
// trailing bytes are rejected.
// ---------------------------------------------------------------------------------------------

pub(crate) const ROOTS_MAGIC: &[u8; 4] = b"BKRM";
pub(crate) const ROOTS_VERSION: u16 = 1;
/// Upper bounds applied by `RootMaps::decode` and `metadata::decode`.
pub(crate) const ROOTS_MAX_SITES: usize = 8 * 1024 * 1024;
pub(crate) const ROOTS_MAX_GLOBALS: usize = 1024 * 1024;

impl RootMaps {
    /// Appends the version-independent body (sites + globals) of the `BKRM` format.
    #[expect(clippy::indexing_slicing, reason = "`n` is at most `regs.len()`")]
    pub(crate) fn encode_body_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&crate::num::u32_of(self.sites.len()).to_le_bytes());
        for (&(func, pc), regs) in &self.sites {
            out.extend_from_slice(&func.to_le_bytes());
            out.extend_from_slice(&pc.to_le_bytes());
            let n = regs.len().min(crate::num::usize_of(u16::MAX));
            out.extend_from_slice(&crate::num::u16_of(n).to_le_bytes());
            for r in &regs[..n] {
                out.extend_from_slice(&r.to_le_bytes());
            }
        }
        out.extend_from_slice(&crate::num::u32_of(self.globals.len()).to_le_bytes());
        for g in &self.globals {
            out.extend_from_slice(&g.to_le_bytes());
        }
    }

    /// Serialize to the compact versioned format described above.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            (self.sites.len().saturating_mul(12).saturating_add(16)).saturating_add(self.globals.len().saturating_mul(4)),
        );
        out.extend_from_slice(ROOTS_MAGIC);
        out.extend_from_slice(&ROOTS_VERSION.to_le_bytes());
        self.encode_body_into(&mut out);
        out
    }

    /// Parses the version-independent `BKRM` roots body and returns the remaining slice.
    pub(crate) fn decode_body(bytes: &[u8]) -> Result<(RootMaps, &[u8]), String> {
        struct Rd<'a>(&'a [u8]);
        impl<'a> Rd<'a> {
            fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
                if self.0.len() < n {
                    return Err("root maps: truncated".into());
                }
                let (a, b) = self.0.split_at(n);
                self.0 = b;
                Ok(a)
            }
            fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
                self.take(N)?.try_into().map_err(|_| "root maps: truncated".into())
            }
            fn u16(&mut self) -> Result<u16, String> {
                self.array().map(u16::from_le_bytes)
            }
            fn u32(&mut self) -> Result<u32, String> {
                self.array().map(u32::from_le_bytes)
            }
        }
        let mut r = Rd(bytes);
        let nsites = crate::num::usize_of(r.u32()?);
        // each site is at least 10 bytes
        if nsites > ROOTS_MAX_SITES || nsites > r.0.len() / 10 {
            return Err("root maps: bad site count".into());
        }
        let mut sites = BTreeMap::new();
        for _ in 0..nsites {
            let func = r.u32()?;
            let pc = r.u32()?;
            let n = crate::num::usize_of(r.u16()?);
            let byte_len = n.checked_mul(2).ok_or_else(|| "root maps: truncated".to_string())?;
            let raw = r.take(byte_len)?;
            let regs: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            if sites.insert((func, pc), regs).is_some() {
                return Err("root maps: duplicate site".into());
            }
        }
        let ng = crate::num::usize_of(r.u32()?);
        if ng > ROOTS_MAX_GLOBALS || ng > r.0.len() / 4 {
            return Err("root maps: bad global count".into());
        }
        let mut globals = Vec::with_capacity(ng);
        for _ in 0..ng {
            globals.push(r.u32()?);
        }
        Ok((RootMaps { sites, globals }, r.0))
    }

    /// Parse bytes produced by [`RootMaps::encode`]. Never panics; any malformed input is an `Err`.
    pub fn decode(bytes: &[u8]) -> Result<RootMaps, String> {
        let Some((magic, rest)) = bytes.split_first_chunk::<4>() else {
            return Err("root maps: truncated".into());
        };
        if magic != ROOTS_MAGIC {
            return Err("root maps: bad magic".into());
        }
        let Some((ver_bytes, body)) = rest.split_first_chunk::<2>() else {
            return Err("root maps: truncated".into());
        };
        let ver = u16::from_le_bytes(*ver_bytes);
        if ver != ROOTS_VERSION {
            return Err(format!("root maps: unsupported version {ver}"));
        }
        let (roots, tail) = RootMaps::decode_body(body)?;
        if !tail.is_empty() {
            return Err("root maps: trailing bytes".into());
        }
        Ok(roots)
    }
}

#[cfg(test)]
mod root_maps_codec_tests {
    use super::*;
    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    fn sample(n: u32) -> RootMaps {
        let mut r = RootMaps::default();
        for i in 0..n {
            r.sites.insert((i % 7, i * 3), (0..(i % 5) as u16).collect());
        }
        r.globals = vec![0, 5, 9];
        r
    }

    #[test]
    fn round_trip() {
        for n in [0, 1, 500] {
            let r = sample(n);
            let d = RootMaps::decode(&r.encode()).unwrap();
            assert_eq!(d.sites, r.sites);
            assert_eq!(d.globals, r.globals);
        }
        let e = RootMaps::default();
        let d = RootMaps::decode(&e.encode()).unwrap();
        assert!(d.sites.is_empty() && d.globals.is_empty());
    }

    #[test]
    fn every_truncation_is_err() {
        let b = sample(20).encode();
        for i in 0..b.len() {
            assert!(RootMaps::decode(&b[..i]).is_err(), "len {i}");
        }
        let mut t = b.clone();
        t.push(0);
        assert!(RootMaps::decode(&t).is_err());
    }

    #[test]
    fn garbage_never_panics() {
        let mut s = 0x1234_5678_9abc_def0u64;
        let good = sample(10).encode();
        for round in 0..2000usize {
            let v: Vec<u8> = (0..(round % 64))
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 7;
                    s ^= s << 17;
                    s as u8
                })
                .collect();
            let _ = RootMaps::decode(&v);
            if round % 2 == 0 {
                let mut m = good.clone();
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                let i = (s as usize) % m.len();
                m[i] ^= (s >> 32) as u8 | 1;
                let _ = RootMaps::decode(&m);
            }
        }
    }
}
