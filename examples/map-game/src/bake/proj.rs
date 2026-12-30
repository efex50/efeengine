//! WGS84 ellipsoidal Mercator projection matching `mapsvg:geoViewBox` calibration.
//! Output uses `WORLD_WIDTH` per 360° longitude for x (east) and the same scale for y (north).

use std::f64::consts::{FRAC_PI_4, PI};

use crate::map::WORLD_WIDTH;

/// WGS84 first eccentricity.
pub const WGS84_E: f64 = 0.081_819_190_842_6;
/// Mean Earth radius in kilometres, used for gap tolerances and area estimates.
pub const EARTH_RADIUS_KM: f64 = 6_371.008_8;
/// World units per degree of longitude (and per degree of scaled Mercator y).
pub const UNITS_PER_DEG: f64 = (WORLD_WIDTH as f64) / 360.0;
/// World units per radian of ellipsoidal Mercator y.
pub const UNITS_PER_RAD: f64 = (WORLD_WIDTH as f64) / (2.0 * PI);
/// Maximum latitude supported before Mercator diverges.
const MAX_LAT_DEG: f64 = 85.051_128_78;

/// Longitude in degrees to world x.
pub fn lon_to_x(lon_deg: f64) -> f64 {
    lon_deg * UNITS_PER_DEG
}

/// World x back to longitude in degrees.
pub fn x_to_lon(x: f64) -> f64 {
    x / UNITS_PER_DEG
}

/// Latitude in degrees to WGS84 ellipsoidal Mercator northing in radians.
pub fn lat_to_merc_rad(lat_deg: f64) -> f64 {
    let lat = lat_deg.clamp(-MAX_LAT_DEG, MAX_LAT_DEG).to_radians();
    let e_sin = WGS84_E * lat.sin();
    let conformal = (FRAC_PI_4 + 0.5 * lat).tan();
    let ecc = ((1.0 - e_sin) / (1.0 + e_sin)).powf(0.5 * WGS84_E);
    (conformal * ecc).ln()
}

/// WGS84 ellipsoidal Mercator northing in radians back to latitude in degrees.
pub fn merc_rad_to_lat(merc_rad: f64) -> f64 {
    let exp_y = merc_rad.exp();
    let mut lat = 2.0 * exp_y.atan() - std::f64::consts::FRAC_PI_2;
    for _ in 0..10 {
        let e_sin = WGS84_E * lat.sin();
        let next = 2.0 * (exp_y * ((1.0 + e_sin) / (1.0 - e_sin)).powf(0.5 * WGS84_E)).atan() - std::f64::consts::FRAC_PI_2;
        if (next - lat).abs() < 1e-14 {
            lat = next;
            break;
        }
        lat = next;
    }
    lat.to_degrees()
}

/// Latitude in degrees to world y (positive north).
pub fn lat_to_y(lat_deg: f64) -> f64 {
    lat_to_merc_rad(lat_deg) * UNITS_PER_RAD
}

/// World y back to latitude in degrees.
pub fn y_to_lat(y: f64) -> f64 {
    merc_rad_to_lat(y / UNITS_PER_RAD)
}

/// Converts a ground distance in km to world units at world northing `y`.
pub fn km_to_world_at_y(km: f64, y: f64) -> f64 {
    let cos_lat = y_to_lat(y).to_radians().cos().max(0.05);
    km * (WORLD_WIDTH as f64) / (2.0 * PI * EARTH_RADIUS_KM * cos_lat)
}

/// Converts an area in world units squared to approximate true km² at northing `y`.
pub fn world_area_to_km2_at_y(area_world: f64, y: f64) -> f64 {
    let km_per_unit = 1.0 / km_to_world_at_y(1.0, y);
    area_world * km_per_unit * km_per_unit
}

/// Geographic bounding box from `mapsvg:geoViewBox="west north east south"` in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoViewBox {
    pub west: f64,
    pub north: f64,
    pub east: f64,
    pub south: f64,
}

impl GeoViewBox {
    /// Linearly maps SVG coordinates `(sx, sy)` inside `view_box = [vx, vy, vw, vh]` to world units.
    pub fn to_world(self, sx: f64, sy: f64, view_box: [f64; 4]) -> [f64; 2] {
        let [vx, vy, vw, vh] = view_box;
        let tx = (sx - vx) / vw;
        let ty = (sy - vy) / vh;
        let lon = self.west + tx * (self.east - self.west);
        let mn = lat_to_merc_rad(self.north);
        let ms = lat_to_merc_rad(self.south);
        let merc = mn + ty * (ms - mn);
        [lon_to_x(lon), merc * UNITS_PER_RAD]
    }
}

/// Linearly maps a point from `src = [min_x, min_y, max_x, max_y]` onto `dst` per axis.
pub fn affine_fit(p: [f64; 2], src: [f64; 4], dst: [f64; 4]) -> [f64; 2] {
    let sw = (src[2] - src[0]).max(1e-12);
    let sh = (src[3] - src[1]).max(1e-12);
    let x = dst[0] + (p[0] - src[0]) / sw * (dst[2] - dst[0]);
    let y = dst[1] + (p[1] - src[1]) / sh * (dst[3] - dst[1]);
    [x, y]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ellipsoidal_differs_from_spherical_by_expected_amount() {
        let lat = 45.0_f64;
        let ellip_y = lat_to_merc_rad(lat);
        let spher_y = (FRAC_PI_4 + 0.5 * lat.to_radians()).tan().ln();
        let diff_km = (spher_y - ellip_y) * EARTH_RADIUS_KM * lat.to_radians().cos();
        assert!(diff_km > 15.0 && diff_km < 25.0, "unexpected ellipsoidal offset: {diff_km} km");
    }

    #[test]
    fn mercator_round_trips() {
        for lat in [-58.0, -33.5, 0.0, 12.3, 41.01, 60.5, 83.6] {
            let back = y_to_lat(lat_to_y(lat));
            assert!((back - lat).abs() < 1e-10, "lat {lat} -> {back}");
        }
        assert!((x_to_lon(lon_to_x(190.486)) - 190.486).abs() < 1e-10);
        assert!((lon_to_x(360.0) - WORLD_WIDTH as f64).abs() < 1e-9);
    }

    #[test]
    fn geo_view_box_maps_corners_with_y_north() {
        let gvb = GeoViewBox { west: 25.0, north: 42.0, east: 45.0, south: 36.0 };
        let vb = [0.0, 0.0, 100.0, 50.0];
        let nw = gvb.to_world(0.0, 0.0, vb);
        let se = gvb.to_world(100.0, 50.0, vb);
        assert!((nw[0] - lon_to_x(25.0)).abs() < 1e-9);
        assert!((se[0] - lon_to_x(45.0)).abs() < 1e-9);
        assert!((nw[1] - lat_to_y(42.0)).abs() < 1e-9);
        assert!((se[1] - lat_to_y(36.0)).abs() < 1e-9);
        assert!(nw[1] > se[1], "north must have larger y");
    }

    #[test]
    fn scale_converts_km_sensibly() {
        let eq = km_to_world_at_y(111.32, 0.0);
        assert!((eq - UNITS_PER_DEG).abs() < 0.05, "1° at equator ≈ 111.32 km, got {eq}");
        let mid = km_to_world_at_y(111.32, lat_to_y(60.0));
        assert!(mid > eq * 1.9 && mid < eq * 2.1, "60° should double Mercator scale, got {mid} vs {eq}");
    }
}
