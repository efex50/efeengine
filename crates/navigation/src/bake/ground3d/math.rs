//! Deterministic integer geometry and slope thresholds for the ground baker.

/// Mathematical ceiling division `ceil(a / b)` for `b > 0`.
pub const fn ceil_div_i64(a: i64, b: i64) -> i64 {
    debug_assert!(b > 0);
    let q = a / b;
    let r = a % b;
    if r > 0 { q + 1 } else { q }
}

/// Mathematical floor division `floor(a / b)` for `b > 0`.
pub const fn div_floor_i128(a: i128, b: i128) -> i128 {
    debug_assert!(b > 0);
    let q = a / b;
    let r = a % b;
    if r < 0 { q - 1 } else { q }
}

/// Mathematical ceiling division `ceil(a / b)` for `b > 0`.
pub const fn div_ceil_i128(a: i128, b: i128) -> i128 {
    debug_assert!(b > 0);
    let q = a / b;
    let r = a % b;
    if r > 0 { q + 1 } else { q }
}

/// Exact widening multiplication `a * b -> (hi, lo)` for unsigned 128-bit integers.
pub const fn mul_u128_wide(a: u128, b: u128) -> (u128, u128) {
    let a_lo = a & 0xFFFF_FFFF_FFFF_FFFF;
    let a_hi = a >> 64;
    let b_lo = b & 0xFFFF_FFFF_FFFF_FFFF;
    let b_hi = b >> 64;

    let p0 = a_lo * b_lo;
    let p1 = a_lo * b_hi;
    let p2 = a_hi * b_lo;
    let p3 = a_hi * b_hi;

    let mid = (p0 >> 64) + (p1 & 0xFFFF_FFFF_FFFF_FFFF) + (p2 & 0xFFFF_FFFF_FFFF_FFFF);
    let lo = (p0 & 0xFFFF_FFFF_FFFF_FFFF) | (mid << 64);
    let hi = p3 + (p1 >> 64) + (p2 >> 64) + (mid >> 64);
    (hi, lo)
}

/// Exact integer slope test: `ny > 0 && ny^2 * 2^60 >= cos_sq_q60 * (nx^2 + ny^2 + nz^2)`.
pub const fn normal_passes_slope(n: (i128, i128, i128), cos_sq_q60: u64) -> bool {
    if n.1 <= 0 {
        return false;
    }
    let ax = n.0.unsigned_abs();
    let ay = n.1.unsigned_abs();
    let az = n.2.unsigned_abs();
    let ny_sq = ay * ay;
    let len_sq = ax * ax + ay * ay + az * az;
    if len_sq == 0 {
        return false;
    }
    let lhs_hi = ny_sq >> 68;
    let lhs_lo = ny_sq << 60;
    let (rhs_hi, rhs_lo) = mul_u128_wide(len_sq, cos_sq_q60 as u128);
    lhs_hi > rhs_hi || (lhs_hi == rhs_hi && lhs_lo >= rhs_lo)
}

/// Deterministic `cos(theta)^2` (Q60) and `tan(theta)` (Q30) for `theta` in `[0, PI/2)` using
/// basic IEEE-754 `+ - * /` Taylor series only (no platform `libm`).
pub(crate) fn deterministic_slope_thresholds(theta: f64) -> (u64, u64) {
    let theta = theta.clamp(0.0, std::f64::consts::FRAC_PI_2 - 1e-12);
    let (sin_v, cos_v) = if theta <= std::f64::consts::FRAC_PI_4 {
        (taylor_sin(theta), taylor_cos(theta))
    } else {
        // Restore the low part of pi/2 lost when the constant was rounded to f64.
        let u = (std::f64::consts::FRAC_PI_2 - theta) + 6.123_233_995_736_766e-17;
        (taylor_cos(u), taylor_sin(u))
    };
    let cos_sq = (cos_v * cos_v).clamp(0.0, 1.0);
    let cos_sq_q60 = (cos_sq * ((1u64 << 60) as f64)).floor() as u64;
    let tan_v = if cos_v > 0.0 { sin_v / cos_v } else { f64::from(u32::MAX) };
    let tan_scaled = (tan_v * ((1u64 << 30) as f64)).ceil();
    let tan_q30 = if tan_scaled >= u64::MAX as f64 { u64::MAX } else { tan_scaled.max(0.0) as u64 };
    (cos_sq_q60, tan_q30)
}

fn taylor_cos(x: f64) -> f64 {
    let x2 = x * x;
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..=12 {
        let d = (2 * k - 1) as f64 * (2 * k) as f64;
        term = -term * x2 / d;
        sum += term;
    }
    sum
}

fn taylor_sin(x: f64) -> f64 {
    let x2 = x * x;
    let mut term = x;
    let mut sum = x;
    for k in 1..=12 {
        let d = (2 * k) as f64 * (2 * k + 1) as f64;
        term = -term * x2 / d;
        sum += term;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::MAX_COORD_Q;

    #[test]
    fn slope_thresholds_match_reference_at_extremes_and_forty_five() {
        for degree in [0.0_f64, 0.0001, 0.5, 44.9999, 45.0, 45.0001, 89.0, 89.99] {
            let angle = degree.to_radians();
            let (cos_sq, tan) = deterministic_slope_thresholds(angle);
            let cos_sq = cos_sq as f64 / (1_u64 << 60) as f64;
            let tan = tan as f64 / (1_u64 << 30) as f64;
            assert!((cos_sq - angle.cos().powi(2)).abs() < 1e-14, "{degree} degrees");
            assert!((tan - angle.tan()).abs() < 2e-9, "{degree} degrees");
        }
    }

    #[test]
    fn slope_comparison_uses_wide_products_at_world_corners() {
        let extent = 2 * i128::from(MAX_COORD_Q);
        let normal = extent * extent;
        let (cos_sq, _) = deterministic_slope_thresholds(std::f64::consts::FRAC_PI_4);
        assert!(normal_passes_slope((-normal + 1024, normal, 0), cos_sq));
        assert!(normal_passes_slope((normal - 1024, normal, 0), cos_sq));
        assert!(!normal_passes_slope((normal + 1024, normal, 0), cos_sq));
        assert!(!normal_passes_slope((normal, -normal, 0), cos_sq));
    }
}
