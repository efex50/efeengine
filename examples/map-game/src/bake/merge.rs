//! Pre-arc province merging: microstates (`one_province`), region merging (`[[by_region]]`),
//! surrounded city enclaves, `target_provinces`, and `min_province_km2` balancing.
//!
//! Runs on exact quantized input rings before planar overlay so internal borders between
//! merged units cancel out automatically inside `dedup_segs` without entering the CDT.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::bake::config::{BakeConfig, ByRegionRule};
use crate::bake::geojson::{RawUnit, is_well_formed_iso_3166_2, slugify};
use crate::bake::geom::GRID_SCALE;
use crate::bake::planar::InputProvince;

/// One merged province ready for planar overlay plus its Turkish-name candidate.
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
}

/// Summary returned by [`merge_units`].
#[derive(Debug, Clone)]
pub struct MergeReport {
    pub units_before: usize,
    pub provinces_after: usize,
    pub enclaves_merged: usize,
    pub kept_cities: Vec<(String, f64)>,
    pub region_merged: Vec<(String, usize, usize)>,
    pub rows: Vec<CountryBalanceRow>,
}

#[derive(Debug, Clone)]
struct Group {
    alive: bool,
    country_code: String,
    country_name: String,
    adm1_code: String,
    iso_3166_2: String,
    id_hint: String,
    name: String,
    native_name: String,
    name_tr: Option<String>,
    tr_trusted: bool,
    region: Option<String>,
    area_km2: f64,
    source_units: usize,
    is_region_merged: bool,
    is_kept_city: bool,
    is_one_province: bool,
    rings: Vec<Vec<[i64; 2]>>,
    bbox: [i64; 4],
    centroid: [f64; 2],
    /// Adjacent alive group indices -> shared border length in world units.
    adj: HashMap<usize, f64>,
    coast_len: f64,
    foreign_len: f64,
}

/// Merges raw Natural Earth units according to `cfg` and assigns deterministic unique ids.
pub fn merge_units(units: Vec<RawUnit>, cfg: &BakeConfig) -> (Vec<MergedProvince>, MergeReport) {
    let units_before = units.len();
    let keep_all: HashSet<&str> = cfg.keep_all_provinces.iter().map(String::as_str).collect();
    let one_prov: HashSet<&str> = cfg.one_province.iter().map(String::as_str).collect();
    let by_region_map: HashMap<&str, &ByRegionRule> = cfg.by_region.iter().map(|r| (r.country.as_str(), r)).collect();
    let keep_cities: HashSet<String> = cfg.keep_cities.iter().map(|s| s.to_lowercase()).collect();

    let mut before_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut country_display: BTreeMap<String, String> = BTreeMap::new();
    for u in &units {
        *before_counts.entry(u.country_code.clone()).or_insert(0) += 1;
        country_display.entry(u.country_code.clone()).or_insert_with(|| u.country_name.clone());
    }

    // Build initial groups (1 per raw unit).
    let mut groups: Vec<Group> = units
        .into_iter()
        .map(|u| {
            let (bbox, centroid) = rings_bbox_centroid(&u.rings);
            let matches_city = [u.adm1_code.as_str(), u.iso_3166_2.as_str(), u.id_hint.as_str(), u.name.as_str(), u.native_name.as_str()]
                .iter()
                .any(|s| !s.is_empty() && keep_cities.contains(&s.to_lowercase()));
            let is_kept_city = matches_city && u.area_km2 >= cfg.keep_city_min_km2;
            Group {
                alive: true,
                country_code: u.country_code,
                country_name: u.country_name,
                adm1_code: u.adm1_code,
                iso_3166_2: u.iso_3166_2,
                id_hint: u.id_hint,
                name: u.name,
                native_name: u.native_name,
                name_tr: u.name_tr,
                tr_trusted: false,
                region: u.region,
                area_km2: u.area_km2,
                source_units: 1,
                is_region_merged: false,
                is_kept_city,
                is_one_province: false,
                rings: u.rings,
                bbox,
                centroid,
                adj: HashMap::new(),
                coast_len: 0.0,
                foreign_len: 0.0,
            }
        })
        .collect();

    // Populate exact shared-border adjacency, coast length, and foreign-border length from quantized segments.
    build_adjacency(&mut groups);

    // Track country -> group indices deterministically.
    let mut country_codes: Vec<String> = before_counts.keys().cloned().collect();
    country_codes.sort();

    // Stage 1: `one_province` microstates.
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

    // Stage 2: `[[by_region]]` merging.
    let mut region_merged = Vec::new();
    for code in &country_codes {
        let Some(&rule) = by_region_map.get(code.as_str()) else { continue };
        if one_prov.contains(code.as_str()) || keep_all.contains(code.as_str()) {
            continue;
        }
        let members = alive_in_country(&groups, code);
        let before = members.len();
        let mut reg_of: HashMap<usize, String> = HashMap::with_capacity(members.len());
        for &gi in &members {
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
        // Assign any units still lacking a region to the neighbouring (or nearest) assigned unit's region.
        let mut changed = true;
        while changed {
            changed = false;
            for &gi in &members {
                if reg_of.contains_key(&gi) {
                    continue;
                }
                let mut by_reg: BTreeMap<String, f64> = BTreeMap::new();
                for (&nb, &len) in &groups[gi].adj {
                    if groups[nb].alive
                        && groups[nb].country_code == *code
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
        // Fallback for isolated island units without a region: nearest assigned unit in the same country.
        for &gi in &members {
            if reg_of.contains_key(&gi) {
                continue;
            }
            let assigned: Vec<usize> = members.iter().copied().filter(|m| reg_of.contains_key(m)).collect();
            if let Some(nearest) = find_nearest(&groups, gi, &assigned) {
                let r = reg_of[&nearest].clone();
                reg_of.insert(gi, r);
            }
        }

        // Group members by region name and merge each bucket.
        let mut buckets: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for &gi in &members {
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
                absorb(&mut groups, root, m);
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
            let tr_trusted = tr.is_some();
            groups[root].id_hint = format!("{code}-{slug}");
            groups[root].name = clean_name.clone();
            groups[root].native_name = clean_name;
            groups[root].name_tr = tr;
            groups[root].tr_trusted = tr_trusted;
            groups[root].is_region_merged = true;
            groups[root].is_kept_city = false;
        }
        let after = alive_in_country(&groups, code).len();
        region_merged.push((code.clone(), before, after));
    }

    // Stage 3: Absorb surrounded city enclaves ("small balls") unless kept as major cities.
    let mut enclaves_merged = 0usize;
    let mut kept_cities_out = Vec::new();
    for g in &groups {
        if g.alive && g.is_kept_city {
            kept_cities_out.push((format!("{} ({})", g.name, g.country_code), g.area_km2));
        }
    }
    kept_cities_out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));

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
            let same_nbs: Vec<(usize, f64)> = groups[u]
                .adj
                .iter()
                .filter(|&(&nb, &len)| len > 0.0 && groups[nb].alive && groups[nb].country_code == code)
                .map(|(&nb, &len)| (nb, len))
                .collect();
            if same_nbs.is_empty() {
                continue;
            }
            let total_same: f64 = same_nbs.iter().map(|&(_, l)| l).sum();
            let total_perim = total_same + groups[u].foreign_len + groups[u].coast_len;
            let (best_nb, best_len) = same_nbs
                .into_iter()
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| groups[b.0].area_km2.total_cmp(&groups[a.0].area_km2)))
                .unwrap();
            let strictly_inside = groups[u].foreign_len == 0.0
                && groups[u].coast_len == 0.0
                && total_same > 0.0
                && (best_len / total_same) >= cfg.enclave_min_share;
            let almost_enclosed = total_perim > 0.0 && (best_len / total_perim) >= cfg.enclave_min_share;
            if strictly_inside || almost_enclosed {
                absorb(&mut groups, best_nb, u);
                enclaves_merged += 1;
                progress = true;
            }
        }
    }

    // Stage 4: `target_provinces` merging (smallest first, compactness-balanced longest border).
    for (code, &target) in &cfg.target_provinces {
        if target == 0 || keep_all.contains(code.as_str()) || one_prov.contains(code.as_str()) {
            continue;
        }
        loop {
            let alive = alive_in_country(&groups, code);
            if alive.len() <= target {
                break;
            }
            let victim = pick_smallest(&groups, &alive, false).or_else(|| pick_smallest(&groups, &alive, true));
            let Some(u) = victim else { break };
            let others: Vec<usize> = alive.into_iter().filter(|&i| i != u).collect();
            let Some(dst) = pick_merge_target(&groups, u, &others) else { break };
            absorb(&mut groups, dst, u);
        }
    }

    // Stage 5: `min_province_km2` balancing (never across countries, keeps at least one province per country).
    for code in &country_codes {
        if keep_all.contains(code.as_str()) || one_prov.contains(code.as_str()) {
            continue;
        }
        loop {
            let alive = alive_in_country(&groups, code);
            if alive.len() < 2 {
                break;
            }
            let Some(u) = pick_smallest(&groups, &alive, false) else { break };
            if groups[u].area_km2 >= cfg.min_province_km2 {
                break;
            }
            let others: Vec<usize> = alive.into_iter().filter(|&i| i != u).collect();
            let Some(dst) = pick_merge_target(&groups, u, &others) else { break };
            absorb(&mut groups, dst, u);
        }
    }

    // Also resolve any country where a kept-city's neighbour is merged; assign stable unique ids.
    let mut alive_groups: Vec<Group> = groups.into_iter().filter(|g| g.alive).collect();
    // Sort deterministically before id deduplication so identical inputs produce identical ids.
    alive_groups.sort_by(|a, b| {
        a.country_code
            .cmp(&b.country_code)
            .then_with(|| a.id_hint.cmp(&b.id_hint))
            .then_with(|| a.adm1_code.cmp(&b.adm1_code))
            .then_with(|| a.name.cmp(&b.name))
    });

    // Count occurrences of each id_hint so duplicates (e.g. two features sharing `PH-CEB`) get deterministic suffixes.
    let mut hint_counts: HashMap<String, usize> = HashMap::new();
    for g in &alive_groups {
        if !g.id_hint.is_empty() {
            *hint_counts.entry(g.id_hint.clone()).or_insert(0) += 1;
        }
    }

    let mut used_ids: HashSet<String> = HashSet::new();
    let mut out: Vec<MergedProvince> = Vec::with_capacity(alive_groups.len());
    let mut after_stats: BTreeMap<String, (usize, f64, f64)> = BTreeMap::new();

    for g in alive_groups {
        let base_id = if !g.id_hint.is_empty() && hint_counts.get(&g.id_hint).copied().unwrap_or(0) == 1 {
            g.id_hint.clone()
        } else if !g.id_hint.is_empty() {
            let name_slug = slugify(&g.name);
            format!("{}-{name_slug}", g.id_hint)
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

        let entry = after_stats.entry(g.country_code.clone()).or_insert((0, 0.0, f64::INFINITY));
        entry.0 += 1;
        entry.1 += g.area_km2;
        entry.2 = entry.2.min(g.area_km2);

        out.push(MergedProvince {
            input: InputProvince { id, name: g.name, country_code: g.country_code, rings: g.rings },
            native_name: g.native_name,
            name_tr: g.name_tr,
            tr_trusted: g.tr_trusted,
            area_km2: g.area_km2,
            source_units: g.source_units,
        });
    }

    out.sort_by(|a, b| a.input.id.cmp(&b.input.id));

    let rows: Vec<CountryBalanceRow> = country_codes
        .into_iter()
        .filter_map(|code| {
            let &(after, area_km2, min_km2) = after_stats.get(&code)?;
            Some(CountryBalanceRow {
                before: before_counts.get(&code).copied().unwrap_or(0),
                name: country_display.get(&code).cloned().unwrap_or_else(|| code.clone()),
                code,
                after,
                area_km2,
                min_km2,
            })
        })
        .collect();

    let report =
        MergeReport { units_before, provinces_after: out.len(), enclaves_merged, kept_cities: kept_cities_out, region_merged, rows };
    (out, report)
}

fn alive_in_country(groups: &[Group], code: &str) -> Vec<usize> {
    groups.iter().enumerate().filter(|(_, g)| g.alive && g.country_code == code).map(|(i, _)| i).collect()
}

fn pick_smallest(groups: &[Group], alive: &[usize], include_kept_cities: bool) -> Option<usize> {
    alive
        .iter()
        .copied()
        .filter(|&i| include_kept_cities || !groups[i].is_kept_city)
        .min_by(|&a, &b| groups[a].area_km2.total_cmp(&groups[b].area_km2).then_with(|| groups[a].adm1_code.cmp(&groups[b].adm1_code)))
}

fn pick_merge_target(groups: &[Group], u: usize, others: &[usize]) -> Option<usize> {
    let code = &groups[u].country_code;
    let mut best_nb: Option<(f64, usize)> = None;
    for (&nb, &len) in &groups[u].adj {
        if len <= 0.0 || !groups[nb].alive || groups[nb].country_code != *code {
            continue;
        }
        // Prefer longest shared border while penalizing huge neighbours slightly for compact shapes.
        let area_factor = groups[nb].area_km2.max(50.0).powf(0.25);
        let score = len / area_factor;
        let better =
            best_nb.is_none_or(|(bs, bi)| score > bs + 1e-9 || ((score - bs).abs() <= 1e-9 && groups[nb].adm1_code < groups[bi].adm1_code));
        if better {
            best_nb = Some((score, nb));
        }
    }
    if let Some((_, nb)) = best_nb {
        return Some(nb);
    }
    // Island unit: attach to the nearest province of the same country.
    find_nearest(groups, u, others)
}

fn find_nearest(groups: &[Group], u: usize, candidates: &[usize]) -> Option<usize> {
    let gu = &groups[u];
    candidates.iter().copied().filter(|&c| c != u && groups[c].alive).min_by(|&a, &b| {
        let da = group_dist_sq(gu, &groups[a]);
        let db = group_dist_sq(gu, &groups[b]);
        da.total_cmp(&db).then_with(|| groups[a].adm1_code.cmp(&groups[b].adm1_code))
    })
}

fn group_dist_sq(a: &Group, b: &Group) -> f64 {
    // Cheap bbox distance first; refine with sampled ring vertices when close.
    let dx = (a.bbox[0].max(b.bbox[0]) - a.bbox[2].min(b.bbox[2])).max(0) as f64;
    let dy = (a.bbox[1].max(b.bbox[1]) - a.bbox[3].min(b.bbox[3])).max(0) as f64;
    let bb_sq = dx * dx + dy * dy;
    let cdx = a.centroid[0] - b.centroid[0];
    let cdy = a.centroid[1] - b.centroid[1];
    bb_sq + 0.01 * (cdx * cdx + cdy * cdy)
}

/// Absorbs group `src` into group `dst`, maintaining exact border adjacency and metadata.
fn absorb(groups: &mut [Group], dst: usize, src: usize) {
    debug_assert_ne!(dst, src);
    let src_adj = std::mem::take(&mut groups[src].adj);
    let src_rings = std::mem::take(&mut groups[src].rings);
    let src_area = groups[src].area_km2;
    let src_coast = groups[src].coast_len;
    let src_foreign = groups[src].foreign_len;
    let src_units = groups[src].source_units;
    let src_bbox = groups[src].bbox;
    let src_c = groups[src].centroid;
    groups[src].alive = false;

    // Remove internal border between dst and src.
    groups[dst].adj.remove(&src);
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
    groups[dst].coast_len += src_coast;
    groups[dst].foreign_len += src_foreign;
    groups[dst].source_units += src_units;
    groups[dst].bbox = [
        groups[dst].bbox[0].min(src_bbox[0]),
        groups[dst].bbox[1].min(src_bbox[1]),
        groups[dst].bbox[2].max(src_bbox[2]),
        groups[dst].bbox[3].max(src_bbox[3]),
    ];
    groups[dst].rings.extend(src_rings);
}

fn build_adjacency(groups: &mut [Group]) {
    let mut edge_owners: HashMap<([i64; 2], [i64; 2]), Vec<usize>> = HashMap::new();
    for (gi, g) in groups.iter().enumerate() {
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
        let len = dx.hypot(dy);
        if owners.len() == 1 {
            groups[owners[0]].coast_len += len;
        } else if owners.len() == 2 {
            let u = owners[0];
            let v = owners[1];
            if groups[u].country_code == groups[v].country_code {
                *groups[u].adj.entry(v).or_insert(0.0) += len;
                *groups[v].adj.entry(u).or_insert(0.0) += len;
            } else {
                groups[u].foreign_len += len;
                groups[v].foreign_len += len;
            }
        } else {
            // Degenerate >= 3 overlapping copies of the same segment: link distinct pairs gently.
            for i in 0..owners.len() {
                for j in (i + 1)..owners.len() {
                    let u = owners[i];
                    let v = owners[j];
                    if groups[u].country_code == groups[v].country_code {
                        *groups[u].adj.entry(v).or_insert(0.0) += len;
                        *groups[v].adj.entry(u).or_insert(0.0) += len;
                    } else {
                        groups[u].foreign_len += len;
                        groups[v].foreign_len += len;
                    }
                }
            }
        }
    }
}

fn rings_bbox_centroid(rings: &[Vec<[i64; 2]>]) -> ([i64; 4], [f64; 2]) {
    let mut bb = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    let mut sx = 0.0_f64;
    let mut sy = 0.0_f64;
    let mut cnt = 0usize;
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
    let c = if cnt > 0 { [sx / cnt as f64, sy / cnt as f64] } else { [0.0, 0.0] };
    (bb, c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sq_unit(code: &str, adm1: &str, iso: &str, name: &str, region: Option<&str>, rect: [i64; 4], area: f64) -> RawUnit {
        let [x0, y0, x1, y1] = rect;
        RawUnit {
            adm1_code: adm1.into(),
            iso_3166_2: iso.into(),
            country_code: code.into(),
            country_name: code.into(),
            id_hint: iso.into(),
            name: name.into(),
            native_name: name.into(),
            name_tr: None,
            region: region.map(str::to_owned),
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
            country_code: "HU".into(),
            country_name: "Hungary".into(),
            id_hint: "HU-PE".into(),
            name: "Pest".into(),
            native_name: "Pest".into(),
            name_tr: None,
            region: None,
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
        let (merged, report) = merge_units(vec![outer, budapest, erd], &cfg);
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
        let (merged, _) = merge_units(units, &cfg);
        let mk: Vec<_> = merged.iter().filter(|m| m.input.country_code == "MK").collect();
        let md: Vec<_> = merged.iter().filter(|m| m.input.country_code == "MD").collect();
        assert_eq!(mk.len(), 2);
        assert_eq!(md.len(), 2);
        assert!(mk.iter().any(|m| m.input.id == "MK-east"));
    }
}
