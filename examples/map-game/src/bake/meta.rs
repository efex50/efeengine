//! Province metadata (bounds, km² area, center inside largest part) and DSATUR country colouring.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

use crate::bake::geom::{point_in_tri_f64, point_to_seg_dist_sq, tri_cross_f64};
use crate::bake::proj::world_area_to_km2_at_y;
use crate::map::Lod;

/// Geometric metadata derived from the finest LOD for one province.
#[derive(Debug, Clone, Copy)]
pub struct ProvinceMetrics {
    pub center: [f32; 2],
    pub bounds: [f32; 4],
    pub area_km2: f32,
}

/// Computes bounds, Mercator-corrected `area_km2`, and an interior pole-of-inaccessibility `center`
/// inside the province's largest connected part.
pub fn compute_province_metrics(lod: &Lod, range: [u32; 2]) -> ProvinceMetrics {
    let start = range[0] as usize;
    let end = range[1] as usize;
    if start >= end {
        return ProvinceMetrics { center: [0.0, 0.0], bounds: [0.0; 4], area_km2: 0.0 };
    }

    let n_tris = (end - start) / 3;
    let mut tris: Vec<[[f64; 2]; 3]> = Vec::with_capacity(n_tris);
    let mut areas: Vec<f64> = Vec::with_capacity(n_tris);
    let mut tri_keys: Vec<[u32; 3]> = Vec::with_capacity(n_tris);
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut total_area_km2 = 0.0_f64;

    for i in 0..n_tris {
        let i0 = lod.indices[start + i * 3];
        let i1 = lod.indices[start + i * 3 + 1];
        let i2 = lod.indices[start + i * 3 + 2];
        let p = [
            [lod.positions[i0 as usize][0] as f64, lod.positions[i0 as usize][1] as f64],
            [lod.positions[i1 as usize][0] as f64, lod.positions[i1 as usize][1] as f64],
            [lod.positions[i2 as usize][0] as f64, lod.positions[i2 as usize][1] as f64],
        ];
        for pt in p {
            bounds[0] = bounds[0].min(pt[0]);
            bounds[1] = bounds[1].min(pt[1]);
            bounds[2] = bounds[2].max(pt[0]);
            bounds[3] = bounds[3].max(pt[1]);
        }
        let area = 0.5 * tri_cross_f64(p[0], p[1], p[2]).abs();
        let cy = (p[0][1] + p[1][1] + p[2][1]) / 3.0;
        total_area_km2 += world_area_to_km2_at_y(area, cy);
        tris.push(p);
        areas.push(area);
        tri_keys.push([i0, i1, i2]);
    }

    // Group triangles into edge-adjacent connected components and keep the largest by area.
    let mut edge_map: HashMap<(u32, u32), Vec<usize>> = HashMap::with_capacity(n_tris * 2);
    for (ti, tk) in tri_keys.iter().enumerate() {
        for e in 0..3 {
            let (u, v) = (tk[e], tk[(e + 1) % 3]);
            let key = if u < v { (u, v) } else { (v, u) };
            edge_map.entry(key).or_default().push(ti);
        }
    }
    let mut seen = vec![false; n_tris];
    let mut best_comp: Vec<usize> = Vec::new();
    let mut best_comp_area = -1.0_f64;
    for s in 0..n_tris {
        if seen[s] {
            continue;
        }
        let mut comp = Vec::new();
        let mut q = VecDeque::new();
        seen[s] = true;
        q.push_back(s);
        let mut comp_area = 0.0;
        while let Some(t) = q.pop_front() {
            comp.push(t);
            comp_area += areas[t];
            let tk = tri_keys[t];
            for e in 0..3 {
                let (u, v) = (tk[e], tk[(e + 1) % 3]);
                let key = if u < v { (u, v) } else { (v, u) };
                for &nb in &edge_map[&key] {
                    if !seen[nb] {
                        seen[nb] = true;
                        q.push_back(nb);
                    }
                }
            }
        }
        if comp_area > best_comp_area {
            best_comp_area = comp_area;
            best_comp = comp;
        }
    }

    // Extract boundary segments of the largest component and compute a pole of inaccessibility.
    let in_best: HashSet<usize> = best_comp.iter().copied().collect();
    let mut boundary: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let mut cbb = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut largest_tri = best_comp[0];
    let mut cx_sum = 0.0;
    let mut cy_sum = 0.0;
    for &t in &best_comp {
        if areas[t] > areas[largest_tri] {
            largest_tri = t;
        }
        let p = tris[t];
        cx_sum += areas[t] * (p[0][0] + p[1][0] + p[2][0]) / 3.0;
        cy_sum += areas[t] * (p[0][1] + p[1][1] + p[2][1]) / 3.0;
        for pt in p {
            cbb[0] = cbb[0].min(pt[0]);
            cbb[1] = cbb[1].min(pt[1]);
            cbb[2] = cbb[2].max(pt[0]);
            cbb[3] = cbb[3].max(pt[1]);
        }
        let tk = tri_keys[t];
        for e in 0..3 {
            let (u, v) = (tk[e], tk[(e + 1) % 3]);
            let key = if u < v { (u, v) } else { (v, u) };
            let interior = edge_map[&key].iter().any(|&nb| nb != t && in_best.contains(&nb));
            if !interior {
                boundary.push((p[e], p[(e + 1) % 3]));
            }
        }
    }

    let comp_tris: Vec<[[f64; 2]; 3]> = best_comp.iter().map(|&t| tris[t]).collect();
    let signed_dist = |q: [f64; 2]| -> f64 {
        let mut min_sq = f64::INFINITY;
        for &(a, b) in &boundary {
            let d = point_to_seg_dist_sq(q, a, b);
            if d < min_sq {
                min_sq = d;
            }
        }
        let inside = comp_tris.iter().any(|t| point_in_tri_f64(q, t[0], t[1], t[2]));
        let d = min_sq.sqrt();
        if inside { d } else { -d }
    };

    // Always seed with the largest triangle's centroid (guaranteed inside).
    let lt = tris[largest_tri];
    let mut best_p = [(lt[0][0] + lt[1][0] + lt[2][0]) / 3.0, (lt[0][1] + lt[1][1] + lt[2][1]) / 3.0];
    let mut best_d = signed_dist(best_p);
    if best_comp_area > 0.0 {
        let avg = [cx_sum / best_comp_area, cy_sum / best_comp_area];
        let ad = signed_dist(avg);
        if ad > best_d {
            best_d = ad;
            best_p = avg;
        }
    }

    // Refine with a bounded polylabel quadtree only when the component is non-trivial.
    let w = cbb[2] - cbb[0];
    let h = cbb[3] - cbb[1];
    let cell_size = w.min(h);
    let precision = (cell_size * 0.02).max(0.005);
    if cell_size > 0.0 && boundary.len() <= 2000 {
        #[derive(Clone, Copy)]
        struct Cell {
            x: f64,
            y: f64,
            h: f64,
            max_d: f64,
        }
        impl PartialEq for Cell {
            fn eq(&self, other: &Self) -> bool {
                self.max_d.to_bits() == other.max_d.to_bits()
            }
        }
        impl Eq for Cell {}
        impl PartialOrd for Cell {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for Cell {
            fn cmp(&self, other: &Self) -> Ordering {
                self.max_d.total_cmp(&other.max_d)
            }
        }

        let mut heap: BinaryHeap<Cell> = BinaryHeap::new();
        let half = cell_size * 0.5;
        let sqrt2 = std::f64::consts::SQRT_2;
        let mut x = cbb[0];
        while x < cbb[2] {
            let mut y = cbb[1];
            while y < cbb[3] {
                let d = signed_dist([x + half, y + half]);
                if d > best_d {
                    best_d = d;
                    best_p = [x + half, y + half];
                }
                heap.push(Cell { x: x + half, y: y + half, h: half, max_d: d + half * sqrt2 });
                y += cell_size;
            }
            x += cell_size;
        }
        let mut probes = 0usize;
        while let Some(c) = heap.pop() {
            if c.max_d - best_d <= precision || probes >= 180 {
                break;
            }
            let nh = c.h * 0.5;
            for (ox, oy) in [(-nh, -nh), (nh, -nh), (-nh, nh), (nh, nh)] {
                let pt = [c.x + ox, c.y + oy];
                let d = signed_dist(pt);
                probes += 1;
                if d > best_d {
                    best_d = d;
                    best_p = pt;
                }
                let max_d = d + nh * sqrt2;
                if max_d - best_d > precision {
                    heap.push(Cell { x: pt[0], y: pt[1], h: nh, max_d });
                }
            }
        }
    }

    ProvinceMetrics {
        center: [best_p[0] as f32, best_p[1] as f32],
        bounds: [bounds[0] as f32, bounds[1] as f32, bounds[2] as f32, bounds[3] as f32],
        area_km2: total_area_km2 as f32,
    }
}

/// Deterministic DSATUR-style colouring: honours fixed colours and maximizes perceptual distance to neighbours.
pub fn assign_country_colors(
    codes: &[String],
    adj: &[Vec<usize>],
    fixed: &std::collections::BTreeMap<String, [u8; 3]>,
    palette: &[[u8; 3]],
) -> Vec<[u8; 3]> {
    let n = codes.len();
    let mut colors: Vec<Option<[u8; 3]>> = codes.iter().map(|c| fixed.get(c).copied()).collect();

    for _ in 0..n {
        // Pick uncoloured node with the most coloured neighbours (saturation), then highest degree, then code order.
        let mut pick: Option<(usize, usize, usize)> = None;
        for i in 0..n {
            if colors[i].is_some() {
                continue;
            }
            let sat = adj[i].iter().filter(|&&nb| colors[nb].is_some()).count();
            let deg = adj[i].len();
            let cand = (sat, deg, i);
            if pick.is_none_or(|p| (cand.0, cand.1, std::cmp::Reverse(cand.2)) > (p.0, p.1, std::cmp::Reverse(p.2))) {
                pick = Some(cand);
            }
        }
        let Some((_, _, idx)) = pick else { break };
        let nb_colors: Vec<[u8; 3]> = adj[idx].iter().filter_map(|&nb| colors[nb]).collect();
        // Deterministic rotation over the palette per country code keeps non-adjacent countries varied.
        let offset = fnv_hash(&codes[idx]) as usize % palette.len();
        let mut best_c = palette[offset];
        let mut best_score = -1.0_f64;
        for step in 0..palette.len() {
            let cand = palette[(offset + step) % palette.len()];
            let score =
                if nb_colors.is_empty() { 1000.0 } else { nb_colors.iter().map(|&nc| rgb_dist(cand, nc)).fold(f64::INFINITY, f64::min) };
            if score > best_score + 1e-6 {
                best_score = score;
                best_c = cand;
            }
        }
        colors[idx] = Some(best_c);
    }

    colors.into_iter().map(|c| c.unwrap_or(palette[0])).collect()
}

/// Redmean perceptual sRGB distance (cheap and good enough for map differentiation).
fn rgb_dist(a: [u8; 3], b: [u8; 3]) -> f64 {
    let r_mean = (a[0] as f64 + b[0] as f64) * 0.5;
    let dr = a[0] as f64 - b[0] as f64;
    let dg = a[1] as f64 - b[1] as f64;
    let db = a[2] as f64 - b[2] as f64;
    ((2.0 + r_mean / 256.0) * dr * dr + 4.0 * dg * dg + (2.0 + (255.0 - r_mean) / 256.0) * db * db).sqrt()
}

fn fnv_hash(s: &str) -> u32 {
    let mut h = 0x811c_9dc5_u32;
    for b in s.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn country_colors_separate_neighbours_and_keep_fixed() {
        let codes = vec!["AA".into(), "BB".into(), "CC".into(), "DD".into()];
        let adj = vec![vec![1, 2], vec![0, 2, 3], vec![0, 1], vec![1]];
        let mut fixed = BTreeMap::new();
        fixed.insert("AA".into(), [180, 50, 50]);
        let palette = vec![[180, 50, 50], [80, 160, 90], [70, 110, 190], [210, 190, 110]];
        let out = assign_country_colors(&codes, &adj, &fixed, &palette);
        assert_eq!(out[0], [180, 50, 50]);
        for (i, nbs) in adj.iter().enumerate() {
            for &nb in nbs {
                assert_ne!(out[i], out[nb], "adjacent countries {i} and {nb} share colour");
            }
        }
    }
}
