//! Balanced ADM2 polygon splitting:
//! - Explicit `[[split]]` country splits (e.g. Germany's 38 government districts) preserving exact
//!   Natural Earth state outlines and keeping configured city-states single.
//! - Oversized province splitting using real geoBoundaries ADM2 units grouped into balanced,
//!   connected, compact parts (including mixed populated + sparse provinces).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;

use crate::bake::adm2::{Adm2Unit, load_adm2_geojson};
use crate::bake::config::{BakeConfig, SparseRule, SplitRule};
use crate::bake::geojson::{RawUnit, slugify};
use crate::bake::geom::{GRID_SCALE, signed_area2_i};
use crate::bake::proj::{haversine_km, x_to_lon, y_to_lat};
use crate::bake::split_poly::{CutPart, OuterSplits, SplitOutput, apply_outer_splits, rings_area_km2, split_polygon_by_parts};
use crate::bake::split_voronoi::{assign_compass_labels, split_province_voronoi};

/// Summary `(country_code, units_before, units_after)` for one `[[split]]` rule.
pub type ExplicitSplitStat = (String, usize, usize);

/// Applies all `[[split]]` rules (e.g. Germany) directly to the Natural Earth `RawUnit` list,
/// preserving exact state outlines and propagating `outer_splits` to all neighbouring units.
pub fn apply_explicit_splits(
    units: Vec<RawUnit>,
    cfg: &BakeConfig,
    resolve_path: impl Fn(&str) -> Result<std::path::PathBuf, String>,
) -> Result<(Vec<RawUnit>, Vec<ExplicitSplitStat>), String> {
    if cfg.split.is_empty() {
        return Ok((units, Vec::new()));
    }
    let mut current = units;
    let mut stats = Vec::new();

    for rule in &cfg.split {
        let path = resolve_path(&rule.file)?;
        let adm2 = load_adm2_geojson(&path)?;
        let (next, before, after) = apply_single_split_rule(current, rule, &adm2, cfg)?;
        current = next;
        stats.push((rule.country.clone(), before, after));
    }
    Ok((current, stats))
}

fn apply_single_split_rule(
    mut units: Vec<RawUnit>,
    rule: &SplitRule,
    adm2: &[Adm2Unit],
    cfg: &BakeConfig,
) -> Result<(Vec<RawUnit>, usize, usize), String> {
    let keep_single: HashSet<String> = rule.keep_single.iter().map(|s| s.to_lowercase()).collect();
    let mut outer_splits = OuterSplits::new();
    let mut out = Vec::with_capacity(units.len() + adm2.len());
    let mut before = 0usize;
    let mut after = 0usize;

    for u in units.drain(..) {
        if u.country_code != rule.country {
            out.push(u);
            continue;
        }
        before += 1;
        let is_kept = [u.adm1_code.as_str(), u.iso_3166_2.as_str(), u.id_hint.as_str(), u.name.as_str(), u.native_name.as_str()]
            .iter()
            .any(|s| !s.is_empty() && keep_single.contains(&s.to_lowercase()));
        if is_kept {
            after += 1;
            out.push(u);
            continue;
        }

        // Match ADM2 units whose polygon lies predominantly inside this state (handles donut states like Brandenburg around Berlin).
        let state_bb = rings_bbox(&u.rings);
        let mut matched: Vec<&Adm2Unit> = Vec::new();
        for d in adm2 {
            if !bboxes_touch(state_bb, d.bbox) {
                continue;
            }
            if is_adm2_kept_name(&d.name, &keep_single) {
                continue;
            }
            let frac = sample_fraction_inside(&d.rings, &u.rings);
            if frac >= 0.35 {
                matched.push(d);
            }
        }
        // Sort deterministically by shape_id so results never depend on input order.
        matched.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.shape_id.cmp(&b.shape_id)));

        if matched.len() <= 1 {
            // Single-district state stays untouched with exact Natural Earth geometry.
            after += 1;
            out.push(u);
            continue;
        }

        let cut_parts: Vec<CutPart> = matched
            .iter()
            .enumerate()
            .map(|(i, d)| CutPart {
                id: i as u16,
                rings: d.rings.clone(),
                area_km2: d.area_km2,
                center_grid: [0.5 * (d.bbox[0] + d.bbox[2]) as f64, 0.5 * (d.bbox[1] + d.bbox[3]) as f64],
            })
            .collect();

        let pieces = split_polygon_by_parts(&u.rings, &cut_parts, 0.015, 300.0, &mut outer_splits)?;
        if pieces.is_empty() {
            after += 1;
            out.push(u);
            continue;
        }

        let state_prefix = if !u.id_hint.is_empty() { u.id_hint.clone() } else { format!("{}-{}", u.country_code, slugify(&u.name)) };
        let mut piece_infos: Vec<_> = pieces
            .into_iter()
            .map(|p| {
                let d = matched[p.cut_id as usize];
                let clean_name = rule.name_overrides.get(&d.name).cloned().unwrap_or_else(|| d.name.clone());
                let slug = slugify(&clean_name);
                let id_hint = format!("{state_prefix}-{slug}");
                let name_tr = rule
                    .name_tr_overrides
                    .get(&id_hint)
                    .or_else(|| rule.name_tr_overrides.get(&clean_name))
                    .or_else(|| cfg.tr_name_dict.get(&clean_name))
                    .cloned();
                (id_hint, clean_name, name_tr, p)
            })
            .collect();
        piece_infos.sort_by(|a, b| a.0.cmp(&b.0));

        for (id_hint, clean_name, name_tr, p) in piece_infos {
            after += 1;
            out.push(RawUnit {
                adm1_code: id_hint.clone(),
                iso_3166_2: id_hint.clone(),
                adm0_a3: u.adm0_a3.clone(),
                country_code: u.country_code.clone(),
                country_name: u.country_name.clone(),
                id_hint,
                name: clean_name.clone(),
                native_name: clean_name,
                name_tr,
                region: u.region.clone(),
                geonunit: u.geonunit.clone(),
                type_en: Some("Government district".to_owned()),
                area_km2: p.area_km2,
                rings: p.rings,
            });
        }
    }

    // Apply all recorded outer splits to every province (including foreign neighbours).
    if !outer_splits.is_empty() {
        for u in &mut out {
            apply_outer_splits(&mut u.rings, &outer_splits);
        }
    }
    Ok((out, before, after))
}

fn is_adm2_kept_name(name: &str, keep_single: &HashSet<String>) -> bool {
    keep_single.contains(&name.to_lowercase())
}

/// Cache of loaded geoBoundaries ADM2 GeoJSON files keyed by ISO3 code.
pub struct Adm2Cache {
    dir: std::path::PathBuf,
    loaded: HashMap<String, Option<Vec<Adm2Unit>>>,
    allowed: Option<HashSet<String>>,
    pub used_iso3: HashSet<String>,
}

impl Adm2Cache {
    pub fn new(dir: std::path::PathBuf, allowlist: &[String]) -> Self {
        let allowed = if allowlist.is_empty() { None } else { Some(allowlist.iter().map(|s| s.to_uppercase()).collect()) };
        Self { dir, loaded: HashMap::new(), allowed, used_iso3: HashSet::new() }
    }

    pub fn get(&mut self, iso3: &str) -> Result<Option<&[Adm2Unit]>, String> {
        let key = iso3.to_uppercase();
        if let Some(ref allow) = self.allowed
            && !allow.contains(&key)
        {
            return Ok(None);
        }
        if !self.loaded.contains_key(&key) {
            let path = self.dir.join(format!("{key}.geojson"));
            if Path::new(&path).exists() {
                let units = load_adm2_geojson(&path)?;
                self.loaded.insert(key.clone(), Some(units));
            } else {
                self.loaded.insert(key.clone(), None);
            }
        }
        Ok(self.loaded.get(&key).and_then(|o| o.as_deref()))
    }

    pub fn mark_used(&mut self, iso3: &str) {
        self.used_iso3.insert(iso3.to_uppercase());
    }

    pub fn evict(&mut self, iso3: &str) {
        self.loaded.remove(&iso3.to_uppercase());
    }
}

type NamedPiece = (String, Option<String>, bool, [f64; 2], f64, Vec<Vec<[i64; 2]>>);

/// Splits an oversized province using ADM2 units (or returns `Ok(None)` if fewer than 2 ADM2 units overlap).
#[allow(clippy::too_many_arguments)]
pub fn split_province_with_adm2(
    outer_rings: &[Vec<[i64; 2]>],
    base_id: &str,
    _base_name: &str,
    base_tr: Option<&str>,
    area_km2: f64,
    min_km2: f64,
    max_km2: f64,
    sparse_rule: Option<&SparseRule>,
    cfg: &BakeConfig,
    adm2: &[Adm2Unit],
    outer_splits: &mut OuterSplits,
) -> Result<Option<Vec<SplitOutput>>, String> {
    let prov_bb = rings_bbox(outer_rings);
    let mut matched: Vec<&Adm2Unit> = Vec::new();
    for d in adm2 {
        if !bboxes_touch(prov_bb, d.bbox) {
            continue;
        }
        let frac = sample_fraction_inside(&d.rings, outer_rings);
        if frac >= 0.45 {
            matched.push(d);
        }
    }
    if matched.len() < 2 {
        return Ok(None);
    }
    matched.sort_by(|a, b| a.shape_id.cmp(&b.shape_id).then_with(|| a.name.cmp(&b.name)));

    let is_mixed = sparse_rule.is_some_and(|r| r.populated_box.is_some() || r.sparse_lat_min.is_some() || r.sparse_lat_max.is_some());
    let mut groups: Vec<(Vec<usize>, f64)> = Vec::new(); // (indices into matched, tier_max_km2)

    if is_mixed {
        let rule = sparse_rule.unwrap();
        let pop_max = rule.populated_max_km2.unwrap_or(cfg.populated_max_km2);
        let sp_max = rule.max_province_km2.unwrap_or(cfg.sparse_max_km2);
        let mut pop_idx = Vec::new();
        let mut sp_idx = Vec::new();
        for (i, d) in matched.iter().enumerate() {
            if is_sparse_point(d.centroid_lonlat, rule) {
                sp_idx.push(i);
            } else {
                pop_idx.push(i);
            }
        }
        if pop_idx.is_empty() || sp_idx.is_empty() {
            let tier_max = if sp_idx.is_empty() { pop_max } else { sp_max };
            let k = (area_km2 / tier_max).ceil().max(1.0) as usize;
            if k <= 1 {
                return Ok(None);
            }
            for g in partition_subset_strict(&matched, &(0..matched.len()).collect::<Vec<_>>(), k, min_km2, tier_max) {
                groups.push((g, tier_max));
            }
        } else {
            let pop_area: f64 = pop_idx.iter().map(|&i| matched[i].area_km2).sum();
            let sp_area: f64 = sp_idx.iter().map(|&i| matched[i].area_km2).sum();
            let k_pop = (pop_area / pop_max).ceil().max(1.0) as usize;
            let k_sp = (sp_area / sp_max).ceil().max(1.0) as usize;
            for g in partition_subset_strict(&matched, &pop_idx, k_pop, min_km2, pop_max) {
                groups.push((g, pop_max));
            }
            for g in partition_subset_strict(&matched, &sp_idx, k_sp, min_km2, sp_max) {
                groups.push((g, sp_max));
            }
        }
    } else {
        let k = (area_km2 / max_km2).ceil().max(2.0) as usize;
        for g in partition_subset_strict(&matched, &(0..matched.len()).collect::<Vec<_>>(), k, min_km2, max_km2) {
            groups.push((g, max_km2));
        }
    }

    if groups.len() <= 1 {
        // Still over max because all matched units collapsed into 1 group (e.g. single huge district).
        return Ok(None);
    }

    let cut_parts: Vec<CutPart> = groups
        .iter()
        .enumerate()
        .map(|(gi, (members, _))| {
            let mut rings = Vec::new();
            let mut a = 0.0;
            let mut sx = 0.0;
            let mut sy = 0.0;
            for &mi in members {
                let d = matched[mi];
                rings.extend(d.rings.iter().cloned());
                a += d.area_km2;
                let cx = 0.5 * (d.bbox[0] + d.bbox[2]) as f64;
                let cy = 0.5 * (d.bbox[1] + d.bbox[3]) as f64;
                sx += cx * d.area_km2.max(1.0);
                sy += cy * d.area_km2.max(1.0);
            }
            let w = a.max(1.0);
            CutPart { id: gi as u16, rings, area_km2: a, center_grid: [sx / w, sy / w] }
        })
        .collect();

    let simplify_tol = if matched.len() > 200 { 0.03 } else { 0.02 };
    let pieces = split_polygon_by_parts(outer_rings, &cut_parts, simplify_tol, min_km2.min(500.0), outer_splits)?;
    if pieces.len() <= 1 {
        return Ok(None);
    }

    // Build named outputs; if a single ADM2 piece is still too large (e.g. Nord-du-Québec 848k), refine it via Voronoi.
    let mut final_pieces: Vec<NamedPiece> = Vec::new();
    for p in pieces {
        let (ref members, tier_max) = groups[p.cut_id as usize];
        let best_member = members
            .iter()
            .copied()
            .max_by(|&a, &b| matched[a].area_km2.total_cmp(&matched[b].area_km2).then_with(|| matched[b].name.cmp(&matched[a].name)))
            .unwrap();
        let raw_name = matched[best_member].name.clone();
        if p.area_km2 > tier_max {
            let sub_tr = cfg.tr_name_dict.get(&raw_name).map(String::as_str).or(base_tr);
            let sub = split_province_voronoi(&p.rings, base_id, &raw_name, sub_tr, p.area_km2, min_km2, tier_max, None, outer_splits)?;
            for s in sub {
                let s_tr = s.name_tr;
                let s_trusted = s.tr_trusted;
                let c = crate::bake::split_poly::rings_centroid_lonlat(&s.rings);
                final_pieces.push((s.name, s_tr, s_trusted, c, s.area_km2, s.rings));
            }
        } else {
            let tr = cfg.tr_name_dict.get(&raw_name).cloned();
            let tr_trusted = tr.is_some();
            final_pieces.push((raw_name, tr, tr_trusted, p.centroid_lonlat, p.area_km2, p.rings));
        }
    }

    // Disambiguate any duplicate names inside the same parent province using compass directions.
    disambiguate_names(&mut final_pieces);

    // Sort deterministically by quantized centroid (north-to-south, west-to-east) for input-order-independent IDs.
    final_pieces.sort_by(|a, b| {
        let la = (-(a.3[1] * 10.0).round()) as i64;
        let lb = (-(b.3[1] * 10.0).round()) as i64;
        let xa = (a.3[0] * 10.0).round() as i64;
        let xb = (b.3[0] * 10.0).round() as i64;
        la.cmp(&lb).then_with(|| xa.cmp(&xb)).then_with(|| a.0.cmp(&b.0))
    });

    let total_check: f64 = final_pieces.iter().map(|p| p.4).sum();
    let _ = (total_check, rings_area_km2);
    let out = final_pieces
        .into_iter()
        .enumerate()
        .map(|(i, (name, name_tr, tr_trusted, _c, area_km2, rings))| SplitOutput {
            id: format!("{base_id}-{}", i + 1),
            native_name: name.clone(),
            name,
            name_tr,
            tr_trusted,
            area_km2,
            rings,
        })
        .collect();
    Ok(Some(out))
}

fn is_sparse_point(lonlat: [f64; 2], rule: &SparseRule) -> bool {
    let [lon, lat] = lonlat;
    if let Some([w, s, e, n]) = rule.populated_box {
        return !(lon >= w && lon <= e && lat >= s && lat <= n);
    }
    if let Some(min_lat) = rule.sparse_lat_min
        && lat >= min_lat
    {
        return true;
    }
    if let Some(max_lat) = rule.sparse_lat_max
        && lat <= max_lat
    {
        return true;
    }
    false
}

fn partition_subset_strict(all: &[&Adm2Unit], subset: &[usize], init_k: usize, min_km2: f64, max_km2: f64) -> Vec<Vec<usize>> {
    let mut best = partition_subset(all, subset, init_k, min_km2, max_km2);
    let max_of =
        |groups: &[Vec<usize>]| -> f64 { groups.iter().map(|g| g.iter().map(|&i| all[i].area_km2).sum::<f64>()).fold(0.0_f64, f64::max) };
    let mut best_max = max_of(&best);
    if best_max <= max_km2 || init_k >= subset.len() {
        return best;
    }
    for extra in 1..=3 {
        let k = (init_k + extra).min(subset.len());
        let cand = partition_subset(all, subset, k, min_km2, max_km2);
        let cm = max_of(&cand);
        if cm < best_max {
            best = cand;
            best_max = cm;
        }
        if best_max <= max_km2 || k >= subset.len() {
            break;
        }
    }
    best
}

fn partition_subset(all: &[&Adm2Unit], subset: &[usize], k: usize, min_km2: f64, max_km2: f64) -> Vec<Vec<usize>> {
    if subset.is_empty() {
        return Vec::new();
    }
    let k = k.max(1).min(subset.len());
    if k == 1 {
        return vec![subset.to_vec()];
    }

    let m = subset.len();
    let areas: Vec<f64> = subset.iter().map(|&i| all[i].area_km2.max(1.0)).collect();
    let centers: Vec<[f64; 2]> = subset.iter().map(|&i| all[i].centroid_lonlat).collect();
    let total_area: f64 = areas.iter().sum();
    let target = total_area / k as f64;

    // Build adjacency via coarse edge hashing (quantized to ~1 km) + nearest-neighbour fallback for islands.
    let mut edge_owners: HashMap<([i64; 2], [i64; 2]), Vec<usize>> = HashMap::new();
    for (li, &gi) in subset.iter().enumerate() {
        for ring in &all[gi].rings {
            let n = ring.len();
            for i in 0..n {
                let a = [ring[i][0].div_euclid(100), ring[i][1].div_euclid(100)];
                let b = [ring[(i + 1) % n][0].div_euclid(100), ring[(i + 1) % n][1].div_euclid(100)];
                if a == b {
                    continue;
                }
                let key = if a <= b { (a, b) } else { (b, a) };
                edge_owners.entry(key).or_default().push(li);
            }
        }
    }
    let mut adj: Vec<BTreeMap<usize, usize>> = vec![BTreeMap::new(); m];
    for owners in edge_owners.values() {
        if owners.len() < 2 {
            continue;
        }
        let mut uniq = owners.clone();
        uniq.sort_unstable();
        uniq.dedup();
        for a in 0..uniq.len() {
            for b in (a + 1)..uniq.len() {
                *adj[uniq[a]].entry(uniq[b]).or_insert(0) += 1;
                *adj[uniq[b]].entry(uniq[a]).or_insert(0) += 1;
            }
        }
    }
    // Connect isolated components by nearest centroid distance.
    let mut comp_seen = vec![false; m];
    let mut comps: Vec<Vec<usize>> = Vec::new();
    for s in 0..m {
        if comp_seen[s] {
            continue;
        }
        let mut c = Vec::new();
        let mut q = VecDeque::new();
        comp_seen[s] = true;
        q.push_back(s);
        while let Some(u) = q.pop_front() {
            c.push(u);
            for &v in adj[u].keys() {
                if !comp_seen[v] {
                    comp_seen[v] = true;
                    q.push_back(v);
                }
            }
        }
        comps.push(c);
    }
    if comps.len() > 1 {
        comps.sort_by_key(|c| std::cmp::Reverse(c.len()));
        let main = comps[0].clone();
        for other in &comps[1..] {
            let mut best = (f64::INFINITY, other[0], main[0]);
            for &u in other {
                for &v in &main {
                    let d = haversine_km(centers[u][0], centers[u][1], centers[v][0], centers[v][1]);
                    if d < best.0 {
                        best = (d, u, v);
                    }
                }
            }
            adj[best.1].entry(best.2).or_insert(1);
            adj[best.2].entry(best.1).or_insert(1);
        }
    }

    // Farthest-point seeding in true geodesic km.
    let avg_lon = centers.iter().map(|c| c[0]).sum::<f64>() / m as f64;
    let avg_lat = centers.iter().map(|c| c[1]).sum::<f64>() / m as f64;
    let mut seeds = vec![
        (0..m)
            .max_by(|&a, &b| {
                let da = haversine_km(centers[a][0], centers[a][1], avg_lon, avg_lat);
                let db = haversine_km(centers[b][0], centers[b][1], avg_lon, avg_lat);
                da.total_cmp(&db).then_with(|| a.cmp(&b))
            })
            .unwrap(),
    ];
    while seeds.len() < k {
        let next = (0..m)
            .filter(|i| !seeds.contains(i))
            .max_by(|&a, &b| {
                let da = seeds
                    .iter()
                    .map(|&s| haversine_km(centers[a][0], centers[a][1], centers[s][0], centers[s][1]))
                    .fold(f64::INFINITY, f64::min);
                let db = seeds
                    .iter()
                    .map(|&s| haversine_km(centers[b][0], centers[b][1], centers[s][0], centers[s][1]))
                    .fold(f64::INFINITY, f64::min);
                da.total_cmp(&db).then_with(|| a.cmp(&b))
            })
            .unwrap();
        seeds.push(next);
    }

    // Balanced multi-source region growing.
    let mut assign = vec![usize::MAX; m];
    let mut g_area = vec![0.0_f64; k];
    for (gi, &s) in seeds.iter().enumerate() {
        assign[s] = gi;
        g_area[gi] += areas[s];
    }
    let mut unassigned = m - k;
    while unassigned > 0 {
        // Pick the smallest group that still has an unassigned neighbour.
        let mut best_pick: Option<(f64, usize, usize)> = None;
        for u in 0..m {
            if assign[u] != usize::MAX {
                continue;
            }
            for (&nb, &shared) in &adj[u] {
                let g = assign[nb];
                if g == usize::MAX {
                    continue;
                }
                let dist = haversine_km(centers[u][0], centers[u][1], centers[seeds[g]][0], centers[seeds[g]][1]);
                let score = (g_area[g] / target) + 0.0005 * dist - 0.002 * shared.min(20) as f64;
                if best_pick.is_none_or(|(bs, _, _)| score < bs) {
                    best_pick = Some((score, u, g));
                }
            }
        }
        if let Some((_, u, g)) = best_pick {
            assign[u] = g;
            g_area[g] += areas[u];
            unassigned -= 1;
        } else {
            // Fallback: nearest assigned unit.
            let u = (0..m).find(|&i| assign[i] == usize::MAX).unwrap();
            let g = (0..k)
                .min_by(|&a, &b| {
                    let da = haversine_km(centers[u][0], centers[u][1], centers[seeds[a]][0], centers[seeds[a]][1]);
                    let db = haversine_km(centers[u][0], centers[u][1], centers[seeds[b]][0], centers[seeds[b]][1]);
                    da.total_cmp(&db)
                })
                .unwrap();
            assign[u] = g;
            g_area[g] += areas[u];
            unassigned -= 1;
        }
    }

    // Balance pass: aggressively relieve any group exceeding max_km2, then smooth balance above target * 1.10.
    for _ in 0..24 {
        let mut moved = false;
        for u in 0..m {
            let g_from = assign[u];
            let over_max = g_area[g_from] > max_km2;
            if !over_max && g_area[g_from] <= target * 1.10 {
                continue;
            }
            let best_to = adj[u]
                .keys()
                .map(|&nb| assign[nb])
                .filter(|&g_to| {
                    if g_to == g_from {
                        return false;
                    }
                    if over_max {
                        g_area[g_to] + areas[u] <= max_km2
                    } else {
                        g_area[g_to] + areas[u] < g_area[g_from] - areas[u] * 0.20 && g_area[g_to] + areas[u] <= max_km2
                    }
                })
                .min_by(|&a, &b| g_area[a].total_cmp(&g_area[b]));
            if let Some(g_to) = best_to
                && stays_connected(&assign, &adj, g_from, u)
            {
                assign[u] = g_to;
                g_area[g_from] -= areas[u];
                g_area[g_to] += areas[u];
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }

    // Collect non-empty groups and merge any group below min_km2 into its adjacent smallest neighbour.
    let mut out_groups: Vec<Vec<usize>> =
        (0..k).map(|g| (0..m).filter(|&i| assign[i] == g).map(|i| subset[i]).collect::<Vec<_>>()).filter(|v| !v.is_empty()).collect();
    let idx_map: HashMap<usize, usize> = subset.iter().enumerate().map(|(li, &gi)| (gi, li)).collect();
    while out_groups.len() > 1 {
        let small = out_groups
            .iter()
            .enumerate()
            .map(|(gi, v)| (gi, v.iter().map(|&i| all[i].area_km2).sum::<f64>()))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        if small.1 >= min_km2 {
            break;
        }
        let s_gi = small.0;
        let mut nb_scores: BTreeMap<usize, usize> = BTreeMap::new();
        for &m_idx in &out_groups[s_gi] {
            let li = idx_map[&m_idx];
            for (&nb_li, &w) in &adj[li] {
                if let Some(og) = out_groups.iter().position(|v| v.contains(&subset[nb_li]))
                    && og != s_gi
                {
                    *nb_scores.entry(og).or_insert(0) += w;
                }
            }
        }
        let target_gi = nb_scores.into_iter().max_by(|a, b| a.1.cmp(&b.1)).map(|(g, _)| g).unwrap_or_else(|| if s_gi == 0 { 1 } else { 0 });
        let moved = out_groups.remove(s_gi);
        let adj_target = if target_gi > s_gi { target_gi - 1 } else { target_gi };
        out_groups[adj_target].extend(moved);
    }
    out_groups
}

fn stays_connected(assign: &[usize], adj: &[BTreeMap<usize, usize>], group: usize, skip: usize) -> bool {
    let members: Vec<usize> = (0..assign.len()).filter(|&i| assign[i] == group && i != skip).collect();
    if members.len() <= 1 {
        return !members.is_empty();
    }
    let mut seen = HashSet::with_capacity(members.len());
    let mut q = VecDeque::new();
    seen.insert(members[0]);
    q.push_back(members[0]);
    while let Some(u) = q.pop_front() {
        for &v in adj[u].keys() {
            if v != skip && assign[v] == group && seen.insert(v) {
                q.push_back(v);
            }
        }
    }
    seen.len() == members.len()
}

fn disambiguate_names(pieces: &mut [NamedPiece]) {
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, p) in pieces.iter().enumerate() {
        by_name.entry(p.0.clone()).or_default().push(i);
    }
    for (base, idxs) in by_name {
        if idxs.len() <= 1 {
            continue;
        }
        let coords: Vec<[f64; 2]> = idxs.iter().map(|&i| pieces[i].3).collect();
        let labels = assign_compass_labels(&coords);
        for (k, &i) in idxs.iter().enumerate() {
            let (en, tr) = labels[k];
            pieces[i].0 = format!("{base} ({en})");
            if let Some(ref base_tr) = pieces[i].1 {
                pieces[i].1 = Some(format!("{base_tr} ({tr})"));
                pieces[i].2 = true;
            }
        }
    }
}

fn rings_bbox(rings: &[Vec<[i64; 2]>]) -> [i64; 4] {
    let mut bb = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    for r in rings {
        for &p in r {
            bb[0] = bb[0].min(p[0]);
            bb[1] = bb[1].min(p[1]);
            bb[2] = bb[2].max(p[0]);
            bb[3] = bb[3].max(p[1]);
        }
    }
    bb
}

fn bboxes_touch(a: [i64; 4], b: [i64; 4]) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

fn sample_fraction_inside(adm2_rings: &[Vec<[i64; 2]>], state_rings: &[Vec<[i64; 2]>]) -> f64 {
    let total: usize = adm2_rings.iter().map(Vec::len).sum();
    if total == 0 {
        return 0.0;
    }
    let step = total.div_ceil(48).max(1);
    let mut sampled = 0usize;
    let mut inside = 0usize;
    let mut idx = 0usize;
    for r in adm2_rings {
        for &p in r {
            if idx.is_multiple_of(step) {
                sampled += 1;
                if point_in_rings_even_odd(p, state_rings) {
                    inside += 1;
                }
            }
            idx += 1;
        }
    }
    // Also sample the largest ring's vertex average to catch tiny districts straddling a border.
    if let Some(best) = adm2_rings.iter().max_by(|a, b| signed_area2_i(a).abs().cmp(&signed_area2_i(b).abs()))
        && !best.is_empty()
    {
        let sx: i128 = best.iter().map(|p| p[0] as i128).sum();
        let sy: i128 = best.iter().map(|p| p[1] as i128).sum();
        let c = [(sx / best.len() as i128) as i64, (sy / best.len() as i128) as i64];
        sampled += 2;
        if point_in_rings_even_odd(c, state_rings) {
            inside += 2;
        }
    }
    let _ = (x_to_lon, y_to_lat, GRID_SCALE);
    inside as f64 / sampled.max(1) as f64
}

fn point_in_rings_even_odd(pt: [i64; 2], rings: &[Vec<[i64; 2]>]) -> bool {
    let mut inside = false;
    let (px, py) = (pt[0] as f64, pt[1] as f64);
    for ring in rings {
        let n = ring.len();
        for i in 0..n {
            let (x1, y1) = (ring[i][0] as f64, ring[i][1] as f64);
            let (x2, y2) = (ring[(i + 1) % n][0] as f64, ring[(i + 1) % n][1] as f64);
            if (y1 > py) != (y2 > py) {
                let x_cross = x1 + (py - y1) * (x2 - x1) / (y2 - y1);
                if px < x_cross {
                    inside = !inside;
                }
            }
        }
    }
    inside
}
