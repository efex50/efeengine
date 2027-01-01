use super::error::AdapterError;
use super::gather::{Origin, check_limit};

// Max half-angle whose cotangent polygon has the requested radial error.
// asin form avoids cancellation for small tolerance / radius.
pub(super) fn half_angle(radius: f64, tolerance: f64) -> f64 {
    let ratio = tolerance / (radius + tolerance);
    2.0 * libm::asin(libm::sqrt(ratio * 0.5))
}

pub(super) fn segments(angle: f64, radius: f64, tolerance: f64, min: usize, max: usize, origin: Origin) -> Result<usize, AdapterError> {
    let count = ((angle / half_angle(radius, tolerance)).ceil() as usize).max(min);
    check_limit(origin, "curve segments", max.min(4096), count)?;
    Ok(count)
}
