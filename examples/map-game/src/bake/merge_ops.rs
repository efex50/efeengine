//! Low-level group state, exact km border adjacency, compactness merge selection,
//! absorption, and area-limit exception classification shared by [`crate::bake::merge`].

use std::collections::{HashMap, HashSet};

use crate::bake::config::BakeConfig;
use crate::bake::geom::GRID_SCALE;
use crate::bake::limits::{
    LimitException, SizeHistogram, effective_province_max_km2, merge_compactness_score, rings_geodesic_dist_km, world_len_to_km_at_y_grid,
};
use crate::bake::planar::InputProvince;

/// One balanced province ready for planar overlay plus its Turkish-name candidate.
#[derive(Debug, Clone)]
pub struct MergedProvince {
    pub input: InputProvince,
    pub native_name: String,
    pub name_tr: Option<String>,
    pub tr_trusted: bool,
    pub area_km2: f64,
    pub source_units: usize,
}

/// Per-country summary of before/after province counts and average sizes.
#[derive(Debug, Clone)]
pub struct CountryBalanceRow {
    pub code: String,
    pub name: String,
    pub before: usize,
    pub after: usize,
    pub area_km2: f64,
    pub min_km2: f64,
    pub max_km2: f64,
}

/// Diagnostic record for one oversized province split.
#[derive(Debug, Clone)]
pub struct AreaSplitRecord {
    pub id: String,
    pub country: String,
    pub area_km2: f64,
    pub parts: usize,
    pub method: &'static str,
}

/// Summary returned by [`merge_units`].
#[derive(Debug, Clone)]
pub struct MergeReport {
    pub units_before: usize,
    pub provinces_after: usize,
    pub enclaves_merged: usize,
    pub kept_cities: Vec<(String, f64)>,
    pub region_merged: Vec<(String, usize, usize)>,
    pub area_splits: Vec<AreaSplitRecord>,
    pub used_adm2_iso3: Vec<String>,
    pub exceptions: Vec<LimitException>,
    pub violations: Vec<LimitException>,
    pub histogram: SizeHistogram,
    pub rows: Vec<CountryBalanceRow>,
}

#[derive(Debug, Clone)]
pub(crate) struct Group {
    pub alive: bool,
    pub country_code: String,
    pub country_name: String,
    pub adm0_a3: String,
    pub adm1_code: String,
    pub iso_3166_2: String,
    pub id_hint: String,
    pub name: String,
    pub native_name: String,
    pub name_tr: Option<String>,
    pub tr_trusted: bool,
    pub region: Option<String>,
    pub geonunit: Option<String>,
    pub area_km2: f64,
    pub source_units: usize,
    pub is_region_merged: bool,
    pub is_kept_city: bool,
    pub is_one_province: bool,
    pub is_split_output: bool,
    pub is_sparse: bool,
    pub sparse_max_km2: Option<f64>,
    pub sparse_reason: Option<String>,
    pub rings: Vec<Vec<[i64; 2]>>,
    pub bbox: [i64; 4],
    pub centroid: [f64; 2],
    /// Adjacent alive same-country group indices -> shared border length in approximate true km.
    pub adj: HashMap<usize, f64>,
    pub perimeter_km: f64,
    pub coast_km: f64,
    pub foreign_km: f64,
}

pub(crate) fn partition_by_geonunit(groups: &[Group], code: &str, respect_geo: bool) -> Vec<Option<String>> {
    if !respect_geo {
        return vec![None];
    }
    let mut set: Vec<Option<String>> = groups.iter().filter(|g| g.alive && g.country_code == code).map(|g| g.geonunit.clone()).collect();
    set.sort();
    set.dedup();
    set
}

pub(crate) fn alive_in_bucket(groups: &[Group], code: &str, geo: &Option<String>) -> Vec<usize> {
    groups
        .iter()
        .enumerate()
        .filter(|(_, g)| g.alive && g.country_code == code && (geo.is_none() || g.geonunit == *geo))
        .map(|(i, _)| i)
        .collect()
}

pub(crate) fn merge_bucket_to_target(
    groups: &mut [Group],
    geo: &Option<String>,
    code: &str,
    target_avg: f64,
    cfg: &BakeConfig,
    respect_geo: bool,
) {
    let initial = alive_in_bucket(groups, code, geo);
    if initial.len() < 2 {
        return;
    }
    let total_area: f64 = initial.iter().map(|&i| groups[i].area_km2).sum();
    let desired = (total_area / target_avg).round().max(1.0) as usize;
    let mut blocked: HashSet<usize> = HashSet::new();
    loop {
        let alive = alive_in_bucket(groups, code, geo);
        if alive.len() <= desired || alive.len() < 2 {
            break;
        }
        let Some(u) = pick_smallest_mergeable(groups, &alive, &blocked, false) else { break };
        match pick_merge_target(groups, u, &alive, cfg, respect_geo, true) {
            Some(dst) => {
                let was_blocked = blocked.remove(&dst);
                absorb_keep_larger(groups, dst, u);
                if was_blocked {
                    blocked.clear();
                }
            }
            None => {
                blocked.insert(u);
            }
        }
    }
}

pub(crate) fn alive_in_country(groups: &[Group], code: &str) -> Vec<usize> {
    groups.iter().enumerate().filter(|(_, g)| g.alive && g.country_code == code).map(|(i, _)| i).collect()
}

pub(crate) fn pick_smallest_mergeable(
    groups: &[Group],
    alive: &[usize],
    blocked: &HashSet<usize>,
    include_kept_cities: bool,
) -> Option<usize> {
    alive
        .iter()
        .copied()
        .filter(|&i| !blocked.contains(&i) && (include_kept_cities || !groups[i].is_kept_city))
        .min_by(|&a, &b| groups[a].area_km2.total_cmp(&groups[b].area_km2).then_with(|| groups[a].adm1_code.cmp(&groups[b].adm1_code)))
}

pub(crate) fn max_allowed_merged(cfg: &BakeConfig, u: &Group, dst: &Group) -> f64 {
    let mu = effective_province_max_km2(cfg, &u.country_code, u.is_sparse, u.sparse_max_km2);
    let md = effective_province_max_km2(cfg, &dst.country_code, dst.is_sparse, dst.sparse_max_km2);
    mu.max(md)
}

pub(crate) fn pick_merge_target(
    groups: &[Group],
    u: usize,
    candidates: &[usize],
    cfg: &BakeConfig,
    respect_geo: bool,
    enforce_limits: bool,
) -> Option<usize> {
    let gu = &groups[u];
    let code = &gu.country_code;
    let ref_max = cfg.effective_max_km2(code);
    let mut best_nb: Option<(f64, usize)> = None;
    let mut has_any_same_nb = false;

    for (&nb, &shared_km) in &gu.adj {
        if shared_km <= 0.0 || !groups[nb].alive || groups[nb].country_code != *code {
            continue;
        }
        if respect_geo && groups[nb].geonunit != gu.geonunit {
            continue;
        }
        has_any_same_nb = true;
        if enforce_limits && gu.area_km2 + groups[nb].area_km2 > max_allowed_merged(cfg, gu, &groups[nb]) {
            continue;
        }
        let score = merge_compactness_score(gu.area_km2, gu.perimeter_km, groups[nb].area_km2, groups[nb].perimeter_km, shared_km, ref_max);
        let better =
            best_nb.is_none_or(|(bs, bi)| score < bs - 1e-6 || ((score - bs).abs() <= 1e-6 && groups[nb].adm1_code < groups[bi].adm1_code));
        if better {
            best_nb = Some((score, nb));
        }
    }
    if let Some((_, nb)) = best_nb {
        return Some(nb);
    }
    if has_any_same_nb {
        // Had land neighbours, all blocked by max limit.
        return None;
    }

    // No same-country land neighbour: check land-exclave protection (>= 500 km² with foreign land border).
    if enforce_limits && gu.foreign_km > 0.0 && gu.area_km2 >= cfg.exclave_keep_min_km2 {
        return None;
    }
    // Isolated island or tiny exclave: only merge within island_merge_max_km (~300 km), within max limit,
    // and never across water/foreign land into a protected exclave or when u itself is already >= target/min.
    let min_km2 = cfg.effective_min_km2(code);
    if enforce_limits && gu.area_km2 >= min_km2 {
        return None;
    }
    let valid_cands: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|&c| {
            let gc = &groups[c];
            let dst_is_exclave = gc.adj.is_empty() && gc.foreign_km > 0.0 && gc.area_km2 >= cfg.exclave_keep_min_km2;
            c != u
                && gc.alive
                && (!enforce_limits || !dst_is_exclave)
                && (!respect_geo || gc.geonunit == gu.geonunit)
                && (!enforce_limits || gu.area_km2 + gc.area_km2 <= max_allowed_merged(cfg, gu, gc))
        })
        .collect();
    let (nearest, dist_km) = find_nearest_km(groups, u, &valid_cands)?;
    if enforce_limits && dist_km > cfg.island_merge_max_km {
        return None;
    }
    Some(nearest)
}

pub(crate) fn find_nearest_km(groups: &[Group], u: usize, candidates: &[usize]) -> Option<(usize, f64)> {
    let gu = &groups[u];
    candidates
        .iter()
        .copied()
        .filter(|&c| c != u && groups[c].alive)
        .map(|c| {
            let d = rings_geodesic_dist_km(&gu.rings, gu.bbox, &groups[c].rings, groups[c].bbox);
            (c, d)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| groups[a.0].adm1_code.cmp(&groups[b.0].adm1_code)))
}

/// Absorbs `src` into `dst`, keeping the larger unit's display identity when `src` is bigger.
pub(crate) fn absorb_keep_larger(groups: &mut [Group], dst: usize, src: usize) {
    if groups[src].area_km2 > groups[dst].area_km2 && !groups[dst].is_kept_city {
        let name = groups[src].name.clone();
        let native = groups[src].native_name.clone();
        let tr = groups[src].name_tr.clone();
        let trusted = groups[src].tr_trusted;
        let id_hint = groups[src].id_hint.clone();
        let adm1 = groups[src].adm1_code.clone();
        let iso = groups[src].iso_3166_2.clone();
        groups[dst].name = name;
        groups[dst].native_name = native;
        groups[dst].name_tr = tr;
        groups[dst].tr_trusted = trusted;
        groups[dst].id_hint = id_hint;
        groups[dst].adm1_code = adm1;
        groups[dst].iso_3166_2 = iso;
    }
    absorb(groups, dst, src);
}

pub(crate) fn absorb(groups: &mut [Group], dst: usize, src: usize) {
    debug_assert_ne!(dst, src);
    let src_adj = std::mem::take(&mut groups[src].adj);
    let src_rings = std::mem::take(&mut groups[src].rings);
    let src_area = groups[src].area_km2;
    let src_perim = groups[src].perimeter_km;
    let src_coast = groups[src].coast_km;
    let src_foreign = groups[src].foreign_km;
    let src_units = groups[src].source_units;
    let src_bbox = groups[src].bbox;
    let src_c = groups[src].centroid;
    groups[src].alive = false;

    let shared_km = groups[dst].adj.remove(&src).unwrap_or(0.0);
    for (nb, len) in src_adj {
        if nb == dst {
            continue;
        }
        groups[nb].adj.remove(&src);
        *groups[dst].adj.entry(nb).or_insert(0.0) += len;
        *groups[nb].adj.entry(dst).or_insert(0.0) += len;
    }
    let total_area = groups[dst].area_km2 + src_area;
    if total_area > 0.0 {
        groups[dst].centroid = [
            (groups[dst].centroid[0] * groups[dst].area_km2 + src_c[0] * src_area) / total_area,
            (groups[dst].centroid[1] * groups[dst].area_km2 + src_c[1] * src_area) / total_area,
        ];
    }
    groups[dst].area_km2 = total_area;
    groups[dst].perimeter_km = (groups[dst].perimeter_km + src_perim - 2.0 * shared_km).max(0.0);
    groups[dst].coast_km += src_coast;
    groups[dst].foreign_km += src_foreign;
    groups[dst].source_units += src_units;
    groups[dst].bbox = [
        groups[dst].bbox[0].min(src_bbox[0]),
        groups[dst].bbox[1].min(src_bbox[1]),
        groups[dst].bbox[2].max(src_bbox[2]),
        groups[dst].bbox[3].max(src_bbox[3]),
    ];
    groups[dst].rings.extend(src_rings);
}

pub(crate) fn build_adjacency(groups: &mut [Group]) {
    let mut edge_owners: HashMap<([i64; 2], [i64; 2]), Vec<usize>> = HashMap::new();
    for (gi, g) in groups.iter().enumerate() {
        if !g.alive {
            continue;
        }
        for ring in &g.rings {
            let n = ring.len();
            for i in 0..n {
                let a = ring[i];
                let b = ring[(i + 1) % n];
                if a == b {
                    continue;
                }
                let key = if a <= b { (a, b) } else { (b, a) };
                edge_owners.entry(key).or_default().push(gi);
            }
        }
    }
    for ((a, b), mut owners) in edge_owners {
        owners.sort_unstable();
        owners.dedup();
        let dx = (b[0] - a[0]) as f64 / GRID_SCALE;
        let dy = (b[1] - a[1]) as f64 / GRID_SCALE;
        let mid_y = 0.5 * (a[1] + b[1]) as f64;
        let len_km = world_len_to_km_at_y_grid(dx.hypot(dy), mid_y);
        for &o in &owners {
            groups[o].perimeter_km += len_km;
        }
        if owners.len() == 1 {
            groups[owners[0]].coast_km += len_km;
        } else {
            for i in 0..owners.len() {
                for j in (i + 1)..owners.len() {
                    let u = owners[i];
                    let v = owners[j];
                    if groups[u].country_code == groups[v].country_code {
                        *groups[u].adj.entry(v).or_insert(0.0) += len_km;
                        *groups[v].adj.entry(u).or_insert(0.0) += len_km;
                    } else {
                        groups[u].foreign_km += len_km;
                        groups[v].foreign_km += len_km;
                    }
                }
            }
        }
    }
}

pub(crate) fn classify_exceptions(
    meta: &[(String, &Group)],
    cfg: &BakeConfig,
    keep_all: &HashSet<&str>,
    country_counts: &HashMap<String, usize>,
) -> (Vec<LimitException>, Vec<LimitException>) {
    let mut exceptions = Vec::new();
    let mut violations = Vec::new();
    for (id, g) in meta {
        let min_km2 = cfg.effective_min_km2(&g.country_code);
        let default_max = cfg.effective_max_km2(&g.country_code);
        let eff_max = effective_province_max_km2(cfg, &g.country_code, g.is_sparse, g.sparse_max_km2);
        let count = country_counts.get(&g.country_code).copied().unwrap_or(1);

        if g.area_km2 < min_km2 {
            let reason = if keep_all.contains(g.country_code.as_str()) {
                Some("keep_all_provinces".to_owned())
            } else if g.is_kept_city {
                Some("kept city".to_owned())
            } else if count <= 1 {
                Some("country smaller than minimum".to_owned())
            } else if g.adj.is_empty() && g.foreign_km > 0.0 && g.area_km2 >= cfg.exclave_keep_min_km2 {
                Some("exclave".to_owned())
            } else if g.adj.is_empty() {
                Some("isolated island (>300 km)".to_owned())
            } else {
                None
            };
            let entry = LimitException {
                id: id.clone(),
                name: g.name.clone(),
                country: g.country_code.clone(),
                area_km2: g.area_km2,
                reason: reason.clone().unwrap_or_else(|| "UNDER MIN (no allowed exception)".to_owned()),
            };
            if reason.is_some() {
                exceptions.push(entry);
            } else {
                violations.push(entry);
            }
        } else if g.area_km2 > default_max {
            if g.is_sparse && g.area_km2 <= eff_max {
                exceptions.push(LimitException {
                    id: id.clone(),
                    name: g.name.clone(),
                    country: g.country_code.clone(),
                    area_km2: g.area_km2,
                    reason: g.sparse_reason.clone().unwrap_or_else(|| "sparse empty land".to_owned()),
                });
            } else {
                violations.push(LimitException {
                    id: id.clone(),
                    name: g.name.clone(),
                    country: g.country_code.clone(),
                    area_km2: g.area_km2,
                    reason: format!("OVER MAX ({:.0} > {:.0})", g.area_km2, eff_max),
                });
            }
        }
    }
    exceptions.sort_by(|a, b| a.reason.cmp(&b.reason).then_with(|| a.id.cmp(&b.id)));
    violations.sort_by(|a, b| a.id.cmp(&b.id));
    (exceptions, violations)
}

pub(crate) fn rings_bbox_centroid(rings: &[Vec<[i64; 2]>]) -> ([i64; 4], [f64; 2]) {
    let mut bb = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    let (mut sx, mut sy, mut cnt) = (0.0_f64, 0.0_f64, 0usize);
    for r in rings {
        for &p in r {
            bb[0] = bb[0].min(p[0]);
            bb[1] = bb[1].min(p[1]);
            bb[2] = bb[2].max(p[0]);
            bb[3] = bb[3].max(p[1]);
            sx += p[0] as f64;
            sy += p[1] as f64;
            cnt += 1;
        }
    }
    (bb, if cnt > 0 { [sx / cnt as f64, sy / cnt as f64] } else { [0.0, 0.0] })
}
