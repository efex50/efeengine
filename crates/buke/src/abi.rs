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

mod host;
#[cfg(test)]
mod root_maps_codec_tests;
mod roots;
#[cfg(test)]
mod tests;
mod value;

pub use host::{
    EXEC_PERM_AWAIT, EXEC_PERM_BOTH, EXEC_PERM_NONE, EXEC_PERM_SPAWN, HOST_FUNC_SIGS, HOST_FUNCS, HostFuncDesc, META_REQUIRED_FUNCS,
    TRAP_ABSENT_STRUCT, TRAP_BRIDGE_OVERFLOW, TRAP_MAIN_RESULT, TRAP_NOT_BOOL, TRAP_NOT_CALLABLE, TRAP_NOT_EVENT, TRAP_PROVIDE_RANGE,
    TRAP_PROVIDE_RESULT_SIZE, TRAP_PROVIDE_UTF8, TRAP_STR_TOO_LONG, TRAP_TEMP_WRITEBACK, TRAP_TYPE_MISMATCH, TRAP_UNDEFINED_NAME,
    TRAP_WRONG_ARITY, host_desc, host_requires_meta, host_requires_meta_in, host_sig, trap_message,
};
pub use roots::RootMaps;
pub(crate) use roots::{ROOTS_MAGIC, ROOTS_VERSION};
pub use value::{
    BINOP_ADD, BINOP_BIT_AND, BINOP_BIT_OR, BINOP_BIT_XOR, BINOP_DIV, BINOP_EQ, BINOP_FLOORDIV, BINOP_GE, BINOP_GT, BINOP_IN, BINOP_LE,
    BINOP_LT, BINOP_MOD, BINOP_MUL, BINOP_NE, BINOP_POW, BINOP_SHL, BINOP_SHR, BINOP_SUB, CANON_NAN, FALSE, GEN_BITS, INT48_MAX, INT48_MIN,
    LANE_BUF_CAP, LANE_BUF_PTR, MAX_GEN, MAX_SLOTS, MAX_VALUE_LANES, NULL, PAYLOAD_MASK, SLOT_BITS, T_BOOL, T_BYTES, T_CELL, T_DICT,
    T_ENTITY, T_FLOAT, T_FUNC, T_INSTANCE, T_INT, T_LIST, T_NULL, T_STR, T_SYMBOL, T_VALUE, T_WEAK, TAG_BOOL, TAG_FUNC, TAG_INT, TAG_MIN,
    TAG_NULL, TAG_OBJ, TAG_RESERVED, TAG_SHIFT, TAG_SYM, TAG_WEAK, TRUE, TY_ANY, TY_BOOL, TY_BYTES, TY_CALLABLE, TY_CLASS, TY_DICT,
    TY_ENTITY, TY_FLOAT, TY_INT, TY_LIST, TY_NULL, TY_OPT_VALUE, TY_STR, TY_VALUE, UNOP_BIT_NOT, UNOP_NEG, UNOP_NOT, UNOP_POS, Value,
    box_bool, box_f64, box_func, box_int48, box_obj, box_sym, box_weak, decode, handle, is_f64, tag,
};
