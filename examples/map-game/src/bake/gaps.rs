//! Narrow inter-country gap and enclosed-sliver closing on a [`PlanarMap`].

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

use crate::bake::config::BakeConfig;
use crate::bake::geom::{dequantize, dist_sq, point_to_seg_dist_sq, tri_cross_f64};
use crate::bake::planar::{InputProvince, OwnedTri, PlanarStats};
use crate::bake::proj::km_to_world_at_y;
use crate::map::NO_PROVINCE;

pub fn close_gaps(
    coords: &[[i64; 2]],
    tris: &mut [OwnedTri],
    tri_neighbors: &[[u32; 3]],
    provinces: &[InputProvince],
    cfg: &BakeConfig,
    stats: &mut PlanarStats,
) {
    let n_verts = coords.len();
    let n_tris = tris.len();
    let prov_country: Vec<&str> = provinces.iter().map(|p| p.country_code.as_str()).collect();
    let country_index: HashMap<&str, u16> = {
        let mut codes: Vec<&str> = prov_country.to_vec();
        codes.sort_unstable();
        codes.dedup();
        codes.into_iter().enumerate().map(|(i, c)| (c, i as u16)).collect()
    };
    let mut country_codes: Vec<&str> = vec![""; country_index.len()];
    for (&code, &idx) in &country_index {
        country_codes[idx as usize] = code;
    }
    let prov_cid: Vec<u16> = prov_country.iter().map(|&c| country_index[c]).collect();

    // Record the sorted set of land countries touching each vertex.
    let mut vert_countries: Vec<Vec<u16>> = vec![Vec::new(); n_verts];
    for tri in tris.iter() {
        if tri.owner == NO_PROVINCE {
            continue;
        }
        let cid = prov_cid[tri.owner as usize];
        for &v in &tri.verts {
            let vc = &mut vert_countries[v as usize];
            if !vc.contains(&cid) {
                vc.push(cid);
            }
        }
    }
    for vc in &mut vert_countries {
        vc.sort_unstable();
    }

    // Step 1: Identify direct inter-country bridge triangles within the configured km tolerance.
    let mut gap_pair: Vec<Option<(u16, u16)>> = vec![None; n_tris];
    let mut max_km_by_pair: HashMap<(u16, u16), f64> = HashMap::new();
    for t_idx in 0..n_tris {
        if tris[t_idx].owner != NO_PROVINCE {
            continue;
        }
        let tv = tris[t_idx].verts;
        let pts = [dequantize(coords[tv[0] as usize]), dequantize(coords[tv[1] as usize]), dequantize(coords[tv[2] as usize])];
        let cy = (pts[0][1] + pts[1][1] + pts[2][1]) / 3.0;
        let km_per_unit = 1.0 / km_to_world_at_y(1.0, cy);

        // Collect countries incident to triangle vertices.
        let mut t_countries: Vec<u16> = Vec::new();
        for &v in &tv {
            for &cid in &vert_countries[v as usize] {
                if !t_countries.contains(&cid) {
                    t_countries.push(cid);
                }
            }
        }
        if t_countries.len() < 2 {
            continue;
        }
        t_countries.sort_unstable();

        // Check land-owned edges of this sea triangle.
        let mut edge_cid = [NO_PROVINCE; 3];
        for k in 0..3 {
            let nb = tri_neighbors[t_idx][k];
            if nb != u32::MAX && tris[nb as usize].owner != NO_PROVINCE {
                edge_cid[k] = prov_cid[tris[nb as usize].owner as usize];
            }
        }

        let mut best_pair: Option<(f64, u16, u16)> = None;
        for ai in 0..t_countries.len() {
            let ca = t_countries[ai];
            for &cb in &t_countries[ai + 1..] {
                let tol_km = cfg.pair_gap_km(country_codes[ca as usize], country_codes[cb as usize]);
                if tol_km <= 0.0 {
                    continue;
                }
                let mut width_units = f64::INFINITY;
                // Prefer perpendicular altitude from opposite vertex onto an owned land edge.
                for k in 0..3 {
                    let opp_v = tv[(k + 2) % 3] as usize;
                    let opp_has_a = vert_countries[opp_v].contains(&ca);
                    let opp_has_b = vert_countries[opp_v].contains(&cb);
                    if (edge_cid[k] == ca && opp_has_b) || (edge_cid[k] == cb && opp_has_a) {
                        let d = point_to_seg_dist_sq(pts[(k + 2) % 3], pts[k], pts[(k + 1) % 3]).sqrt();
                        width_units = width_units.min(d);
                    }
                }
                // Fallback: shortest edge connecting a vertex of ca to a vertex of cb.
                if !width_units.is_finite() {
                    for k in 0..3 {
                        let u = tv[k] as usize;
                        let v = tv[(k + 1) % 3] as usize;
                        let uv_cross = (vert_countries[u].contains(&ca) && vert_countries[v].contains(&cb))
                            || (vert_countries[u].contains(&cb) && vert_countries[v].contains(&ca));
                        if uv_cross {
                            width_units = width_units.min(dist_sq(pts[k], pts[(k + 1) % 3]).sqrt());
                        }
                    }
                }
                let width_km = width_units * km_per_unit;
                if width_km <= tol_km && best_pair.is_none_or(|b| width_km < b.0) {
                    best_pair = Some((width_km, ca, cb));
                }
            }
        }
        if let Some((wkm, ca, cb)) = best_pair {
            gap_pair[t_idx] = Some((ca, cb));
            let entry = max_km_by_pair.entry((ca, cb)).or_insert(0.0);
            if wkm > *entry {
                *entry = wkm;
            }
        }
    }

    // Step 2: Detect enclosed sea pockets not reachable from the outer hull (nor huge lakes).
    let mut is_ocean = vec![false; n_tris];
    let mut q: VecDeque<u32> = VecDeque::new();
    for t_idx in 0..n_tris {
        if tris[t_idx].owner != NO_PROVINCE || gap_pair[t_idx].is_some() {
            continue;
        }
        if tri_neighbors[t_idx].contains(&u32::MAX) {
            is_ocean[t_idx] = true;
            q.push_back(t_idx as u32);
        }
    }
    while let Some(t) = q.pop_front() {
        for &nb in &tri_neighbors[t as usize] {
            if nb != u32::MAX && !is_ocean[nb as usize] && tris[nb as usize].owner == NO_PROVINCE && gap_pair[nb as usize].is_none() {
                is_ocean[nb as usize] = true;
                q.push_back(nb);
            }
        }
    }

    let mut seen_pocket = vec![false; n_tris];
    let mut pocket_fill: Vec<bool> = vec![false; n_tris];
    for start in 0..n_tris {
        if seen_pocket[start] || is_ocean[start] || tris[start].owner != NO_PROVINCE || gap_pair[start].is_some() {
            continue;
        }
        let mut comp = Vec::new();
        let mut pq = VecDeque::new();
        seen_pocket[start] = true;
        pq.push_back(start as u32);
        let mut area = 0.0;
        let mut comp_perim = 0.0_f64;
        let mut max_incircle_km = 0.0_f64;
        let mut sum_cy = 0.0_f64;
        let mut touch_countries: Vec<u16> = Vec::new();
        while let Some(t) = pq.pop_front() {
            comp.push(t);
            let tv = tris[t as usize].verts;
            let pts = [dequantize(coords[tv[0] as usize]), dequantize(coords[tv[1] as usize]), dequantize(coords[tv[2] as usize])];
            let a = 0.5 * tri_cross_f64(pts[0], pts[1], pts[2]).abs();
            area += a;
            let cy = (pts[0][1] + pts[1][1] + pts[2][1]) / 3.0;
            sum_cy += cy;
            let perim = dist_sq(pts[0], pts[1]).sqrt() + dist_sq(pts[1], pts[2]).sqrt() + dist_sq(pts[2], pts[0]).sqrt();
            if perim > 1e-12 {
                let diam_km = (4.0 * a / perim) / km_to_world_at_y(1.0, cy);
                if diam_km > max_incircle_km {
                    max_incircle_km = diam_km;
                }
            }
            for k in 0..3 {
                let nb = tri_neighbors[t as usize][k];
                if nb == u32::MAX {
                    continue;
                }
                let nu = nb as usize;
                if tris[nu].owner != NO_PROVINCE {
                    comp_perim += dist_sq(pts[k], pts[(k + 1) % 3]).sqrt();
                    let cid = prov_cid[tris[nu].owner as usize];
                    if !touch_countries.contains(&cid) {
                        touch_countries.push(cid);
                    }
                } else if !seen_pocket[nu] && !is_ocean[nu] && gap_pair[nu].is_none() {
                    seen_pocket[nu] = true;
                    pq.push_back(nb);
                }
            }
        }
        let max_tol_km = if touch_countries.len() <= 1 {
            cfg.intra_gap_tolerance_km
        } else {
            let mut m = 0.0_f64;
            for i in 0..touch_countries.len() {
                for &cb in &touch_countries[i + 1..] {
                    m = m.max(cfg.pair_gap_km(country_codes[touch_countries[i] as usize], country_codes[cb as usize]));
                }
            }
            m
        };
        let avg_cy = sum_cy / comp.len().max(1) as f64;
        let mean_width_km = if comp_perim > 1e-9 { (2.0 * area / comp_perim) / km_to_world_at_y(1.0, avg_cy) } else { 0.0 };
        if area <= cfg.max_pocket_area_units2
            && (max_incircle_km <= max_tol_km || (mean_width_km <= max_tol_km && max_incircle_km <= max_tol_km * 2.0))
        {
            stats.enclosed_pockets_filled += 1;
            for t in comp {
                pocket_fill[t as usize] = true;
            }
        }
    }

    // Step 3a: Assign each connected pair-strip of direct bridge triangles to the side with longer border.
    let mut assigned = vec![NO_PROVINCE; n_tris];
    let mut visited = vec![false; n_tris];
    let mut pair_stats: HashMap<(u16, u16), (usize, f64)> = HashMap::new();
    for start in 0..n_tris {
        if visited[start] {
            continue;
        }
        let Some(pair) = gap_pair[start] else { continue };
        let mut comp: Vec<u32> = Vec::new();
        let mut bq: VecDeque<u32> = VecDeque::new();
        visited[start] = true;
        bq.push_back(start as u32);
        let mut len_a = 0.0_f64;
        let mut len_b = 0.0_f64;
        while let Some(t) = bq.pop_front() {
            comp.push(t);
            let tv = tris[t as usize].verts;
            for k in 0..3 {
                let nb = tri_neighbors[t as usize][k];
                if nb == u32::MAX {
                    continue;
                }
                let nu = nb as usize;
                let owner = tris[nu].owner;
                if owner != NO_PROVINCE {
                    let cid = prov_cid[owner as usize];
                    let elen = dist_sq(dequantize(coords[tv[k] as usize]), dequantize(coords[tv[(k + 1) % 3] as usize])).sqrt();
                    if cid == pair.0 {
                        len_a += elen;
                    } else if cid == pair.1 {
                        len_b += elen;
                    }
                } else if !visited[nu] && gap_pair[nu] == Some(pair) {
                    visited[nu] = true;
                    bq.push_back(nb);
                }
            }
        }
        let win_cid = if len_a >= len_b { pair.0 } else { pair.1 };
        let in_comp: HashSet<u32> = comp.iter().copied().collect();
        assign_component_from_country(coords, tris, tri_neighbors, &prov_cid, &comp, &in_comp, win_cid, &mut assigned);
        let mut comp_area = 0.0;
        for &t in &comp {
            let tv = tris[t as usize].verts;
            comp_area += 0.5
                * tri_cross_f64(dequantize(coords[tv[0] as usize]), dequantize(coords[tv[1] as usize]), dequantize(coords[tv[2] as usize]))
                    .abs();
        }
        let e = pair_stats.entry(pair).or_insert((0, 0.0));
        e.0 += comp.len();
        e.1 += comp_area;
        stats.gap_triangles_filled += comp.len();
        stats.gap_area_units2 += comp_area;
    }

    // Apply direct bridge assignments so Step 3b pockets can see their new neighbours.
    for t in 0..n_tris {
        if assigned[t] != NO_PROVINCE {
            tris[t].owner = assigned[t];
        }
    }

    // Step 3b: Assign enclosed pocket components to the single province with the longest shared edge.
    let mut p_seen = vec![false; n_tris];
    for start in 0..n_tris {
        if !pocket_fill[start] || p_seen[start] || tris[start].owner != NO_PROVINCE {
            continue;
        }
        let mut comp = Vec::new();
        let mut bq = VecDeque::new();
        p_seen[start] = true;
        bq.push_back(start as u32);
        let mut border_len: HashMap<u16, f64> = HashMap::new();
        while let Some(t) = bq.pop_front() {
            comp.push(t);
            let tv = tris[t as usize].verts;
            for k in 0..3 {
                let nb = tri_neighbors[t as usize][k];
                if nb == u32::MAX {
                    continue;
                }
                let nu = nb as usize;
                let owner = tris[nu].owner;
                if owner != NO_PROVINCE {
                    let elen = dist_sq(dequantize(coords[tv[k] as usize]), dequantize(coords[tv[(k + 1) % 3] as usize])).sqrt();
                    *border_len.entry(owner).or_insert(0.0) += elen;
                } else if pocket_fill[nu] && !p_seen[nu] {
                    p_seen[nu] = true;
                    bq.push_back(nb);
                }
            }
        }
        let winner =
            border_len.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map(|(p, _)| p).unwrap_or(NO_PROVINCE);
        if winner != NO_PROVINCE {
            for t in comp {
                let tv = tris[t as usize].verts;
                let area = 0.5
                    * tri_cross_f64(
                        dequantize(coords[tv[0] as usize]),
                        dequantize(coords[tv[1] as usize]),
                        dequantize(coords[tv[2] as usize]),
                    )
                    .abs();
                tris[t as usize].owner = winner;
                stats.gap_triangles_filled += 1;
                stats.gap_area_units2 += area;
            }
        }
    }

    let mut gp: Vec<_> = pair_stats
        .into_iter()
        .map(|((ca, cb), (cnt, area))| {
            let sa = country_codes[ca as usize].to_owned();
            let sb = country_codes[cb as usize].to_owned();
            (sa, sb, cnt, area)
        })
        .collect();
    gp.sort_by(|x, y| y.3.total_cmp(&x.3).then_with(|| (&x.0, &x.1).cmp(&(&y.0, &y.1))));
    stats.gap_pairs = gp;

    let mut mk: Vec<_> = max_km_by_pair
        .into_iter()
        .map(|((ca, cb), km)| (country_codes[ca as usize].to_owned(), country_codes[cb as usize].to_owned(), km))
        .collect();
    mk.sort_by(|x, y| y.2.total_cmp(&x.2).then_with(|| (&x.0, &x.1).cmp(&(&y.0, &y.1))));
    stats.max_gap_km_by_pair = mk;
}

/// Multi-source Dijkstra inside a gap component starting from boundary edges of `win_cid`.
#[allow(clippy::too_many_arguments)]
fn assign_component_from_country(
    coords: &[[i64; 2]],
    tris: &[OwnedTri],
    tri_neighbors: &[[u32; 3]],
    prov_cid: &[u16],
    comp: &[u32],
    in_comp: &HashSet<u32>,
    win_cid: u16,
    assigned: &mut [u16],
) {
    let centroid = |t: u32| {
        let tv = tris[t as usize].verts;
        let p0 = dequantize(coords[tv[0] as usize]);
        let p1 = dequantize(coords[tv[1] as usize]);
        let p2 = dequantize(coords[tv[2] as usize]);
        [(p0[0] + p1[0] + p2[0]) / 3.0, (p0[1] + p1[1] + p2[1]) / 3.0]
    };

    let mut heap: BinaryHeap<Reverse<(u64, u16, u32)>> = BinaryHeap::new();
    let mut best_dist: HashMap<u32, u64> = HashMap::new();
    for &t in comp {
        let tc = centroid(t);
        for k in 0..3 {
            let nb = tri_neighbors[t as usize][k];
            if nb == u32::MAX {
                continue;
            }
            let owner = tris[nb as usize].owner;
            if owner != NO_PROVINCE && prov_cid[owner as usize] == win_cid {
                let tv = tris[t as usize].verts;
                let a = dequantize(coords[tv[k] as usize]);
                let b = dequantize(coords[tv[(k + 1) % 3] as usize]);
                let d = point_to_seg_dist_sq(tc, a, b).sqrt();
                let key_d = (d * 1_000_000.0) as u64;
                if best_dist.get(&t).is_none_or(|&old| key_d < old) {
                    best_dist.insert(t, key_d);
                    heap.push(Reverse((key_d, owner, t)));
                }
            }
        }
    }

    // If the strip only touched `win_cid` at vertices (no shared edges), seed from any vertex-touching province.
    if heap.is_empty() {
        let mut fallback: HashMap<u16, f64> = HashMap::new();
        for &t in comp {
            for &nb in &tri_neighbors[t as usize] {
                if nb != u32::MAX && tris[nb as usize].owner != NO_PROVINCE {
                    *fallback.entry(tris[nb as usize].owner).or_insert(0.0) += 1.0;
                }
            }
        }
        if let Some((owner, _)) = fallback.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0))) {
            for &t in comp {
                assigned[t as usize] = owner;
            }
        }
        return;
    }

    while let Some(Reverse((d, owner, t))) = heap.pop() {
        if assigned[t as usize] != NO_PROVINCE {
            continue;
        }
        assigned[t as usize] = owner;
        let tc = centroid(t);
        for &nb in &tri_neighbors[t as usize] {
            if nb == u32::MAX || assigned[nb as usize] != NO_PROVINCE || !in_comp.contains(&nb) {
                continue;
            }
            let nd = d.saturating_add((dist_sq(tc, centroid(nb)).sqrt() * 1_000_000.0) as u64);
            if best_dist.get(&nb).is_none_or(|&old| nd < old) {
                best_dist.insert(nb, nd);
                heap.push(Reverse((nd, owner, nb)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bake::geom::quantize;
    use crate::bake::planar::build_planar_map;

    fn rect_ring(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[i64; 2]> {
        vec![quantize([x0, y0]), quantize([x1, y0]), quantize([x1, y1]), quantize([x0, y1])]
    }

    #[test]
    fn closes_narrow_gap_between_countries_and_keeps_wide_water_open() {
        // At equator, 1 world unit ≈ 9.77 km; gap of 0.1 unit ≈ 0.98 km (< 3 km -> closed).
        let cfg = BakeConfig::from_toml(
            r#"
world_file = "world/world.svg"
countries_dir = "countries"
gap_tolerance_km = 3.0
lod_errors = [0.04]
files = []
"#,
        )
        .unwrap();
        let provs = vec![
            InputProvince {
                id: "AA-1".into(),
                name: "A".into(),
                country_code: "AA".into(),
                from_world_fallback: false,
                rings: vec![rect_ring(0.0, 0.0, 10.0, 10.0)],
            },
            InputProvince {
                id: "BB-1".into(),
                name: "B".into(),
                country_code: "BB".into(),
                from_world_fallback: false,
                rings: vec![rect_ring(10.1, 0.0, 20.0, 10.0)],
            },
            InputProvince {
                id: "CC-1".into(),
                name: "C".into(),
                country_code: "CC".into(),
                from_world_fallback: false,
                rings: vec![rect_ring(25.0, 0.0, 35.0, 10.0)], // 5 units ≈ 49 km sea gap
            },
        ];
        let mut pm = build_planar_map(&provs, &cfg).unwrap();
        close_gaps(&pm.vertices, &mut pm.tris, &pm.tri_neighbors, &provs, &cfg, &mut pm.stats);
        assert_eq!(pm.stats.parity_conflicts, 0);
        assert!(pm.stats.gap_triangles_filled > 0, "narrow gap must be closed");
        let land_area: f64 = pm
            .tris
            .iter()
            .filter(|t| t.owner != NO_PROVINCE)
            .map(|t| {
                0.5 * tri_cross_f64(
                    dequantize(pm.vertices[t.verts[0] as usize]),
                    dequantize(pm.vertices[t.verts[1] as usize]),
                    dequantize(pm.vertices[t.verts[2] as usize]),
                )
                .abs()
            })
            .sum();
        // A(100) + gap(1) + B(99) + C(100) = 300.0
        assert!((land_area - 300.0).abs() < 0.01, "expected 300.0, got {land_area}");
    }
}
