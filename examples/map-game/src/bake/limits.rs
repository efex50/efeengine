//! Area-limit helpers: true geodesic distances, compactness merge scoring,
//! size histogram formatting, and allowed-exception classification.

use crate::bake::config::BakeConfig;
use crate::bake::geom::GRID_SCALE;
use crate::bake::proj::{haversine_km, x_to_lon, y_to_lat};

/// One allowed exception to `[min_province_km2, max_province_km2]` printed in the bake report.
#[derive(Debug, Clone)]
pub struct LimitException {
    pub id: String,
    pub name: String,
    pub country: String,
    pub area_km2: f64,
    pub reason: String,
}

/// Summary histogram of final province areas in true km².
#[derive(Debug, Clone)]
pub struct SizeHistogram {
    pub bins: Vec<(&'static str, usize)>,
    pub min_km2: f64,
    pub median_km2: f64,
    pub max_km2: f64,
    pub total: usize,
}

/// Computes the compactness-weighted score for merging province `u` into neighbour `nb` (lower is better).
///
/// Minimizes the merged isoperimetric quotient `P² / A` in km units, with a mild preference for the
/// smaller neighbour when shapes are similarly compact.
pub fn merge_compactness_score(area_u: f64, perim_u_km: f64, area_nb: f64, perim_nb_km: f64, shared_km: f64, ref_max_km2: f64) -> f64 {
    let a = (area_u + area_nb).max(1.0);
    let p = (perim_u_km + perim_nb_km - 2.0 * shared_km).max(1.0);
    let iso_q = (p * p) / a;
    let size_bias = 1.0 + 0.12 * (area_nb / ref_max_km2.max(1.0)).clamp(0.0, 1.0).sqrt();
    iso_q * size_bias
}

/// Converts a world-unit perimeter/border length at grid y coordinate `y_grid` into approximate true km.
pub fn world_len_to_km_at_y_grid(world_len: f64, y_grid: f64) -> f64 {
    let lat = y_to_lat(y_grid / GRID_SCALE);
    let cos_lat = lat.to_radians().cos().max(0.05);
    let km_per_unit = 2.0 * std::f64::consts::PI * crate::bake::proj::EARTH_RADIUS_KM * cos_lat / (crate::map::WORLD_WIDTH as f64);
    world_len * km_per_unit
}

/// True geodesic lower-bound distance in km between two integer bounding boxes.
pub fn bbox_geodesic_dist_km(a: [i64; 4], b: [i64; 4]) -> f64 {
    let lon_a0 = x_to_lon(a[0] as f64 / GRID_SCALE);
    let lon_a1 = x_to_lon(a[2] as f64 / GRID_SCALE);
    let lon_b0 = x_to_lon(b[0] as f64 / GRID_SCALE);
    let lon_b1 = x_to_lon(b[2] as f64 / GRID_SCALE);
    let lat_a0 = y_to_lat(a[1] as f64 / GRID_SCALE);
    let lat_a1 = y_to_lat(a[3] as f64 / GRID_SCALE);
    let lat_b0 = y_to_lat(b[1] as f64 / GRID_SCALE);
    let lat_b1 = y_to_lat(b[3] as f64 / GRID_SCALE);

    let dlat_overlap = lat_a0 <= lat_b1 && lat_b0 <= lat_a1;
    let dlon_overlap = lon_a0 <= lon_b1 && lon_b0 <= lon_a1;
    if dlat_overlap && dlon_overlap {
        return 0.0;
    }
    let lat_a = if dlat_overlap {
        0.5 * (lat_a0.max(lat_b0) + lat_a1.min(lat_b1))
    } else if lat_a1 < lat_b0 {
        lat_a1
    } else {
        lat_a0
    };
    let lat_b = if dlat_overlap {
        lat_a
    } else if lat_a1 < lat_b0 {
        lat_b0
    } else {
        lat_b1
    };
    let lon_a = if dlon_overlap {
        0.5 * (lon_a0.max(lon_b0) + lon_a1.min(lon_b1))
    } else if lon_a1 < lon_b0 {
        lon_a1
    } else {
        lon_a0
    };
    let lon_b = if dlon_overlap {
        lon_a
    } else if lon_a1 < lon_b0 {
        lon_b0
    } else {
        lon_b1
    };
    haversine_km(lon_a, lat_a, lon_b, lat_b)
}

/// Estimates true minimum geodesic distance (km) between two ring sets using sampled vertices.
pub fn rings_geodesic_dist_km(rings_a: &[Vec<[i64; 2]>], bbox_a: [i64; 4], rings_b: &[Vec<[i64; 2]>], bbox_b: [i64; 4]) -> f64 {
    let lb = bbox_geodesic_dist_km(bbox_a, bbox_b);
    let pa = sample_lonlat(rings_a, 96);
    let pb = sample_lonlat(rings_b, 96);
    if pa.is_empty() || pb.is_empty() {
        return lb;
    }
    let mut best = f64::INFINITY;
    for &[lon1, lat1] in &pa {
        for &[lon2, lat2] in &pb {
            let d = haversine_km(lon1, lat1, lon2, lat2);
            if d < best {
                best = d;
            }
        }
    }
    best.max(lb * 0.0)
}

fn sample_lonlat(rings: &[Vec<[i64; 2]>], max_pts: usize) -> Vec<[f64; 2]> {
    let total: usize = rings.iter().map(Vec::len).sum();
    if total == 0 {
        return Vec::new();
    }
    let step = total.div_ceil(max_pts).max(1);
    let mut out = Vec::with_capacity(total.min(max_pts) + 1);
    let mut idx = 0usize;
    for r in rings {
        for &p in r {
            if idx.is_multiple_of(step) {
                out.push([x_to_lon(p[0] as f64 / GRID_SCALE), y_to_lat(p[1] as f64 / GRID_SCALE)]);
            }
            idx += 1;
        }
    }
    out
}

/// Builds a size histogram over `areas_km2`.
pub fn build_histogram(areas_km2: &[f64]) -> SizeHistogram {
    const EDGES: &[(&str, f64)] = &[
        ("< 500 km²", 500.0),
        ("500–2k", 2_000.0),
        ("2k–4k", 4_000.0),
        ("4k–10k", 10_000.0),
        ("10k–25k", 25_000.0),
        ("25k–50k", 50_000.0),
        ("50k–100k", 100_000.0),
        ("100k–150k", 150_000.0),
        ("150k–300k", 300_000.0),
        ("300k–600k", 600_000.0),
        ("> 600k", f64::INFINITY),
    ];
    let mut counts = vec![0usize; EDGES.len()];
    let mut sorted = areas_km2.to_vec();
    sorted.sort_by(f64::total_cmp);
    for &a in &sorted {
        for (bi, &(_, hi)) in EDGES.iter().enumerate() {
            if a < hi {
                counts[bi] += 1;
                break;
            }
        }
    }
    let bins = EDGES.iter().enumerate().map(|(i, &(label, _))| (label, counts[i])).collect();
    let min_km2 = sorted.first().copied().unwrap_or(0.0);
    let max_km2 = sorted.last().copied().unwrap_or(0.0);
    let median_km2 = if sorted.is_empty() { 0.0 } else { sorted[sorted.len() / 2] };
    SizeHistogram { bins, min_km2, median_km2, max_km2, total: sorted.len() }
}

/// Formats the size histogram as aligned report lines.
pub fn format_histogram(h: &SizeHistogram) -> String {
    let mut out = format!(
        "  Area histogram ({} provinces | min={:.0} km², median={:.0} km², max={:.0} km²):\n",
        h.total, h.min_km2, h.median_km2, h.max_km2
    );
    let peak = h.bins.iter().map(|&(_, c)| c).max().unwrap_or(1).max(1);
    for &(label, count) in &h.bins {
        let bar_len = (count * 32).div_ceil(peak).min(32);
        let bar = "#".repeat(bar_len);
        out.push_str(&format!("    {label:<10} {:>4}  {bar}\n", count));
    }
    out
}

/// Returns the effective maximum area (km²) for a province, considering `[[sparse]]` and `[limits.XX]`.
pub fn effective_province_max_km2(cfg: &BakeConfig, country_code: &str, is_sparse: bool, sparse_max: Option<f64>) -> f64 {
    if is_sparse { sparse_max.unwrap_or(cfg.sparse_max_km2) } else { cfg.effective_max_km2(country_code) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compactness_prefers_compact_and_smaller_neighbour() {
        // Equal-area square vs long skinny rectangle merging with a 100x100 square.
        let compact = merge_compactness_score(100.0, 40.0, 10000.0, 400.0, 10.0, 100000.0);
        let elongated = merge_compactness_score(100.0, 40.0, 10000.0, 800.0, 5.0, 100000.0);
        assert!(compact < elongated);
        // Same isoperimetric quotient (both P²/A = 16), smaller neighbour wins.
        let small = merge_compactness_score(0.0, 0.0, 2500.0, 200.0, 0.0, 100000.0);
        let big = merge_compactness_score(0.0, 0.0, 25000.0, 632.4555, 0.0, 100000.0);
        assert!(small < big, "small={small} big={big}");
    }

    #[test]
    fn geodesic_bbox_distance_is_true_km() {
        // 1° longitude at equator ≈ 111 km; UNITS_PER_DEG = 4096/360 = 11.377777, GRID_SCALE = 1000.
        let deg_g = (crate::bake::proj::UNITS_PER_DEG * GRID_SCALE).round() as i64;
        let eq_a = [0, 0, deg_g, deg_g];
        let eq_b = [deg_g * 2, 0, deg_g * 3, deg_g];
        let d_eq = bbox_geodesic_dist_km(eq_a, eq_b);
        assert!(d_eq > 105.0 && d_eq < 118.0, "expected ~111 km at equator, got {d_eq}");
        assert_eq!(bbox_geodesic_dist_km([0, 0, 100, 100], [50, 50, 150, 150]), 0.0);
    }
}
