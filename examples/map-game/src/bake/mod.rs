//! Offline SVG-to-`world.map` baker (native-only, compiled behind the `bake` feature).

pub mod arcs;
pub mod config;
pub mod gaps;
pub mod geom;
pub mod meta;
pub mod planar;
pub mod png_debug;
pub mod proj;
pub mod svg;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use config::BakeConfig;
use geom::{bbox_of, clean_ring_i, dequantize};
use meta::{assign_country_colors, compute_province_metrics};
use planar::{InputProvince, PlanarStats, build_planar_map};
use proj::{affine_fit, lon_to_x, x_to_lon};
use svg::{SvgDoc, parse_svg};

use crate::map::{Country, Lod, MapData, NO_PROVINCE, Province};

/// Summary printed by `bake_map`.
#[derive(Debug)]
pub struct BakeReport {
    pub countries: usize,
    pub provinces: usize,
    pub file_bytes: usize,
    pub elapsed_secs: f64,
    pub lod_summaries: Vec<LodSummary>,
    pub planar: PlanarStats,
    pub zero_triangle_provinces: Vec<String>,
    pub duplicate_ids_renamed: Vec<(String, String)>,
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

/// Runs the full bake pipeline from `maps_dir` + `config_path` and returns the validated map and report.
pub fn bake_world(maps_dir: &Path, config_path: &Path) -> Result<(MapData, BakeReport), String> {
    let start = Instant::now();
    let cfg_text = std::fs::read_to_string(config_path).map_err(|e| format!("read {}: {e}", config_path.display()))?;
    let cfg = BakeConfig::from_toml(&cfg_text)?;

    let world_xml = std::fs::read_to_string(maps_dir.join(&cfg.world_file)).map_err(|e| format!("read world SVG: {e}"))?;
    let world_doc = parse_svg(&world_xml, 0.02)?;
    let world_gvb = world_doc.geo_view_box.ok_or("world.svg missing mapsvg:geoViewBox")?;
    let world_west = world_gvb.west;
    let world_east_limit = world_west + 360.0;

    // Cache world.svg country boxes (in world units) and names.
    let mut world_names: BTreeMap<String, String> = BTreeMap::new();
    let mut world_boxes: HashMap<String, [f64; 4]> = HashMap::new();
    let mut world_rings_by_id: HashMap<String, Vec<Vec<[f64; 2]>>> = HashMap::new();
    for p in &world_doc.paths {
        world_names.insert(p.id.clone(), p.title.clone());
        let mut rings_w: Vec<Vec<[f64; 2]>> = Vec::new();
        let mut all_pts = Vec::new();
        for ring in &p.rings {
            let mut rw: Vec<[f64; 2]> = ring.iter().map(|&[sx, sy]| world_gvb.to_world(sx, sy, world_doc.view_box)).collect();
            wrap_ring_lon(&mut rw, world_west, world_east_limit);
            all_pts.extend_from_slice(&rw);
            rings_w.push(rw);
        }
        if let Some(bb) = bbox_of(&all_pts) {
            world_boxes.insert(p.id.clone(), bb);
        }
        world_rings_by_id.insert(p.id.clone(), rings_w);
    }

    // Cache auxiliary reference SVGs referenced by `fit_paths`.
    let mut ref_docs: HashMap<String, SvgDoc> = HashMap::new();
    let countries_dir = maps_dir.join(&cfg.countries_dir);

    let mut covered_world: HashSet<String> = HashSet::new();
    let mut input_provs: Vec<InputProvince> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut duplicate_ids_renamed: Vec<(String, String)> = Vec::new();

    for entry in &cfg.files {
        let path = countries_dir.join(&entry.file);
        let xml = std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let doc = parse_svg(&xml, 0.02)?;
        let gvb = doc.geo_view_box.ok_or_else(|| format!("{} missing mapsvg:geoViewBox", entry.file))?;
        let drops: HashSet<&str> = entry.drop_ids.iter().map(String::as_str).collect();

        // Collect kept paths first so `fit_to_world` and `fit_paths` can compute combined bounding boxes.
        let kept: Vec<_> = doc.paths.iter().filter(|p| !drops.contains(p.id.as_str())).collect();

        // Prepare optional per-subset path fits.
        let mut subset_fit_map: HashMap<String, ([f64; 4], [f64; 4])> = HashMap::new();
        for pf in &entry.fit_paths {
            if !ref_docs.contains_key(&pf.to_file) {
                let rxml = std::fs::read_to_string(countries_dir.join(&pf.to_file)).map_err(|e| format!("read ref {}: {e}", pf.to_file))?;
                ref_docs.insert(pf.to_file.clone(), parse_svg(&rxml, 0.02)?);
            }
            let rdoc = &ref_docs[&pf.to_file];
            let rgvb = rdoc.geo_view_box.ok_or_else(|| format!("ref {} missing geoViewBox", pf.to_file))?;
            let rpath =
                rdoc.paths.iter().find(|p| p.id == pf.to_id).ok_or_else(|| format!("ref {} missing path {}", pf.to_file, pf.to_id))?;
            let rpts: Vec<[f64; 2]> = rpath.rings.iter().flatten().map(|&[sx, sy]| rgvb.to_world(sx, sy, rdoc.view_box)).collect();
            let dst_bb = bbox_of(&rpts).ok_or_else(|| format!("ref {} path {} empty", pf.to_file, pf.to_id))?;
            let id_set: HashSet<&str> = pf.ids.iter().map(String::as_str).collect();
            let src_pts: Vec<[f64; 2]> = kept
                .iter()
                .filter(|p| id_set.contains(p.id.as_str()))
                .flat_map(|p| p.rings.iter().flatten().map(|&[sx, sy]| gvb.to_world(sx, sy, doc.view_box)))
                .collect();
            let src_bb = bbox_of(&src_pts).ok_or_else(|| format!("fit_paths ids empty in {}", entry.file))?;
            for id in &pf.ids {
                subset_fit_map.insert(id.clone(), (src_bb, dst_bb));
            }
        }

        // Prepare optional whole-country raw SVG -> world shape bbox fit (fixes `belgium.svg`).
        let country_fit = if entry.fit_to_world {
            let dst_bb = *world_boxes.get(&entry.country).ok_or_else(|| format!("fit_to_world: {} not in world.svg", entry.country))?;
            let mut raw_pts = Vec::new();
            for p in &kept {
                for r in &p.rings {
                    for &[sx, sy] in r {
                        raw_pts.push([sx, -sy]); // flip y so north is positive
                    }
                }
            }
            let src_bb = bbox_of(&raw_pts).ok_or_else(|| format!("fit_to_world: {} has no points", entry.file))?;
            Some((src_bb, dst_bb))
        } else {
            None
        };

        for p in kept {
            let mut id = p.id.clone();
            let mut name = p.title.clone();
            if let Some(ren) = entry.rename_id.get(&id) {
                id = ren.id.clone();
                if let Some(n) = &ren.name {
                    name = n.clone();
                }
            } else if let Some(new_id) = entry.rename_id_by_title.get(&name) {
                id = new_id.clone();
            }
            id = ensure_unique_id(id, &entry.country, &mut used_ids, &mut duplicate_ids_renamed);
            if name.is_empty() {
                name = id.clone();
            }

            let mut rings_i: Vec<Vec<[i64; 2]>> = Vec::new();
            for raw_ring in &p.rings {
                let mut rw: Vec<[f64; 2]> = if let Some((src, dst)) = country_fit {
                    raw_ring.iter().map(|&[sx, sy]| affine_fit([sx, -sy], src, dst)).collect()
                } else {
                    raw_ring.iter().map(|&[sx, sy]| gvb.to_world(sx, sy, doc.view_box)).collect()
                };
                if let Some(&(src, dst)) = subset_fit_map.get(&p.id) {
                    for pt in &mut rw {
                        *pt = affine_fit(*pt, src, dst);
                    }
                }
                if country_fit.is_none() && !subset_fit_map.contains_key(&p.id) {
                    wrap_ring_lon(&mut rw, world_west, world_east_limit);
                }
                if let Some(ri) = clean_ring_i(&rw) {
                    rings_i.push(ri);
                }
            }
            if !rings_i.is_empty() {
                input_provs.push(InputProvince {
                    id,
                    name,
                    country_code: entry.country.clone(),
                    from_world_fallback: false,
                    rings: rings_i,
                });
            }
        }

        covered_world.insert(entry.country.clone());
        for extra in &entry.covers_world {
            covered_world.insert(extra.clone());
        }
    }

    // Add uncovered countries from world.svg as single provinces (applying drop_world / merge_world).
    let drop_world: HashSet<&str> = cfg.drop_world.iter().map(String::as_str).collect();
    let mut world_ids: Vec<&String> = world_rings_by_id.keys().collect();
    world_ids.sort();
    for wid in world_ids {
        if covered_world.contains(wid.as_str()) || drop_world.contains(wid.as_str()) {
            continue;
        }
        let target_country = cfg.merge_world.get(wid).cloned().unwrap_or_else(|| wid.clone());
        let name = world_names.get(wid).cloned().unwrap_or_else(|| wid.clone());
        let id = ensure_unique_id(wid.clone(), &target_country, &mut used_ids, &mut duplicate_ids_renamed);
        let mut rings_i = Vec::new();
        for rw in &world_rings_by_id[wid] {
            if let Some(ri) = clean_ring_i(rw) {
                rings_i.push(ri);
            }
        }
        if !rings_i.is_empty() {
            input_provs.push(InputProvince { id, name, country_code: target_country, from_world_fallback: true, rings: rings_i });
        }
    }

    // Sort provinces and countries deterministically as required by `MapData::validate`.
    input_provs.sort_by(|a, b| a.id.cmp(&b.id));
    let mut country_codes: Vec<String> = input_provs.iter().map(|p| p.country_code.clone()).collect();
    country_codes.sort();
    country_codes.dedup();
    let country_idx: HashMap<&str, u16> = country_codes.iter().enumerate().map(|(i, c)| (c.as_str(), i as u16)).collect();

    // Planar overlay + overlap resolution + narrow gap closing.
    let mut planar = build_planar_map(&input_provs, &cfg)?;
    gaps::close_gaps(&planar.vertices, &mut planar.tris, &planar.tri_neighbors, &input_provs, &cfg, &mut planar.stats);
    let base_arcs = arcs::extract_arcs(&planar);

    // Build all LODs by simplifying the shared arc graph.
    let mut lods: Vec<Lod> = Vec::with_capacity(cfg.lod_errors.len());
    let mut lod_summaries: Vec<LodSummary> = Vec::with_capacity(cfg.lod_errors.len());
    let mut finest_arcs: Option<arcs::ArcGraph> = None;

    for (li, &tol) in cfg.lod_errors.iter().enumerate() {
        let simp = arcs::simplify_arcs(&base_arcs, tol);
        let reported_err = if li == 0 { 0.0_f32 } else { arcs::max_arc_deviation(finest_arcs.as_ref().unwrap(), &simp) as f32 };
        let (lod, conflicts) = arcs::build_lod(&simp, input_provs.len(), reported_err)?;
        let tri_count = lod.indices.len() / 3;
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
        provinces.push(Province {
            id: ip.id.clone(),
            name: ip.name.clone(),
            country: country_idx[ip.country_code.as_str()],
            center: m.center,
            bounds: m.bounds,
            area_km2: m.area_km2,
            neighbours: neighbours[i].clone(),
        });
    }

    // Build country adjacency and assign readable contrasting colours.
    let mut c_adj: Vec<Vec<usize>> = vec![Vec::new(); country_codes.len()];
    for (i, p) in provinces.iter().enumerate() {
        let ci = p.country as usize;
        for &nb in &p.neighbours {
            let cj = provinces[nb as usize].country as usize;
            if ci != cj {
                c_adj[ci].push(cj);
            }
        }
        let _ = i;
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
            let name = cfg.country_names.get(code).or_else(|| world_names.get(code)).cloned().unwrap_or_else(|| code.clone());
            Country { code: code.clone(), name, color: colors[i] }
        })
        .collect();

    let map = MapData { bounds: map_bounds, countries, provinces, lods };
    map.validate().map_err(|e| format!("baked map failed validate(): {e}"))?;
    let bytes = map.to_bytes().map_err(|e| format!("serialize failed: {e}"))?;

    // Touch `dequantize` check sanity is guaranteed by planar module.
    let _ = dequantize([0, 0]);

    let report = BakeReport {
        countries: map.countries.len(),
        provinces: map.provinces.len(),
        file_bytes: bytes.len(),
        elapsed_secs: start.elapsed().as_secs_f64(),
        lod_summaries,
        planar: planar.stats,
        zero_triangle_provinces,
        duplicate_ids_renamed,
        tiny_border_arcs,
    };
    Ok((map, report))
}

/// Ensures `id` is unique across the whole map and prefixed with `country` when needed.
fn ensure_unique_id(raw_id: String, country: &str, used: &mut HashSet<String>, renamed: &mut Vec<(String, String)>) -> String {
    let base = if raw_id.is_empty() {
        format!("{country}-0")
    } else if raw_id == country || raw_id.starts_with(&format!("{country}-")) || raw_id.starts_with(&format!("{country}_")) {
        raw_id.clone()
    } else {
        format!("{country}-{raw_id}")
    };
    let mut cand = base.clone();
    let mut n = 2usize;
    while !used.insert(cand.clone()) {
        cand = format!("{base}_{n}");
        n += 1;
    }
    if cand != raw_id {
        renamed.push((raw_id, cand.clone()));
    }
    cand
}

/// Wraps an entire ring east by +360° if its centroid lies west of `world_west`.
fn wrap_ring_lon(ring: &mut [[f64; 2]], world_west: f64, _world_east_limit: f64) {
    if ring.is_empty() {
        return;
    }
    let avg_lon: f64 = ring.iter().map(|p| x_to_lon(p[0])).sum::<f64>() / ring.len() as f64;
    if avg_lon < world_west {
        let shift = lon_to_x(360.0);
        for p in ring {
            p[0] += shift;
        }
    }
}

/// Convenience helper returning the formatted multi-line stdout report.
pub fn format_report(r: &BakeReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Baked {} countries, {} provinces in {:.2}s -> {:.2} MB ({} bytes)\n",
        r.countries,
        r.provinces,
        r.elapsed_secs,
        r.file_bytes as f64 / (1024.0 * 1024.0),
        r.file_bytes
    ));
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
        "  Zero-triangle provinces: {}, tiny border arcs (<min_border_units): {}, renamed ids: {}\n",
        r.zero_triangle_provinces.len(),
        r.tiny_border_arcs,
        r.duplicate_ids_renamed.len()
    ));
    if !r.zero_triangle_provinces.is_empty() {
        out.push_str(&format!("    zero-tri: {:?}\n", r.zero_triangle_provinces));
    }
    out
}
