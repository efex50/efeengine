//! Deterministic artificial province splitter: island-first grouping, weighted Voronoi/Lloyd
//! relaxation in local equal-area km coordinates, clipped power-diagram cells with seeded
//! non-crossing midpoint displacement on internal arcs, and EN/TR compass direction naming.

use std::collections::{HashMap, VecDeque};

use crate::bake::config::SparseRule;
use crate::bake::geom::{GRID_SCALE, dequantize, dist_sq, segs_intersect_strict_i};
use crate::bake::proj::{EARTH_RADIUS_KM, lat_to_y, lon_to_x, x_to_lon, y_to_lat};
use crate::bake::split_poly::{CutPart, OuterSplits, SplitOutput, rings_centroid_lonlat, split_polygon_by_parts, triangulate_outer_rings};

/// Halvings of an artificial border: 2^6 = 64 pieces, so that it looks natural in close-ups too.
const CUT_DETAIL_LEVELS: usize = 6;
/// Largest first bend of an artificial border, as a share of its length.
const CUT_BEND: f64 = 0.14;

/// Splits an oversized province into `ceil(area / max_km2)` balanced, connected, compact parts
/// with natural midpoint-displaced borders and direction names (e.g. `Krasnoyarsk (North)` /
/// `Krasnoyarsk (Kuzey)`).
#[allow(clippy::too_many_arguments)]
pub fn split_province_voronoi(
    outer_rings: &[Vec<[i64; 2]>],
    base_id: &str,
    base_name: &str,
    base_tr: Option<&str>,
    area_km2: f64,
    min_km2: f64,
    max_km2: f64,
    sparse_rule: Option<&SparseRule>,
    outer_splits: &mut OuterSplits,
) -> Result<Vec<SplitOutput>, String> {
    // Handle mixed populated + sparse provinces (e.g. Krasnoyarsk) by first cutting along the configured boundary.
    if let Some(rule) = sparse_rule
        && (rule.sparse_lat_min.is_some() || rule.sparse_lat_max.is_some())
    {
        let lat_thresh = rule.sparse_lat_min.or(rule.sparse_lat_max).unwrap();
        let high_is_sparse = rule.sparse_lat_min.is_some();
        let pop_max = rule.populated_max_km2.unwrap_or(150_000.0);
        let sp_max = rule.max_province_km2.unwrap_or(600_000.0);
        if let Some(halves) = split_by_latitude(outer_rings, base_id, lat_thresh, min_km2, outer_splits)? {
            let mut raw_parts: Vec<RawPart> = Vec::new();
            for (is_north, rings, h_area, h_c) in halves {
                let is_sparse = if high_is_sparse { is_north } else { !is_north };
                let tier_max = if is_sparse { sp_max } else { pop_max };
                if h_area > tier_max {
                    let subs = split_uniform_voronoi(
                        &rings,
                        &format!("{base_id}-{}", if is_north { "n" } else { "s" }),
                        h_area,
                        min_km2,
                        tier_max,
                        outer_splits,
                    )?;
                    raw_parts.extend(subs);
                } else {
                    raw_parts.push((rings, h_area, h_c));
                }
            }
            if raw_parts.len() >= 2 {
                return Ok(finalize_named_outputs(base_id, base_name, base_tr, raw_parts));
            }
        }
    }

    let raw_parts = split_uniform_voronoi(outer_rings, base_id, area_km2, min_km2, max_km2, outer_splits)?;
    if raw_parts.len() <= 1 {
        let c = rings_centroid_lonlat(outer_rings);
        return Ok(vec![
            SplitOutput {
                id: base_id.to_owned(),
                name: base_name.to_owned(),
                native_name: base_name.to_owned(),
                name_tr: base_tr.map(str::to_owned),
                tr_trusted: base_tr.is_some(),
                area_km2,
                rings: outer_rings.to_vec(),
            }
            .tap_unused(c),
        ]);
    }
    Ok(finalize_named_outputs(base_id, base_name, base_tr, raw_parts))
}

trait TapUnused: Sized {
    fn tap_unused(self, _c: [f64; 2]) -> Self {
        self
    }
}
impl TapUnused for SplitOutput {}

type RawPart = (Vec<Vec<[i64; 2]>>, f64, [f64; 2]);
type HalfSplit = (bool, Vec<Vec<[i64; 2]>>, f64, [f64; 2]);
type EdgeChainCache = HashMap<([i64; 2], [i64; 2]), Vec<[i64; 2]>>;

fn split_by_latitude(
    outer_rings: &[Vec<[i64; 2]>],
    seed_key: &str,
    lat_deg: f64,
    min_km2: f64,
    outer_splits: &mut OuterSplits,
) -> Result<Option<Vec<HalfSplit>>, String> {
    let mut bb = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    for r in outer_rings {
        for &p in r {
            bb[0] = bb[0].min(p[0]);
            bb[1] = bb[1].min(p[1]);
            bb[2] = bb[2].max(p[0]);
            bb[3] = bb[3].max(p[1]);
        }
    }
    let y_cut = (lat_to_y(lat_deg) * GRID_SCALE).round() as i64;
    if y_cut <= bb[1] + 500 || y_cut >= bb[3] - 500 {
        return Ok(None);
    }
    let pad = ((bb[2] - bb[0]) / 4).max(5000);
    let x0 = bb[0] - pad;
    let x1 = bb[2] + pad;
    let y_lo = bb[1] - pad;
    let y_hi = bb[3] + pad;

    let rng_seed = fnv1a_64(format!("{seed_key}:lat:{lat_deg:.2}").as_bytes());
    let amp = ((bb[3] - bb[1]) as f64 * 0.035).min(((bb[2] - bb[0]) as f64 * 0.03).max(500.0));
    let curve = displace_segment_grid([x0, y_cut], [x1, y_cut], CUT_DETAIL_LEVELS, amp, rng_seed);
    let mut north_ring = curve.clone();
    north_ring.push([x1, y_hi]);
    north_ring.push([x0, y_hi]);
    let mut south_ring: Vec<[i64; 2]> = curve.into_iter().rev().collect();
    south_ring.push([x0, y_lo]);
    south_ring.push([x1, y_lo]);

    let parts = [
        CutPart { id: 0, rings: vec![south_ring], area_km2: 1.0, center_grid: [0.5 * (x0 + x1) as f64, 0.5 * (y_lo + y_cut) as f64] },
        CutPart { id: 1, rings: vec![north_ring], area_km2: 1.0, center_grid: [0.5 * (x0 + x1) as f64, 0.5 * (y_cut + y_hi) as f64] },
    ];
    let pieces = split_polygon_by_parts(outer_rings, &parts, 0.0, min_km2.min(500.0), outer_splits)?;
    if pieces.len() < 2 {
        return Ok(None);
    }
    let mut out = Vec::new();
    for p in pieces {
        if p.area_km2 < min_km2 {
            return Ok(None);
        }
        out.push((p.cut_id == 1, p.rings, p.area_km2, p.centroid_lonlat));
    }
    Ok(Some(out))
}

fn split_uniform_voronoi(
    outer_rings: &[Vec<[i64; 2]>],
    seed_key: &str,
    area_km2: f64,
    min_km2: f64,
    max_km2: f64,
    outer_splits: &mut OuterSplits,
) -> Result<Vec<RawPart>, String> {
    let total_k = (area_km2 / max_km2).ceil().max(1.0) as usize;
    if total_k <= 1 {
        return Ok(vec![(outer_rings.to_vec(), area_km2, rings_centroid_lonlat(outer_rings))]);
    }

    let mesh = triangulate_outer_rings(outer_rings)?;
    if mesh.tris.is_empty() {
        return Ok(vec![(outer_rings.to_vec(), area_km2, rings_centroid_lonlat(outer_rings))]);
    }

    // Group triangles into connected island components.
    let mut seen = vec![false; mesh.tris.len()];
    let mut comps: Vec<(f64, Vec<usize>)> = Vec::new();
    for s in 0..mesh.tris.len() {
        if seen[s] {
            continue;
        }
        let mut comp = Vec::new();
        let mut a = 0.0;
        let mut q = VecDeque::new();
        seen[s] = true;
        q.push_back(s);
        while let Some(t) = q.pop_front() {
            comp.push(t);
            a += mesh.tri_areas_km2[t];
            for k in 0..3 {
                let nb = mesh.tri_neighbors[t][k];
                if nb != u32::MAX && !seen[nb as usize] {
                    seen[nb as usize] = true;
                    q.push_back(nb as usize);
                }
            }
        }
        comps.push((a, comp));
    }
    comps.sort_by(|a, b| b.0.total_cmp(&a.0));

    // If there are multiple big islands, group whole islands first before splitting any single island > max_km2.
    let largest_share = comps[0].0 / area_km2.max(1.0);
    if comps.len() >= 2 && largest_share < 0.78 {
        let mut bins: Vec<(f64, Vec<usize>)> = Vec::new();
        let target = area_km2 / total_k as f64;
        for (a, c) in &comps {
            if let Some(bi) =
                bins.iter().enumerate().filter(|(_, (ba, _))| *ba + *a <= max_km2).min_by(|x, y| x.1.0.total_cmp(&y.1.0)).map(|(i, _)| i)
                && (bins.len() >= total_k || bins[bi].0 < target * 0.65)
            {
                bins[bi].0 += *a;
                bins[bi].1.extend_from_slice(c);
            } else {
                bins.push((*a, c.clone()));
            }
        }
        if bins.len() >= 2 {
            // Merge any tiny island bin below min_km2 into the smallest bin that fits.
            while bins.len() > 1 {
                let min_bi = bins.iter().enumerate().min_by(|a, b| a.1.0.total_cmp(&b.1.0)).unwrap().0;
                if bins[min_bi].0 >= min_km2 {
                    break;
                }
                let dst = (0..bins.len()).filter(|&i| i != min_bi).min_by(|&a, &b| bins[a].0.total_cmp(&bins[b].0)).unwrap();
                let moved = bins.remove(min_bi);
                let d_idx = if dst > min_bi { dst - 1 } else { dst };
                bins[d_idx].0 += moved.0;
                bins[d_idx].1.extend(moved.1);
            }
            if bins.len() >= 2 {
                let mut out = Vec::new();
                for (bi, (_ba, tris)) in bins.into_iter().enumerate() {
                    let b_rings = extract_mesh_subset_rings(&mesh.vertices, &mesh.tris, &mesh.tri_neighbors, &tris);
                    let b_area = crate::bake::split_poly::rings_area_km2(&b_rings);
                    if b_area > max_km2 {
                        let subs =
                            split_single_component_voronoi(&b_rings, &format!("{seed_key}-i{bi}"), b_area, min_km2, max_km2, outer_splits)?;
                        out.extend(subs);
                    } else {
                        out.push((b_rings.clone(), b_area, rings_centroid_lonlat(&b_rings)));
                    }
                }
                return Ok(out);
            }
        }
    }

    split_single_component_voronoi(outer_rings, seed_key, area_km2, min_km2, max_km2, outer_splits)
}

fn split_single_component_voronoi(
    outer_rings: &[Vec<[i64; 2]>],
    seed_key: &str,
    area_km2: f64,
    min_km2: f64,
    max_km2: f64,
    outer_splits: &mut OuterSplits,
) -> Result<Vec<RawPart>, String> {
    let init_k = (area_km2 / max_km2).ceil().max(2.0) as usize;
    let mesh = triangulate_outer_rings(outer_rings)?;
    if mesh.tris.is_empty() {
        return Ok(vec![(outer_rings.to_vec(), area_km2, rings_centroid_lonlat(outer_rings))]);
    }
    let mut best_pieces: Vec<RawPart> = Vec::new();
    let mut best_max = f64::INFINITY;
    for extra in 0..=3 {
        let k = init_k + extra;
        let mut trial_splits = OuterSplits::new();
        let cand = split_single_component_k(&mesh, outer_rings, seed_key, k, min_km2, max_km2, &mut trial_splits)?;
        if cand.len() <= 1 {
            continue;
        }
        let max_a = cand.iter().map(|p| p.1).fold(0.0_f64, f64::max);
        let min_a = cand.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        if max_a <= max_km2 && min_a >= min_km2 {
            merge_outer_splits(outer_splits, trial_splits);
            return Ok(cand);
        }
        if max_a < best_max {
            best_max = max_a;
            best_pieces = cand;
        }
    }
    // Re-run with the k matching best_pieces and commit its outer_splits cleanly.
    for extra in 0..=3 {
        let k = init_k + extra;
        let mut trial_splits = OuterSplits::new();
        let cand = split_single_component_k(&mesh, outer_rings, seed_key, k, min_km2, max_km2, &mut trial_splits)?;
        let max_a = cand.iter().map(|p| p.1).fold(0.0_f64, f64::max);
        if (max_a - best_max).abs() < 1e-3 {
            merge_outer_splits(outer_splits, trial_splits);
            return Ok(cand);
        }
    }
    if best_pieces.is_empty() {
        return Ok(vec![(outer_rings.to_vec(), area_km2, rings_centroid_lonlat(outer_rings))]);
    }
    Ok(best_pieces)
}

fn merge_outer_splits(dst: &mut OuterSplits, src: OuterSplits) {
    for (k, v) in src {
        dst.entry(k).or_default().extend(v);
    }
}

fn split_single_component_k(
    mesh: &crate::bake::split_poly::OuterMesh,
    outer_rings: &[Vec<[i64; 2]>],
    seed_key: &str,
    k: usize,
    min_km2: f64,
    max_km2: f64,
    outer_splits: &mut OuterSplits,
) -> Result<Vec<RawPart>, String> {
    // Subdivide coarse triangles (e.g. rectangular states like Wyoming/Colorado) into interior sample
    // points so weighted Lloyd relaxation has dense, even area coverage.
    let total_a: f64 = mesh.tri_areas_km2.iter().sum();
    let sample_target_km2 = (total_a / (k as f64 * 48.0)).max(25.0);
    let mut sample_centers_g: Vec<[f64; 2]> = Vec::with_capacity(mesh.tris.len() * 2);
    let mut sample_areas: Vec<f64> = Vec::with_capacity(mesh.tris.len() * 2);
    for (ti, &tv) in mesh.tris.iter().enumerate() {
        let a_km2 = mesh.tri_areas_km2[ti];
        let n_sub = (a_km2 / sample_target_km2).sqrt().ceil().clamp(1.0, 16.0) as usize;
        if n_sub == 1 {
            sample_centers_g.push(mesh.tri_centers_grid[ti]);
            sample_areas.push(a_km2);
        } else {
            let p0 = [mesh.vertices[tv[0] as usize][0] as f64, mesh.vertices[tv[0] as usize][1] as f64];
            let p1 = [mesh.vertices[tv[1] as usize][0] as f64, mesh.vertices[tv[1] as usize][1] as f64];
            let p2 = [mesh.vertices[tv[2] as usize][0] as f64, mesh.vertices[tv[2] as usize][1] as f64];
            let sub_a = a_km2 / (n_sub * n_sub) as f64;
            let inv = 1.0 / n_sub as f64;
            for i in 0..n_sub {
                for j in 0..(n_sub - i) {
                    let u = (i as f64 + 1.0 / 3.0) * inv;
                    let v = (j as f64 + 1.0 / 3.0) * inv;
                    let w = 1.0 - u - v;
                    sample_centers_g.push([w * p0[0] + u * p1[0] + v * p2[0], w * p0[1] + u * p1[1] + v * p2[1]]);
                    sample_areas.push(sub_a);
                    if i + j + 1 < n_sub {
                        let u2 = (i as f64 + 2.0 / 3.0) * inv;
                        let v2 = (j as f64 + 2.0 / 3.0) * inv;
                        let w2 = 1.0 - u2 - v2;
                        sample_centers_g.push([w2 * p0[0] + u2 * p1[0] + v2 * p2[0], w2 * p0[1] + u2 * p1[1] + v2 * p2[1]]);
                        sample_areas.push(sub_a);
                    }
                }
            }
        }
    }

    // Local equal-area km projection centered at the weighted centroid.
    let cx_g: f64 = sample_centers_g.iter().zip(&sample_areas).map(|(c, &a)| c[0] * a).sum::<f64>() / total_a.max(1.0);
    let cy_g: f64 = sample_centers_g.iter().zip(&sample_areas).map(|(c, &a)| c[1] * a).sum::<f64>() / total_a.max(1.0);
    let lat0 = y_to_lat(cy_g / GRID_SCALE);
    let cos_lat0 = lat0.to_radians().cos().max(0.08);
    let km_per_unit = 2.0 * std::f64::consts::PI * EARTH_RADIUS_KM * cos_lat0 / (crate::map::WORLD_WIDTH as f64);

    let to_km = |g: [f64; 2]| -> [f64; 2] { [(g[0] - cx_g) / GRID_SCALE * km_per_unit, (g[1] - cy_g) / GRID_SCALE * km_per_unit] };
    let from_km = |p: [f64; 2]| -> [i64; 2] {
        [(cx_g + p[0] / km_per_unit * GRID_SCALE).round() as i64, (cy_g + p[1] / km_per_unit * GRID_SCALE).round() as i64]
    };

    let pts_km: Vec<[f64; 2]> = sample_centers_g.iter().map(|&c| to_km(c)).collect();
    let mut bb_km = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for r in outer_rings {
        for &p in r {
            let q = to_km([p[0] as f64, p[1] as f64]);
            bb_km[0] = bb_km[0].min(q[0]);
            bb_km[1] = bb_km[1].min(q[1]);
            bb_km[2] = bb_km[2].max(q[0]);
            bb_km[3] = bb_km[3].max(q[1]);
        }
    }

    // Seed k centers deterministically using principal-axis + farthest-point sampling.
    let base_hash = fnv1a_64(seed_key.as_bytes());
    let mut rng = base_hash;
    let first_idx = (0..pts_km.len())
        .max_by(|&a, &b| {
            let da = pts_km[a][0].hypot(pts_km[a][1]);
            let db = pts_km[b][0].hypot(pts_km[b][1]);
            da.total_cmp(&db).then_with(|| a.cmp(&b))
        })
        .unwrap();
    let mut seeds = vec![pts_km[first_idx]];
    while seeds.len() < k {
        let next = (0..pts_km.len())
            .max_by(|&a, &b| {
                let da = seeds.iter().map(|&s| dist_sq(pts_km[a], s)).fold(f64::INFINITY, f64::min);
                let db = seeds.iter().map(|&s| dist_sq(pts_km[b], s)).fold(f64::INFINITY, f64::min);
                // Mild deterministic jitter breaks symmetry cleanly for square shapes.
                let ja = 1.0 + (hash_mix(rng ^ a as u64) as f64 / u64::MAX as f64) * 0.02;
                let jb = 1.0 + (hash_mix(rng ^ b as u64) as f64 / u64::MAX as f64) * 0.02;
                (da * ja).total_cmp(&(db * jb))
            })
            .unwrap();
        rng = hash_mix(rng);
        seeds.push(pts_km[next]);
    }

    // Weighted power-diagram Lloyd relaxation targeting equal true km² areas.
    let target = total_a / k as f64;
    let span = (bb_km[2] - bb_km[0]).hypot(bb_km[3] - bb_km[1]).max(1.0);
    let mut weights = vec![0.0_f64; k];
    let mut assign = vec![0usize; pts_km.len()];
    let mut cell_area = vec![0.0_f64; k];
    for iter in 0..36 {
        cell_area.fill(0.0);
        for (ti, &p) in pts_km.iter().enumerate() {
            let best_j = (0..k)
                .min_by(|&a, &b| {
                    let da = dist_sq(p, seeds[a]) - weights[a];
                    let db = dist_sq(p, seeds[b]) - weights[b];
                    da.total_cmp(&db).then_with(|| a.cmp(&b))
                })
                .unwrap();
            assign[ti] = best_j;
            cell_area[best_j] += sample_areas[ti];
        }
        // Damped weight adjustment keeps areas balanced and pushes cells above max_km2 downward harder.
        let max_w = 0.45 * span * span;
        let base_step = 0.50 * (1.0 - iter as f64 / 48.0);
        for j in 0..k {
            let step = if cell_area[j] > max_km2 * 0.96 { base_step * 1.6 } else { base_step };
            weights[j] = (weights[j] + step * (target - cell_area[j])).clamp(-max_w, max_w);
        }
        let mean_w = weights.iter().sum::<f64>() / k as f64;
        for w in &mut weights {
            *w -= mean_w;
        }
        // Move each seed smoothly toward its area-weighted centroid during the first 22 iterations.
        if iter < 22 {
            let mut sx = vec![0.0_f64; k];
            let mut sy = vec![0.0_f64; k];
            for (ti, &j) in assign.iter().enumerate() {
                let a = sample_areas[ti];
                sx[j] += pts_km[ti][0] * a;
                sy[j] += pts_km[ti][1] * a;
            }
            for j in 0..k {
                if cell_area[j] > 0.0 {
                    seeds[j] = [0.35 * seeds[j][0] + 0.65 * (sx[j] / cell_area[j]), 0.35 * seeds[j][1] + 0.65 * (sy[j] / cell_area[j])];
                }
            }
        }
    }

    // Build exact convex power-diagram polygons inside a generous padded bounding box.
    let pad = span * 0.45;
    let init_box = vec![
        [bb_km[0] - pad, bb_km[1] - pad],
        [bb_km[2] + pad, bb_km[1] - pad],
        [bb_km[2] + pad, bb_km[3] + pad],
        [bb_km[0] - pad, bb_km[3] + pad],
    ];
    let mut cell_polys: Vec<Vec<[f64; 2]>> = Vec::with_capacity(k);
    for j in 0..k {
        let mut poly = init_box.clone();
        for o in 0..k {
            if o == j {
                continue;
            }
            // Half-plane: 2*(s_o - s_j)·p <= ||s_o||² - ||s_j||² + w_j - w_o
            let nx = 2.0 * (seeds[o][0] - seeds[j][0]);
            let ny = 2.0 * (seeds[o][1] - seeds[j][1]);
            let rhs = (seeds[o][0] * seeds[o][0] + seeds[o][1] * seeds[o][1]) - (seeds[j][0] * seeds[j][0] + seeds[j][1] * seeds[j][1])
                + weights[j]
                - weights[o];
            poly = clip_poly_halfplane(&poly, nx, ny, rhs);
            if poly.len() < 3 {
                break;
            }
        }
        cell_polys.push(poly);
    }

    // Displace shared internal cell edges deterministically without self-crossings.
    let quant_km = |p: [f64; 2]| -> [i64; 2] { [(p[0] * 100.0).round() as i64, (p[1] * 100.0).round() as i64] };
    let mut edge_cache: EdgeChainCache = HashMap::new();
    let mut cut_parts: Vec<CutPart> = Vec::with_capacity(k);
    let mut all_displaced_segs: Vec<([i64; 2], [i64; 2])> = Vec::new();

    for (j, poly) in cell_polys.iter().enumerate() {
        if poly.len() < 3 {
            continue;
        }
        let mut ring: Vec<[i64; 2]> = Vec::new();
        for i in 0..poly.len() {
            let p0 = poly[i];
            let p1 = poly[(i + 1) % poly.len()];
            let q0 = quant_km(p0);
            let q1 = quant_km(p1);
            if q0 == q1 {
                continue;
            }
            let (canon, rev) = if q0 <= q1 { ((q0, q1), false) } else { ((q1, q0), true) };
            let chain = if let Some(existing) = edge_cache.get(&canon) {
                existing.clone()
            } else {
                let g0 = from_km(p0);
                let g1 = from_km(p1);
                let (ga, gb) = if !rev { (g0, g1) } else { (g1, g0) };
                let e_seed = hash_mix(base_hash ^ ((canon.0[0] as u64).wrapping_mul(31) ^ (canon.1[1] as u64).wrapping_mul(131)));
                let len_g = ((gb[0] - ga[0]) as f64).hypot((gb[1] - ga[1]) as f64);
                let amp = len_g * CUT_BEND;
                let cand = displace_segment_grid_safe(ga, gb, CUT_DETAIL_LEVELS, amp, e_seed, &all_displaced_segs);
                for w in cand.windows(2) {
                    all_displaced_segs.push((w[0], w[1]));
                }
                edge_cache.insert(canon, cand.clone());
                cand
            };
            if rev {
                for &pt in chain.iter().rev().take(chain.len().saturating_sub(1)) {
                    if ring.last() != Some(&pt) {
                        ring.push(pt);
                    }
                }
            } else {
                for &pt in chain.iter().take(chain.len().saturating_sub(1)) {
                    if ring.last() != Some(&pt) {
                        ring.push(pt);
                    }
                }
            }
        }
        while ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
        if ring.len() >= 3 {
            let sg = from_km(seeds[j]);
            cut_parts.push(CutPart {
                id: j as u16,
                rings: vec![ring],
                area_km2: cell_area[j].max(1.0),
                center_grid: [sg[0] as f64, sg[1] as f64],
            });
        }
    }

    let pieces = split_polygon_by_parts(outer_rings, &cut_parts, 0.0, min_km2.min(500.0), outer_splits)?;
    if pieces.len() <= 1 {
        return Ok(vec![(outer_rings.to_vec(), crate::bake::split_poly::rings_area_km2(outer_rings), rings_centroid_lonlat(outer_rings))]);
    }
    Ok(pieces.into_iter().map(|p| (p.rings, p.area_km2, p.centroid_lonlat)).collect())
}

fn clip_poly_halfplane(poly: &[[f64; 2]], nx: f64, ny: f64, rhs: f64) -> Vec<[f64; 2]> {
    if poly.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(poly.len() + 1);
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let da = nx * a[0] + ny * a[1] - rhs;
        let db = nx * b[0] + ny * b[1] - rhs;
        let a_in = da <= 1e-9;
        let b_in = db <= 1e-9;
        if a_in && b_in {
            out.push(b);
        } else if a_in && !b_in {
            let t = da / (da - db);
            out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
        } else if !a_in && b_in {
            let t = da / (da - db);
            out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
            out.push(b);
        }
    }
    out
}

fn displace_segment_grid(a: [i64; 2], b: [i64; 2], levels: usize, init_amp: f64, seed: u64) -> Vec<[i64; 2]> {
    displace_segment_grid_safe(a, b, levels, init_amp, seed, &[])
}

fn displace_segment_grid_safe(
    a: [i64; 2],
    b: [i64; 2],
    levels: usize,
    init_amp: f64,
    mut seed: u64,
    avoid_segs: &[([i64; 2], [i64; 2])],
) -> Vec<[i64; 2]> {
    let mut pts = vec![a, b];
    let mut amp = init_amp;
    for _lvl in 0..levels {
        let mut next = Vec::with_capacity(pts.len() * 2);
        for i in 0..(pts.len() - 1) {
            let p0 = pts[i];
            let p1 = pts[i + 1];
            next.push(p0);
            let dx = (p1[0] - p0[0]) as f64;
            let dy = (p1[1] - p0[1]) as f64;
            let len = dx.hypot(dy);
            if len < 50.0 {
                continue;
            }
            seed = hash_mix(seed);
            let u = (seed as f64 / u64::MAX as f64) * 2.0 - 1.0;
            let mx = 0.5 * (p0[0] + p1[0]) as f64;
            let my = 0.5 * (p0[1] + p1[1]) as f64;
            let nx = -dy / len;
            let ny = dx / len;
            let cand = [(mx + nx * u * amp).round() as i64, (my + ny * u * amp).round() as i64];
            let straight = [mx.round() as i64, my.round() as i64];
            let ok = cand != p0
                && cand != p1
                && !avoid_segs
                    .iter()
                    .any(|&(s0, s1)| segs_intersect_strict_i(p0, cand, s0, s1) || segs_intersect_strict_i(cand, p1, s0, s1));
            if ok {
                next.push(cand);
            } else if straight != p0 && straight != p1 {
                next.push(straight);
            }
        }
        next.push(*pts.last().unwrap());
        pts = next;
        amp *= 0.52;
    }
    pts
}

fn extract_mesh_subset_rings(coords: &[[i64; 2]], tris: &[[u32; 3]], tri_neighbors: &[[u32; 3]], subset: &[usize]) -> Vec<Vec<[i64; 2]>> {
    let mut in_sub = vec![false; tris.len()];
    for &t in subset {
        in_sub[t] = true;
    }
    let mut out_map: HashMap<u32, Vec<u32>> = HashMap::new();
    for &t in subset {
        for k in 0..3 {
            let nb = tri_neighbors[t][k];
            if nb == u32::MAX || !in_sub[nb as usize] {
                out_map.entry(tris[t][k]).or_default().push(tris[t][(k + 1) % 3]);
            }
        }
    }
    let mut used_edges: HashMap<(u32, u32), bool> = HashMap::new();
    let mut rings = Vec::new();
    let mut starts: Vec<(u32, u32)> = Vec::new();
    for (&u, vs) in &out_map {
        for &v in vs {
            starts.push((u, v));
        }
    }
    starts.sort_unstable();
    let max_steps = starts.len();
    for (su, sv) in starts {
        if used_edges.contains_key(&(su, sv)) {
            continue;
        }
        used_edges.insert((su, sv), true);
        let mut ring = vec![coords[su as usize]];
        let mut cur = sv;
        let mut closed = false;
        for _ in 0..=max_steps {
            if cur == su {
                closed = true;
                break;
            }
            ring.push(coords[cur as usize]);
            let Some(next) = out_map.get(&cur).and_then(|vs| vs.iter().copied().find(|&nv| !used_edges.contains_key(&(cur, nv)))) else {
                break;
            };
            used_edges.insert((cur, next), true);
            cur = next;
        }
        if closed && ring.len() >= 3 {
            rings.push(ring);
        }
    }
    rings
}

fn finalize_named_outputs(base_id: &str, base_name: &str, base_tr: Option<&str>, mut parts: Vec<RawPart>) -> Vec<SplitOutput> {
    // Sort deterministically north-to-south, west-to-east for input-order-independent IDs.
    parts.sort_by(|a, b| {
        let la = (-(a.2[1] * 10.0).round()) as i64;
        let lb = (-(b.2[1] * 10.0).round()) as i64;
        let xa = (a.2[0] * 10.0).round() as i64;
        let xb = (b.2[0] * 10.0).round() as i64;
        la.cmp(&lb).then_with(|| xa.cmp(&xb))
    });
    let coords: Vec<[f64; 2]> = parts.iter().map(|p| p.2).collect();
    let labels = assign_compass_labels(&coords);
    let tr_base = base_tr.unwrap_or(base_name);
    parts
        .into_iter()
        .enumerate()
        .map(|(i, (rings, area_km2, _c))| {
            let (en, tr) = labels[i];
            SplitOutput {
                id: format!("{base_id}-{}", i + 1),
                name: format!("{base_name} ({en})"),
                native_name: format!("{base_name} ({en})"),
                name_tr: Some(format!("{tr_base} ({tr})")),
                tr_trusted: true,
                area_km2,
                rings,
            }
        })
        .collect()
}

/// Assigns concise, unique English & Turkish compass labels to a list of `(lon, lat)` centroids.
pub fn assign_compass_labels(coords: &[[f64; 2]]) -> Vec<(&'static str, &'static str)> {
    let n = coords.len();
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![("Central", "Merkez")];
    }
    let avg_lon = coords.iter().map(|c| c[0]).sum::<f64>() / n as f64;
    let avg_lat = coords.iter().map(|c| c[1]).sum::<f64>() / n as f64;
    let cos_lat = avg_lat.to_radians().cos().max(0.1);
    let rel: Vec<[f64; 2]> = coords.iter().map(|c| [(c[0] - avg_lon) * cos_lat, c[1] - avg_lat]).collect();

    if n == 2 {
        let dx = (rel[0][0] - rel[1][0]).abs();
        let dy = (rel[0][1] - rel[1][1]).abs();
        return if dy >= dx {
            if rel[0][1] >= rel[1][1] {
                vec![("North", "Kuzey"), ("South", "Güney")]
            } else {
                vec![("South", "Güney"), ("North", "Kuzey")]
            }
        } else if rel[0][0] >= rel[1][0] {
            vec![("East", "Doğu"), ("West", "Batı")]
        } else {
            vec![("West", "Batı"), ("East", "Doğu")]
        };
    }

    use std::f64::consts::FRAC_1_SQRT_2 as D;
    const DIRS: &[(&str, &str, f64, f64)] = &[
        ("North", "Kuzey", 0.0, 1.0),
        ("South", "Güney", 0.0, -1.0),
        ("East", "Doğu", 1.0, 0.0),
        ("West", "Batı", -1.0, 0.0),
        ("Northeast", "Kuzeydoğu", D, D),
        ("Northwest", "Kuzeybatı", -D, D),
        ("Southeast", "Güneydoğu", D, -D),
        ("Southwest", "Güneybatı", -D, -D),
        ("Central", "Merkez", 0.0, 0.0),
    ];
    let mut out = vec![("Central", "Merkez"); n];
    let mut used_dir = vec![false; DIRS.len()];
    let mut used_pt = vec![false; n];
    let assign_count = n.min(DIRS.len());

    // Greedily pick best (point, direction) alignment; reserve Central for the point closest to average.
    for _ in 0..assign_count {
        let mut best: Option<(f64, usize, usize)> = None;
        for (pi, &r) in rel.iter().enumerate() {
            if used_pt[pi] {
                continue;
            }
            let len = r[0].hypot(r[1]);
            for (di, &(_, _, dx, dy)) in DIRS.iter().enumerate() {
                if used_dir[di] {
                    continue;
                }
                let score = if dx == 0.0 && dy == 0.0 {
                    // Central prefers the smallest radius.
                    1.0 - (len / (rel.iter().map(|v| v[0].hypot(v[1])).fold(1e-6_f64, f64::max)))
                } else if len > 1e-6 {
                    (r[0] * dx + r[1] * dy) / len
                } else {
                    -1.0
                };
                if best.is_none_or(|(bs, _, _)| score > bs) {
                    best = Some((score, pi, di));
                }
            }
        }
        if let Some((_, pi, di)) = best {
            used_pt[pi] = true;
            used_dir[di] = true;
            out[pi] = (DIRS[di].0, DIRS[di].1);
        }
    }
    // Any excess points beyond 9 fall back to their nearest compass vector.
    for pi in 0..n {
        if used_pt[pi] {
            continue;
        }
        let r = rel[pi];
        let len = r[0].hypot(r[1]).max(1e-6);
        let di = (0..8)
            .max_by(|&a, &b| {
                let da = (r[0] * DIRS[a].2 + r[1] * DIRS[a].3) / len;
                let db = (r[0] * DIRS[b].2 + r[1] * DIRS[b].3) / len;
                da.total_cmp(&db)
            })
            .unwrap();
        out[pi] = (DIRS[di].0, DIRS[di].1);
    }
    let _ = (dequantize, x_to_lon, lon_to_x);
    out
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn hash_mix(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voronoi_splits_large_rectangle_deterministically_with_non_straight_cut() {
        // Big rectangle spanning ~1000 km x 600 km near equator.
        let x0 = (lon_to_x(10.0) * GRID_SCALE).round() as i64;
        let x1 = (lon_to_x(19.0) * GRID_SCALE).round() as i64;
        let y0 = (lat_to_y(0.0) * GRID_SCALE).round() as i64;
        let y1 = (lat_to_y(5.5) * GRID_SCALE).round() as i64;
        let outer = vec![vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]];
        let orig_a = crate::bake::split_poly::rings_area_km2(&outer);
        assert!(orig_a > 500_000.0);

        let mut s1 = OuterSplits::new();
        let p1 = split_province_voronoi(&outer, "XX-BIG", "Bigland", Some("Büyükel"), orig_a, 2_000.0, 200_000.0, None, &mut s1).unwrap();
        let mut s2 = OuterSplits::new();
        let p2 = split_province_voronoi(&outer, "XX-BIG", "Bigland", Some("Büyükel"), orig_a, 2_000.0, 200_000.0, None, &mut s2).unwrap();

        assert_eq!(p1.len(), 4);
        assert_eq!(p1.len(), p2.len());
        for (a, b) in p1.iter().zip(&p2) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.name, b.name);
            assert_eq!(a.name_tr, b.name_tr);
            assert!(a.area_km2 > 100_000.0 && a.area_km2 < 210_000.0, "unbalanced part: {}", a.area_km2);
        }
        let sum_a: f64 = p1.iter().map(|p| p.area_km2).sum();
        assert!((sum_a - orig_a).abs() < 100.0, "sum={sum_a} orig={orig_a}");
    }
}
