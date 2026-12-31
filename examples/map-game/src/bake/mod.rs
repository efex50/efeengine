//! Offline GeoJSON-to-`world.map` baker (native-only, compiled behind the `bake` feature).

pub mod adm2;
pub mod arcs;
pub mod config;
pub mod gaps;
pub mod geojson;
pub mod geom;
pub mod limits;
pub mod merge;
pub mod merge_ops;
pub mod meta;
pub mod planar;
pub mod png_debug;
pub mod proj;
pub mod split_adm2;
pub mod split_node;
pub mod split_poly;
pub mod split_voronoi;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use config::BakeConfig;
use geojson::{build_names_tr, format_names_tr_ron, load_geojson};
use limits::format_histogram;
use merge::{MergeReport, merge_units};
use meta::{assign_country_colors, compute_province_metrics};
use planar::{InputProvince, PlanarStats, build_planar_map};
use split_adm2::{Adm2Cache, apply_explicit_splits};

use crate::map::{Country, Lod, MapData, NO_PROVINCE, Province};

/// Summary printed by `bake_map`.
#[derive(Debug)]
pub struct BakeReport {
    pub countries: usize,
    pub provinces: usize,
    pub dropped_features: usize,
    pub names_tr_count: usize,
    pub file_bytes: usize,
    pub elapsed_secs: f64,
    pub merge: MergeReport,
    pub explicit_splits: Vec<(String, usize, usize)>,
    pub lod_summaries: Vec<LodSummary>,
    pub planar: PlanarStats,
    pub zero_triangle_provinces: Vec<String>,
    pub tiny_border_arcs: usize,
}

#[derive(Debug)]
pub struct LodSummary {
    pub error: f32,
    pub vertices: usize,
    pub triangles: usize,
    pub borders: usize,
    pub conflicts: usize,
}

/// Runs the full bake pipeline from `maps_dir` + `config_path` and returns the validated map,
/// the filtered Turkish name table, and the diagnostic report.
pub fn bake_world(maps_dir: &Path, config_path: &Path) -> Result<(MapData, BTreeMap<String, String>, BakeReport), String> {
    let start = Instant::now();
    let cfg_text = std::fs::read_to_string(config_path).map_err(|e| format!("read {}: {e}", config_path.display()))?;
    let cfg = BakeConfig::from_toml(&cfg_text)?;

    let geojson_path = resolve_geojson_path(maps_dir, config_path, &cfg.source_geojson)?;
    let t_load = Instant::now();
    let geo = load_geojson(&geojson_path, &cfg)?;
    eprintln!(
        "Loaded {} units ({} dropped) from {} in {:.2}s",
        geo.units.len(),
        geo.dropped_features,
        geojson_path.display(),
        t_load.elapsed().as_secs_f64()
    );

    let t_split = Instant::now();
    let (units_after_split, explicit_splits) = apply_explicit_splits(geo.units, &cfg, |p| resolve_geojson_path(maps_dir, config_path, p))?;
    if !explicit_splits.is_empty() {
        eprintln!("Applied explicit [[split]] rules {:?} in {:.2}s", explicit_splits, t_split.elapsed().as_secs_f64());
    }

    let adm2_rel = cfg.adm2_dir.as_deref().unwrap_or("target/map-src/adm2");
    let mut adm2_cache = resolve_geojson_path(maps_dir, config_path, adm2_rel).ok().map(|dir| Adm2Cache::new(dir, &cfg.adm2_countries));

    let t_merge = Instant::now();
    let (merged, merge_report) = merge_units(units_after_split, &cfg, adm2_cache.as_mut());
    eprintln!(
        "Balanced {} -> {} provinces ({} enclaves absorbed, {} oversized split) in {:.2}s",
        merge_report.units_before,
        merge_report.provinces_after,
        merge_report.enclaves_merged,
        merge_report.area_splits.len(),
        t_merge.elapsed().as_secs_f64()
    );

    // Build sorted country list and lookup table.
    let mut country_codes: Vec<String> = merged.iter().map(|m| m.input.country_code.clone()).collect();
    country_codes.sort();
    country_codes.dedup();
    let country_idx: HashMap<&str, u16> = country_codes.iter().enumerate().map(|(i, c)| (c.as_str(), i as u16)).collect();

    // Build filtered Turkish names table (before dropping metadata).
    let tr_inputs: Vec<(String, String, String, Option<String>, bool)> =
        merged.iter().map(|m| (m.input.id.clone(), m.input.name.clone(), m.native_name.clone(), m.name_tr.clone(), m.tr_trusted)).collect();
    let names_tr = build_names_tr(&tr_inputs, &cfg);

    let input_provs: Vec<InputProvince> = merged.iter().map(|m| m.input.clone()).collect();
    let spherical_areas: Vec<f64> = merged.iter().map(|m| m.area_km2).collect();

    // Planar overlay + overlap resolution + optional narrow gap closing.
    let t_planar = Instant::now();
    let mut planar = build_planar_map(&input_provs, &cfg)?;
    if cfg.gap_tolerance_km > 0.0 || cfg.intra_gap_tolerance_km > 0.0 || !cfg.pair_tolerances_km.is_empty() {
        gaps::close_gaps(&planar.vertices, &mut planar.tris, &planar.tri_neighbors, &input_provs, &cfg, &mut planar.stats);
    }
    let base_arcs = arcs::extract_arcs(&planar);
    eprintln!(
        "Planar overlay + arcs ({} verts, {} arcs) in {:.2}s",
        base_arcs.vertices.len(),
        base_arcs.arcs.len(),
        t_planar.elapsed().as_secs_f64()
    );

    // Build all LODs by simplifying the shared arc graph.
    let mut lods: Vec<Lod> = Vec::with_capacity(cfg.lod_errors.len());
    let mut lod_summaries: Vec<LodSummary> = Vec::with_capacity(cfg.lod_errors.len());
    let mut finest_arcs: Option<arcs::ArcGraph> = None;

    for (li, &tol) in cfg.lod_errors.iter().enumerate() {
        let t_lod = Instant::now();
        let simp = arcs::simplify_arcs(&base_arcs, tol);
        let reported_err = if li == 0 { 0.0_f32 } else { arcs::max_arc_deviation(finest_arcs.as_ref().unwrap(), &simp) as f32 };
        let (lod, conflicts) = arcs::build_lod(&simp, input_provs.len(), reported_err)?;
        let tri_count = lod.indices.len() / 3;
        eprintln!(
            "  LOD {li} (tol={tol}): {} verts, {} tris, {} borders, conflicts={} in {:.2}s",
            lod.positions.len(),
            tri_count,
            lod.borders.len(),
            conflicts,
            t_lod.elapsed().as_secs_f64()
        );
        lod_summaries.push(LodSummary {
            error: reported_err,
            vertices: lod.positions.len(),
            triangles: tri_count,
            borders: lod.borders.len(),
            conflicts,
        });
        if li == 0 {
            finest_arcs = Some(simp);
        }
        lods.push(lod);
    }

    let finest = &lods[0];
    let tiny_border_arcs = finest
        .borders
        .iter()
        .filter(|b| {
            b.right != NO_PROVINCE
                && b.points
                    .windows(2)
                    .map(|w| {
                        let dx = (w[1][0] - w[0][0]) as f64;
                        let dy = (w[1][1] - w[0][1]) as f64;
                        (dx * dx + dy * dy).sqrt()
                    })
                    .sum::<f64>()
                    < cfg.min_border_units
        })
        .count();

    let neighbours = arcs::neighbours_from_borders(&finest.borders, input_provs.len(), cfg.min_border_units);
    let mut zero_triangle_provinces = Vec::new();
    let mut provinces: Vec<Province> = Vec::with_capacity(input_provs.len());
    let mut map_bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];

    for (i, ip) in input_provs.iter().enumerate() {
        let range = finest.ranges[i];
        if range[1] <= range[0] {
            zero_triangle_provinces.push(ip.id.clone());
        }
        let m = compute_province_metrics(finest, range);
        if range[1] > range[0] {
            map_bounds[0] = map_bounds[0].min(m.bounds[0]);
            map_bounds[1] = map_bounds[1].min(m.bounds[1]);
            map_bounds[2] = map_bounds[2].max(m.bounds[2]);
            map_bounds[3] = map_bounds[3].max(m.bounds[3]);
        }
        // Prefer the geodesic area when the triangle mesh matches cleanly; otherwise fall back to mesh area.
        let area_km2 = if spherical_areas[i] > 0.0 { spherical_areas[i] as f32 } else { m.area_km2 };
        provinces.push(Province {
            id: ip.id.clone(),
            name: ip.name.clone(),
            country: country_idx[ip.country_code.as_str()],
            center: m.center,
            bounds: m.bounds,
            area_km2,
            neighbours: neighbours[i].clone(),
        });
    }

    // Build country adjacency and assign readable contrasting colours.
    let mut c_adj: Vec<Vec<usize>> = vec![Vec::new(); country_codes.len()];
    for p in &provinces {
        let ci = p.country as usize;
        for &nb in &p.neighbours {
            let cj = provinces[nb as usize].country as usize;
            if ci != cj {
                c_adj[ci].push(cj);
            }
        }
    }
    for list in &mut c_adj {
        list.sort_unstable();
        list.dedup();
    }
    let colors = assign_country_colors(&country_codes, &c_adj, &cfg.country_colors, &cfg.palette);
    let countries: Vec<Country> = country_codes
        .iter()
        .enumerate()
        .map(|(i, code)| {
            let name = cfg.country_names.get(code).or_else(|| geo.country_names.get(code)).cloned().unwrap_or_else(|| code.clone());
            Country { code: code.clone(), name, color: colors[i] }
        })
        .collect();

    let map = MapData { bounds: map_bounds, countries, provinces, lods };
    map.validate().map_err(|e| format!("baked map failed validate(): {e}"))?;
    let bytes = map.to_bytes().map_err(|e| format!("serialize failed: {e}"))?;

    // Write `names_tr.ron` when configured.
    if let Some(rel) = &cfg.names_tr_out {
        let base = maps_dir.parent().unwrap_or(maps_dir);
        let tr_path = base.join(rel);
        if let Some(parent) = tr_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
        }
        std::fs::write(&tr_path, format_names_tr_ron(&names_tr)).map_err(|e| format!("write {}: {e}", tr_path.display()))?;
    }

    let report = BakeReport {
        countries: map.countries.len(),
        provinces: map.provinces.len(),
        dropped_features: geo.dropped_features,
        names_tr_count: names_tr.len(),
        file_bytes: bytes.len(),
        elapsed_secs: start.elapsed().as_secs_f64(),
        merge: merge_report,
        explicit_splits,
        lod_summaries,
        planar: planar.stats,
        zero_triangle_provinces,
        tiny_border_arcs,
    };
    Ok((map, names_tr, report))
}

fn resolve_geojson_path(maps_dir: &Path, config_path: &Path, configured: &str) -> Result<PathBuf, String> {
    let direct = PathBuf::from(configured);
    if direct.exists() {
        return Ok(direct);
    }
    let in_maps = maps_dir.join(configured);
    if in_maps.exists() {
        return Ok(in_maps);
    }
    if let Some(cfg_dir) = config_path.parent() {
        let from_cfg = cfg_dir.join(configured);
        if from_cfg.exists() {
            return Ok(from_cfg);
        }
        // Walk up to find repo root (e.g. `examples/map-game/maps` -> `../../../target/map-src/...`).
        for anc in cfg_dir.ancestors() {
            let cand = anc.join(configured);
            if cand.exists() {
                return Ok(cand);
            }
        }
    }
    Err(format!("source GeoJSON {configured:?} not found (run `examples/map-game/maps/fetch.sh` first)"))
}

/// Convenience helper returning the formatted multi-line stdout report.
pub fn format_report(r: &BakeReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Baked {} countries, {} provinces (from {} units, {} dropped) in {:.2}s -> {:.2} MB ({} bytes)\n",
        r.countries,
        r.provinces,
        r.merge.units_before,
        r.dropped_features,
        r.elapsed_secs,
        r.file_bytes as f64 / (1024.0 * 1024.0),
        r.file_bytes
    ));
    out.push_str(&format!(
        "  Turkish names written: {} | enclaves merged: {} | kept cities: {}\n",
        r.names_tr_count,
        r.merge.enclaves_merged,
        r.merge.kept_cities.len()
    ));
    for (c, before, after) in &r.explicit_splits {
        out.push_str(&format!("  [[split]] {c}: {before} -> {after}\n"));
    }
    for (c, before, after) in &r.merge.region_merged {
        out.push_str(&format!("  by_region {c}: {before} -> {after}\n"));
    }
    let adm2_splits = r.merge.area_splits.iter().filter(|s| s.method == "adm2").count();
    let voronoi_splits = r.merge.area_splits.iter().filter(|s| s.method == "voronoi").count();
    out.push_str(&format!(
        "  Area splits: {} provinces ({adm2_splits} adm2, {voronoi_splits} voronoi) | ADM2 ISO3 used ({}): {:?}\n",
        r.merge.area_splits.len(),
        r.merge.used_adm2_iso3.len(),
        r.merge.used_adm2_iso3
    ));
    out.push_str(&format_histogram(&r.merge.histogram));
    out.push_str(&format!("  Allowed area exceptions ({}):\n", r.merge.exceptions.len()));
    let mut by_reason: BTreeMap<&str, Vec<&limits::LimitException>> = BTreeMap::new();
    for e in &r.merge.exceptions {
        by_reason.entry(e.reason.as_str()).or_default().push(e);
    }
    for (reason, items) in by_reason {
        let preview: Vec<String> = items.iter().take(12).map(|e| format!("{}({:.0})", e.id, e.area_km2)).collect();
        let more = if items.len() > 12 { format!(" +{} more", items.len() - 12) } else { String::new() };
        out.push_str(&format!("    [{reason}] ({}): {}{more}\n", items.len(), preview.join(", ")));
    }
    if !r.merge.violations.is_empty() {
        out.push_str(&format!("  AREA LIMIT VIOLATIONS ({}):\n", r.merge.violations.len()));
        for v in &r.merge.violations {
            out.push_str(&format!("    VIOLATION {:>16} {:<24} {:>10.0} km²  {}\n", v.id, v.name, v.area_km2, v.reason));
        }
    }
    for (i, l) in r.lod_summaries.iter().enumerate() {
        out.push_str(&format!(
            "  LOD {i}: error={:.4}, verts={}, tris={}, borders={}, cdt_conflicts={}\n",
            l.error, l.vertices, l.triangles, l.borders, l.conflicts
        ));
    }
    out.push_str(&format!(
        "  Planar: noding_passes={}, noding_splits={}, cdt_conflicts={}, parity_conflicts={}\n",
        r.planar.noding_passes, r.planar.noding_splits, r.planar.cdt_conflicts, r.planar.parity_conflicts
    ));
    out.push_str(&format!(
        "  Overlaps resolved: {:.3} units² across {} country pairs\n",
        r.planar.overlap_area_units2,
        r.planar.overlap_pairs.len()
    ));
    for (a, b, area) in r.planar.overlap_pairs.iter().take(12) {
        out.push_str(&format!("    overlap {a}-{b}: {area:.3} units²\n"));
    }
    out.push_str(&format!(
        "  Gaps closed: {} tris ({:.3} units²), {} enclosed pockets, {} pairs\n",
        r.planar.gap_triangles_filled,
        r.planar.gap_area_units2,
        r.planar.enclosed_pockets_filled,
        r.planar.gap_pairs.len()
    ));
    for (a, b, cnt, area) in r.planar.gap_pairs.iter().take(15) {
        out.push_str(&format!("    gap {a}-{b}: {cnt} tris, {area:.3} units²\n"));
    }
    if !r.planar.max_gap_km_by_pair.is_empty() {
        out.push_str("  Widest bridged gaps (km):\n");
        for (a, b, km) in r.planar.max_gap_km_by_pair.iter().take(15) {
            out.push_str(&format!("    {a}-{b}: {km:.2} km\n"));
        }
    }
    out.push_str(&format!(
        "  Zero-triangle provinces: {}, tiny border arcs (<min_border_units): {}\n",
        r.zero_triangle_provinces.len(),
        r.tiny_border_arcs
    ));
    if !r.zero_triangle_provinces.is_empty() {
        out.push_str(&format!("    zero-tri: {:?}\n", r.zero_triangle_provinces));
    }
    out.push_str("  Changed countries (code: before -> after, total km², avg km², min km²):\n");
    for row in &r.merge.rows {
        if row.before != row.after {
            let avg = row.area_km2 / row.after.max(1) as f64;
            out.push_str(&format!(
                "    {:>4} {:<28} {:>3} -> {:>3}  total={:>9.0}  avg={:>7.0}  min={:>6.0}\n",
                row.code, row.name, row.before, row.after, row.area_km2, avg, row.min_km2
            ));
        }
    }
    out.push_str("  Density outliers (area < 60,000 km² and provinces > 16, or avg < 1,500 km² and provinces >= 4):\n");
    for row in &r.merge.rows {
        let avg = row.area_km2 / row.after.max(1) as f64;
        if (row.area_km2 < 60_000.0 && row.after > 16) || (avg < 1_500.0 && row.after >= 4) {
            out.push_str(&format!(
                "    OUTLIER {:>4} {:<26} n={:>3}  total={:>8.0}  avg={:>6.0}  min={:>6.0}\n",
                row.code, row.name, row.after, row.area_km2, avg, row.min_km2
            ));
        }
    }
    out
}
