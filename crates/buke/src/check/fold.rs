//! Compile-time folding of constants.

use super::*;

pub(super) fn is_int_like(t: &Type) -> bool {
    matches!(t, Type::Int | Type::Any)
}

pub(super) fn const_to_type(v: ConstValue, ty: &Type) -> ConstValue {
    match (v, ty) {
        (ConstValue::Int(i), Type::Float) => ConstValue::Float(crate::num::f64_of_int(i)),
        (v, _) => v,
    }
}

pub(super) fn floor_div(a: i64, b: i64) -> Option<i64> {
    let q = a.checked_div(b)?;
    if a.checked_rem(b)? != 0 && ((a < 0) != (b < 0)) { q.checked_sub(1) } else { Some(q) }
}

pub(super) fn floor_mod(a: i64, b: i64) -> Option<i64> {
    let r = a.checked_rem(b)?;
    if r != 0 && ((r < 0) != (b < 0)) { r.checked_add(b) } else { Some(r) }
}

pub(super) fn num(v: &ConstValue) -> Option<f64> {
    match v {
        ConstValue::Int(i) => Some(crate::num::f64_of_int(*i)),
        ConstValue::Float(f) => Some(*f),
        ConstValue::Null | ConstValue::Bool(_) | ConstValue::Str(_) => None,
    }
}

/// Folds a binary operation on constants. `Err` is a definite compile-time error (division by
/// zero, overflow); `Ok(None)` means "not foldable".
#[expect(clippy::wildcard_enum_match_arm, reason = "the other operators share one rule")]
#[expect(clippy::float_cmp, reason = "`==` of the language is exact")]
pub(super) fn fold_binary(op: BinOp, a: &ConstValue, b: &ConstValue) -> Result<Option<ConstValue>, String> {
    use ConstValue as C;
    let overflow = || "integer overflow in constant expression".to_string();
    let div0 = || "division by zero in constant expression".to_string();
    Ok(match op {
        BinOp::And => Some(if a.truthy() { b.clone() } else { a.clone() }),
        BinOp::Or => Some(if a.truthy() { a.clone() } else { b.clone() }),
        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod | BinOp::Pow => match (a, b) {
            (C::Int(x), C::Int(y)) => Some(match op {
                BinOp::Add => C::Int(x.checked_add(*y).ok_or_else(overflow)?),
                BinOp::Sub => C::Int(x.checked_sub(*y).ok_or_else(overflow)?),
                BinOp::Mul => C::Int(x.checked_mul(*y).ok_or_else(overflow)?),
                BinOp::Div => {
                    if *y == 0 {
                        return Err(div0());
                    }
                    C::Float(crate::num::f64_of_int(*x) / crate::num::f64_of_int(*y))
                }
                BinOp::FloorDiv => {
                    if *y == 0 {
                        return Err(div0());
                    }
                    C::Int(floor_div(*x, *y).ok_or_else(overflow)?)
                }
                BinOp::Mod => {
                    if *y == 0 {
                        return Err(div0());
                    }
                    C::Int(floor_mod(*x, *y).ok_or_else(overflow)?)
                }
                _ => {
                    if *y >= 0 {
                        let e = u32::try_from(*y).map_err(|_| overflow())?;
                        C::Int(x.checked_pow(e).ok_or_else(overflow)?)
                    } else {
                        if *x == 0 {
                            return Err(div0());
                        }
                        C::Float(crate::num::f64_of_int(*x).powf(crate::num::f64_of_int(*y)))
                    }
                }
            }),
            (C::Str(x), C::Str(y)) if op == BinOp::Add => Some(C::Str(format!("{x}{y}"))),
            _ => match (num(a), num(b)) {
                (Some(x), Some(y)) if !matches!((a, b), (C::Int(_), C::Int(_))) => {
                    let r = match op {
                        BinOp::Add => x + y,
                        BinOp::Sub => x - y,
                        BinOp::Mul => x * y,
                        BinOp::Div | BinOp::FloorDiv | BinOp::Mod if y == 0.0 => return Err(div0()),
                        BinOp::Div => x / y,
                        BinOp::FloorDiv => (x / y).floor(),
                        BinOp::Mod => x - y * (x / y).floor(),
                        _ => x.powf(y),
                    };
                    if r.is_finite() { Some(C::Float(r)) } else { return Err("floating point overflow in constant expression".into()) }
                }
                _ => None,
            },
        },
        BinOp::Eq | BinOp::Ne => {
            let eq = match (a, b) {
                (C::Null, C::Null) => Some(true),
                (C::Bool(x), C::Bool(y)) => Some(x == y),
                (C::Str(x), C::Str(y)) => Some(x == y),
                _ => match (num(a), num(b)) {
                    (Some(x), Some(y)) => Some(x == y),
                    _ => None,
                },
            };
            eq.map(|e| C::Bool(if op == BinOp::Eq { e } else { !e }))
        }
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            let ord = match (a, b) {
                (C::Str(x), C::Str(y)) => Some(x.cmp(y)),
                _ => match (num(a), num(b)) {
                    (Some(x), Some(y)) => x.partial_cmp(&y),
                    _ => None,
                },
            };
            ord.map(|o| {
                C::Bool(match op {
                    BinOp::Lt => o.is_lt(),
                    BinOp::Le => o.is_le(),
                    BinOp::Gt => o.is_gt(),
                    _ => o.is_ge(),
                })
            })
        }
        BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => match (a, b) {
            (C::Int(x), C::Int(y)) => Some(match op {
                BinOp::BitAnd => C::Int(x & y),
                BinOp::BitOr => C::Int(x | y),
                BinOp::BitXor => C::Int(x ^ y),
                BinOp::Shl | BinOp::Shr => {
                    let shift = u32::try_from(*y)
                        .ok()
                        .filter(|&s| s < 64)
                        .ok_or_else(|| "shift count out of range (expected 0..63) in constant expression".to_string())?;
                    C::Int(if op == BinOp::Shl { x.wrapping_shl(shift) } else { x.wrapping_shr(shift) })
                }
                _ => return Ok(None),
            }),
            _ => None,
        },
        BinOp::In | BinOp::NotIn | BinOp::Is | BinOp::IsNot => None,
    })
}
