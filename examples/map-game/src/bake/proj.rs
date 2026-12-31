//! WGS84 ellipsoidal Mercator projection and spherical area/distance helpers.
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

/// Computes signed approximate geodesic area (km²) of a closed lon/lat ring (positive for CCW, negative for CW).
pub fn signed_lonlat_ring_area_km2(ring: &[[f64; 2]]) -> f64 {
    if ring.len() < 3 {
        return 0.0;
    }
    let mut total = 0.0_f64;
    let n = ring.len();
    for i in 0..n {
        let [lon1, lat1] = ring[i];
        let [lon2, lat2] = ring[(i + 1) % n];
        let dlon = (lon2 - lon1).to_radians();
        total += dlon * (2.0 + lat1.to_radians().sin() + lat2.to_radians().sin());
    }
    // In lon/lat, CCW rings yield negative sum of dlon * (2 + sin(lat1) + sin(lat2)), so negate for CCW > 0.
    -total * EARTH_RADIUS_KM * EARTH_RADIUS_KM * 0.5
}

/// Computes approximate true geodesic area (km²) of a closed lon/lat ring using the spherical excess formula.
pub fn lonlat_ring_area_km2(ring: &[[f64; 2]]) -> f64 {
    signed_lonlat_ring_area_km2(ring).abs()
}

/// Computes the signed geodesic area (km²) of a quantized grid ring (CCW positive, CW negative).
pub fn signed_grid_ring_area_km2(ring: &[[i64; 2]], scale: f64) -> f64 {
    if ring.len() < 3 {
        return 0.0;
    }
    let mut total = 0.0_f64;
    let n = ring.len();
    let mut prev_lon = x_to_lon(ring[n - 1][0] as f64 / scale);
    let mut prev_sin = y_to_lat(ring[n - 1][1] as f64 / scale).to_radians().sin();
    for p in ring {
        let lon = x_to_lon(p[0] as f64 / scale);
        let sin = y_to_lat(p[1] as f64 / scale).to_radians().sin();
        total += (lon - prev_lon).to_radians() * (2.0 + prev_sin + sin);
        prev_lon = lon;
        prev_sin = sin;
    }
    -total * EARTH_RADIUS_KM * EARTH_RADIUS_KM * 0.5
}

/// Great-circle distance in km between two lon/lat points (degrees).
pub fn haversine_km(lon1: f64, lat1: f64, lon2: f64, lat2: f64) -> f64 {
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a1 = lat1.to_radians();
    let a2 = lat2.to_radians();
    let h = (dlat * 0.5).sin().powi(2) + a1.cos() * a2.cos() * (dlon * 0.5).sin().powi(2);
    2.0 * EARTH_RADIUS_KM * h.sqrt().min(1.0).asin()
}

/// Converts an area in world units squared to approximate true km² at northing `y`.
pub fn world_area_to_km2_at_y(area_world: f64, y: f64) -> f64 {
    let km_per_unit = 1.0 / km_to_world_at_y(1.0, y);
    area_world * km_per_unit * km_per_unit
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
    fn scale_converts_km_sensibly() {
        let eq = km_to_world_at_y(111.32, 0.0);
        assert!((eq - UNITS_PER_DEG).abs() < 0.05, "1° at equator ≈ 111.32 km, got {eq}");
        let mid = km_to_world_at_y(111.32, lat_to_y(60.0));
        assert!(mid > eq * 1.9 && mid < eq * 2.1, "60° should double Mercator scale, got {mid} vs {eq}");
    }

    #[test]
    fn spherical_ring_area_matches_degree_square() {
        let one_deg = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let a = lonlat_ring_area_km2(&one_deg);
        assert!(a > 12_200.0 && a < 12_500.0, "1°×1° at equator should be ~12,364 km², got {a}");
    }
}
