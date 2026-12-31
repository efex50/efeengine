//! Lightweight loader for geoBoundaries gbOpen ADM2 GeoJSON files.
//! Parses only `shapeName` / `shapeID` and polygon geometry, projecting onto the bake grid.

use std::path::Path;

use serde::Deserialize;

use crate::bake::geojson::repair_text;
use crate::bake::geom::{GRID_SCALE, clean_ring_i};
use crate::bake::proj::{lat_to_y, lon_to_x, lonlat_ring_area_km2, x_to_lon, y_to_lat};

/// One administrative unit loaded from a geoBoundaries ADM2 GeoJSON file.
#[derive(Debug, Clone)]
pub struct Adm2Unit {
    pub shape_id: String,
    pub name: String,
    pub area_km2: f64,
    pub bbox: [i64; 4],
    /// Representative point `(lon, lat)` in degrees (centroid of largest outer ring).
    pub centroid_lonlat: [f64; 2],
    /// Projected, cleaned rings on the integer bake grid.
    pub rings: Vec<Vec<[i64; 2]>>,
}

#[derive(Deserialize)]
struct Fc {
    features: Vec<Feat>,
}

#[derive(Deserialize)]
struct Feat {
    properties: Props,
    geometry: Option<Geom>,
}

#[derive(Deserialize)]
struct Props {
    #[serde(default, rename = "shapeName")]
    shape_name: Option<String>,
    #[serde(default, rename = "shapeID")]
    shape_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", content = "coordinates")]
enum Geom {
    Polygon(Vec<Vec<[f64; 2]>>),
    MultiPolygon(Vec<Vec<Vec<[f64; 2]>>>),
}

/// Loads all valid polygon features from a geoBoundaries ADM2 GeoJSON file.
pub fn load_adm2_geojson(path: &Path) -> Result<Vec<Adm2Unit>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let fc: Fc = serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    let mut out = Vec::with_capacity(fc.features.len());
    for (idx, feat) in fc.features.into_iter().enumerate() {
        let Some(geom) = feat.geometry else { continue };
        let polygons = match geom {
            Geom::Polygon(p) => vec![p],
            Geom::MultiPolygon(mp) => mp,
        };
        let mut rings = Vec::new();
        let mut area_km2 = 0.0_f64;
        let mut best_ring_area = -1.0_f64;
        let mut centroid_lonlat = [0.0_f64, 0.0_f64];
        let mut bbox = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
        for poly in polygons {
            for (ri, raw_ring) in poly.into_iter().enumerate() {
                if raw_ring.len() < 3 {
                    continue;
                }
                let r_area = lonlat_ring_area_km2(&raw_ring);
                if ri == 0 {
                    area_km2 += r_area;
                    if r_area > best_ring_area {
                        best_ring_area = r_area;
                        let n = raw_ring.len() as f64;
                        let sx: f64 = raw_ring.iter().map(|p| p[0]).sum();
                        let sy: f64 = raw_ring.iter().map(|p| p[1]).sum();
                        centroid_lonlat = [sx / n, sy / n];
                    }
                } else {
                    area_km2 -= r_area;
                }
                let world_ring: Vec<[f64; 2]> = raw_ring.into_iter().map(|[lon, lat]| [lon_to_x(lon), lat_to_y(lat)]).collect();
                if let Some(clean) = clean_ring_i(&world_ring) {
                    for &p in &clean {
                        bbox[0] = bbox[0].min(p[0]);
                        bbox[1] = bbox[1].min(p[1]);
                        bbox[2] = bbox[2].max(p[0]);
                        bbox[3] = bbox[3].max(p[1]);
                    }
                    rings.push(clean);
                }
            }
        }
        if rings.is_empty() || area_km2 <= 0.1 {
            continue;
        }
        let raw_name = feat.properties.shape_name.or(feat.properties.name).unwrap_or_else(|| format!("Part {}", idx + 1));
        let name = clean_adm2_name(&raw_name);
        let shape_id = feat.properties.shape_id.unwrap_or_else(|| idx.to_string());
        out.push(Adm2Unit { shape_id, name, area_km2: area_km2.max(0.0), bbox, centroid_lonlat, rings });
    }
    Ok(out)
}

/// Cleans StatCan bilingual suffixes, truncation asterisks, and whitespace glitches from ADM2 names.
pub fn clean_adm2_name(raw: &str) -> String {
    let mut s = repair_text(raw);
    if let Some((head, _)) = s.split_once(" / ") {
        s = head.trim().to_owned();
    }
    while s.ends_with('*') || s.ends_with('-') || s.ends_with('/') {
        s.pop();
        s = s.trim_end().to_owned();
    }
    if s.contains("--")
        && let Some(first) = s.split("--").map(str::trim).find(|p| !p.is_empty())
    {
        s = first.to_owned();
    }
    if s.is_empty() { "District".to_owned() } else { s }
}

/// Returns the `(lon, lat)` centroid of an integer grid bounding box.
pub fn bbox_center_lonlat(bb: [i64; 4]) -> [f64; 2] {
    let cx = 0.5 * (bb[0] + bb[2]) as f64 / GRID_SCALE;
    let cy = 0.5 * (bb[1] + bb[3]) as f64 / GRID_SCALE;
    [x_to_lon(cx), y_to_lat(cy)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_bilingual_and_truncated_names() {
        assert_eq!(clean_adm2_name("Northeast / Nord-est"), "Northeast");
        assert_eq!(clean_adm2_name("Athabasca--Grande Prairie--Pe*"), "Athabasca");
        assert_eq!(clean_adm2_name("West Coast--Northern Peninsul*"), "West Coast");
        assert_eq!(clean_adm2_name("Oberbayern"), "Oberbayern");
    }
}
