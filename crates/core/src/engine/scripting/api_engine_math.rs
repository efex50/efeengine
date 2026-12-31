//! The `engine.math` host functions (owner `engine`, version 1).
//!
//! All signatures use `f32` to stay consistent with the original `sin`, `cos` and `atan2`.
//! Edge cases never panic or trap:
//! - `min`/`max` propagate NaN and order `-0.0 < +0.0` (matching `efevm`'s `f32.min`/`f32.max`).
//! - `clamp(x, lo, hi)` returns `x` when `lo > hi` or either bound is NaN, and `NaN` when `x` is NaN.
//! - `inverse_lerp(a, b, value)` returns `0.0` when `a == b`.
//! - `smoothstep(edge0, edge1, x)` returns `0.0` for `x < edge0`, `1.0` for `x >= edge0`, and `NaN`
//!   for `NaN` when `edge0 == edge1`; reversed edges (`edge0 > edge1`) interpolate smoothly from
//!   `1.0` down to `0.0`.
//! - `sign(x)` returns `0.0` for `+0.0`/`-0.0`, `1.0` for `x > 0.0`, `-1.0` for `x < 0.0`, and `NaN`
//!   for `NaN`.

use efevm::{ApiType as T, HostFn, HostOk, HostRegistry, RegistryError};

use super::ScriptHost;

fn min_f32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == b {
        if a.is_sign_negative() { a } else { b }
    } else if a < b {
        a
    } else {
        b
    }
}

fn max_f32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == b {
        if a.is_sign_negative() { b } else { a }
    } else if a > b {
        a
    } else {
        b
    }
}

fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if lo <= hi { min_f32(max_f32(x, lo), hi) } else { x }
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn inverse_lerp_f32(a: f32, b: f32, value: f32) -> f32 {
    if a == b { 0.0 } else { (value - a) / (b - a) }
}

fn smoothstep_f32(edge0: f32, edge1: f32, x: f32) -> f32 {
    if edge0 == edge1 {
        if x.is_nan() {
            f32::NAN
        } else if x < edge0 {
            0.0
        } else {
            1.0
        }
    } else {
        let t = clamp_f32((x - edge0) / (edge1 - edge0), 0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

fn sign_f32(x: f32) -> f32 {
    if x.is_nan() {
        f32::NAN
    } else if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

pub(super) fn math_api(r: &mut HostRegistry<ScriptHost>) -> Result<(), RegistryError> {
    const NS: &str = "engine.math";
    let f0 = |name: &str, doc: &str, val: f32, reg: &mut HostRegistry<ScriptHost>| -> Result<(), RegistryError> {
        reg.register(HostFn::new(NS, name).doc(doc).result("y", T::F32), move |_c, _a, res| {
            res.set_f32(0, val)?;
            Ok(HostOk::Continue)
        })
    };
    let f1 = |name: &str, doc: &str, f: fn(f32) -> f32, reg: &mut HostRegistry<ScriptHost>| -> Result<(), RegistryError> {
        reg.register(HostFn::new(NS, name).doc(doc).param("x", T::F32).result("y", T::F32), move |_c, a, res| {
            res.set_f32(0, f(a.f32(0)?))?;
            Ok(HostOk::Continue)
        })
    };
    let f2 = |name: &str, doc: &str, f: fn(f32, f32) -> f32, reg: &mut HostRegistry<ScriptHost>| -> Result<(), RegistryError> {
        reg.register(HostFn::new(NS, name).doc(doc).param("a", T::F32).param("b", T::F32).result("y", T::F32), move |_c, a, res| {
            res.set_f32(0, f(a.f32(0)?, a.f32(1)?))?;
            Ok(HostOk::Continue)
        })
    };

    // Trigonometry (keep `atan2`'s existing `y`, `x`, `angle` signature).
    f1("sin", "Sine of `x` (radians).", f32::sin, r)?;
    f1("cos", "Cosine of `x` (radians).", f32::cos, r)?;
    f1("tan", "Tangent of `x` (radians).", f32::tan, r)?;
    f1("asin", "Arcsine of `x` (radians); returns NaN outside `-1 ..= 1`.", f32::asin, r)?;
    f1("acos", "Arccosine of `x` (radians); returns NaN outside `-1 ..= 1`.", f32::acos, r)?;
    f1("atan", "Arctangent of `x` (radians).", f32::atan, r)?;
    r.register(
        HostFn::new(NS, "atan2")
            .doc("The angle in radians of the vector (`x`, `y`), in `-pi ..= pi`.")
            .param("y", T::F32)
            .param("x", T::F32)
            .result("angle", T::F32),
        |_c, a, res| {
            res.set_f32(0, a.f32(0)?.atan2(a.f32(1)?))?;
            Ok(HostOk::Continue)
        },
    )?;

    // Roots, powers, exponentials and logarithms.
    f1("sqrt", "Square root of `x` (returns NaN for negative `x`).", f32::sqrt, r)?;
    f1("abs", "Absolute value of `x`.", f32::abs, r)?;
    f2("pow", "`a` raised to the power `b`.", f32::powf, r)?;
    f1("exp", "`e` raised to the power `x`.", f32::exp, r)?;
    f1("ln", "Natural logarithm of `x` (returns NaN for negative `x`, `-inf` for `0.0`).", f32::ln, r)?;
    f1("log", "Natural logarithm of `x` (same as `ln`, matching `std.math.log`).", f32::ln, r)?;
    f1("log10", "Base-10 logarithm of `x`.", f32::log10, r)?;
    f2("hypot", "Euclidean length `sqrt(a*a + b*b)` without undue overflow or underflow.", f32::hypot, r)?;

    // Rounding and remainders.
    f1("floor", "Largest integer less than or equal to `x`.", f32::floor, r)?;
    f1("ceil", "Smallest integer greater than or equal to `x`.", f32::ceil, r)?;
    f1("round", "Nearest integer to `x` (halfway cases away from zero).", f32::round, r)?;
    f1("trunc", "Integer part of `x` (truncated toward zero).", f32::trunc, r)?;
    f1("fract", "Fractional part of `x` (`x - trunc(x)`, NaN for infinity).", f32::fract, r)?;
    f2("rem_euclid", "Least non-negative remainder of `a / b` (returns NaN when `b == 0.0`).", f32::rem_euclid, r)?;
    f1("sign", "Sign of `x`: `1.0` if `x > 0`, `-1.0` if `x < 0`, `0.0` for `+0.0`/`-0.0`, `NaN` for `NaN`.", sign_f32, r)?;

    // Bounds and interpolation.
    f2("min", "Smaller of `a` and `b` (propagates NaN; `-0.0 < +0.0`).", min_f32, r)?;
    f2("max", "Larger of `a` and `b` (propagates NaN; `+0.0 > -0.0`).", max_f32, r)?;
    r.register(
        HostFn::new(NS, "clamp")
            .doc("Clamp `x` to `[lo, hi]` (returns `x` when `lo > hi` or either bound is NaN, and `NaN` when `x` is NaN; never panics).")
            .param("x", T::F32)
            .param("lo", T::F32)
            .param("hi", T::F32)
            .result("y", T::F32),
        |_c, a, res| {
            res.set_f32(0, clamp_f32(a.f32(0)?, a.f32(1)?, a.f32(2)?))?;
            Ok(HostOk::Continue)
        },
    )?;
    r.register(
        HostFn::new(NS, "lerp")
            .doc("Linear interpolation `a + (b - a) * t`.")
            .param("a", T::F32)
            .param("b", T::F32)
            .param("t", T::F32)
            .result("y", T::F32),
        |_c, a, res| {
            res.set_f32(0, lerp_f32(a.f32(0)?, a.f32(1)?, a.f32(2)?))?;
            Ok(HostOk::Continue)
        },
    )?;
    r.register(
        HostFn::new(NS, "inverse_lerp")
            .doc("Where `value` lies between `a` and `b`: `(value - a) / (b - a)` (returns `0.0` when `a == b`).")
            .param("a", T::F32)
            .param("b", T::F32)
            .param("value", T::F32)
            .result("t", T::F32),
        |_c, a, res| {
            res.set_f32(0, inverse_lerp_f32(a.f32(0)?, a.f32(1)?, a.f32(2)?))?;
            Ok(HostOk::Continue)
        },
    )?;
    r.register(
        HostFn::new(NS, "smoothstep")
            .doc("Hermite interpolation between `0.0` and `1.0` across `edge0 .. edge1` (when `edge0 == edge1`, returns `0.0` for `x < edge0`, `1.0` for `x >= edge0`, `NaN` for `NaN`; reversed edges smoothly decrease from `1.0` to `0.0`).")
            .param("edge0", T::F32)
            .param("edge1", T::F32)
            .param("x", T::F32)
            .result("y", T::F32),
        |_c, a, res| {
            res.set_f32(0, smoothstep_f32(a.f32(0)?, a.f32(1)?, a.f32(2)?))?;
            Ok(HostOk::Continue)
        },
    )?;

    // Angles and constants.
    f1("to_degrees", "Convert radians `x` to degrees.", f32::to_degrees, r)?;
    f1("to_radians", "Convert degrees `x` to radians.", f32::to_radians, r)?;
    f0("pi", "The constant pi (`f32`).", std::f32::consts::PI, r)?;
    f0("tau", "The constant tau (`2 * pi`, `f32`).", std::f32::consts::TAU, r)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn min_max_and_clamp_edge_cases() {
        assert!(min_f32(f32::NAN, 1.0).is_nan());
        assert!(min_f32(1.0, f32::NAN).is_nan());
        assert!(max_f32(f32::NAN, 1.0).is_nan());
        assert!(max_f32(1.0, f32::NAN).is_nan());
        assert!(min_f32(-0.0, 0.0).is_sign_negative());
        assert!(min_f32(0.0, -0.0).is_sign_negative());
        assert!(max_f32(-0.0, 0.0).is_sign_positive());
        assert!(max_f32(0.0, -0.0).is_sign_positive());

        assert_eq!(clamp_f32(5.0, 0.0, 10.0), 5.0);
        assert_eq!(clamp_f32(-2.0, 0.0, 10.0), 0.0);
        assert_eq!(clamp_f32(12.0, 0.0, 10.0), 10.0);
        // Reversed and NaN bounds return `x` without panicking; NaN `x` stays NaN.
        assert_eq!(clamp_f32(5.0, 10.0, 0.0), 5.0);
        assert_eq!(clamp_f32(5.0, f32::NAN, 10.0), 5.0);
        assert_eq!(clamp_f32(5.0, 0.0, f32::NAN), 5.0);
        assert!(clamp_f32(f32::NAN, 0.0, 10.0).is_nan());
        assert!(clamp_f32(f32::NAN, 10.0, 0.0).is_nan());
    }

    #[test]
    fn interpolation_and_sign_edge_cases() {
        assert_eq!(lerp_f32(10.0, 20.0, 0.25), 12.5);
        assert!(lerp_f32(f32::NAN, 1.0, 0.5).is_nan());

        assert_eq!(inverse_lerp_f32(10.0, 20.0, 12.5), 0.25);
        assert_eq!(inverse_lerp_f32(5.0, 5.0, 5.0), 0.0);
        assert!(inverse_lerp_f32(f32::NAN, 1.0, 0.5).is_nan());

        assert_eq!(smoothstep_f32(0.0, 1.0, -1.0), 0.0);
        assert_eq!(smoothstep_f32(0.0, 1.0, 0.5), 0.5);
        assert_eq!(smoothstep_f32(0.0, 1.0, 2.0), 1.0);
        assert_eq!(smoothstep_f32(1.0, 0.0, 0.0), 1.0);
        assert_eq!(smoothstep_f32(1.0, 0.0, 1.0), 0.0);
        assert_eq!(smoothstep_f32(5.0, 5.0, 4.0), 0.0);
        assert_eq!(smoothstep_f32(5.0, 5.0, 5.0), 1.0);
        assert!(smoothstep_f32(5.0, 5.0, f32::NAN).is_nan());
        assert!(smoothstep_f32(f32::NAN, 1.0, 0.5).is_nan());

        assert_eq!(sign_f32(3.5), 1.0);
        assert_eq!(sign_f32(f32::INFINITY), 1.0);
        assert_eq!(sign_f32(-3.5), -1.0);
        assert_eq!(sign_f32(f32::NEG_INFINITY), -1.0);
        assert_eq!(sign_f32(0.0), 0.0);
        assert_eq!(sign_f32(-0.0), 0.0);
        assert!(sign_f32(f32::NAN).is_nan());
    }
}
