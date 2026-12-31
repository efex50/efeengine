//! Pre-arc province balancing pipeline:
//! 1. Microstates (`one_province`), explicit groups (`[[group_regions]]`), `[[by_region]]`.
//! 2. Surrounded city enclaves ("spots") absorbed into enclosing same-country province.
//! 3. Splits of provinces exceeding `max_province_km2` (geoBoundaries ADM2 first, else Voronoi).
//! 4. Target-size (`target_province_km2`) and hard-minimum (`min_province_km2`) merges respecting
//!    compactness, max limits, 300 km island cutoff, 500 km² exclave rule, and kept cities.
//! 5. Deterministic id assignment, size histogram, and allowed-exception reporting.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::bake::config::{BakeConfig, ByRegionRule};
use crate::bake::geojson::{RawUnit, is_well_formed_iso_3166_2, slugify, strip_tr_suffixes};
use crate::bake::limits::{build_histogram, effective_province_max_km2};
use crate::bake::merge_ops::{
    Group, absorb, absorb_keep_larger, alive_in_country, build_adjacency, classify_exceptions, find_nearest_km, max_allowed_merged,
    merge_bucket_to_target, partition_by_geonunit, pick_merge_target, pick_smallest_mergeable, rings_bbox_centroid,
};
use crate::bake::planar::InputProvince;
use crate::bake::split_adm2::{Adm2Cache, split_province_with_adm2};
use crate::bake::split_poly::{OuterSplits, apply_outer_splits};
use crate::bake::split_voronoi::split_province_voronoi;

pub use crate::bake::merge_ops::{AreaSplitRecord, CountryBalanceRow, MergeReport, MergedProvince};

/// Balances raw (already `[[split]]`-processed) units according to `cfg`.
pub fn merge_units(units: Vec<RawUnit>, cfg: &BakeConfig, adm2_cache: Option<&mut Adm2Cache>) -> (Vec<MergedProvince>, MergeReport) {
    let units_before = units.len();
    let keep_all: HashSet<&str> = cfg.keep_all_provinces.iter().map(String::as_str).collect();
    let one_prov: HashSet<&str> = cfg.one_province.iter().map(String::as_str).collect();
    let by_region_map: HashMap<&str, &ByRegionRule> = cfg.by_region.iter().map(|r| (r.country.as_str(), r)).collect();
    let keep_cities: HashSet<String> = cfg.keep_cities.iter().map(|s| s.to_lowercase()).collect();
    let keep_geonunit: HashSet<&str> = cfg.keep_geonunit_borders.iter().map(String::as_str).collect();

    let mut before_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut country_display: BTreeMap<String, String> = BTreeMap::new();
    for u in &units {
        *before_counts.entry(u.country_code.clone()).or_insert(0) += 1;
        country_display.entry(u.country_code.clone()).or_insert_with(|| u.country_name.clone());
    }

    let mut groups: Vec<Group> = units
        .into_iter()
        .map(|u| {
            let (bbox, centroid) = rings_bbox_centroid(&u.rings);
            let matches_city = [u.adm1_code.as_str(), u.iso_3166_2.as_str(), u.id_hint.as_str(), u.name.as_str(), u.native_name.as_str()]
                .iter()
                .any(|s| !s.is_empty() && keep_cities.contains(&s.to_lowercase()));
            let is_kept_city = matches_city && u.area_km2 >= cfg.keep_city_min_km2;
            let sp = cfg.match_sparse(&u.country_code, &u.id_hint, &u.iso_3166_2, &u.adm1_code, &u.name);
            let dict_tr = cfg.tr_name_dict.get(&u.name).cloned();
            let tr_trusted = dict_tr.is_some();
            let name_tr = dict_tr.or(u.name_tr);
            Group {
                alive: true,
                country_code: u.country_code,
                country_name: u.country_name,
                adm0_a3: u.adm0_a3,
                adm1_code: u.adm1_code,
                iso_3166_2: u.iso_3166_2,
                id_hint: u.id_hint,
                name: u.name,
                native_name: u.native_name,
                name_tr,
                tr_trusted,
                region: u.region,
                geonunit: u.geonunit,
                area_km2: u.area_km2,
                source_units: 1,
                is_region_merged: false,
                is_kept_city,
                is_one_province: false,
                is_split_output: false,
                is_sparse: sp.is_some(),
                sparse_max_km2: sp.and_then(|r| r.max_province_km2),
                sparse_reason: sp.and_then(|r| r.reason.clone()),
                rings: u.rings,
                bbox,
                centroid,
                adj: HashMap::new(),
                perimeter_km: 0.0,
                coast_km: 0.0,
                foreign_km: 0.0,
            }
        })
        .collect();

    build_adjacency(&mut groups);

    let mut country_codes: Vec<String> = before_counts.keys().cloned().collect();
    country_codes.sort();

    // Stage 1a: `one_province` microstates.
    for code in &country_codes {
        if !one_prov.contains(code.as_str()) {
            continue;
        }
        let mut members = alive_in_country(&groups, code);
        members.sort_by(|&a, &b| {
            groups[b].area_km2.total_cmp(&groups[a].area_km2).then_with(|| groups[a].adm1_code.cmp(&groups[b].adm1_code))
        });
        if let Some(&root) = members.first() {
            for &m in &members[1..] {
                absorb(&mut groups, root, m);
            }
            let cname = groups[root].country_name.clone();
            groups[root].id_hint = code.clone();
            groups[root].name = cname.clone();
            groups[root].native_name = cname;
            groups[root].name_tr = None;
            groups[root].is_one_province = true;
            groups[root].is_kept_city = false;
        }
    }

    // Stage 1b: Explicit `[[group_regions]]` (e.g. Greater London -> 1 kept province).
    for rule in &cfg.group_regions {
        let mut members: Vec<usize> = groups
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                g.alive && g.country_code == rule.country && g.region.as_deref().is_some_and(|r| r.eq_ignore_ascii_case(&rule.region))
            })
            .map(|(i, _)| i)
            .collect();
        if members.is_empty() {
            continue;
        }
        members.sort_by(|&a, &b| {
            groups[b].area_km2.total_cmp(&groups[a].area_km2).then_with(|| groups[a].adm1_code.cmp(&groups[b].adm1_code))
        });
        let root = members[0];
        for &m in &members[1..] {
            absorb(&mut groups, root, m);
        }
        groups[root].id_hint = rule.id.clone();
        groups[root].name = rule.name.clone();
        groups[root].native_name = rule.name.clone();
        groups[root].name_tr = rule.name_tr.clone();
        groups[root].tr_trusted = rule.name_tr.is_some();
        groups[root].is_region_merged = true;
        groups[root].is_kept_city = rule.keep;
    }

    // Stage 1c: `[[by_region]]` merging (when still configured).
    let mut region_merged = Vec::new();
    for code in &country_codes {
        let Some(&rule) = by_region_map.get(code.as_str()) else { continue };
        if one_prov.contains(code.as_str()) || keep_all.contains(code.as_str()) {
            continue;
        }
        let members = alive_in_country(&groups, code);
        let before = members.len();
        merge_country_by_region(&mut groups, code, &members, rule);
        let after = alive_in_country(&groups, code).len();
        region_merged.push((code.clone(), before, after));
    }

    // Stage 2: Absorb surrounded city enclaves ("spots") unless on keep_cities list.
    let mut enclaves_merged = absorb_spots(&mut groups, cfg, &keep_all, &by_region_map, &keep_geonunit);

    // Stage 3: Split oversized provinces (> effective max_province_km2).
    let (area_splits, used_adm2_iso3) = split_oversized(&mut groups, cfg, &keep_all, &one_prov, adm2_cache);

    // Stage 4a: Target average size merging for densely divided countries.
    for code in &country_codes {
        if keep_all.contains(code.as_str()) || one_prov.contains(code.as_str()) || cfg.target_provinces.contains_key(code) {
            continue;
        }
        let target_avg = cfg.effective_target_km2(code);
        if target_avg <= 0.0 {
            continue;
        }
        let respect_geo = keep_geonunit.contains(code.as_str());
        let buckets = partition_by_geonunit(&groups, code, respect_geo);
        for bucket in buckets {
            merge_bucket_to_target(&mut groups, &bucket, code, target_avg, cfg, respect_geo);
        }
    }

    // Stage 4b: Explicit `[target_provinces]` overrides (kept only where configured).
    for (code, &target) in &cfg.target_provinces {
        if target == 0 || keep_all.contains(code.as_str()) || one_prov.contains(code.as_str()) {
            continue;
        }
        let respect_geo = keep_geonunit.contains(code.as_str());
        loop {
            let alive = alive_in_country(&groups, code);
            if alive.len() <= target {
                break;
            }
            let victim = pick_smallest_mergeable(&groups, &alive, &HashSet::new(), false)
                .or_else(|| pick_smallest_mergeable(&groups, &alive, &HashSet::new(), true));
            let Some(u) = victim else { break };
            let Some(dst) = pick_merge_target(&groups, u, &alive, cfg, respect_geo, false) else { break };
            absorb_keep_larger(&mut groups, dst, u);
        }
    }

    // Stage 4c: Hard minimum area balancing (`min_province_km2`).
    for code in &country_codes {
        if keep_all.contains(code.as_str()) || one_prov.contains(code.as_str()) {
            continue;
        }
        let min_km2 = cfg.effective_min_km2(code);
        let respect_geo = keep_geonunit.contains(code.as_str());
        let mut blocked: HashSet<usize> = HashSet::new();
        loop {
            let alive = alive_in_country(&groups, code);
            if alive.len() < 2 {
                break;
            }
            let Some(u) = pick_smallest_mergeable(&groups, &alive, &blocked, false) else { break };
            if groups[u].area_km2 >= min_km2 {
                break;
            }
            match pick_merge_target(&groups, u, &alive, cfg, respect_geo, true) {
                Some(dst) => {
                    let was_blocked = blocked.remove(&dst);
                    absorb_keep_larger(&mut groups, dst, u);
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

    // Stage 5: Final pass absorbing any newly created non-kept enclosed spot inside one same-country province.
    enclaves_merged += absorb_spots_strict_single(&mut groups, cfg, &keep_all, &keep_geonunit);

    // Collect final alive groups, sort deterministically, assign unique ids, classify exceptions & histogram.
    let mut alive_groups: Vec<Group> = groups.into_iter().filter(|g| g.alive).collect();
    alive_groups.sort_by(|a, b| {
        a.country_code
            .cmp(&b.country_code)
            .then_with(|| a.id_hint.cmp(&b.id_hint))
            .then_with(|| a.adm1_code.cmp(&b.adm1_code))
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut hint_counts: HashMap<String, usize> = HashMap::new();
    for g in &alive_groups {
        if !g.id_hint.is_empty() {
            *hint_counts.entry(g.id_hint.clone()).or_insert(0) += 1;
        }
    }

    let mut used_ids: HashSet<String> = HashSet::new();
    let mut out: Vec<MergedProvince> = Vec::with_capacity(alive_groups.len());
    let mut after_stats: BTreeMap<String, (usize, f64, f64, f64)> = BTreeMap::new();
    let mut kept_cities_out = Vec::new();
    let mut country_counts: HashMap<String, usize> = HashMap::new();
    for g in &alive_groups {
        *country_counts.entry(g.country_code.clone()).or_insert(0) += 1;
    }

    let mut group_meta: Vec<(String, &Group)> = Vec::with_capacity(alive_groups.len());
    for g in &alive_groups {
        let base_id = if !g.id_hint.is_empty() && (g.is_split_output || hint_counts.get(&g.id_hint).copied().unwrap_or(0) == 1) {
            g.id_hint.clone()
        } else if !g.id_hint.is_empty() {
            format!("{}-{}", g.id_hint, slugify(&g.name))
        } else if is_well_formed_iso_3166_2(&g.iso_3166_2, &g.country_code) {
            format!("{}-{}", g.iso_3166_2, slugify(&g.adm1_code))
        } else {
            format!("{}-{}", g.country_code, slugify(&g.adm1_code))
        };
        let mut id = base_id.clone();
        let mut n = 2usize;
        while !used_ids.insert(id.clone()) {
            id = format!("{base_id}-{n}");
            n += 1;
        }
        group_meta.push((id, g));
    }

    // Recompute adjacency index for exception checks (exclaves vs isolated islands).
    let (exceptions, violations) = classify_exceptions(&group_meta, cfg, &keep_all, &country_counts);

    let mut areas_all = Vec::with_capacity(alive_groups.len());
    for (id, g) in group_meta {
        if g.is_kept_city {
            kept_cities_out.push((format!("{} ({})", g.name, g.country_code), g.area_km2));
        }
        let entry = after_stats.entry(g.country_code.clone()).or_insert((0, 0.0, f64::INFINITY, 0.0));
        entry.0 += 1;
        entry.1 += g.area_km2;
        entry.2 = entry.2.min(g.area_km2);
        entry.3 = entry.3.max(g.area_km2);
        areas_all.push(g.area_km2);
        out.push(MergedProvince {
            input: InputProvince { id, name: g.name.clone(), country_code: g.country_code.clone(), rings: g.rings.clone() },
            native_name: g.native_name.clone(),
            name_tr: g.name_tr.clone(),
            tr_trusted: g.tr_trusted,
            area_km2: g.area_km2,
            source_units: g.source_units,
        });
    }
    kept_cities_out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    out.sort_by(|a, b| a.input.id.cmp(&b.input.id));

    let histogram = build_histogram(&areas_all);
    let rows: Vec<CountryBalanceRow> = country_codes
        .into_iter()
        .filter_map(|code| {
            let &(after, area_km2, min_km2, max_km2) = after_stats.get(&code)?;
            Some(CountryBalanceRow {
                before: before_counts.get(&code).copied().unwrap_or(0),
                name: country_display.get(&code).cloned().unwrap_or_else(|| code.clone()),
                code,
                after,
                area_km2,
                min_km2,
                max_km2,
            })
        })
        .collect();

    let report = MergeReport {
        units_before,
        provinces_after: out.len(),
        enclaves_merged,
        kept_cities: kept_cities_out,
        region_merged,
        area_splits,
        used_adm2_iso3,
        exceptions,
        violations,
        histogram,
        rows,
    };
    (out, report)
}

fn merge_country_by_region(groups: &mut [Group], code: &str, members: &[usize], rule: &ByRegionRule) {
    let mut reg_of: HashMap<usize, String> = HashMap::with_capacity(members.len());
    for &gi in members {
        let g = &groups[gi];
        let reg = rule
            .region_overrides
            .get(&g.adm1_code)
            .or_else(|| rule.region_overrides.get(&g.iso_3166_2))
            .or_else(|| rule.region_overrides.get(&g.native_name))
            .or_else(|| rule.region_overrides.get(&g.name))
            .cloned()
            .or_else(|| g.region.clone());
        if let Some(r) = reg
            && !r.trim().is_empty()
        {
            reg_of.insert(gi, r.trim().to_owned());
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for &gi in members {
            if reg_of.contains_key(&gi) {
                continue;
            }
            let mut by_reg: BTreeMap<String, f64> = BTreeMap::new();
            for (&nb, &len) in &groups[gi].adj {
                if groups[nb].alive
                    && groups[nb].country_code == code
                    && let Some(r) = reg_of.get(&nb)
                {
                    *by_reg.entry(r.clone()).or_insert(0.0) += len;
                }
            }
            if let Some((best_r, _)) = by_reg.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0))) {
                reg_of.insert(gi, best_r);
                changed = true;
            }
        }
    }
    for &gi in members {
        if reg_of.contains_key(&gi) {
            continue;
        }
        let assigned: Vec<usize> = members.iter().copied().filter(|m| reg_of.contains_key(m)).collect();
        if let Some(nearest) = find_nearest_km(groups, gi, &assigned) {
            let r = reg_of[&nearest.0].clone();
            reg_of.insert(gi, r);
        }
    }
    let mut buckets: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for &gi in members {
        let key = reg_of.get(&gi).cloned().unwrap_or_else(|| groups[gi].name.clone());
        buckets.entry(key).or_default().push(gi);
    }
    let mut used_slugs: HashSet<String> = HashSet::new();
    for (raw_reg, mut bucket) in buckets {
        bucket.sort_by(|&a, &b| {
            groups[b].area_km2.total_cmp(&groups[a].area_km2).then_with(|| groups[a].adm1_code.cmp(&groups[b].adm1_code))
        });
        let root = bucket[0];
        for &m in &bucket[1..] {
            absorb(groups, root, m);
        }
        let clean_name = rule.region_names.get(&raw_reg).cloned().unwrap_or_else(|| raw_reg.clone());
        let mut id_base = clean_name.clone();
        for suf in &rule.strip_suffixes {
            if let Some(stripped) = id_base.strip_suffix(suf.as_str())
                && !stripped.trim().is_empty()
            {
                id_base = stripped.trim().to_owned();
            }
        }
        let mut slug = slugify(&id_base);
        if !used_slugs.insert(slug.clone()) {
            let mut k = 2usize;
            while !used_slugs.insert(format!("{slug}-{k}")) {
                k += 1;
            }
            slug = format!("{slug}-{k}");
        }
        let tr = rule.region_names_tr.get(&clean_name).or_else(|| rule.region_names_tr.get(&raw_reg)).cloned();
        groups[root].id_hint = format!("{code}-{slug}");
        groups[root].name = clean_name.clone();
        groups[root].native_name = clean_name;
        groups[root].tr_trusted = tr.is_some();
        groups[root].name_tr = tr;
        groups[root].is_region_merged = true;
        groups[root].is_kept_city = false;
    }
}

fn absorb_spots(
    groups: &mut [Group],
    cfg: &BakeConfig,
    keep_all: &HashSet<&str>,
    by_region_map: &HashMap<&str, &ByRegionRule>,
    keep_geonunit: &HashSet<&str>,
) -> usize {
    let mut merged = 0usize;
    let mut progress = true;
    while progress {
        progress = false;
        let mut cands: Vec<usize> = groups
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                g.alive
                    && !g.is_kept_city
                    && !g.is_one_province
                    && !g.is_region_merged
                    && !keep_all.contains(g.country_code.as_str())
                    && !by_region_map.contains_key(g.country_code.as_str())
                    && g.area_km2 < cfg.enclave_max_km2
            })
            .map(|(i, _)| i)
            .collect();
        cands.sort_by(|&a, &b| {
            groups[a].area_km2.total_cmp(&groups[b].area_km2).then_with(|| groups[a].adm1_code.cmp(&groups[b].adm1_code))
        });
        for u in cands {
            if !groups[u].alive {
                continue;
            }
            let code = groups[u].country_code.clone();
            let respect_geo = keep_geonunit.contains(code.as_str());
            let same_nbs: Vec<(usize, f64)> = groups[u]
                .adj
                .iter()
                .filter(|&(&nb, &len)| {
                    len > 0.0
                        && groups[nb].alive
                        && groups[nb].country_code == code
                        && (!respect_geo || groups[nb].geonunit == groups[u].geonunit)
                })
                .map(|(&nb, &len)| (nb, len))
                .collect();
            if same_nbs.is_empty() {
                continue;
            }
            let total_same: f64 = same_nbs.iter().map(|&(_, l)| l).sum();
            let total_perim = total_same + groups[u].foreign_km + groups[u].coast_km;
            let (best_nb, best_len) = same_nbs
                .into_iter()
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| groups[b.0].area_km2.total_cmp(&groups[a.0].area_km2)))
                .unwrap();
            let strictly_inside = groups[u].foreign_km == 0.0
                && groups[u].coast_km == 0.0
                && total_same > 0.0
                && (best_len / total_same) >= cfg.enclave_min_share;
            let almost_enclosed = total_perim > 0.0 && (best_len / total_perim) >= cfg.enclave_min_share;
            if strictly_inside || almost_enclosed {
                absorb(groups, best_nb, u);
                merged += 1;
                progress = true;
            }
        }
    }
    merged
}

fn absorb_spots_strict_single(groups: &mut [Group], cfg: &BakeConfig, keep_all: &HashSet<&str>, keep_geonunit: &HashSet<&str>) -> usize {
    let mut merged = 0usize;
    let mut progress = true;
    while progress {
        progress = false;
        let cands: Vec<usize> = groups
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                g.alive
                    && !g.is_kept_city
                    && !g.is_one_province
                    && !keep_all.contains(g.country_code.as_str())
                    && g.coast_km == 0.0
                    && g.foreign_km == 0.0
                    && g.area_km2 < cfg.enclave_max_km2
            })
            .map(|(i, _)| i)
            .collect();
        for u in cands {
            if !groups[u].alive {
                continue;
            }
            let code = groups[u].country_code.clone();
            let respect_geo = keep_geonunit.contains(code.as_str());
            let same_nbs: Vec<usize> = groups[u]
                .adj
                .iter()
                .filter(|&(&nb, &len)| len > 0.0 && groups[nb].alive && groups[nb].country_code == code)
                .map(|(&nb, _)| nb)
                .collect();
            if same_nbs.len() == 1 {
                let dst = same_nbs[0];
                if respect_geo && groups[dst].geonunit != groups[u].geonunit {
                    continue;
                }
                let max_allow = max_allowed_merged(cfg, &groups[u], &groups[dst]);
                if groups[u].area_km2 + groups[dst].area_km2 <= max_allow {
                    absorb(groups, dst, u);
                    merged += 1;
                    progress = true;
                }
            }
        }
    }
    merged
}

fn split_oversized(
    groups: &mut Vec<Group>,
    cfg: &BakeConfig,
    keep_all: &HashSet<&str>,
    one_prov: &HashSet<&str>,
    mut adm2_cache: Option<&mut Adm2Cache>,
) -> (Vec<AreaSplitRecord>, Vec<String>) {
    let mut records = Vec::new();
    let mut outer_splits = OuterSplits::new();
    let mut to_split: Vec<usize> = groups
        .iter()
        .enumerate()
        .filter(|(_, g)| {
            g.alive
                && !keep_all.contains(g.country_code.as_str())
                && !one_prov.contains(g.country_code.as_str())
                && g.area_km2 > effective_province_max_km2(cfg, &g.country_code, g.is_sparse, g.sparse_max_km2)
        })
        .map(|(i, _)| i)
        .collect();
    // Sort by country code + id so we process each ADM2 file once and evict cleanly.
    to_split.sort_by(|&a, &b| groups[a].country_code.cmp(&groups[b].country_code).then_with(|| groups[a].id_hint.cmp(&groups[b].id_hint)));

    let mut last_iso3: Option<String> = None;
    let mut new_groups: Vec<Group> = Vec::new();
    for gi in to_split {
        let g = groups[gi].clone();
        let min_km2 = cfg.effective_min_km2(&g.country_code);
        let max_km2 = effective_province_max_km2(cfg, &g.country_code, g.is_sparse, g.sparse_max_km2);
        let base_id = if !g.id_hint.is_empty() {
            g.id_hint.clone()
        } else if is_well_formed_iso_3166_2(&g.iso_3166_2, &g.country_code) {
            g.iso_3166_2.clone()
        } else {
            format!("{}-{}", g.country_code, slugify(&g.adm1_code))
        };
        let sp_rule = cfg.match_sparse(&g.country_code, &base_id, &g.iso_3166_2, &g.adm1_code, &g.name);
        let iso3 = cfg.adm2_iso3.get(&g.country_code).cloned().unwrap_or_else(|| g.adm0_a3.clone());
        if let Some(ref prev) = last_iso3
            && *prev != iso3
            && let Some(cache) = adm2_cache.as_deref_mut()
        {
            cache.evict(prev);
        }
        last_iso3 = Some(iso3.clone());

        let base_tr_clean = cfg.name_tr_overrides.get(&base_id).or(g.name_tr.as_ref()).map(|s| strip_tr_suffixes(s));
        let base_tr = base_tr_clean.as_deref();
        let mut method = "voronoi";
        let mut outputs = None;

        if let Some(cache) = adm2_cache.as_deref_mut()
            && !iso3.is_empty()
            && let Ok(Some(adm2_units)) = cache.get(&iso3)
        {
            match split_province_with_adm2(
                &g.rings,
                &base_id,
                &g.name,
                base_tr,
                g.area_km2,
                min_km2,
                max_km2,
                sp_rule,
                cfg,
                adm2_units,
                &mut outer_splits,
            ) {
                Ok(Some(parts)) if parts.len() >= 2 => {
                    cache.mark_used(&iso3);
                    method = "adm2";
                    outputs = Some(parts);
                }
                Ok(_) => {}
                Err(e) => eprintln!("warning: ADM2 split failed for {base_id} ({iso3}): {e}; falling back to Voronoi"),
            }
        }

        let parts = match outputs {
            Some(p) => p,
            None => {
                match split_province_voronoi(&g.rings, &base_id, &g.name, base_tr, g.area_km2, min_km2, max_km2, sp_rule, &mut outer_splits)
                {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("warning: Voronoi split failed for {base_id}: {e}");
                        continue;
                    }
                }
            }
        };

        if parts.len() <= 1 {
            continue;
        }
        eprintln!("  split {base_id} ({}, {:.0} km²) -> {} parts via {method}", g.country_code, g.area_km2, parts.len());
        records.push(AreaSplitRecord { id: base_id, country: g.country_code.clone(), area_km2: g.area_km2, parts: parts.len(), method });
        groups[gi].alive = false;
        for part in parts {
            let (bbox, centroid) = rings_bbox_centroid(&part.rings);
            new_groups.push(Group {
                alive: true,
                country_code: g.country_code.clone(),
                country_name: g.country_name.clone(),
                adm0_a3: g.adm0_a3.clone(),
                adm1_code: part.id.clone(),
                iso_3166_2: part.id.clone(),
                id_hint: part.id,
                name: part.name,
                native_name: part.native_name,
                name_tr: part.name_tr,
                tr_trusted: part.tr_trusted,
                region: g.region.clone(),
                geonunit: g.geonunit.clone(),
                area_km2: part.area_km2,
                source_units: 1,
                is_region_merged: false,
                is_kept_city: false,
                is_one_province: false,
                is_split_output: true,
                is_sparse: g.is_sparse,
                sparse_max_km2: g.sparse_max_km2,
                sparse_reason: g.sparse_reason.clone(),
                rings: part.rings,
                bbox,
                centroid,
                adj: HashMap::new(),
                perimeter_km: 0.0,
                coast_km: 0.0,
                foreign_km: 0.0,
            });
        }
    }
    if let Some(ref prev) = last_iso3
        && let Some(cache) = adm2_cache.as_deref_mut()
    {
        cache.evict(prev);
    }

    let mut used: Vec<String> = adm2_cache.map(|c| c.used_iso3.iter().cloned().collect()).unwrap_or_default();
    used.sort();

    if !new_groups.is_empty() {
        groups.extend(new_groups);
        if !outer_splits.is_empty() {
            for g in groups.iter_mut().filter(|g| g.alive) {
                apply_outer_splits(&mut g.rings, &outer_splits);
            }
        }
        for g in groups.iter_mut() {
            g.adj.clear();
            g.perimeter_km = 0.0;
            g.coast_km = 0.0;
            g.foreign_km = 0.0;
        }
        build_adjacency(groups);
    }
    (records, used)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sq_unit(code: &str, adm1: &str, iso: &str, name: &str, region: Option<&str>, rect: [i64; 4], area: f64) -> RawUnit {
        let [x0, y0, x1, y1] = rect;
        RawUnit {
            adm1_code: adm1.into(),
            iso_3166_2: iso.into(),
            adm0_a3: code.into(),
            country_code: code.into(),
            country_name: code.into(),
            id_hint: iso.into(),
            name: name.into(),
            native_name: name.into(),
            name_tr: None,
            region: region.map(str::to_owned),
            geonunit: None,
            type_en: None,
            area_km2: area,
            rings: vec![vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]],
        }
    }

    #[test]
    fn enclave_merges_unless_kept_and_big_enough() {
        let outer = RawUnit {
            adm1_code: "HU-1".into(),
            iso_3166_2: "HU-PE".into(),
            adm0_a3: "HUN".into(),
            country_code: "HU".into(),
            country_name: "Hungary".into(),
            id_hint: "HU-PE".into(),
            name: "Pest".into(),
            native_name: "Pest".into(),
            name_tr: None,
            region: None,
            geonunit: None,
            type_en: None,
            area_km2: 6000.0,
            rings: vec![
                vec![[0, 0], [100, 0], [100, 100], [0, 100]],
                vec![[20, 20], [40, 20], [40, 40], [20, 40]],
                vec![[60, 60], [80, 60], [80, 80], [60, 80]],
            ],
        };
        let budapest = sq_unit("HU", "HU-2", "HU-BU", "Budapest", None, [20, 20, 40, 40], 525.0);
        let erd = sq_unit("HU", "HU-3", "HU-ED", "Érd", None, [60, 60, 80, 80], 60.0);
        let cfg = BakeConfig::from_toml(
            r#"
source_geojson = "ne.geojson"
lod_errors = [0.05]
keep_cities = ["Budapest"]
keep_city_min_km2 = 100.0
enclave_max_km2 = 1000.0
min_province_km2 = 500.0
"#,
        )
        .unwrap();
        let (merged, report) = merge_units(vec![outer, budapest, erd], &cfg, None);
        assert_eq!(merged.len(), 2, "Érd joins Pest, Budapest stays");
        assert_eq!(report.enclaves_merged, 1);
        assert!(merged.iter().any(|m| m.input.id == "HU-BU"));
        assert!(merged.iter().any(|m| m.input.id == "HU-PE"));
    }

    #[test]
    fn region_and_target_merge_respect_counts() {
        let units = vec![
            sq_unit("MK", "M1", "MK-01", "A", Some("East"), [0, 0, 10, 10], 200.0),
            sq_unit("MK", "M2", "MK-02", "B", Some("East"), [10, 0, 20, 10], 200.0),
            sq_unit("MK", "M3", "MK-03", "C", Some("West"), [20, 0, 30, 10], 600.0),
            sq_unit("MD", "D1", "MD-01", "One", None, [100, 0, 110, 10], 200.0),
            sq_unit("MD", "D2", "MD-02", "Two", None, [110, 0, 120, 10], 600.0),
            sq_unit("MD", "D3", "MD-03", "Three", None, [120, 0, 130, 10], 700.0),
        ];
        let cfg = BakeConfig::from_toml(
            r#"
source_geojson = "ne.geojson"
lod_errors = [0.05]
min_province_km2 = 100.0
[[by_region]]
country = "MK"
[target_provinces]
MD = 2
"#,
        )
        .unwrap();
        let (merged, _) = merge_units(units, &cfg, None);
        let mk: Vec<_> = merged.iter().filter(|m| m.input.country_code == "MK").collect();
        let md: Vec<_> = merged.iter().filter(|m| m.input.country_code == "MD").collect();
        assert_eq!(mk.len(), 2);
        assert_eq!(md.len(), 2);
        assert!(mk.iter().any(|m| m.input.id == "MK-east"));
    }

    #[test]
    fn target_size_and_island_distance_and_exclave_protection() {
        // Distant island ~1000 km away (>300 km), exclave with foreign land border >= 500 km², and small mainland units.
        let units = vec![
            sq_unit("XX", "X1", "XX-01", "Main1", None, [0, 0, 1000, 1000], 3000.0),
            sq_unit("XX", "X2", "XX-02", "Main2", None, [1000, 0, 2000, 1000], 3000.0),
            sq_unit("XX", "X3", "XX-03", "Tiny", None, [2000, 0, 2500, 1000], 800.0),
            sq_unit("XX", "X4", "XX-04", "Excl", None, [5000, 0, 5500, 1000], 900.0),
            sq_unit("YY", "Y1", "YY-01", "Foreign", None, [4500, 0, 5000, 1000], 5000.0),
            sq_unit("XX", "X5", "XX-05", "FarIsl", None, [150000, 0, 150500, 1000], 800.0),
        ];
        let cfg = BakeConfig::from_toml(
            r#"
source_geojson = "ne.geojson"
lod_errors = [0.05]
min_province_km2 = 2000.0
target_province_km2 = 4000.0
island_merge_max_km = 300.0
exclave_keep_min_km2 = 500.0
"#,
        )
        .unwrap();
        let (merged, report) = merge_units(units, &cfg, None);
        let xx: Vec<_> = merged.iter().filter(|m| m.input.country_code == "XX").collect();
        // Tiny merges into Main2, Main1 stays or merges to hit target 4000 (round(8500/4000)=2), Excl & FarIsl stay separate!
        let ids: Vec<_> = xx.iter().map(|m| (m.input.id.as_str(), m.area_km2)).collect();
        assert!(xx.iter().any(|m| m.input.id == "XX-04"), "exclave >= 500 km² must stay separate, got {ids:?}");
        assert!(xx.iter().any(|m| m.input.id == "XX-05"), "isolated island > 300 km must stay separate, got {ids:?}");
        assert!(report.exceptions.iter().any(|e| e.id == "XX-04" && e.reason == "exclave"));
        assert!(report.exceptions.iter().any(|e| e.id == "XX-05" && e.reason.contains("island")));
    }
}
