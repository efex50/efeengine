//! Precomputed static province topology and economy values derived from [`MapData`].
//!
//! Computed once on map load so every daily simulation tick runs purely on integers with no
//! floating-point math and no hard-coded province ids or counts.

use std::collections::HashMap;

use crate::map::{MapData, NO_PROVINCE, WORLD_WIDTH};

/// Minimum province value (lets even micro-states field a small garrison).
pub const MIN_PROVINCE_VALUE: u32 = 10;
/// Maximum province value (caps huge deserts / tundra so dense regions remain competitive).
pub const MAX_PROVINCE_VALUE: u32 = 160;

/// Maximum coast-to-coast world distance for a sea crossing (~11 degrees on the 4096-wide world map).
pub const SEA_RANGE_WORLD: f32 = 125.0;
/// Maximum sea lanes kept per coastal province (prioritizing shortest and cross-country links).
pub const MAX_SEA_NEIGHBOURS: usize = 3;
/// Minimum and maximum land movement durations, in days.
pub const MIN_LAND_DAYS: u16 = 2;
pub const MAX_LAND_DAYS: u16 = 20;
/// Minimum and maximum sea transport durations, in days (slower than land).
pub const MIN_SEA_DAYS: u16 = 5;
pub const MAX_SEA_DAYS: u16 = 35;

/// World units per land travel day.
const LAND_UNITS_PER_DAY: f32 = 12.0;
/// World units per sea travel day (slower than land).
const SEA_UNITS_PER_DAY: f32 = 5.0;
/// Maximum sampled points along a province's coastlines for strait distance lookup.
const MAX_COAST_SAMPLES: usize = 8;

/// Precomputed integer metadata for every province in a [`MapData`].
#[derive(Debug, Clone)]
pub struct MapGeo {
    /// Sub-linear economic value per province (`MIN_PROVINCE_VALUE..=MAX_PROVINCE_VALUE`).
    pub value: Vec<u32>,
    /// Sum of all province values in the map.
    pub total_value: u64,
    /// Whether the province touches at least one coastal border (`Border::right == NO_PROVINCE`).
    pub is_coastal: Vec<bool>,
    /// Sorted land neighbours paired with travel time in days `(neighbour, days)`.
    pub land_edges: Vec<Vec<(u16, u16)>>,
    /// Sorted sea neighbours (non-land coastal pairs within [`SEA_RANGE_WORLD`]) with travel days.
    pub sea_edges: Vec<Vec<(u16, u16)>>,
    /// Precomputed province area rounded to integer km² (at least 1 when finite and positive).
    pub area_km2: Vec<u32>,
    /// Whether horizontal distances wrap across [`WORLD_WIDTH`].
    pub wraps_x: bool,
}

/// Deterministic integer cube root (`floor(n^(1/3))`).
pub fn icbrt(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut lo: u64 = 1;
    let mut hi: u64 = n.min(2_642_245); // floor(u64::MAX^(1/3))
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let cube = u128::from(mid) * u128::from(mid) * u128::from(mid);
        if cube <= u128::from(n) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// Sub-linear economic value derived from province area in km².
///
/// Using the cube root keeps huge deserts and tundra balanced against dense regions:
/// 100 km² -> 10, 1 000 km² -> 24, 10 000 km² -> 46, 100 000 km² -> 96, 1 000 000 km² -> 160.
pub fn province_value_from_area(area_km2: f32) -> u32 {
    let clean = if area_km2.is_finite() && area_km2 > 0.0 { area_km2.round().min(u64::MAX as f32) as u64 } else { 1 };
    let v = icbrt(clean.max(1)).saturating_mul(2).saturating_add(4);
    v.clamp(u64::from(MIN_PROVINCE_VALUE), u64::from(MAX_PROVINCE_VALUE)) as u32
}

impl MapGeo {
    /// Computes static topology, coastal flags, sea lanes, and province values from `map`.
    pub fn from_map(map: &MapData) -> Self {
        let n = map.provinces.len();
        let wraps_x = (map.bounds[2] - map.bounds[0]) > WORLD_WIDTH * 0.5;

        let mut value = Vec::with_capacity(n);
        let mut area_km2 = Vec::with_capacity(n);
        let mut total_value = 0u64;
        for p in &map.provinces {
            let v = province_value_from_area(p.area_km2);
            value.push(v);
            total_value += u64::from(v);
            let a = if p.area_km2.is_finite() && p.area_km2 > 0.0 { p.area_km2.round().min(u32::MAX as f32) as u32 } else { 0 };
            area_km2.push(a);
        }

        let mut land_edges: Vec<Vec<(u16, u16)>> = Vec::with_capacity(n);
        for p in &map.provinces {
            let mut edges = Vec::with_capacity(p.neighbours.len());
            for &nb in &p.neighbours {
                let d = world_dist(p.center, map.provinces[nb as usize].center, wraps_x);
                let days = (d / LAND_UNITS_PER_DAY).round() as u16;
                edges.push((nb, days.clamp(MIN_LAND_DAYS, MAX_LAND_DAYS)));
            }
            land_edges.push(edges);
        }

        // Compute coastline flags and sample points from the finest LOD's border list.
        let mut is_coastal = vec![false; n];
        let mut coast_pts: Vec<Vec<[f32; 2]>> = vec![Vec::new(); n];
        if let Some(lod) = map.lods.first() {
            for border in &lod.borders {
                if border.right == NO_PROVINCE && (border.left as usize) < n {
                    let li = border.left as usize;
                    is_coastal[li] = true;
                    let pts = &border.points;
                    if !pts.is_empty() {
                        let list = &mut coast_pts[li];
                        if list.len() < MAX_COAST_SAMPLES {
                            // Take endpoints and evenly spaced interior vertices.
                            let step = (pts.len() / 4).max(1);
                            for &pt in pts.iter().step_by(step) {
                                if list.len() >= MAX_COAST_SAMPLES {
                                    break;
                                }
                                list.push(pt);
                            }
                            if let Some(&last) = pts.last()
                                && list.len() < MAX_COAST_SAMPLES
                                && list.last() != Some(&last)
                            {
                                list.push(last);
                            }
                        }
                    }
                }
            }
        }
        // Fallback to center for coastal provinces that somehow had empty sampled points.
        for i in 0..n {
            if is_coastal[i] && coast_pts[i].is_empty() {
                coast_pts[i].push(map.provinces[i].center);
            }
        }

        let sea_edges = build_sea_edges(map, &is_coastal, &coast_pts, wraps_x);

        Self { value, total_value, is_coastal, land_edges, sea_edges, area_km2, wraps_x }
    }

    /// Returns `(travel_days, is_sea)` if `to` is directly reachable from `from` by land or sea.
    pub fn edge(&self, from: u16, to: u16) -> Option<(u16, bool)> {
        if let Some(land) = self.land_edges.get(from as usize)
            && let Ok(idx) = land.binary_search_by_key(&to, |&(nb, _)| nb)
        {
            return Some((land[idx].1, false));
        }
        if let Some(sea) = self.sea_edges.get(from as usize)
            && let Ok(idx) = sea.binary_search_by_key(&to, |&(nb, _)| nb)
        {
            return Some((sea[idx].1, true));
        }
        None
    }

    /// Whether `to` is a land neighbour of `from`.
    pub fn is_land_neighbour(&self, from: u16, to: u16) -> bool {
        self.land_edges.get(from as usize).is_some_and(|v| v.binary_search_by_key(&to, |&(nb, _)| nb).is_ok())
    }

    /// Whether `to` is a sea neighbour of `from`.
    pub fn is_sea_neighbour(&self, from: u16, to: u16) -> bool {
        self.sea_edges.get(from as usize).is_some_and(|v| v.binary_search_by_key(&to, |&(nb, _)| nb).is_ok())
    }
}

fn world_dist(a: [f32; 2], b: [f32; 2], wraps_x: bool) -> f32 {
    let mut dx = (a[0] - b[0]).abs();
    if wraps_x {
        dx = dx.min((WORLD_WIDTH - dx).abs());
    }
    let dy = a[1] - b[1];
    dx.hypot(dy)
}

fn build_sea_edges(map: &MapData, is_coastal: &[bool], coast_pts: &[Vec<[f32; 2]>], wraps_x: bool) -> Vec<Vec<(u16, u16)>> {
    let n = map.provinces.len();
    let range = SEA_RANGE_WORLD;
    let range_sq = range * range;
    let cell = range;
    let cols_wrap = if wraps_x { ((WORLD_WIDTH / cell).round() as i32).max(1) } else { 0 };

    // Index sampled coast points in a spatial hash grid for fast strait discovery.
    type CoastCell = Vec<(u16, [f32; 2])>;
    let mut grid: HashMap<(i32, i32), CoastCell> = HashMap::new();
    for i in 0..n {
        if !is_coastal[i] {
            continue;
        }
        let prov = i as u16;
        for &pt in &coast_pts[i] {
            let mut cx = (pt[0] / cell).floor() as i32;
            let cy = (pt[1] / cell).floor() as i32;
            if cols_wrap > 0 {
                cx = cx.rem_euclid(cols_wrap);
            }
            grid.entry((cx, cy)).or_default().push((prov, pt));
        }
    }

    // Track the closest coast-point distance found to every candidate neighbour per province.
    let mut best: Vec<HashMap<u16, f32>> = vec![HashMap::new(); n];
    let mut keys: Vec<(i32, i32)> = grid.keys().copied().collect();
    keys.sort_unstable();

    for &(cx, cy) in &keys {
        let Some(src) = grid.get(&(cx, cy)) else { continue };
        for dy in -1..=1 {
            for dx in -1..=1 {
                let mut ncx = cx + dx;
                if cols_wrap > 0 {
                    ncx = ncx.rem_euclid(cols_wrap);
                }
                let Some(dst) = grid.get(&(ncx, cy + dy)) else { continue };
                for &(pa, a) in src {
                    for &(pb, b) in dst {
                        if pa >= pb {
                            continue;
                        }
                        if map.provinces[pa as usize].neighbours.binary_search(&pb).is_ok() {
                            continue;
                        }
                        let mut ddx = (a[0] - b[0]).abs();
                        if wraps_x {
                            ddx = ddx.min((WORLD_WIDTH - ddx).abs());
                        }
                        let ddy = a[1] - b[1];
                        let d_sq = ddx * ddx + ddy * ddy;
                        if d_sq <= range_sq {
                            let d = d_sq.sqrt();
                            let entry = best[pa as usize].entry(pb).or_insert(f32::MAX);
                            if d < *entry {
                                *entry = d;
                            }
                            let entry_b = best[pb as usize].entry(pa).or_insert(f32::MAX);
                            if d < *entry_b {
                                *entry_b = d;
                            }
                        }
                    }
                }
            }
        }
    }

    // Select the best sea lanes per province (prefer different starting countries, then closest distance).
    let mut adj: Vec<HashMap<u16, u16>> = vec![HashMap::new(); n];
    for i in 0..n {
        if best[i].is_empty() {
            continue;
        }
        let my_country = map.provinces[i].country;
        let mut cands: Vec<(u16, f32, bool)> =
            best[i].iter().map(|(&nb, &d)| (nb, d, map.provinces[nb as usize].country != my_country)).collect();
        // Sort deterministically: shortest distance first, preferring foreign links when close.
        cands.sort_unstable_by(|a, b| {
            let eff_a = if a.2 { a.1 * 0.65 } else { a.1 };
            let eff_b = if b.2 { b.1 * 0.65 } else { b.1 };
            eff_a.total_cmp(&eff_b).then_with(|| a.0.cmp(&b.0))
        });

        let mut foreign_kept = 0usize;
        let mut kept = 0usize;
        for (nb, d, is_foreign) in cands {
            if kept >= MAX_SEA_NEIGHBOURS {
                break;
            }
            if !is_foreign && foreign_kept >= 2 && kept >= 3 {
                continue;
            }
            // Travel time uses the actual coast gap plus a short embark/disembark baseline.
            let days = ((d / SEA_UNITS_PER_DAY).round() as u16).saturating_add(MIN_SEA_DAYS).clamp(MIN_SEA_DAYS, MAX_SEA_DAYS);
            adj[i].insert(nb, days);
            adj[nb as usize].insert(i as u16, days);
            kept += 1;
            if is_foreign {
                foreign_kept += 1;
            }
        }
    }

    // Symmetrized, sorted by neighbour index.
    let mut out = Vec::with_capacity(n);
    for row in adj {
        let mut v: Vec<(u16, u16)> = row.into_iter().collect();
        v.sort_unstable_by_key(|&(nb, _)| nb);
        out.push(v);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::demo;

    #[test]
    fn icbrt_and_value_are_sublinear_and_clamped() {
        assert_eq!(icbrt(0), 0);
        assert_eq!(icbrt(1), 1);
        assert_eq!(icbrt(8), 2);
        assert_eq!(icbrt(27), 3);
        assert_eq!(icbrt(1000), 10);
        assert_eq!(icbrt(1_000_000), 100);

        assert_eq!(province_value_from_area(1.0), MIN_PROVINCE_VALUE);
        assert_eq!(province_value_from_area(1000.0), 24);
        assert!(province_value_from_area(1_000_000.0) <= MAX_PROVINCE_VALUE);
        // 1000x larger area yields far less than 100x more value.
        assert!(province_value_from_area(1_000_000.0) < province_value_from_area(1_000.0) * 10);
    }

    #[test]
    fn demo_map_derives_coasts_land_and_sea_edges_symmetrically() {
        let map = demo();
        let geo = MapGeo::from_map(&map);
        assert_eq!(geo.value.len(), map.provinces.len());
        assert_eq!(geo.is_coastal.len(), map.provinces.len());
        // Corner AA-01 is coastal; interior BB-02 is not.
        let aa01 = map.province_index("AA-01").unwrap();
        let bb02 = map.province_index("BB-02").unwrap();
        assert!(geo.is_coastal[aa01 as usize]);
        assert!(!geo.is_coastal[bb02 as usize]);
        // Every land and sea edge is symmetric and within duration bounds.
        for i in 0..map.provinces.len() {
            let p = i as u16;
            for &(nb, d) in &geo.land_edges[i] {
                assert!((MIN_LAND_DAYS..=MAX_LAND_DAYS).contains(&d));
                assert!(geo.is_land_neighbour(nb, p));
            }
            for &(nb, d) in &geo.sea_edges[i] {
                assert!((MIN_SEA_DAYS..=MAX_SEA_DAYS).contains(&d));
                assert!(geo.is_sea_neighbour(nb, p));
                assert!(!geo.is_land_neighbour(p, nb));
            }
        }
    }
}
