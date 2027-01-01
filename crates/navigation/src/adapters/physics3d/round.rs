use std::f64::consts::{FRAC_PI_2, PI, TAU};

use efeengine_core::math::DVec3;

use super::super::curves::segments;
use super::super::error::{AdapterError, SkipReason};
use super::super::gather::{AdapterLimits, Origin};

pub(super) struct Round {
    sides: usize,
    latitudes: usize,
    radius: f64,
    lower: DVec3,
    upper: DVec3,
    x: DVec3,
    y: DVec3,
    z: DVec3,
}

impl Round {
    pub fn new(
        endpoints: [DVec3; 2],
        radius: f32,
        cylinder: bool,
        tolerance: f32,
        translation: DVec3,
        limits: AdapterLimits,
        origin: Origin,
    ) -> Result<Self, AdapterError> {
        let [lower, upper] = endpoints;
        let radius = f64::from(radius);
        let tolerance = f64::from(tolerance);
        if !radius.is_finite() || radius <= 0.0 || !lower.is_finite() || !upper.is_finite() || (cylinder && lower == upper) {
            return Err(origin.error(SkipReason::Invalid("invalid round collider dimensions")));
        }
        let roundoff = 4.0 * f64::from(f32::EPSILON) * (translation.length() + lower.length().max(upper.length()) + radius);
        if roundoff > tolerance * 0.125 {
            return Err(origin.error(SkipReason::Invalid("curve tolerance is too small for world-space f32 precision")));
        }
        let max = limits.max_curve_segments;
        let arc_tolerance = tolerance * 0.75;
        // Split the radial error budget between the two chord directions. A latitude band
        // scales the meridian plane by cos(π/sides) in the radial direction. This bounds
        // its inward chord error by the product of the latitude and longitude cosines.
        let axis_tolerance = if cylinder { arc_tolerance } else { arc_tolerance / (libm::sqrt(1.0 + arc_tolerance / radius) + 1.0) };
        let sides = segments(PI, radius, axis_tolerance, 4, max, origin)?;
        let latitudes = if cylinder { 0 } else { segments(PI / 4.0, radius, axis_tolerance, 1, max, origin)? };
        let lat_cos = if cylinder { 1.0 } else { libm::cos(PI / (4.0 * latitudes as f64)) };
        let radius = radius / (libm::cos(PI / sides as f64) * lat_cos) + 2.0 * roundoff;
        let y = if lower == upper { DVec3::Y } else { (upper - lower).normalize() };
        let x = if y.z.abs() < 0.9 { y.cross(DVec3::Z).normalize() } else { y.cross(DVec3::X).normalize() };
        let z = x.cross(y);
        Ok(Self { sides, latitudes, radius, lower, upper, x, y, z })
    }

    fn vertex(&self, ring: usize, column: usize) -> DVec3 {
        let az = TAU * (column % self.sides) as f64 / self.sides as f64;
        let radial = (self.x * libm::cos(az) + self.z * libm::sin(az)) * self.radius;
        if self.latitudes == 0 {
            return if ring == 0 { self.lower + radial } else { self.upper + radial };
        }
        let latitudes = self.latitudes;
        let band = usize::from(self.lower != self.upper);
        let last = 2 * latitudes + band;
        if ring == 0 {
            return self.lower - self.y * self.radius;
        }
        if ring == last {
            return self.upper + self.y * self.radius;
        }
        let lower = ring <= latitudes;
        let step = if lower { ring as f64 - latitudes as f64 } else { (ring - latitudes - band) as f64 };
        let lat = FRAC_PI_2 * step / latitudes as f64;
        let center = if lower { self.lower } else { self.upper };
        center + radial * libm::cos(lat) + self.y * (self.radius * libm::sin(lat))
    }

    // Each call visits one face slot. Empty slots at the poles avoid degenerate triangles.
    pub fn face(&self, slot: usize) -> Option<Option<[DVec3; 3]>> {
        let strip = slot / self.sides;
        let col = slot % self.sides;
        if self.latitudes == 0 && strip >= 2 {
            return match strip {
                2 => Some(Some([self.lower, self.vertex(0, col), self.vertex(0, col + 1)])),
                3 => Some(Some([self.upper, self.vertex(1, col + 1), self.vertex(1, col)])),
                _ => None,
            };
        }
        let row = strip / 2;
        let first = strip.is_multiple_of(2);
        if self.latitudes != 0 {
            let last = 2 * self.latitudes + usize::from(self.lower != self.upper);
            if row >= last {
                return None;
            }
            if (row == 0 && first) || (row + 1 == last && !first) {
                return Some(None);
            }
        }
        let b = self.vertex(row, col + 1);
        let c = self.vertex(row + 1, col);
        Some(Some(if first { [self.vertex(row, col), c, b] } else { [b, c, self.vertex(row + 1, col + 1)] }))
    }
}
