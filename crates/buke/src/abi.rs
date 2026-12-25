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

/// `buke.unop` operator codes.
pub const UNOP_NEG: i32 = 0;
pub const UNOP_NOT: i32 = 1;
pub const UNOP_POS: i32 = 2;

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
#[derive(Clone, Debug, Default)]
pub struct RootMaps {
    pub sites: BTreeMap<(u32, u32), Vec<u16>>,
    /// Indices of the globals that hold an `Any`.
    pub globals: Vec<u32>,
}

const A: ValType = ValType::I64;
const I: ValType = ValType::I32;

/// Every `buke.*` host function with its lowered efevm signature `(name, params, results)`.
/// `Any`, `i64`, entities, pointers and `str` (ptr, len) lower to `I64`; `i32` and `bool` to `I32`.
pub const HOST_FUNCS: &[(&str, &[ValType], &[ValType])] = &[
    ("box_i64", &[A], &[A]),
    ("unbox_i64", &[A], &[A]),
    ("box_entity", &[A], &[A]),
    ("unbox_entity", &[A], &[A]),
    ("to_f64", &[A], &[ValType::F64]),
    ("type_of", &[A], &[I]),
    ("truthy", &[A], &[I]),
    // str: (ptr, len)
    ("str_lit", &[A, A], &[A]),
    ("str_concat", &[A, A], &[A]),
    ("str_len", &[A], &[A]),
    ("str_slice", &[A, A, A], &[A]),
    ("str_export", &[A, A, A], &[A]),
    ("to_str", &[A], &[A]),
    ("repr", &[A], &[A]),
    ("print", &[A], &[]),
    ("eq", &[A, A], &[I]),
    ("binop", &[I, A, A], &[I, A]),
    ("unop", &[I, A], &[I, A]),
    ("len", &[A], &[A]),
    ("get_item", &[A, A], &[A]),
    ("set_item", &[A, A, A], &[]),
    ("iter_len", &[A], &[A]),
    ("iter_at", &[A, A], &[A]),
    ("list_new", &[A], &[A]),
    ("list_len", &[A], &[A]),
    ("list_get", &[A, A], &[A]),
    ("list_set", &[A, A, A], &[]),
    ("list_push", &[A, A], &[]),
    ("list_pop", &[A], &[A]),
    ("list_remove", &[A, A], &[A]),
    ("dict_new", &[A], &[A]),
    ("dict_len", &[A], &[A]),
    ("dict_get", &[A, A, A], &[A]),
    ("dict_set", &[A, A, A], &[]),
    ("dict_has", &[A, A], &[I]),
    ("dict_remove", &[A, A], &[I]),
    ("dict_iter_at", &[A, A], &[I, A, A]),
    ("gc_collect", &[], &[]),
    // B2 (D0): appended so the earlier indices stay put
    ("trap", &[I], &[]),
    ("int_of", &[A], &[A]),
    ("float_of", &[A], &[A]),
    ("list_copy", &[A], &[A]),
    ("list_remove_value", &[A, A], &[]),
    ("dict_keys", &[A], &[A]),
    // f-string formatting (appended so earlier indices stay put)
    ("str_format", &[A, A], &[A]),
];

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
        other => format!("buke: trap (code {other})"),
    }
}

/// The lowered signature of `buke.<name>`, if it exists.
pub fn host_sig(name: &str) -> Option<(&'static [ValType], &'static [ValType])> {
    HOST_FUNCS.iter().find(|(n, _, _)| *n == name).map(|(_, p, r)| (*p, *r))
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
        assert_eq!(HOST_FUNCS.len(), 45);
        let mut names: Vec<_> = HOST_FUNCS.iter().map(|f| f.0).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), HOST_FUNCS.len(), "duplicate names");
        assert_eq!(host_sig("binop"), Some((&[I, A, A][..], &[I, A][..])));
        assert_eq!(host_sig("to_f64"), Some((&[A][..], &[ValType::F64][..])));
        assert_eq!(host_sig("dict_iter_at").map(|s| s.1.len()), Some(3));
        assert_eq!(host_sig("nope"), None);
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

const ROOTS_MAGIC: &[u8; 4] = b"BKRM";
const ROOTS_VERSION: u16 = 1;
/// Upper bounds applied by `RootMaps::decode`.
const ROOTS_MAX_SITES: usize = 8 * 1024 * 1024;
const ROOTS_MAX_GLOBALS: usize = 1024 * 1024;

impl RootMaps {
    /// Serialize to the compact versioned format described above.
    #[expect(clippy::indexing_slicing, reason = "`n` is at most `regs.len()`")]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            (self.sites.len().saturating_mul(12).saturating_add(16)).saturating_add(self.globals.len().saturating_mul(4)),
        );
        out.extend_from_slice(ROOTS_MAGIC);
        out.extend_from_slice(&ROOTS_VERSION.to_le_bytes());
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
        out
    }

    /// Parse bytes produced by [`RootMaps::encode`]. Never panics; any malformed input is an `Err`.
    pub fn decode(bytes: &[u8]) -> Result<RootMaps, String> {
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
        if r.take(4)? != ROOTS_MAGIC {
            return Err("root maps: bad magic".into());
        }
        let ver = r.u16()?;
        if ver != ROOTS_VERSION {
            return Err(format!("root maps: unsupported version {ver}"));
        }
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
            let raw = r.take(n.saturating_mul(2))?;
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
        if !r.0.is_empty() {
            return Err("root maps: trailing bytes".into());
        }
        Ok(RootMaps { sites, globals })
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
