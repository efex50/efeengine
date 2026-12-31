//! Numeric conversion, equality, ordering and unary/binary operators.

use buke::abi::{
    BINOP_ADD, BINOP_BIT_AND, BINOP_BIT_OR, BINOP_BIT_XOR, BINOP_DIV, BINOP_EQ, BINOP_FLOORDIV, BINOP_GE, BINOP_GT, BINOP_IN, BINOP_LE,
    BINOP_LT, BINOP_MOD, BINOP_MUL, BINOP_NE, BINOP_POW, BINOP_SHL, BINOP_SHR, BINOP_SUB, UNOP_BIT_NOT, UNOP_NEG, UNOP_NOT, UNOP_POS,
    Value, box_bool, box_f64, decode,
};
use buke::metadata::RuntimeMeta;
use efevm::Trap;

use super::text::{clip, fmt_float};
use super::value::values_eq;
use super::{BukeHeap, CHARGE_DIV, HeapObj, MAX_DEPTH, MAX_EQ_STEPS, R, View, err};

#[derive(Clone, Copy)]
enum Num {
    I(i64),
    F(f64),
}

impl Num {
    fn f(self) -> f64 {
        match self {
            Num::I(i) => i as f64,
            Num::F(f) => f,
        }
    }
}

fn int_float_eq(i: i64, f: f64) -> bool {
    f.is_finite() && f.fract() == 0.0 && (-(2f64.powi(63))..2f64.powi(63)).contains(&f) && f as i64 == i
}

fn num_eq(x: Num, y: Num) -> bool {
    match (x, y) {
        (Num::I(a), Num::I(b)) => a == b,
        (Num::F(a), Num::F(b)) => a == b,
        (Num::I(i), Num::F(f)) | (Num::F(f), Num::I(i)) => int_float_eq(i, f),
    }
}

fn num_cmp(x: Num, y: Num) -> Option<std::cmp::Ordering> {
    match (x, y) {
        (Num::I(a), Num::I(b)) => Some(a.cmp(&b)),
        _ => x.f().partial_cmp(&y.f()),
    }
}

impl BukeHeap {
    fn num_of_view(v: &View<'_>) -> Option<Num> {
        match v {
            View::Prim(Value::F64(f)) => Some(Num::F(*f)),
            View::Prim(Value::Int(i)) => Some(Num::I(*i)),
            View::Prim(Value::Bool(b)) => Some(Num::I(*b as i64)),
            View::Obj(_, HeapObj::Int64(i)) => Some(Num::I(*i)),
            _ => None,
        }
    }

    fn num_of(&self, bits: u64) -> R<Option<Num>> {
        Ok(Self::num_of_view(&self.view(bits)?))
    }

    fn int_of(&self, bits: u64) -> R<Option<i64>> {
        Ok(match self.num_of(bits)? {
            Some(Num::I(i)) => Some(i),
            _ => None,
        })
    }

    pub(super) fn expect_int(&self, bits: u64, what: &str) -> R<i64> {
        match self.int_of(bits)? {
            Some(i) => Ok(i),
            None => err(format!("{what} must be an int")),
        }
    }

    pub fn unbox_i64(&self, a: u64) -> R<i64> {
        match self.int_of(a)? {
            Some(i) => Ok(i),
            None => err(format!("expected int, got {}", self.type_name(a))),
        }
    }

    pub fn to_f64(&self, a: u64) -> R<f64> {
        match self.num_of(a)? {
            Some(n) => Ok(n.f()),
            None => err(format!("expected float, got {}", self.type_name(a))),
        }
    }

    /// `int(a)`: an int stays, a float truncates toward zero, a bool is 0 or 1, a string is
    /// parsed (surrounding whitespace allowed). Anything else, an unparsable string, a float
    /// that is not finite or does not fit an `i64` traps.
    pub fn convert_int(&mut self, a: u64) -> R<u64> {
        let v = match self.num_of(a)? {
            Some(Num::I(i)) => {
                if matches!(decode(a), Value::Bool(_)) {
                    i
                } else {
                    return Ok(a);
                }
            }
            Some(Num::F(f)) => {
                if !f.is_finite() {
                    return err(format!("int(): cannot convert {} to int", fmt_float(f)));
                }
                let t = f.trunc();
                if t < i64::MIN as f64 || t >= -(i64::MIN as f64) {
                    return err("int(): float out of range for an int");
                }
                t as i64
            }
            None => match self.view(a)? {
                View::Obj(_, HeapObj::Str(s)) => {
                    let n = s.len();
                    let parsed = s.trim().parse::<i64>();
                    let text = clip(s);
                    self.charge_n(n);
                    match parsed {
                        Ok(i) => i,
                        Err(_) => return err(format!("int(): cannot convert \"{text}\" to int")),
                    }
                }
                _ => return err(format!("int(): expected a number, bool or str, got {}", self.type_name(a))),
            },
        };
        self.box_i64(v)
    }

    /// `float(a)`: a float stays, an int or bool converts, a string is parsed (surrounding
    /// whitespace allowed; `inf` and `nan` are accepted). Anything else traps.
    pub fn convert_float(&mut self, a: u64) -> R<u64> {
        match self.num_of(a)? {
            Some(Num::F(_)) => Ok(a),
            Some(n @ Num::I(_)) => Ok(box_f64(n.f())),
            None => match self.view(a)? {
                View::Obj(_, HeapObj::Str(s)) => {
                    let n = s.len();
                    let parsed = s.trim().parse::<f64>();
                    let text = clip(s);
                    self.charge_n(n);
                    match parsed {
                        Ok(f) => Ok(box_f64(f)),
                        Err(_) => err(format!("float(): cannot convert \"{text}\" to float")),
                    }
                }
                _ => err(format!("float(): expected a number, bool or str, got {}", self.type_name(a))),
            },
        }
    }

    fn eq_deep(&self, a: u64, b: u64, depth: u32, steps: &mut u64, byte_work: &mut u64, meta: Option<&RuntimeMeta>) -> R<bool> {
        if *steps == 0 {
            return err("comparison too large");
        }
        *steps -= 1;
        if depth > MAX_DEPTH {
            return err("comparison too deep");
        }
        let (va, vb) = (self.view(a)?, self.view(b)?);
        if let (Some(x), Some(y)) = (Self::num_of_view(&va), Self::num_of_view(&vb)) {
            return Ok(num_eq(x, y));
        }
        match (va, vb) {
            (View::Prim(x), View::Prim(y)) => Ok(x == y),
            (View::Obj(sa, oa), View::Obj(sb, ob)) => {
                // Value equality runs before the same-slot shortcut because NaN != NaN.
                if let (HeapObj::Value { layout: la, lanes: xa }, HeapObj::Value { layout: lb, lanes: xb }) = (oa, ob) {
                    return values_eq(meta, *la, xa, *lb, xb, steps);
                }
                if sa == sb {
                    return Ok(true);
                }
                match (oa, ob) {
                    (HeapObj::Str(x), HeapObj::Str(y)) => {
                        *byte_work = byte_work.saturating_add(x.len().min(y.len()) as u64);
                        Ok(x == y)
                    }
                    (HeapObj::Bytes(x), HeapObj::Bytes(y)) => {
                        *byte_work = byte_work.saturating_add(x.len().min(y.len()) as u64);
                        Ok(x == y)
                    }
                    (HeapObj::Entity(x), HeapObj::Entity(y)) => Ok(x == y),
                    (
                        HeapObj::List(x) | HeapObj::ScriptInstance { fields: x, .. },
                        HeapObj::List(y) | HeapObj::ScriptInstance { fields: y, .. },
                    ) => {
                        if x.len() != y.len() {
                            return Ok(false);
                        }
                        for (&p, &q) in x.iter().zip(y.iter()) {
                            if !self.eq_deep(p, q, depth + 1, steps, byte_work, meta)? {
                                return Ok(false);
                            }
                        }
                        Ok(true)
                    }
                    (HeapObj::Dict(x), HeapObj::Dict(y)) => {
                        if x.len() != y.len() {
                            return Ok(false);
                        }
                        for e in x.entries() {
                            let Some(j) = y.find(&e.key) else { return Ok(false) };
                            let Some(f) = y.entries().get(j) else { return Ok(false) };
                            if !self.eq_deep(e.val, f.val, depth + 1, steps, byte_work, meta)? {
                                return Ok(false);
                            }
                        }
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            }
            _ => Ok(false),
        }
    }

    pub fn eq(&mut self, a: u64, b: u64) -> R<bool> {
        self.eq_with_meta(a, b, None)
    }

    pub fn eq_with_meta(&mut self, a: u64, b: u64, meta: Option<&RuntimeMeta>) -> R<bool> {
        let mut steps = MAX_EQ_STEPS;
        let mut byte_work = 0u64;
        let r = self.eq_deep(a, b, 0, &mut steps, &mut byte_work, meta);
        self.charge = self.charge.saturating_add(((MAX_EQ_STEPS - steps).saturating_add(byte_work)) / CHARGE_DIV as u64);
        r
    }

    fn contains(&mut self, needle: u64, hay: u64, meta: Option<&RuntimeMeta>) -> R<bool> {
        match self.view(hay)? {
            View::Obj(_, HeapObj::Str(h)) => {
                let n = self.str_of(needle).map_err(|_| Trap::Host("buke: 'in <str>' needs a str on the left".into()))?;
                let r = h.contains(n);
                let len = h.len();
                self.charge_n(len);
                Ok(r)
            }
            View::Obj(_, HeapObj::List(l) | HeapObj::ScriptInstance { fields: l, .. }) => {
                let items = l.clone();
                self.charge_n(items.len());
                for e in items {
                    if self.eq_with_meta(needle, e, meta)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            View::Obj(_, HeapObj::Dict(d)) => {
                let k = self.key_of(needle)?;
                Ok(d.find(&k).is_some())
            }
            _ => err("'in' needs a str, list or dict on the right"),
        }
    }

    fn num_binop(&mut self, op: i32, x: Num, y: Num) -> R<u64> {
        const DIV0: &str = "division by zero";
        match op {
            BINOP_ADD | BINOP_SUB | BINOP_MUL => match (x, y) {
                (Num::I(a), Num::I(b)) => {
                    let r = match op {
                        BINOP_ADD => a.checked_add(b),
                        BINOP_SUB => a.checked_sub(b),
                        _ => a.checked_mul(b),
                    };
                    match r {
                        Some(v) => self.box_i64(v),
                        None => err("integer overflow"),
                    }
                }
                _ => {
                    let (a, b) = (x.f(), y.f());
                    Ok(box_f64(match op {
                        BINOP_ADD => a + b,
                        BINOP_SUB => a - b,
                        _ => a * b,
                    }))
                }
            },
            BINOP_DIV => {
                let (a, b) = (x.f(), y.f());
                if b == 0.0 {
                    return err(DIV0);
                }
                Ok(box_f64(a / b))
            }
            BINOP_FLOORDIV => match (x, y) {
                (Num::I(a), Num::I(b)) => {
                    if b == 0 {
                        return err(DIV0);
                    }
                    let Some(mut q) = a.checked_div(b) else { return err("integer overflow") };
                    if a % b != 0 && ((a < 0) != (b < 0)) {
                        q -= 1;
                    }
                    self.box_i64(q)
                }
                _ => {
                    let (a, b) = (x.f(), y.f());
                    if b == 0.0 {
                        return err(DIV0);
                    }
                    Ok(box_f64((a / b).floor()))
                }
            },
            BINOP_MOD => match (x, y) {
                (Num::I(a), Num::I(b)) => {
                    if b == 0 {
                        return err(DIV0);
                    }
                    let mut r = a.wrapping_rem(b);
                    if r != 0 && ((r < 0) != (b < 0)) {
                        r += b;
                    }
                    self.box_i64(r)
                }
                _ => {
                    let (a, b) = (x.f(), y.f());
                    if b == 0.0 {
                        return err(DIV0);
                    }
                    let mut r = a % b;
                    if r != 0.0 && ((r < 0.0) != (b < 0.0)) {
                        r += b;
                    }
                    Ok(box_f64(r))
                }
            },
            BINOP_POW => match (x, y) {
                (Num::I(a), Num::I(b)) if b >= 0 => {
                    let r = match u32::try_from(b) {
                        Ok(e) => a.checked_pow(e),
                        Err(_) => match a {
                            0 | 1 => Some(a),
                            -1 => Some(if b % 2 == 0 { 1 } else { -1 }),
                            _ => None,
                        },
                    };
                    match r {
                        Some(v) => self.box_i64(v),
                        None => err("integer overflow"),
                    }
                }
                _ => {
                    let (a, b) = (x.f(), y.f());
                    if a == 0.0 && b < 0.0 {
                        return err(DIV0);
                    }
                    Ok(box_f64(a.powf(b)))
                }
            },
            _ => err("unknown operator"),
        }
    }

    fn compare(&self, op: i32, a: u64, b: u64) -> R<bool> {
        use std::cmp::Ordering::{Greater, Less};
        let (va, vb) = (self.view(a)?, self.view(b)?);
        let ord = if let (Some(x), Some(y)) = (Self::num_of_view(&va), Self::num_of_view(&vb)) {
            num_cmp(x, y)
        } else if let (View::Obj(_, HeapObj::Str(x)), View::Obj(_, HeapObj::Str(y))) = (&va, &vb) {
            Some(x.cmp(y))
        } else {
            return err("cannot order these values");
        };
        Ok(match (op, ord) {
            (_, None) => false,
            (BINOP_LT, Some(o)) => o == Less,
            (BINOP_LE, Some(o)) => o != Greater,
            (BINOP_GT, Some(o)) => o == Greater,
            (_, Some(o)) => o != Less,
        })
    }

    fn repeat_count(&self, n: i64, unit: usize, limit: usize) -> R<usize> {
        if n <= 0 || unit == 0 {
            return Ok(0);
        }
        match usize::try_from(n).ok().and_then(|n| n.checked_mul(unit)) {
            Some(total) if total <= limit => Ok(n as usize),
            _ => err("result too long"),
        }
    }

    /// `buke.binop`: the result of `a <op> b`.
    pub fn binop(&mut self, op: i32, a: u64, b: u64) -> R<u64> {
        self.binop_with_meta(op, a, b, None)
    }

    fn strict_int_of(&self, bits: u64) -> R<Option<i64>> {
        Ok(match self.view(bits)? {
            View::Prim(Value::Int(i)) => Some(i),
            View::Obj(_, HeapObj::Int64(i)) => Some(*i),
            _ => None,
        })
    }

    fn bit_binop(&mut self, op: i32, a: u64, b: u64) -> R<u64> {
        let (Some(x), Some(y)) = (self.strict_int_of(a)?, self.strict_int_of(b)?) else {
            let (ta, tb) = (self.type_name(a), self.type_name(b));
            if ta == "bool" || tb == "bool" {
                return err("bitwise operator is not supported for bool (use and, or, not for booleans, or int(...))");
            }
            return err(format!("bitwise operator is not supported between {ta} and {tb} (only int)"));
        };
        let r = match op {
            BINOP_BIT_AND => x & y,
            BINOP_BIT_OR => x | y,
            BINOP_BIT_XOR => x ^ y,
            BINOP_SHL | BINOP_SHR => {
                let Ok(shift) = u32::try_from(y) else {
                    return err("shift count out of range (expected 0..63)");
                };
                if shift >= 64 {
                    return err("shift count out of range (expected 0..63)");
                }
                if op == BINOP_SHL { x.wrapping_shl(shift) } else { x.wrapping_shr(shift) }
            }
            _ => return err("unknown operator"),
        };
        self.box_i64(r)
    }

    /// `buke.binop` with runtime metadata for boxed-value equality and containment.
    pub fn binop_with_meta(&mut self, op: i32, a: u64, b: u64, meta: Option<&RuntimeMeta>) -> R<u64> {
        match op {
            BINOP_EQ => return Ok(box_bool(self.eq_with_meta(a, b, meta)?)),
            BINOP_NE => return Ok(box_bool(!self.eq_with_meta(a, b, meta)?)),
            BINOP_LT | BINOP_LE | BINOP_GT | BINOP_GE => return Ok(box_bool(self.compare(op, a, b)?)),
            BINOP_IN => return Ok(box_bool(self.contains(a, b, meta)?)),
            BINOP_BIT_AND..=BINOP_SHR => return self.bit_binop(op, a, b),
            BINOP_ADD..=BINOP_POW => {}
            _ => return err("unknown operator"),
        }
        if let (Some(x), Some(y)) = (self.num_of(a)?, self.num_of(b)?) {
            return self.num_binop(op, x, y);
        }
        match op {
            BINOP_ADD => {
                let is_list = |h: &Self, v| matches!(h.view(v), Ok(View::Obj(_, HeapObj::List(_) | HeapObj::ScriptInstance { .. })));
                if is_list(self, a) && is_list(self, b) {
                    let (x, y) = (self.list_ref(a)?.1, self.list_ref(b)?.1);
                    let n = x.len().saturating_add(y.len());
                    if n > self.quota.max_collection_len {
                        return err("list too long");
                    }
                    let mut v = Vec::with_capacity(n);
                    v.extend_from_slice(x);
                    v.extend_from_slice(y);
                    self.charge_n(n);
                    self.alloc(HeapObj::List(v))
                } else {
                    self.str_concat(a, b)
                }
            }
            BINOP_MUL => {
                let (seq, n) = match self.int_of(b)? {
                    Some(n) => (a, n),
                    None => (b, self.expect_int(a, "repeat count")?),
                };
                match self.view(seq)? {
                    View::Obj(_, HeapObj::Str(s)) => {
                        let k = self.repeat_count(n, s.len(), self.quota.max_string_bytes)?;
                        let out = s.repeat(k);
                        self.alloc_string(out)
                    }
                    View::Obj(_, HeapObj::List(l) | HeapObj::ScriptInstance { fields: l, .. }) => {
                        let k = self.repeat_count(n, l.len(), self.quota.max_collection_len)?;
                        let mut v = Vec::with_capacity(l.len() * k);
                        for _ in 0..k {
                            v.extend_from_slice(l);
                        }
                        self.charge_n(v.len());
                        self.alloc(HeapObj::List(v))
                    }
                    _ => err("unsupported operand types for *"),
                }
            }
            _ => err("unsupported operand types"),
        }
    }

    /// `buke.unop`.
    pub fn unop(&mut self, op: i32, a: u64) -> R<u64> {
        match op {
            UNOP_NOT => Ok(box_bool(!self.truthy(a)?)),
            UNOP_BIT_NOT => match self.strict_int_of(a)? {
                Some(i) => self.box_i64(!i),
                None => {
                    let ta = self.type_name(a);
                    if ta == "bool" {
                        err("unary ~ is not supported for bool (use not for booleans)")
                    } else {
                        err(format!("unary ~ is not supported for {ta} (only int)"))
                    }
                }
            },
            UNOP_NEG | UNOP_POS => match self.num_of(a)? {
                Some(Num::I(i)) => {
                    let v = if op == UNOP_NEG { i.checked_neg() } else { Some(i) };
                    match v {
                        Some(v) => self.box_i64(v),
                        None => err("integer overflow"),
                    }
                }
                Some(Num::F(f)) => Ok(box_f64(if op == UNOP_NEG { -f } else { f })),
                None => err("unsupported operand type"),
            },
            _ => err("unknown operator"),
        }
    }
}
