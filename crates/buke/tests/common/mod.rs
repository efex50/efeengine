//! A small test-only implementation of the `buke.*` host functions (numbers, bools, null,
//! strings, lists, dicts) on top of `efevm::HostRegistry`, enough to run compiled programs in
//! the interpreter. It is NOT the engine heap: no quotas, no GC, no weak handles.

#![allow(dead_code)]

use buke::abi::{self, Value};
use efevm::*;

pub enum Obj {
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<u64>),
    Dict(Vec<(u64, u64)>),
    Int64(i64),
    Entity(u64),
    Value { layout: u32, lanes: Vec<u64> },
    Instance { class: u32, fields: Vec<u64> },
    BoundMethod { receiver: u64, target: u32 },
}

#[derive(Default)]
pub struct Heap {
    pub objs: Vec<Obj>,
    pub out: String,
    pub logs: Vec<String>,
    pub calls: Vec<String>,
    /// Optional runtime metadata for the toy boxed-value host stubs.
    pub meta: Option<std::sync::Arc<buke::metadata::RuntimeMeta>>,
    /// The fake world: component bytes by `(entity, component id)`.
    pub comps: std::collections::BTreeMap<(u64, u32), Vec<u8>>,
    /// Entities `engine.world.spawn` handed out.
    pub ents: Vec<u64>,
    /// Events sent: `(event id, first 32 bytes of the payload scratch)`.
    pub sent: Vec<(i32, Vec<u8>)>,
    /// Events `engine.events.read` can return (every event id reads from the same inbox).
    pub inbox: Vec<Vec<u8>>,
    /// Byte sizes of components beyond the fake engine's own (a mod's `@component`).
    pub sizes: std::collections::BTreeMap<u32, usize>,
}

/// Byte size of the fake components: 1 Transform, 2 Mixed, 3 Tint, 4 Huge.
fn comp_size(id: u32) -> Option<usize> {
    match id {
        1 => Some(20),
        2 => Some(40),
        3 => Some(16),
        4 => Some(2000),
        _ => None,
    }
}

type R = Result<HostOk, Trap>;

fn trap<T>(m: impl Into<String>) -> Result<T, Trap> {
    Err(Trap::Host(format!("buke: {}", m.into())))
}

impl Heap {
    pub fn alloc(&mut self, o: Obj) -> u64 {
        self.objs.push(o);
        abi::box_obj((self.objs.len() - 1) as u32, 1)
    }

    pub fn get(&self, bits: u64) -> Option<&Obj> {
        match abi::decode(bits) {
            Value::Obj { slot, gen_: 1 } => self.objs.get(slot as usize),
            _ => None,
        }
    }

    pub fn str_of(&self, bits: u64) -> Option<&str> {
        match self.get(bits) {
            Some(Obj::Str(s)) => Some(s),
            _ => None,
        }
    }

    pub fn new_str(&mut self, s: impl Into<String>) -> u64 {
        self.alloc(Obj::Str(s.into()))
    }

    fn box_int(&mut self, v: i64) -> u64 {
        match abi::box_int48(v) {
            Some(b) => b,
            None => self.alloc(Obj::Int64(v)),
        }
    }

    fn as_int(&self, bits: u64) -> Option<i64> {
        match abi::decode(bits) {
            Value::Int(i) => Some(i),
            Value::Bool(b) => Some(b as i64),
            Value::Obj { .. } => match self.get(bits) {
                Some(Obj::Int64(i)) => Some(*i),
                _ => None,
            },
            _ => None,
        }
    }

    fn as_num(&self, bits: u64) -> Option<f64> {
        match abi::decode(bits) {
            Value::F64(f) => Some(f),
            _ => self.as_int(bits).map(|i| i as f64),
        }
    }

    fn is_float(bits: u64) -> bool {
        matches!(abi::decode(bits), Value::F64(_))
    }

    pub fn type_code(&self, bits: u64) -> i32 {
        match abi::decode(bits) {
            Value::F64(_) => abi::T_FLOAT,
            Value::Null => abi::T_NULL,
            Value::Bool(_) => abi::T_BOOL,
            Value::Int(_) => abi::T_INT,
            Value::Sym(_) => abi::T_SYMBOL,
            Value::Func { .. } => abi::T_FUNC,
            Value::Weak { .. } => abi::T_WEAK,
            Value::Reserved(_) => -1,
            Value::Obj { .. } => match self.get(bits) {
                Some(Obj::Str(_)) => abi::T_STR,
                Some(Obj::Bytes(_)) => abi::T_BYTES,
                Some(Obj::List(_)) => abi::T_LIST,
                Some(Obj::Dict(_)) => abi::T_DICT,
                Some(Obj::Int64(_)) => abi::T_INT,
                Some(Obj::Entity(_)) => abi::T_ENTITY,
                Some(Obj::Value { .. }) => abi::T_VALUE,
                Some(Obj::Instance { .. }) => abi::T_INSTANCE,
                Some(Obj::BoundMethod { .. }) => abi::T_FUNC,
                None => -1,
            },
        }
    }

    pub fn fmt(&self, bits: u64, repr: bool) -> String {
        match abi::decode(bits) {
            Value::F64(f) => {
                if f.is_nan() {
                    "nan".into()
                } else if f.is_infinite() {
                    if f > 0.0 { "inf".into() } else { "-inf".into() }
                } else if f.fract() == 0.0 && f.abs() < 1e15 {
                    format!("{f:.1}")
                } else {
                    format!("{f}")
                }
            }
            Value::Null => "null".into(),
            Value::Bool(b) => (if b { "true" } else { "false" }).into(),
            Value::Int(i) => i.to_string(),
            Value::Obj { .. } => match self.get(bits) {
                Some(Obj::Str(s)) => {
                    if repr {
                        format!("\"{s}\"")
                    } else {
                        s.clone()
                    }
                }
                Some(Obj::Bytes(b)) => {
                    if repr {
                        let mut q = String::from("b'");
                        for &x in b {
                            match x {
                                b'\\' => q.push_str("\\\\"),
                                b'\'' => q.push_str("\\'"),
                                0x20..=0x7e => q.push(x as char),
                                _ => q.push_str(&format!("\\x{x:02x}")),
                            }
                        }
                        q.push('\'');
                        q
                    } else {
                        std::str::from_utf8(b).map(str::to_string).unwrap_or_else(|_| "<invalid utf-8>".into())
                    }
                }
                Some(Obj::Int64(i)) => i.to_string(),
                Some(Obj::Entity(e)) => format!("<entity {e:#x}>"),
                Some(Obj::List(v)) => format!("[{}]", v.iter().map(|x| self.fmt(*x, true)).collect::<Vec<_>>().join(", ")),
                Some(Obj::Dict(v)) => format!(
                    "{{{}}}",
                    v.iter().map(|(k, x)| format!("{}: {}", self.fmt(*k, true), self.fmt(*x, true))).collect::<Vec<_>>().join(", ")
                ),
                Some(Obj::Value { layout, lanes }) => fmt_toy_value(self.meta.as_deref(), *layout, lanes),
                Some(Obj::Instance { class, .. }) => format!("<instance#{class}>"),
                Some(Obj::BoundMethod { target, .. }) => format!("<bound#{target}>"),
                None => "<dead>".into(),
            },
            other => format!("{other:?}"),
        }
    }

    fn truthy(&self, bits: u64) -> bool {
        match abi::decode(bits) {
            Value::F64(f) => f != 0.0,
            Value::Null => false,
            Value::Bool(b) => b,
            Value::Int(i) => i != 0,
            Value::Obj { .. } => match self.get(bits) {
                Some(Obj::Str(s)) => !s.is_empty(),
                Some(Obj::Bytes(b)) => !b.is_empty(),
                Some(Obj::List(v)) => !v.is_empty(),
                Some(Obj::Dict(v)) => !v.is_empty(),
                Some(Obj::Int64(i)) => *i != 0,
                _ => true,
            },
            _ => true,
        }
    }

    pub fn eq(&self, a: u64, b: u64) -> bool {
        if let (Some(x), Some(y)) = (self.as_num(a), self.as_num(b))
            && (!matches!(abi::decode(a), Value::Bool(_)) || !matches!(abi::decode(b), Value::Bool(_)))
        {
            return x == y && (Self::is_float(a) || Self::is_float(b) || self.as_int(a) == self.as_int(b));
        }
        match (self.get(a), self.get(b)) {
            (Some(Obj::Str(x)), Some(Obj::Str(y))) => x == y,
            (Some(Obj::Bytes(x)), Some(Obj::Bytes(y))) => x == y,
            (Some(Obj::List(x)), Some(Obj::List(y))) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| self.eq(*p, *q)),
            (Some(Obj::Entity(x)), Some(Obj::Entity(y))) => x == y,
            (None, None) => a == b,
            _ => false,
        }
    }

    fn binop(&mut self, op: i32, a: u64, b: u64) -> Result<u64, Trap> {
        use abi::*;
        if op == BINOP_EQ {
            return Ok(box_bool(self.eq(a, b)));
        }
        if op == BINOP_NE {
            return Ok(box_bool(!self.eq(a, b)));
        }
        if op == BINOP_IN {
            return match self.get(b) {
                Some(Obj::List(v)) => Ok(box_bool(v.iter().any(|x| self.eq(*x, a)))),
                Some(Obj::Dict(v)) => Ok(box_bool(v.iter().any(|(k, _)| self.eq(*k, a)))),
                Some(Obj::Str(s)) => match self.str_of(a) {
                    Some(n) => Ok(box_bool(s.contains(n))),
                    None => trap("`in <string>` needs a string"),
                },
                _ => trap("unsupported operand for `in`"),
            };
        }
        if (BINOP_BIT_AND..=BINOP_SHR).contains(&op) {
            let strict_int = |h: &Self, bits: u64| match abi::decode(bits) {
                Value::Int(i) => Some(i),
                Value::Obj { .. } => match h.get(bits) {
                    Some(Obj::Int64(i)) => Some(*i),
                    _ => None,
                },
                _ => None,
            };
            let (Some(x), Some(y)) = (strict_int(self, a), strict_int(self, b)) else {
                let is_bool = |bits: u64| matches!(abi::decode(bits), Value::Bool(_));
                if is_bool(a) || is_bool(b) {
                    return trap("bitwise operator is not supported for bool (use and, or, not for booleans, or int(...))");
                }
                return trap("bitwise operator requires int operands");
            };
            let r = match op {
                BINOP_BIT_AND => x & y,
                BINOP_BIT_OR => x | y,
                BINOP_BIT_XOR => x ^ y,
                BINOP_SHL | BINOP_SHR => {
                    let Ok(shift) = u32::try_from(y) else {
                        return trap("shift count out of range (expected 0..63)");
                    };
                    if shift >= 64 {
                        return trap("shift count out of range (expected 0..63)");
                    }
                    if op == BINOP_SHL { x.wrapping_shl(shift) } else { x.wrapping_shr(shift) }
                }
                _ => return trap("bad operator"),
            };
            return Ok(self.box_int(r));
        }
        // strings and lists
        if let (Some(x), Some(y)) = (self.str_of(a), self.str_of(b)) {
            let (x, y) = (x.to_string(), y.to_string());
            return match op {
                BINOP_ADD => Ok(self.new_str(format!("{x}{y}"))),
                BINOP_LT => Ok(box_bool(x < y)),
                BINOP_LE => Ok(box_bool(x <= y)),
                BINOP_GT => Ok(box_bool(x > y)),
                BINOP_GE => Ok(box_bool(x >= y)),
                _ => trap("unsupported operand types for strings"),
            };
        }
        let both_int = self.as_int(a).is_some() && self.as_int(b).is_some() && !Self::is_float(a) && !Self::is_float(b);
        if both_int {
            let (x, y) = (self.as_int(a).unwrap_or(0), self.as_int(b).unwrap_or(0));
            let ov = || trap::<u64>("integer overflow");
            let r = match op {
                BINOP_ADD => x.checked_add(y),
                BINOP_SUB => x.checked_sub(y),
                BINOP_MUL => x.checked_mul(y),
                BINOP_DIV => {
                    if y == 0 {
                        return trap("division by zero");
                    }
                    return Ok(box_f64(x as f64 / y as f64));
                }
                BINOP_FLOORDIV | BINOP_MOD => {
                    if y == 0 {
                        return trap("division by zero");
                    }
                    let q = x.checked_div(y);
                    match q {
                        None => None,
                        Some(q) => {
                            let r = x % y;
                            let adj = r != 0 && ((r < 0) != (y < 0));
                            if op == BINOP_FLOORDIV { Some(if adj { q - 1 } else { q }) } else { Some(if adj { r + y } else { r }) }
                        }
                    }
                }
                BINOP_POW => {
                    if y < 0 {
                        return Ok(box_f64((x as f64).powf(y as f64)));
                    }
                    u32::try_from(y).ok().and_then(|e| x.checked_pow(e))
                }
                BINOP_LT => return Ok(box_bool(x < y)),
                BINOP_LE => return Ok(box_bool(x <= y)),
                BINOP_GT => return Ok(box_bool(x > y)),
                BINOP_GE => return Ok(box_bool(x >= y)),
                _ => return trap("bad operator"),
            };
            return match r {
                Some(v) => Ok(self.box_int(v)),
                None => ov(),
            };
        }
        if let (Some(x), Some(y)) = (self.as_num(a), self.as_num(b)) {
            return Ok(match op {
                BINOP_ADD => box_f64(x + y),
                BINOP_SUB => box_f64(x - y),
                BINOP_MUL => box_f64(x * y),
                BINOP_DIV | BINOP_FLOORDIV | BINOP_MOD if y == 0.0 => return trap("division by zero"),
                BINOP_DIV => box_f64(x / y),
                BINOP_FLOORDIV => box_f64((x / y).floor()),
                BINOP_MOD => box_f64(x - y * (x / y).floor()),
                BINOP_POW => box_f64(x.powf(y)),
                BINOP_LT => box_bool(x < y),
                BINOP_LE => box_bool(x <= y),
                BINOP_GT => box_bool(x > y),
                BINOP_GE => box_bool(x >= y),
                _ => return trap("bad operator"),
            });
        }
        trap(format!("unsupported operand types: {} and {}", self.fmt(a, true), self.fmt(b, true)))
    }
}

fn reg(
    reg: &mut HostRegistry<Heap>,
    name: &str,
    f: impl Fn(&mut Heap, &mut Caller<'_, Heap>, &[u64], &mut [u64]) -> R + Send + Sync + 'static,
) {
    let (p, r) = abi::host_sig(name).unwrap_or_else(|| panic!("no signature for {name}"));
    let mut d = HostFn::new("buke", name).doc("Test host function.");
    for (i, t) in p.iter().enumerate() {
        d = d.param(format!("p{i}"), ApiType::from_val(*t));
    }
    for (i, t) in r.iter().enumerate() {
        d = d.result(format!("r{i}"), ApiType::from_val(*t));
    }
    reg.register(d, move |c: &mut Caller<'_, Heap>, a: &Args<'_>, r: &mut Results<'_>| {
        // The heap lives in the host; take it out while the closure also needs the caller.
        let mut heap = std::mem::take(c.host());
        let res = f(&mut heap, c, a.raw(), r.raw());
        *c.host() = heap;
        res
    })
    .unwrap_or_else(|e| panic!("register {name}: {e:?}"));
}

fn bits(v: f64) -> u64 {
    v.to_bits()
}

/// The registry with the test `buke.*` functions and a few `engine.test.*` ones.
pub fn registry() -> HostRegistry<Heap> {
    let mut r = HostRegistry::<Heap>::new();
    r.set_game("buke-test");
    r.define_namespace("buke", 1, "engine", "Buke runtime (test host).").unwrap();
    r.define_namespace("engine.test", 1, "test", "Test functions.").unwrap();

    reg(&mut r, "box_i64", |h, _, a, o| {
        o[0] = h.box_int(a[0] as i64);
        Ok(HostOk::Continue)
    });
    reg(&mut r, "unbox_i64", |h, _, a, o| match h.as_int(a[0]) {
        Some(v) => {
            o[0] = v as u64;
            Ok(HostOk::Continue)
        }
        None => trap(format!("expected an int, found {}", h.fmt(a[0], true))),
    });
    reg(&mut r, "box_entity", |h, _, a, o| {
        o[0] = h.alloc(Obj::Entity(a[0]));
        Ok(HostOk::Continue)
    });
    reg(&mut r, "unbox_entity", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::Entity(e)) => {
            o[0] = *e;
            Ok(HostOk::Continue)
        }
        _ => trap("expected an Entity"),
    });
    reg(&mut r, "to_f64", |h, _, a, o| match h.as_num(a[0]) {
        Some(f) if !matches!(abi::decode(a[0]), Value::Bool(_)) || true => {
            o[0] = bits(f);
            Ok(HostOk::Continue)
        }
        _ => trap(format!("expected a number, found {}", h.fmt(a[0], true))),
    });
    reg(&mut r, "type_of", |h, _, a, o| {
        o[0] = h.type_code(a[0]) as u32 as u64;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "truthy", |h, _, a, o| {
        o[0] = h.truthy(a[0]) as u64;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "str_lit", |h, c, a, o| {
        let bytes = c.read_bytes(GuestSlice::new(a[0], a[1]))?;
        match String::from_utf8(bytes) {
            Ok(s) => {
                o[0] = h.new_str(s);
                Ok(HostOk::Continue)
            }
            Err(_) => trap("invalid UTF-8"),
        }
    });
    reg(&mut r, "str_concat", |h, _, a, o| match (h.str_of(a[0]), h.str_of(a[1])) {
        (Some(x), Some(y)) => {
            let s = format!("{x}{y}");
            o[0] = h.new_str(s);
            Ok(HostOk::Continue)
        }
        _ => trap("str_concat needs two strings"),
    });
    reg(&mut r, "str_format", |h, _, a, o| {
        let Some(spec_str) = h.str_of(a[1]) else { return trap("str_format spec must be a string") };
        let parsed = buke::fmt_spec::parse_spec(spec_str).map_err(|m| Trap::Host(format!("buke: {m}")))?;
        use buke::fmt_spec::{FmtAlign, FmtType};
        let as_int = || -> Option<i64> {
            if matches!(abi::decode(a[0]), Value::Bool(_)) {
                return None;
            }
            h.as_int(a[0])
        };
        let as_float = || -> Option<f64> {
            match abi::decode(a[0]) {
                Value::F64(f) => Some(f),
                _ => as_int().map(|i| i as f64),
            }
        };
        let (body, is_num, finite_num) = match parsed.ty {
            Some(FmtType::Dec) => {
                let Some(i) = as_int() else { return trap("format specifier `d` expects an int") };
                (i.to_string(), true, true)
            }
            Some(FmtType::Hex) => {
                let Some(i) = as_int() else { return trap("format specifier `x` expects an int") };
                let s = if i < 0 { format!("-{:x}", i.unsigned_abs()) } else { format!("{i:x}") };
                (s, true, true)
            }
            Some(FmtType::Float) => {
                let Some(f) = as_float() else { return trap("format specifier `f` expects an int or float") };
                if f.is_nan() {
                    ("nan".into(), true, false)
                } else if f.is_infinite() {
                    ((if f > 0.0 { "inf" } else { "-inf" }).into(), true, false)
                } else {
                    let p = parsed.precision.unwrap_or(6) as usize;
                    (format!("{f:.p$}"), true, true)
                }
            }
            None => {
                if parsed.zero && as_float().is_none() {
                    return trap("zero padding expects an int or float");
                }
                let is_n = as_float().is_some();
                let finite = as_float().is_some_and(f64::is_finite);
                (h.fmt(a[0], false), is_n, finite)
            }
        };
        let pad = (parsed.width.unwrap_or(0) as usize).saturating_sub(body.chars().count());
        let out = if pad == 0 {
            body
        } else if parsed.zero && finite_num {
            if let Some(rest) = body.strip_prefix('-') {
                format!("-{}{rest}", "0".repeat(pad))
            } else {
                format!("{}{body}", "0".repeat(pad))
            }
        } else {
            let fill = if parsed.zero { ' ' } else { parsed.fill.unwrap_or(' ') };
            let align = if parsed.zero {
                FmtAlign::Right
            } else {
                parsed.align.unwrap_or(if is_num || parsed.ty.is_some() { FmtAlign::Right } else { FmtAlign::Left })
            };
            let fill_s = |n: usize| std::iter::repeat_n(fill, n).collect::<String>();
            match align {
                FmtAlign::Left => format!("{body}{}", fill_s(pad)),
                FmtAlign::Right => format!("{}{body}", fill_s(pad)),
                FmtAlign::Center => {
                    let l = pad / 2;
                    format!("{}{body}{}", fill_s(l), fill_s(pad - l))
                }
            }
        };
        o[0] = h.new_str(out);
        Ok(HostOk::Continue)
    });
    reg(&mut r, "str_len", |h, _, a, o| match h.str_of(a[0]) {
        Some(s) => {
            o[0] = s.chars().count() as u64;
            Ok(HostOk::Continue)
        }
        None => trap("expected a str"),
    });
    reg(&mut r, "str_slice", |_, _, _, _| trap("unsupported in the test host"));
    reg(&mut r, "str_export", |h, c, a, o| match h.str_of(a[0]) {
        Some(s) => {
            let b = s.as_bytes();
            let n = b.len().min(a[2] as usize);
            c.write(a[1], &b[..n])?;
            o[0] = b.len() as u64;
            Ok(HostOk::Continue)
        }
        None => trap("expected a str"),
    });
    reg(&mut r, "to_str", |h, _, a, o| {
        if let Some(Obj::Bytes(b)) = h.get(a[0]) {
            let Ok(s) = std::str::from_utf8(b).map(str::to_string) else {
                return trap("bytes value is not valid UTF-8");
            };
            o[0] = h.new_str(s);
            return Ok(HostOk::Continue);
        }
        let s = h.fmt(a[0], false);
        o[0] = h.new_str(s);
        Ok(HostOk::Continue)
    });
    reg(&mut r, "repr", |h, _, a, o| {
        let s = h.fmt(a[0], true);
        o[0] = h.new_str(s);
        Ok(HostOk::Continue)
    });
    reg(&mut r, "print", |h, _, a, _| {
        let s = h.fmt(a[0], false);
        h.out.push_str(&s);
        h.out.push('\n');
        Ok(HostOk::Continue)
    });
    reg(&mut r, "eq", |h, _, a, o| {
        o[0] = h.eq(a[0], a[1]) as u64;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "binop", |h, _, a, o| {
        o[0] = 0;
        o[1] = h.binop(a[0] as u32 as i32, a[1], a[2])?;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "unop", |h, _, a, o| {
        o[0] = 0;
        let x = a[1];
        o[1] = match a[0] as u32 as i32 {
            abi::UNOP_NEG => match abi::decode(x) {
                Value::F64(f) => abi::box_f64(-f),
                _ => match h.as_int(x) {
                    Some(i) => match i.checked_neg() {
                        Some(n) => h.box_int(n),
                        None => return trap("integer overflow"),
                    },
                    None => return trap("bad operand for unary -"),
                },
            },
            abi::UNOP_NOT => abi::box_bool(!h.truthy(x)),
            abi::UNOP_BIT_NOT => match abi::decode(x) {
                Value::Int(i) => h.box_int(!i),
                Value::Bool(_) => return trap("unary ~ is not supported for bool (use not for booleans)"),
                Value::Obj { .. } => match h.get(x) {
                    Some(Obj::Int64(i)) => h.box_int(!*i),
                    _ => return trap("unary ~ requires an int operand"),
                },
                _ => return trap("unary ~ requires an int operand"),
            },
            _ => x,
        };
        Ok(HostOk::Continue)
    });
    reg(&mut r, "len", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::Str(s)) => {
            o[0] = s.chars().count() as u64;
            Ok(HostOk::Continue)
        }
        Some(Obj::Bytes(b)) => {
            o[0] = b.len() as u64;
            Ok(HostOk::Continue)
        }
        Some(Obj::List(v)) => {
            o[0] = v.len() as u64;
            Ok(HostOk::Continue)
        }
        Some(Obj::Dict(v)) => {
            o[0] = v.len() as u64;
            Ok(HostOk::Continue)
        }
        _ => trap("no length"),
    });
    reg(&mut r, "get_item", |h, _, a, o| {
        let idx = |h: &Heap, n: usize| -> Result<usize, Trap> {
            let i = h.as_int(a[1]).ok_or_else(|| Trap::Host("buke: index must be an int".into()))?;
            let j = if i < 0 { i + n as i64 } else { i };
            if j < 0 || j as usize >= n { trap("index out of range") } else { Ok(j as usize) }
        };
        o[0] = match h.get(a[0]) {
            Some(Obj::List(v)) => v[idx(h, v.len())?],
            Some(Obj::Dict(v)) => match v.iter().find(|(k, _)| h.eq(*k, a[1])) {
                Some((_, x)) => *x,
                None => return trap("key not found"),
            },
            Some(Obj::Str(s)) => {
                let i = idx(h, s.chars().count())?;
                let c: String = s.chars().skip(i).take(1).collect();
                h.new_str(c)
            }
            Some(Obj::Bytes(b)) => {
                let i = idx(h, b.len())?;
                h.box_int(i64::from(b[i]))
            }
            _ => return trap("cannot index this value"),
        };
        Ok(HostOk::Continue)
    });
    reg(&mut r, "set_item", |h, _, a, _| {
        let eqk: Vec<bool> = match h.get(a[0]) {
            Some(Obj::Dict(v)) => v.iter().map(|(k, _)| h.eq(*k, a[1])).collect(),
            _ => Vec::new(),
        };
        let i = h.as_int(a[1]);
        let byte_val = h.as_int(a[2]);
        match h.objs.get_mut(abi_slot(a[0])) {
            Some(Obj::Bytes(b)) => {
                let n = b.len() as i64;
                let (Some(i), Some(v)) = (i, byte_val) else {
                    return trap("bytes index and value must be ints");
                };
                if !(-n..n).contains(&i) {
                    return trap("bytes index out of range");
                }
                if !(0..=255).contains(&v) {
                    return trap("bytes value must be in 0..=255");
                }
                b[((i + n) % n) as usize] = v as u8;
                Ok(HostOk::Continue)
            }
            Some(Obj::List(v)) => {
                let n = v.len() as i64;
                match i {
                    Some(i) if (-n..n).contains(&i) => {
                        v[((i + n) % n) as usize] = a[2];
                        Ok(HostOk::Continue)
                    }
                    _ => trap("index out of range"),
                }
            }
            Some(Obj::Dict(v)) => {
                match eqk.iter().position(|x| *x) {
                    Some(p) => v[p].1 = a[2],
                    None => v.push((a[1], a[2])),
                }
                Ok(HostOk::Continue)
            }
            _ => trap("cannot assign an item"),
        }
    });
    reg(&mut r, "iter_len", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::Str(s)) => {
            o[0] = s.chars().count() as u64;
            Ok(HostOk::Continue)
        }
        Some(Obj::Bytes(b)) => {
            o[0] = b.len() as u64;
            Ok(HostOk::Continue)
        }
        Some(Obj::List(v)) => {
            o[0] = v.len() as u64;
            Ok(HostOk::Continue)
        }
        Some(Obj::Dict(v)) => {
            o[0] = v.len() as u64;
            Ok(HostOk::Continue)
        }
        _ => trap("not iterable"),
    });
    reg(&mut r, "iter_at", |h, _, a, o| {
        let i = a[1] as usize;
        o[0] = match h.get(a[0]) {
            Some(Obj::List(v)) => match v.get(i) {
                Some(x) => *x,
                None => return trap("index out of range"),
            },
            Some(Obj::Dict(v)) => match v.get(i) {
                Some((k, _)) => *k,
                None => return trap("index out of range"),
            },
            Some(Obj::Str(s)) => {
                let c: String = s.chars().skip(i).take(1).collect();
                h.new_str(c)
            }
            Some(Obj::Bytes(b)) => match b.get(i) {
                Some(&x) => h.box_int(i64::from(x)),
                None => return trap("index out of range"),
            },
            _ => return trap("not iterable"),
        };
        Ok(HostOk::Continue)
    });
    reg(&mut r, "list_new", |h, _, _, o| {
        o[0] = h.alloc(Obj::List(Vec::new()));
        Ok(HostOk::Continue)
    });
    reg(&mut r, "list_len", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::List(v)) => {
            o[0] = v.len() as u64;
            Ok(HostOk::Continue)
        }
        _ => trap("expected a List"),
    });
    reg(&mut r, "list_get", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::List(v)) => {
            let n = v.len() as i64;
            let i = a[1] as i64;
            let j = if i < 0 { i + n } else { i };
            if j < 0 || j >= n {
                return trap("index out of range");
            }
            o[0] = v[j as usize];
            Ok(HostOk::Continue)
        }
        _ => trap("expected a List"),
    });
    reg(&mut r, "list_set", |h, _, a, _| match h.objs.get_mut(abi_slot(a[0])) {
        Some(Obj::List(v)) => {
            let n = v.len() as i64;
            let i = a[1] as i64;
            let j = if i < 0 { i + n } else { i };
            if j < 0 || j >= n {
                return trap("index out of range");
            }
            v[j as usize] = a[2];
            Ok(HostOk::Continue)
        }
        _ => trap("expected a List"),
    });
    reg(&mut r, "list_push", |h, _, a, _| match h.objs.get_mut(abi_slot(a[0])) {
        Some(Obj::List(v)) => {
            v.push(a[1]);
            Ok(HostOk::Continue)
        }
        _ => trap("expected a List"),
    });
    reg(&mut r, "list_pop", |h, _, a, o| match h.objs.get_mut(abi_slot(a[0])) {
        Some(Obj::List(v)) => match v.pop() {
            Some(x) => {
                o[0] = x;
                Ok(HostOk::Continue)
            }
            None => trap("pop from an empty list"),
        },
        _ => trap("expected a List"),
    });
    reg(&mut r, "list_remove", |h, _, a, o| match h.objs.get_mut(abi_slot(a[0])) {
        Some(Obj::List(v)) => {
            let i = a[1] as usize;
            if i >= v.len() {
                return trap("index out of range");
            }
            o[0] = v.remove(i);
            Ok(HostOk::Continue)
        }
        _ => trap("expected a List"),
    });
    reg(&mut r, "dict_new", |h, _, _, o| {
        o[0] = h.alloc(Obj::Dict(Vec::new()));
        Ok(HostOk::Continue)
    });
    reg(&mut r, "dict_len", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::Dict(v)) => {
            o[0] = v.len() as u64;
            Ok(HostOk::Continue)
        }
        _ => trap("expected a Dict"),
    });
    reg(&mut r, "dict_get", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::Dict(v)) => {
            o[0] = v.iter().find(|(k, _)| h.eq(*k, a[1])).map(|(_, x)| *x).unwrap_or(a[2]);
            Ok(HostOk::Continue)
        }
        _ => trap("expected a Dict"),
    });
    reg(&mut r, "dict_set", |h, _, a, _| {
        let pos = match h.get(a[0]) {
            Some(Obj::Dict(v)) => v.iter().position(|(k, _)| h.eq(*k, a[1])),
            _ => return trap("expected a Dict"),
        };
        if let Some(Obj::Dict(v)) = h.objs.get_mut(abi_slot(a[0])) {
            match pos {
                Some(p) => v[p].1 = a[2],
                None => v.push((a[1], a[2])),
            }
        }
        Ok(HostOk::Continue)
    });
    reg(&mut r, "dict_has", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::Dict(v)) => {
            o[0] = v.iter().any(|(k, _)| h.eq(*k, a[1])) as u64;
            Ok(HostOk::Continue)
        }
        _ => trap("expected a Dict"),
    });
    reg(&mut r, "dict_remove", |h, _, a, o| {
        let pos = match h.get(a[0]) {
            Some(Obj::Dict(v)) => v.iter().position(|(k, _)| h.eq(*k, a[1])),
            _ => return trap("expected a Dict"),
        };
        if let (Some(p), Some(Obj::Dict(v))) = (pos, h.objs.get_mut(abi_slot(a[0]))) {
            v.remove(p);
        }
        o[0] = pos.is_some() as u64;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "dict_iter_at", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::Dict(v)) => {
            match v.get(a[1] as usize) {
                Some((k, x)) => (o[0], o[1], o[2]) = (1, *k, *x),
                None => (o[0], o[1], o[2]) = (0, abi::NULL, abi::NULL),
            }
            Ok(HostOk::Continue)
        }
        _ => trap("expected a Dict"),
    });
    reg(&mut r, "gc_collect", |h, _, _, _| {
        h.calls.push("gc_collect".into());
        Ok(HostOk::Continue)
    });
    reg(&mut r, "trap", |_, _, a, _| Err(Trap::Host(abi::trap_message(a[0] as u32 as i32))));
    reg(&mut r, "int_of", |h, _, a, o| {
        o[0] = match abi::decode(a[0]) {
            Value::F64(f) if f.is_finite() => h.box_int(f as i64),
            Value::F64(_) => return trap("cannot convert a non-finite float to int"),
            Value::Int(_) | Value::Bool(_) => match h.as_int(a[0]) {
                Some(i) => h.box_int(i),
                None => return trap("expected an int"),
            },
            _ => match h.str_of(a[0]) {
                Some(s) => match s.trim().parse::<i64>() {
                    Ok(i) => h.box_int(i),
                    Err(_) => return trap(format!("cannot convert \"{s}\" to int")),
                },
                None => return trap("int() needs a number, bool or string"),
            },
        };
        Ok(HostOk::Continue)
    });
    reg(&mut r, "float_of", |h, _, a, o| {
        o[0] = match abi::decode(a[0]) {
            Value::F64(_) => a[0],
            Value::Int(_) | Value::Bool(_) => bits(h.as_num(a[0]).unwrap_or(0.0)),
            _ => match h.str_of(a[0]) {
                Some(s) => match s.trim().parse::<f64>() {
                    Ok(f) => abi::box_f64(f),
                    Err(_) => return trap(format!("cannot convert \"{s}\" to float")),
                },
                None => return trap("float() needs a number, bool or string"),
            },
        };
        Ok(HostOk::Continue)
    });
    reg(&mut r, "list_copy", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::List(v)) => {
            let c = v.clone();
            o[0] = h.alloc(Obj::List(c));
            Ok(HostOk::Continue)
        }
        _ => trap("expected a List"),
    });
    reg(&mut r, "list_remove_value", |h, _, a, _| {
        let pos = match h.get(a[0]) {
            Some(Obj::List(v)) => v.iter().position(|x| h.eq(*x, a[1])),
            _ => return trap("expected a List"),
        };
        match (pos, h.objs.get_mut(abi_slot(a[0]))) {
            (Some(p), Some(Obj::List(v))) => {
                v.remove(p);
                Ok(HostOk::Continue)
            }
            _ => trap("list.remove(x): value not in list"),
        }
    });
    reg(&mut r, "dict_keys", |h, _, a, o| match h.get(a[0]) {
        Some(Obj::Dict(v)) => {
            let ks: Vec<u64> = v.iter().map(|(k, _)| *k).collect();
            o[0] = h.alloc(Obj::List(ks));
            Ok(HostOk::Continue)
        }
        _ => trap("expected a Dict"),
    });
    // Minimal boxed-value support for toy-host compiler tests; real semantics live in `buke-rt`.
    reg(&mut r, "value_box", |h, c, a, o| {
        let lid = a[0] as u32;
        let ptr = a[1];
        let count = a[2] as usize;
        let Some(layout) = h.meta.as_deref().and_then(|m| m.layouts.get(lid as usize)) else {
            return trap("unknown value layout");
        };
        if layout.elems.len() != count {
            return trap("lane count mismatch");
        }
        let raw = c.read_bytes(GuestSlice::new(ptr, (count * 8) as u64))?;
        let lanes: Vec<u64> = raw.as_chunks::<8>().0.iter().map(|ch| u64::from_le_bytes(*ch)).collect();
        o[0] = h.alloc(Obj::Value { layout: lid, lanes });
        Ok(HostOk::Continue)
    });
    reg(&mut r, "value_unpack", |h, c, a, _| {
        let lid = a[1] as u32;
        let ptr = a[2];
        let Some(Obj::Value { layout, lanes }) = h.get(a[0]) else {
            return trap("expected value");
        };
        if *layout != lid {
            return trap("value layout mismatch");
        }
        let mut bytes = Vec::with_capacity(lanes.len() * 8);
        for lane in lanes {
            bytes.extend_from_slice(&lane.to_le_bytes());
        }
        c.write_bytes(ptr, &bytes)?;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "value_layout", |h, _, a, o| {
        let id = match h.get(a[0]) {
            Some(Obj::Value { layout, .. }) => *layout as i32,
            _ => -1,
        };
        o[0] = id as u32 as u64;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "value_marshal", |_, _, _, _| trap("value_marshal not implemented in toy host"));
    reg(&mut r, "get_attr", |h, _, a, o| {
        use buke::metadata::{ValueFieldKind, ValueKind};
        let sym_id = a[1] as u32 as usize;
        let Some(meta) = h.meta.clone() else { return trap("missing meta") };
        let Some(sym) = meta.symbols.get(sym_id) else { return trap("unknown symbol") };
        let Some(Obj::Value { layout: lid, lanes }) = h.get(a[0]) else { return trap("expected value") };
        let Some(layout) = meta.layouts.get(*lid as usize) else { return trap("unknown layout") };
        let Some(field) = layout.fields.iter().find(|f| f.name == *sym) else { return trap("unknown field") };
        let slice = lanes[field.first as usize..(field.first + field.count) as usize].to_vec();
        o[0] = match field.kind {
            ValueFieldKind::Opaque => return trap("opaque field"),
            ValueFieldKind::Scalar => match field.prim {
                efevm::Prim::F32 | efevm::Prim::F64 => abi::box_f64(f64::from_bits(slice[0])),
                efevm::Prim::Bool => abi::box_bool(slice[0] != 0),
                efevm::Prim::Entity => h.alloc(Obj::Entity(slice[0])),
                _ => h.box_int(slice[0] as i64),
            },
            ValueFieldKind::Vec(n) => {
                let want = match n {
                    2 => ValueKind::Vec2,
                    3 => ValueKind::Vec3,
                    _ => ValueKind::Vec4,
                };
                let vec_id = meta.layouts.iter().position(|l| l.kind == want).expect("vec layout") as u32;
                h.alloc(Obj::Value { layout: vec_id, lanes: slice })
            }
        };
        Ok(HostOk::Continue)
    });
    reg(&mut r, "with_attr", |h, _, a, o| {
        use buke::metadata::ValueFieldKind;
        let sym_id = a[1] as u32 as usize;
        let Some(meta) = h.meta.clone() else { return trap("missing meta") };
        let Some(sym) = meta.symbols.get(sym_id) else { return trap("unknown symbol") };
        let Some(Obj::Value { layout: lid, lanes }) = h.get(a[0]) else { return trap("expected value") };
        let (lid, mut updated) = (*lid, lanes.clone());
        let Some(layout) = meta.layouts.get(lid as usize) else { return trap("unknown layout") };
        let Some(field) = layout.fields.iter().find(|f| f.name == *sym) else { return trap("unknown field") };
        let range = field.first as usize..(field.first + field.count) as usize;
        match field.kind {
            ValueFieldKind::Opaque => return trap("opaque field"),
            ValueFieldKind::Scalar => {
                updated[range.start] = match field.prim {
                    efevm::Prim::F32 | efevm::Prim::F64 => h.as_num(a[2]).expect("float").to_bits(),
                    efevm::Prim::Bool => match abi::decode(a[2]) {
                        Value::Bool(b) => u64::from(b),
                        _ => return trap("expected bool"),
                    },
                    _ => h.as_int(a[2]).expect("int") as u64,
                };
            }
            ValueFieldKind::Vec(_) => {
                let Some(Obj::Value { lanes: nl, .. }) = h.get(a[2]) else { return trap("expected vec") };
                updated[range].copy_from_slice(nl);
            }
        }
        o[0] = h.alloc(Obj::Value { layout: lid, lanes: updated });
        Ok(HostOk::Continue)
    });
    // Minimal P6/P7 object and dynamic call stubs for toy-host tests (real semantics live in `buke-rt`).
    reg(&mut r, "new_obj", |h, _, a, o| {
        let cid = a[0] as u32;
        let nf = h.meta.as_ref().and_then(|m| m.classes.get(cid as usize)).map_or(0, |c| c.fields.len());
        o[0] = h.alloc(Obj::Instance { class: cid, fields: vec![abi::NULL; nf] });
        Ok(HostOk::Continue)
    });
    reg(&mut r, "get_slot", |h, _, a, o| {
        let slot = a[1] as u32 as usize;
        match h.get(a[0]) {
            Some(Obj::Instance { fields, .. }) => {
                o[0] = *fields.get(slot).ok_or_else(|| Trap::Host("buke: slot out of range".into()))?;
                Ok(HostOk::Continue)
            }
            _ => trap("expected instance"),
        }
    });
    reg(&mut r, "set_slot", |h, _, a, _| {
        let slot = a[1] as u32 as usize;
        match h.objs.get_mut(abi_slot(a[0])) {
            Some(Obj::Instance { fields, .. }) => {
                *fields.get_mut(slot).ok_or_else(|| Trap::Host("buke: slot out of range".into()))? = a[2];
                Ok(HostOk::Continue)
            }
            _ => trap("expected instance"),
        }
    });
    reg(&mut r, "set_attr", |h, _, a, _| {
        let sym = a[1] as u32;
        let Some(Obj::Instance { class, .. }) = h.get(a[0]) else { return trap("expected instance") };
        let class = *class;
        let slot = h
            .meta
            .as_ref()
            .and_then(|m| m.classes.get(class as usize))
            .and_then(|c| c.fields.iter().find(|f| f.name.0 == sym))
            .map(|f| f.slot as usize);
        let Some(slot) = slot else { return trap("unknown field") };
        if let Some(Obj::Instance { fields, .. }) = h.objs.get_mut(abi_slot(a[0])) {
            fields[slot] = a[2];
        }
        Ok(HostOk::Continue)
    });
    reg(&mut r, "is_instance", |h, _, a, o| {
        let want = a[1] as u32;
        let mut cur = match h.get(a[0]) {
            Some(Obj::Instance { class, .. }) => Some(*class),
            _ => None,
        };
        let mut matched = false;
        let mut steps = 0;
        while let Some(cid) = cur {
            if cid == want {
                matched = true;
                break;
            }
            steps += 1;
            if steps > 65 {
                break;
            }
            cur = h.meta.as_ref().and_then(|m| m.classes.get(cid as usize)).and_then(|c| c.parent.map(|p| p.0));
        }
        o[0] = matched as u64;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "is_type", |h, _, a, o| {
        let kind = a[1] as u32 as i32;
        let id = a[2] as u32;
        let ok = match kind {
            abi::TY_ANY => true,
            abi::TY_NULL => a[0] == abi::NULL,
            abi::TY_BOOL => matches!(abi::decode(a[0]), Value::Bool(_)),
            abi::TY_INT => matches!(abi::decode(a[0]), Value::Int(_)) || matches!(h.get(a[0]), Some(Obj::Int64(_))),
            abi::TY_FLOAT => matches!(abi::decode(a[0]), Value::F64(_)),
            abi::TY_STR => matches!(h.get(a[0]), Some(Obj::Str(_))),
            abi::TY_LIST => matches!(h.get(a[0]), Some(Obj::List(_))),
            abi::TY_DICT => matches!(h.get(a[0]), Some(Obj::Dict(_))),
            abi::TY_ENTITY => matches!(h.get(a[0]), Some(Obj::Entity(_))),
            abi::TY_CALLABLE => matches!(abi::decode(a[0]), Value::Func { .. }) || matches!(h.get(a[0]), Some(Obj::BoundMethod { .. })),
            abi::TY_VALUE => matches!(h.get(a[0]), Some(Obj::Value { layout, .. }) if *layout == id),
            _ => false,
        };
        o[0] = ok as u64;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "resolve_method", |h, _, a, o| {
        let slot = a[1] as u32 as usize;
        let Some(Obj::Instance { class, .. }) = h.get(a[0]) else { return trap("expected instance") };
        let tgt = h.meta.as_ref().and_then(|m| m.classes.get(*class as usize)).and_then(|c| c.methods.get(slot)).map(|m| m.target.0);
        o[0] = tgt.ok_or_else(|| Trap::Host("buke: missing method".into()))? as u64;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "bind_method", |h, _, a, o| {
        let sym = a[1] as u32;
        let Some(Obj::Instance { class, .. }) = h.get(a[0]) else { return trap("expected instance") };
        let tgt = h
            .meta
            .as_ref()
            .and_then(|m| m.classes.get(*class as usize))
            .and_then(|c| c.methods.iter().find(|m| m.name.0 == sym))
            .map(|m| m.target.0);
        let tgt = tgt.ok_or_else(|| Trap::Host("buke: missing method".into()))?;
        o[0] = h.alloc(Obj::BoundMethod { receiver: a[0], target: tgt });
        Ok(HostOk::Continue)
    });
    reg(&mut r, "cell_new", |_, _, _, _| trap("cell_new not implemented in toy host"));
    reg(&mut r, "cell_get", |_, _, _, _| trap("cell_get not implemented in toy host"));
    reg(&mut r, "cell_set", |_, _, _, _| trap("cell_set not implemented in toy host"));
    reg(&mut r, "closure_new", |_, _, _, _| trap("closure_new not implemented in toy host"));
    reg(&mut r, "closure_set", |_, _, _, _| trap("closure_set not implemented in toy host"));
    reg(&mut r, "closure_get", |_, _, _, _| trap("closure_get not implemented in toy host"));
    reg(&mut r, "resolve_call", |h, _, a, o| {
        let argc = a[1] as u32 as u16;
        let check_target = |t: u32, want_ctx: buke::metadata::ContextKind| -> Result<(), Trap> {
            if let Some(meta) = &h.meta {
                let d = meta.targets.get(t as usize).ok_or_else(|| Trap::Host("buke: bad target".into()))?;
                if d.context != want_ctx {
                    return trap("bad context");
                }
                if !(d.min_args..=d.max_args).contains(&argc) {
                    return trap("wrong number of arguments in the call");
                }
            }
            Ok(())
        };
        match abi::decode(a[0]) {
            Value::Func { table, .. } => {
                check_target(table, buke::metadata::ContextKind::None)?;
                o[0] = table as u64;
                o[1] = abi::NULL;
                Ok(HostOk::Continue)
            }
            Value::Obj { .. } => match h.get(a[0]) {
                Some(Obj::BoundMethod { receiver, target }) => {
                    check_target(*target, buke::metadata::ContextKind::Receiver)?;
                    o[0] = *target as u64;
                    o[1] = *receiver;
                    Ok(HostOk::Continue)
                }
                _ => trap("call of a value that is not a function"),
            },
            _ => trap("call of a value that is not a function"),
        }
    });
    reg(&mut r, "resolve_attr_call", |h, _, a, o| {
        let sym = a[1] as u32;
        let argc = a[2] as u32 as u16;
        let Some(Obj::Instance { class, fields }) = h.get(a[0]) else { return trap("expected instance") };
        let class = *class;
        let fields = fields.clone();
        let meta = h.meta.as_ref().ok_or_else(|| Trap::Host("buke: missing metadata".into()))?;
        let cls = meta.classes.get(class as usize).ok_or_else(|| Trap::Host("buke: unknown class".into()))?;
        if let Some(m) = cls.methods.iter().find(|m| m.name.0 == sym) {
            let d = meta.targets.get(m.target.0 as usize).ok_or_else(|| Trap::Host("buke: bad target".into()))?;
            if !(d.min_args..=d.max_args).contains(&argc) {
                return trap("wrong number of arguments in the call");
            }
            o[0] = m.target.0 as u64;
            o[1] = a[0];
            Ok(HostOk::Continue)
        } else if let Some(f) = cls.fields.iter().find(|f| f.name.0 == sym) {
            let callable = fields[f.slot as usize];
            match abi::decode(callable) {
                Value::Func { table, .. } => {
                    o[0] = table as u64;
                    o[1] = abi::NULL;
                    Ok(HostOk::Continue)
                }
                Value::Obj { .. } => match h.get(callable) {
                    Some(Obj::BoundMethod { receiver, target }) => {
                        o[0] = *target as u64;
                        o[1] = *receiver;
                        Ok(HostOk::Continue)
                    }
                    _ => trap("not callable"),
                },
                _ => trap("not callable"),
            }
        } else {
            trap("unknown attribute")
        }
    });
    reg(&mut r, "bytes_new", |h, _, a, o| {
        let n = a[0] as i64;
        if n < 0 {
            return trap("bytes length cannot be negative");
        }
        o[0] = h.alloc(Obj::Bytes(vec![0u8; n as usize]));
        Ok(HostOk::Continue)
    });
    reg(&mut r, "bytes_from_str", |h, _, a, o| match h.str_of(a[0]) {
        Some(s) => {
            let data = s.as_bytes().to_vec();
            o[0] = h.alloc(Obj::Bytes(data));
            Ok(HostOk::Continue)
        }
        None => trap("not a str"),
    });
    reg(&mut r, "bytes_import", |h, c, a, o| {
        let n = a[1] as i64;
        if n < 0 {
            return trap("bytes length cannot be negative");
        }
        let data = c.read_bytes(GuestSlice::new(a[0], n as u64))?;
        o[0] = h.alloc(Obj::Bytes(data));
        Ok(HostOk::Continue)
    });
    reg(&mut r, "bytes_export", |h, c, a, o| {
        let cap = a[2] as i64;
        if cap < 0 {
            return trap("bytes capacity cannot be negative");
        }
        let Some(Obj::Bytes(b)) = h.get(a[0]) else {
            return trap("not bytes");
        };
        let full = b.len();
        if (full as u64) <= (cap as u64) {
            let data = b.clone();
            c.write_bytes(a[1], &data)?;
        } else {
            c.write_bytes(a[1], &[])?;
        }
        o[0] = full as u64;
        Ok(HostOk::Continue)
    });
    reg(&mut r, "bytes_update", |h, c, a, _| {
        let n = a[2] as i64;
        if n < 0 {
            return trap("bytes length cannot be negative");
        }
        let data = c.read_bytes(GuestSlice::new(a[1], n as u64))?;
        match h.objs.get_mut(abi_slot(a[0])) {
            Some(Obj::Bytes(b)) => {
                *b = data;
                Ok(HostOk::Continue)
            }
            _ => trap("not bytes"),
        }
    });
    reg(&mut r, "task_spawn", |_h, _c, _a, _| trap("tasks are not supported in the compiler test stub"));
    reg(&mut r, "sleep", |_h, _c, _a, _| trap("tasks are not supported in the compiler test stub"));
    reg(&mut r, "next_frame", |_h, _c, _a, _| trap("tasks are not supported in the compiler test stub"));
    reg(&mut r, "perm_push", |_h, _c, _a, _| Ok(HostOk::Continue));
    reg(&mut r, "perm_pop", |_h, _c, _a, _| Ok(HostOk::Continue));

    // engine.test.*
    r.register(
        HostFn::new("engine.test", "add").doc("Adds.").param("a", ApiType::I32).param("b", ApiType::I32).result("sum", ApiType::I32),
        |_c, a, res| {
            res.set_i32(0, a.i32(0)?.wrapping_add(a.i32(1)?))?;
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    r.register(HostFn::new("engine.test", "half").doc("Halves.").param("x", ApiType::F32).result("h", ApiType::F32), |_c, a, res| {
        res.set_f32(0, a.f32(0)? / 2.0)?;
        Ok(HostOk::Continue)
    })
    .unwrap();
    r.register(HostFn::new("engine.test", "log").doc("Logs.").param("msg", ApiType::Str), |c, a, _res| {
        let s = c.read_str(a.str(0)?)?;
        c.host().logs.push(s);
        Ok(HostOk::Continue)
    })
    .unwrap();
    r.register(
        HostFn::new("engine.test", "log2").doc("Logs two strings.").param("a", ApiType::Str).param("b", ApiType::Str),
        |c, a, _res| {
            let s = c.read_str(a.str(0)?)?;
            let t = c.read_str(a.str(1)?)?;
            c.host().logs.push(format!("{s}|{t}"));
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    r.register(
        HostFn::new("engine.test", "flag").doc("Flips a bool.").param("b", ApiType::Bool).result("nb", ApiType::Bool),
        |_c, a, res| {
            res.set_bool(0, !a.bool(0)?)?;
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    r.register(
        HostFn::new("engine.test", "make").doc("Makes an entity.").param("n", ApiType::I64).result("e", ApiType::Entity),
        |_c, a, res| {
            res.set_entity(0, (a.i64(0)? as u64) | 0x1_0000_0000)?;
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    register_fake_engine(&mut r);
    r.register(
        HostFn::new("engine.test", "index_of").doc("Index of an entity.").param("e", ApiType::Entity).result("n", ApiType::I64),
        |_c, a, res| {
            res.set_i64(0, (a.entity(0)? & 0xFFFF_FFFF) as i64)?;
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    r
}

fn abi_slot(bits: u64) -> usize {
    match abi::decode(bits) {
        Value::Obj { slot, .. } => slot as usize,
        _ => usize::MAX,
    }
}

pub fn api() -> (HostRegistry<Heap>, ApiIndex) {
    let r = registry();
    let ix = r.index();
    (r, ix)
}

/// Compiles and runs `init` (and returns the host state), or the error text.
pub fn run(src: &str) -> Result<Heap, String> {
    let (reg, ix) = api();
    let compiled = buke::compile(src, "test.buke", &ix).map_err(|e| e.to_string())?;
    let mut inst = Instance::new(&compiled.module, &reg.imports(), Limits::default()).map_err(|e| format!("link: {e}"))?;
    let mut heap = Heap { meta: Some(compiled.metadata), ..Heap::default() };
    inst.call("init", &[], &mut heap, 50_000_000).map_err(|e| e.to_string())?;
    Ok(heap)
}

fn fmt_toy_value(meta: Option<&buke::metadata::RuntimeMeta>, lid: u32, lanes: &[u64]) -> String {
    use buke::metadata::{ValueFieldKind, ValueKind};
    let Some(lay) = meta.and_then(|m| m.layouts.get(lid as usize)) else { return format!("<value#{lid}>") };
    let fmt_f = |bits: u64| {
        let f = f64::from_bits(bits);
        if f.is_nan() {
            "nan".into()
        } else if f.fract() == 0.0 && f.abs() < 1e15 {
            format!("{f:.1}")
        } else {
            format!("{f}")
        }
    };
    let vec_s = |n: usize, s: &[u64]| format!("Vec{n}({})", s.iter().map(|b| fmt_f(*b)).collect::<Vec<_>>().join(", "));
    match lay.kind {
        ValueKind::Vec2 => return vec_s(2, lanes),
        ValueKind::Vec3 => return vec_s(3, lanes),
        ValueKind::Vec4 => return vec_s(4, lanes),
        ValueKind::Struct => {}
    }
    let short = lay.name.rsplit('/').next().unwrap_or(&lay.name);
    let parts: Vec<String> = lay
        .fields
        .iter()
        .map(|f| {
            let s = &lanes[f.first as usize..(f.first + f.count) as usize];
            let v = match f.kind {
                ValueFieldKind::Scalar => match f.prim {
                    efevm::Prim::F32 | efevm::Prim::F64 => fmt_f(s[0]),
                    efevm::Prim::Bool => (if s[0] != 0 { "true" } else { "false" }).into(),
                    efevm::Prim::Entity => format!("<entity {:#x}>", s[0]),
                    _ => (s[0] as i64).to_string(),
                },
                ValueFieldKind::Vec(n) => vec_s(n as usize, s),
                ValueFieldKind::Opaque => format!("[{}]", s.iter().map(|b| (*b as i64).to_string()).collect::<Vec<_>>().join(", ")),
            };
            format!("{}={v}", f.name)
        })
        .collect();
    format!("{short}({})", parts.join(", "))
}

/// `run` and the printed output.
pub fn out(src: &str) -> String {
    match run(src) {
        Ok(h) => h.out,
        Err(e) => panic!("program failed: {e}\n{src}"),
    }
}

/// The trap message of a program that is expected to trap at run time.
pub fn trap_msg(src: &str) -> String {
    match run(src) {
        Ok(h) => panic!("expected a trap, output was {:?}\n{src}", h.out),
        Err(e) => e,
    }
}

/// Structs, components, an event and a tiny `engine.world` / `engine.events` for the struct tests.
fn register_fake_engine(r: &mut HostRegistry<Heap>) {
    use efevm::{EventDesc, FieldDesc, Prim, StructDesc};
    r.define_namespace("engine.world", 1, "engine", "World (test host).").unwrap();
    r.define_namespace("engine.events", 1, "engine", "Events (test host).").unwrap();
    r.define_namespace("game", 1, "test", "Game events (test host).").unwrap();
    let mut t = StructDesc::new("Transform", 20, 4)
        .field(FieldDesc::new("position", 0, Prim::F32, 2))
        .field(FieldDesc::new("rotation", 8, Prim::F32, 1))
        .field(FieldDesc::new("scale", 12, Prim::F32, 2));
    t.owner = "engine".into();
    t.component = Some(1);
    r.register_type(t).unwrap();
    let mut m = StructDesc::new("Mixed", 40, 8)
        .field(FieldDesc::new("a", 0, Prim::U8, 1))
        .field(FieldDesc::new("ai", 1, Prim::I8, 1))
        .field(FieldDesc::new("b", 2, Prim::I16, 1))
        .field(FieldDesc::new("c", 4, Prim::I32, 1))
        .field(FieldDesc::new("d", 8, Prim::I64, 1))
        .field(FieldDesc::new("e", 16, Prim::F64, 1))
        .field(FieldDesc::new("f", 24, Prim::Bool, 1))
        .field(FieldDesc::new("h", 26, Prim::U16, 1))
        .field(FieldDesc::new("u", 28, Prim::U32, 1))
        .field(FieldDesc::new("g", 32, Prim::Entity, 1));
    m.component = Some(2);
    r.register_type(m).unwrap();
    let mut c = StructDesc::new("Tint", 16, 4).field(FieldDesc::new("rgba", 0, Prim::F32, 4));
    c.component = Some(3);
    r.register_type(c).unwrap();
    let mut h = StructDesc::new("Huge", 2000, 1).field(FieldDesc::new("bytes", 0, Prim::U8, 2000));
    h.component = Some(4);
    r.register_type(h).unwrap();
    r.register_type(StructDesc::new("Plain", 4, 4).field(FieldDesc::new("x", 0, Prim::F32, 1))).unwrap();
    r.register_type(StructDesc::new("Ping", 8, 4).field(FieldDesc::new("n", 0, Prim::I32, 1)).field(FieldDesc::new("x", 4, Prim::F32, 1)))
        .unwrap();
    r.register_event(EventDesc::new("game", "ping").payload("Ping").doc("A ping.")).unwrap();

    use efevm::ApiType as T;
    r.register(HostFn::new("engine.world", "spawn").doc("Spawns.").result("entity", T::Entity), |c, _a, res| {
        let h = c.host();
        let e = 0x1_0000_0000 | (h.ents.len() as u64 + 1);
        h.ents.push(e);
        res.set_entity(0, e)?;
        Ok(HostOk::Continue)
    })
    .unwrap();
    r.register(
        HostFn::new("engine.world", "get")
            .doc("Gets.")
            .param("entity", T::Entity)
            .param("component", T::I32)
            .param("out", T::Ptr)
            .result("status", T::I32),
        |c, a, res| {
            let (e, id, out) = (a.entity(0)?, a.i32(1)? as u32, a.ptr(2)?);
            let bytes = c.host().comps.get(&(e, id)).cloned();
            match bytes {
                Some(b) => {
                    c.write_bytes(out, &b)?;
                    res.set_i32(0, 0)?;
                }
                None => res.set_i32(0, 2)?,
            }
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    for name in ["set", "insert"] {
        r.register(
            HostFn::new("engine.world", name)
                .doc("Writes.")
                .param("entity", T::Entity)
                .param("component", T::I32)
                .param("src", T::Ptr)
                .result("status", T::I32),
            |c, a, res| {
                let (e, id, src) = (a.entity(0)?, a.i32(1)? as u32, a.ptr(2)?);
                let Some(size) = comp_size(id).or_else(|| c.host().sizes.get(&id).copied()) else {
                    res.set_i32(0, 3)?;
                    return Ok(HostOk::Continue);
                };
                let bytes = c.read_bytes(GuestSlice::new(src, size as u64))?;
                c.host().comps.insert((e, id), bytes);
                res.set_i32(0, 0)?;
                Ok(HostOk::Continue)
            },
        )
        .unwrap();
    }
    r.register(
        HostFn::new("engine.world", "remove")
            .doc("Removes.")
            .param("entity", T::Entity)
            .param("component", T::I32)
            .result("status", T::I32),
        |c, a, res| {
            let (e, id) = (a.entity(0)?, a.i32(1)? as u32);
            c.host().comps.remove(&(e, id));
            res.set_i32(0, 0)?;
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    r.register(
        HostFn::new("engine.world", "has").doc("Has.").param("entity", T::Entity).param("component", T::I32).result("has", T::Bool),
        |c, a, res| {
            let (e, id) = (a.entity(0)?, a.i32(1)? as u32);
            let has = c.host().comps.contains_key(&(e, id));
            res.set_bool(0, has)?;
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    r.register(
        HostFn::new("engine.world", "query")
            .doc("Queries.")
            .param("component", T::I32)
            .param("out", T::Ptr)
            .param("cap", T::I64)
            .result("count", T::I64),
        |c, a, res| {
            let (id, out, cap) = (a.i32(0)? as u32, a.ptr(1)?, a.i64(2)?.max(0) as usize);
            let found: Vec<u64> = c.host().comps.keys().filter(|k| k.1 == id).map(|k| k.0).take(cap).collect();
            let bytes: Vec<u8> = found.iter().flat_map(|e| e.to_le_bytes()).collect();
            if !bytes.is_empty() {
                c.write_bytes(out, &bytes)?;
            }
            res.set_i64(0, found.len() as i64)?;
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    r.register(HostFn::new("engine.events", "send").doc("Sends.").param("ev", T::I32).param("payload", T::Ptr), |c, a, _res| {
        let (ev, p) = (a.i32(0)?, a.ptr(1)?);
        let b = c.read_bytes(GuestSlice::new(p, 32))?;
        c.host().sent.push((ev, b));
        Ok(HostOk::Continue)
    })
    .unwrap();
    r.register(HostFn::new("engine.events", "count").doc("Counts.").param("ev", T::I32).result("count", T::I32), |c, _a, res| {
        let n = c.host().inbox.len() as i32;
        res.set_i32(0, n)?;
        Ok(HostOk::Continue)
    })
    .unwrap();
    r.register(
        HostFn::new("engine.events", "read")
            .doc("Reads.")
            .param("ev", T::I32)
            .param("index", T::I32)
            .param("out", T::Ptr)
            .result("status", T::I32),
        |c, a, res| {
            let (i, out) = (a.i32(1)?, a.ptr(2)?);
            let b = usize::try_from(i).ok().and_then(|i| c.host().inbox.get(i).cloned());
            match b {
                Some(b) => {
                    c.write_bytes(out, &b)?;
                    res.set_i32(0, 0)?;
                }
                None => res.set_i32(0, -1)?,
            }
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
}

/// Like [`run`] with a primed fake world / inbox.
pub fn run_with(src: &str, setup: impl FnOnce(&mut Heap)) -> Result<Heap, String> {
    let (reg, ix) = api();
    let compiled = buke::compile(src, "test.buke", &ix).map_err(|e| e.to_string())?;
    let mut inst = Instance::new(&compiled.module, &reg.imports(), Limits::default()).map_err(|e| format!("link: {e}"))?;
    let mut heap = Heap::default();
    setup(&mut heap);
    inst.call("init", &[], &mut heap, 50_000_000).map_err(|e| e.to_string())?;
    Ok(heap)
}

/// The compile error text of `src` (panics if it compiles).
pub fn compile_err(src: &str) -> String {
    let (_reg, ix) = api();
    match buke::compile(src, "test.buke", &ix) {
        Ok(_) => panic!("expected a compile error\n{src}"),
        Err(e) => e.to_string(),
    }
}
