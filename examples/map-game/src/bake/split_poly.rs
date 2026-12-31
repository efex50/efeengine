//! Exact local planar polygon splitter using `i128` grid noding and `spade` CDT.
//! Preserves the outer province boundary edges verbatim (recording any inserted split
//! points in [`OuterSplits`] so adjacent provinces receive matching vertices).

use std::collections::{BTreeMap, HashMap, VecDeque};

use crate::bake::geom::{GRID_SCALE, dequantize, orient2d_i, signed_area2_i};
use crate::bake::proj::{signed_grid_ring_area_km2, world_area_to_km2_at_y, x_to_lon, y_to_lat};
use crate::bake::split_node::{SplitSeg, build_local_cdt, canon_edge, dedup_split_segs, node_split_segs, simplify_inner_segs, xor_u16};

pub use crate::bake::split_node::{EdgeKey, OuterSplits};

/// One resulting sub-province from either ADM2 or Voronoi splitting.
#[derive(Debug, Clone)]
pub struct SplitOutput {
    pub id: String,
    pub name: String,
    pub native_name: String,
    pub name_tr: Option<String>,
    pub tr_trusted: bool,
    pub area_km2: f64,
    pub rings: Vec<Vec<[i64; 2]>>,
}

/// One candidate internal region (ADM2 group or Voronoi cell) used to split a province.
#[derive(Debug, Clone)]
pub struct CutPart {
    pub id: u16,
    pub rings: Vec<Vec<[i64; 2]>>,
    pub area_km2: f64,
    pub center_grid: [f64; 2],
}

/// One resulting sub-province extracted from splitting the outer polygon.
#[derive(Debug, Clone)]
pub struct SplitPiece {
    pub cut_id: u16,
    pub rings: Vec<Vec<[i64; 2]>>,
    pub area_km2: f64,
    pub centroid_lonlat: [f64; 2],
}

/// Simple triangulation of a province's outer rings (used by Voronoi splitting).
#[derive(Debug, Clone)]
pub struct OuterMesh {
    pub vertices: Vec<[i64; 2]>,
    pub tris: Vec<[u32; 3]>,
    pub tri_neighbors: Vec<[u32; 3]>,
    pub tri_areas_km2: Vec<f64>,
    pub tri_centers_grid: Vec<[f64; 2]>,
}

pub fn triangulate_outer_rings(outer_rings: &[Vec<[i64; 2]>]) -> Result<OuterMesh, String> {
    let mut segs: Vec<SplitSeg> = Vec::new();
    for ring in outer_rings {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let a = ring[i];
            let b = ring[(i + 1) % n];
            if a == b {
                continue;
            }
            let (u, v) = canon_edge(a, b);
            segs.push(SplitSeg { a: u, b: v, outer_parity: true, orig_outer: Some((u, v)), inner_ids: Vec::new() });
        }
    }
    let mut segs = dedup_split_segs(segs);
    let mut dummy_splits = OuterSplits::new();
    node_split_segs(&mut segs, &mut dummy_splits, 6);

    let (coords, tri_verts, tri_neighbors, tri_is_constrained, edge_map) = build_local_cdt(&segs)?;
    let n_tris = tri_verts.len();
    let mut active: Vec<Option<bool>> = vec![None; n_tris];
    let mut q: VecDeque<usize> = VecDeque::new();
    for t in 0..n_tris {
        for k in 0..3 {
            if tri_neighbors[t][k] == u32::MAX {
                let mut inside = false;
                if tri_is_constrained[t][k] {
                    let u = tri_verts[t][k];
                    let v = tri_verts[t][(k + 1) % 3];
                    let key = if u < v { (u, v) } else { (v, u) };
                    if let Some(s) = edge_map.get(&key) {
                        inside ^= s.outer_parity;
                    }
                }
                if active[t].is_none() {
                    active[t] = Some(inside);
                    q.push_back(t);
                }
                break;
            }
        }
    }
    while let Some(t) = q.pop_front() {
        let cur = active[t].unwrap_or(false);
        for k in 0..3 {
            let nb = tri_neighbors[t][k];
            if nb == u32::MAX {
                continue;
            }
            let mut next = cur;
            if tri_is_constrained[t][k] {
                let u = tri_verts[t][k];
                let v = tri_verts[t][(k + 1) % 3];
                let key = if u < v { (u, v) } else { (v, u) };
                if let Some(s) = edge_map.get(&key) {
                    next ^= s.outer_parity;
                }
            }
            if active[nb as usize].is_none() {
                active[nb as usize] = Some(next);
                q.push_back(nb as usize);
            }
        }
    }

    let mut old_to_new = vec![u32::MAX; n_tris];
    let mut tris = Vec::new();
    let mut tri_areas_km2 = Vec::new();
    let mut tri_centers_grid = Vec::new();
    for t in 0..n_tris {
        if active[t] != Some(true) {
            continue;
        }
        let mut tv = tri_verts[t];
        if orient2d_i(coords[tv[0] as usize], coords[tv[1] as usize], coords[tv[2] as usize]) < 0 {
            tv.swap(1, 2);
        }
        let a = dequantize(coords[tv[0] as usize]);
        let b = dequantize(coords[tv[1] as usize]);
        let c = dequantize(coords[tv[2] as usize]);
        let w_area = 0.5 * ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
        let cy = (a[1] + b[1] + c[1]) / 3.0;
        let km2 = world_area_to_km2_at_y(w_area, cy);
        let cgrid = [
            (coords[tv[0] as usize][0] as f64 + coords[tv[1] as usize][0] as f64 + coords[tv[2] as usize][0] as f64) / 3.0,
            (coords[tv[0] as usize][1] as f64 + coords[tv[1] as usize][1] as f64 + coords[tv[2] as usize][1] as f64) / 3.0,
        ];
        old_to_new[t] = tris.len() as u32;
        tris.push(tv);
        tri_areas_km2.push(km2);
        tri_centers_grid.push(cgrid);
    }
    let mut out_nbs = vec![[u32::MAX; 3]; tris.len()];
    for (old_t, &new_t) in old_to_new.iter().enumerate() {
        if new_t == u32::MAX {
            continue;
        }
        for k in 0..3 {
            let nb = tri_neighbors[old_t][k];
            if nb != u32::MAX {
                out_nbs[new_t as usize][k] = old_to_new[nb as usize];
            }
        }
    }
    Ok(OuterMesh { vertices: coords, tris, tri_neighbors: out_nbs, tri_areas_km2, tri_centers_grid })
}

/// Splits `outer_rings` using `cut_parts`, preserving the exact outer boundary and recording
/// split points inserted on outer edges in `outer_splits`.
///
/// - `simplify_tol_world`: Douglas-Peucker tolerance applied to deduplicated internal chains
///   before noding (`0.0` disables simplification).
/// - `sliver_min_km2`: disconnected land slivers (touching another part inside the province)
///   smaller than this are absorbed into their longest-shared-border neighbour.
pub fn split_polygon_by_parts(
    outer_rings: &[Vec<[i64; 2]>],
    cut_parts: &[CutPart],
    simplify_tol_world: f64,
    sliver_min_km2: f64,
    outer_splits: &mut OuterSplits,
) -> Result<Vec<SplitPiece>, String> {
    if cut_parts.is_empty() {
        return Ok(Vec::new());
    }
    if cut_parts.len() == 1 {
        let area_km2 = rings_area_km2(outer_rings);
        let c = rings_centroid_lonlat(outer_rings);
        return Ok(vec![SplitPiece { cut_id: cut_parts[0].id, rings: outer_rings.to_vec(), area_km2, centroid_lonlat: c }]);
    }

    // Gather outer bounding box for fast rejection of far-away inner segments.
    let mut outer_bb = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    let mut outer_segs: Vec<SplitSeg> = Vec::new();
    for ring in outer_rings {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let a = ring[i];
            let b = ring[(i + 1) % n];
            outer_bb[0] = outer_bb[0].min(a[0]);
            outer_bb[1] = outer_bb[1].min(a[1]);
            outer_bb[2] = outer_bb[2].max(a[0]);
            outer_bb[3] = outer_bb[3].max(a[1]);
            if a == b {
                continue;
            }
            let (u, v) = canon_edge(a, b);
            outer_segs.push(SplitSeg { a: u, b: v, outer_parity: true, orig_outer: Some((u, v)), inner_ids: Vec::new() });
        }
    }
    outer_segs = dedup_split_segs(outer_segs);
    if outer_segs.is_empty() {
        return Ok(Vec::new());
    }

    // Gather and deduplicate inner segments (internal edges inside one CutPart cancel automatically!).
    let mut inner_segs: Vec<SplitSeg> = Vec::new();
    for part in cut_parts {
        for ring in &part.rings {
            let n = ring.len();
            if n < 3 {
                continue;
            }
            for i in 0..n {
                let a = ring[i];
                let b = ring[(i + 1) % n];
                if a == b {
                    continue;
                }
                let (u, v) = canon_edge(a, b);
                inner_segs.push(SplitSeg { a: u, b: v, outer_parity: false, orig_outer: None, inner_ids: vec![part.id] });
            }
        }
    }
    inner_segs = dedup_split_segs(inner_segs);
    if simplify_tol_world > 0.0 && inner_segs.len() > 64 {
        inner_segs = simplify_inner_segs(inner_segs, simplify_tol_world);
    }

    let mut all_segs = Vec::with_capacity(outer_segs.len() + inner_segs.len());
    all_segs.extend(outer_segs);
    all_segs.extend(inner_segs);
    let mut segs = dedup_split_segs(all_segs);

    // Track original outer segment vertices and node all intersections without moving outer endpoints.
    node_split_segs(&mut segs, outer_splits, 8);

    // Build local CDT.
    let (coords, tri_verts, tri_neighbors, tri_is_constrained, edge_map) = build_local_cdt(&segs)?;
    let n_tris = tri_verts.len();

    // Even-odd parity flood-fill for outer flag + sorted active inner CutPart set.
    let mut active: Vec<Option<(bool, Vec<u16>)>> = vec![None; n_tris];
    let mut q: VecDeque<usize> = VecDeque::new();
    for t in 0..n_tris {
        for k in 0..3 {
            if tri_neighbors[t][k] == u32::MAX {
                let mut outer_in = false;
                let mut inners = Vec::new();
                if tri_is_constrained[t][k] {
                    let u = tri_verts[t][k];
                    let v = tri_verts[t][(k + 1) % 3];
                    let key = if u < v { (u, v) } else { (v, u) };
                    if let Some(s) = edge_map.get(&key) {
                        outer_in ^= s.outer_parity;
                        xor_u16(&mut inners, &s.inner_ids);
                    }
                }
                if active[t].is_none() {
                    active[t] = Some((outer_in, inners));
                    q.push_back(t);
                }
                break;
            }
        }
    }
    while let Some(t) = q.pop_front() {
        let (cur_out, cur_in) = active[t].clone().unwrap_or((false, Vec::new()));
        for k in 0..3 {
            let nb = tri_neighbors[t][k];
            if nb == u32::MAX {
                continue;
            }
            let mut next_out = cur_out;
            let mut next_in = cur_in.clone();
            if tri_is_constrained[t][k] {
                let u = tri_verts[t][k];
                let v = tri_verts[t][(k + 1) % 3];
                let key = if u < v { (u, v) } else { (v, u) };
                if let Some(s) = edge_map.get(&key) {
                    next_out ^= s.outer_parity;
                    xor_u16(&mut next_in, &s.inner_ids);
                }
            }
            if active[nb as usize].is_none() {
                active[nb as usize] = Some((next_out, next_in));
                q.push_back(nb as usize);
            }
        }
    }

    // Assign owner CutPart id per interior triangle.
    let part_area_map: HashMap<u16, f64> = cut_parts.iter().map(|p| (p.id, p.area_km2)).collect();
    let mut owners: Vec<u16> = vec![u16::MAX; n_tris];
    let mut is_outer: Vec<bool> = vec![false; n_tris];
    let mut tri_areas: Vec<f64> = vec![0.0; n_tris];
    let mut tri_centers: Vec<[f64; 2]> = vec![[0.0; 2]; n_tris];
    let mut assigned_any = false;
    for t in 0..n_tris {
        let Some((outer_in, ref inners)) = active[t] else { continue };
        if !outer_in {
            continue;
        }
        is_outer[t] = true;
        let tv = tri_verts[t];
        let a = dequantize(coords[tv[0] as usize]);
        let b = dequantize(coords[tv[1] as usize]);
        let c = dequantize(coords[tv[2] as usize]);
        let w_area = 0.5 * ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
        let cy = (a[1] + b[1] + c[1]) / 3.0;
        tri_areas[t] = world_area_to_km2_at_y(w_area, cy);
        tri_centers[t] = [
            (coords[tv[0] as usize][0] as f64 + coords[tv[1] as usize][0] as f64 + coords[tv[2] as usize][0] as f64) / 3.0,
            (coords[tv[0] as usize][1] as f64 + coords[tv[1] as usize][1] as f64 + coords[tv[2] as usize][1] as f64) / 3.0,
        ];
        if inners.len() == 1 {
            owners[t] = inners[0];
            assigned_any = true;
        } else if inners.len() > 1 {
            let best = inners
                .iter()
                .copied()
                .min_by(|x, y| {
                    let ax = part_area_map.get(x).copied().unwrap_or(f64::MAX);
                    let ay = part_area_map.get(y).copied().unwrap_or(f64::MAX);
                    ax.total_cmp(&ay).then_with(|| x.cmp(y))
                })
                .unwrap();
            owners[t] = best;
            assigned_any = true;
        }
    }

    if !assigned_any {
        // Fallback: assign by nearest CutPart center.
        for t in 0..n_tris {
            if !is_outer[t] {
                continue;
            }
            let c = tri_centers[t];
            if let Some(best) = cut_parts.iter().min_by(|a, b| {
                let da = (a.center_grid[0] - c[0]).powi(2) + (a.center_grid[1] - c[1]).powi(2);
                let db = (b.center_grid[0] - c[0]).powi(2) + (b.center_grid[1] - c[1]).powi(2);
                da.total_cmp(&db).then_with(|| a.id.cmp(&b.id))
            }) {
                owners[t] = best.id;
            }
        }
    } else {
        fill_unassigned_tris(&coords, &tri_verts, &tri_neighbors, &is_outer, &tri_centers, &mut owners);
    }

    // Absorb tiny land slivers (connected components touching another part inside the province).
    if sliver_min_km2 > 0.0 {
        absorb_land_slivers(&coords, &tri_verts, &tri_neighbors, &is_outer, &tri_areas, &mut owners, sliver_min_km2);
    }

    // Extract clean CCW outer/hole boundary rings per surviving part id.
    let mut part_edges: BTreeMap<u16, Vec<(u32, u32)>> = BTreeMap::new();
    for t in 0..n_tris {
        if !is_outer[t] || owners[t] == u16::MAX {
            continue;
        }
        let me = owners[t];
        let mut tv = tri_verts[t];
        if orient2d_i(coords[tv[0] as usize], coords[tv[1] as usize], coords[tv[2] as usize]) < 0 {
            tv.swap(1, 2);
        }
        let orig_neighbors = tri_neighbors[t];
        let swapped = tv != tri_verts[t];
        for k in 0..3 {
            let u = tv[k];
            let v = tv[(k + 1) % 3];
            let nb_slot = if !swapped { k } else { [0, 2, 1][k] };
            let nb = orig_neighbors[nb_slot];
            let opp_owner = if nb == u32::MAX || !is_outer[nb as usize] { u16::MAX } else { owners[nb as usize] };
            if opp_owner != me {
                part_edges.entry(me).or_default().push((u, v));
            }
        }
    }

    let mut out = Vec::with_capacity(part_edges.len());
    for (cut_id, dir_edges) in part_edges {
        let rings = trace_directed_loops(&coords, &dir_edges);
        if rings.is_empty() {
            continue;
        }
        let area_km2 = rings_area_km2(&rings);
        let centroid_lonlat = rings_centroid_lonlat(&rings);
        out.push(SplitPiece { cut_id, rings, area_km2, centroid_lonlat });
    }
    Ok(out)
}

/// Recursively applies recorded `outer_splits` to every ring edge so neighbouring provinces
/// receive the exact same split vertices on shared borders.
pub fn apply_outer_splits(rings: &mut [Vec<[i64; 2]>], outer_splits: &OuterSplits) {
    if outer_splits.is_empty() {
        return;
    }
    for ring in rings.iter_mut() {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        let mut changed = false;
        for i in 0..n {
            if outer_splits.contains_key(&canon_edge(ring[i], ring[(i + 1) % n])) {
                changed = true;
                break;
            }
        }
        if !changed {
            continue;
        }
        let mut next = Vec::with_capacity(n + 8);
        for i in 0..n {
            let a = ring[i];
            let b = ring[(i + 1) % n];
            next.push(a);
            expand_edge(a, b, outer_splits, 0, &mut next);
        }
        *ring = next;
    }
}

fn expand_edge(a: [i64; 2], b: [i64; 2], splits: &OuterSplits, depth: usize, out: &mut Vec<[i64; 2]>) {
    if depth >= 8 || a == b {
        return;
    }
    let Some(raw_pts) = splits.get(&canon_edge(a, b)) else {
        return;
    };
    let dx = (b[0] - a[0]) as i128;
    let dy = (b[1] - a[1]) as i128;
    let max_proj = dx * dx + dy * dy;
    let mut pts: Vec<[i64; 2]> = raw_pts.iter().copied().filter(|&p| p != a && p != b).collect();
    if pts.is_empty() {
        return;
    }
    pts.sort_unstable_by_key(|&p| {
        let px = (p[0] - a[0]) as i128;
        let py = (p[1] - a[1]) as i128;
        (px * dx + py * dy, p[0], p[1])
    });
    pts.dedup();
    let mut prev = a;
    for p in pts {
        let px = (p[0] - a[0]) as i128;
        let py = (p[1] - a[1]) as i128;
        let dot = px * dx + py * dy;
        if dot <= 0 || dot >= max_proj || p == prev {
            continue;
        }
        expand_edge(prev, p, splits, depth + 1, out);
        out.push(p);
        prev = p;
    }
    expand_edge(prev, b, splits, depth + 1, out);
}

/// Computes positive true geodesic area (km²) of a set of integer grid rings using signed area.
pub fn rings_area_km2(rings: &[Vec<[i64; 2]>]) -> f64 {
    let sum: f64 = rings.iter().map(|r| signed_grid_ring_area_km2(r, GRID_SCALE)).sum();
    sum.abs()
}

/// Returns the `(lon, lat)` vertex average of the largest ring in `rings`.
pub fn rings_centroid_lonlat(rings: &[Vec<[i64; 2]>]) -> [f64; 2] {
    let Some(best) = rings.iter().max_by(|a, b| signed_area2_i(a).abs().cmp(&signed_area2_i(b).abs())) else {
        return [0.0, 0.0];
    };
    if best.is_empty() {
        return [0.0, 0.0];
    }
    let sx: f64 = best.iter().map(|p| p[0] as f64).sum();
    let sy: f64 = best.iter().map(|p| p[1] as f64).sum();
    let n = best.len() as f64;
    [x_to_lon(sx / n / GRID_SCALE), y_to_lat(sy / n / GRID_SCALE)]
}

fn fill_unassigned_tris(
    coords: &[[i64; 2]],
    tri_verts: &[[u32; 3]],
    tri_neighbors: &[[u32; 3]],
    is_outer: &[bool],
    tri_centers: &[[f64; 2]],
    owners: &mut [u16],
) {
    let n = owners.len();
    loop {
        let mut updates: Vec<(usize, u16)> = Vec::new();
        for t in 0..n {
            if !is_outer[t] || owners[t] != u16::MAX {
                continue;
            }
            let mut by_owner: BTreeMap<u16, f64> = BTreeMap::new();
            for k in 0..3 {
                let nb = tri_neighbors[t][k];
                if nb == u32::MAX || !is_outer[nb as usize] {
                    continue;
                }
                let o = owners[nb as usize];
                if o == u16::MAX {
                    continue;
                }
                let p0 = coords[tri_verts[t][k] as usize];
                let p1 = coords[tri_verts[t][(k + 1) % 3] as usize];
                let len = ((p1[0] - p0[0]) as f64).hypot((p1[1] - p0[1]) as f64);
                *by_owner.entry(o).or_insert(0.0) += len;
            }
            if let Some((best, _)) = by_owner.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0))) {
                updates.push((t, best));
            }
        }
        if updates.is_empty() {
            break;
        }
        for (t, o) in updates {
            owners[t] = o;
        }
    }

    // Isolated unassigned island components: assign to nearest assigned triangle inside the province.
    let assigned: Vec<(usize, u16)> = (0..n).filter(|&t| is_outer[t] && owners[t] != u16::MAX).map(|t| (t, owners[t])).collect();
    if assigned.is_empty() {
        return;
    }
    let mut seen = vec![false; n];
    for s in 0..n {
        if !is_outer[s] || owners[s] != u16::MAX || seen[s] {
            continue;
        }
        let mut comp = Vec::new();
        let mut q = VecDeque::new();
        seen[s] = true;
        q.push_back(s);
        let mut cx = 0.0;
        let mut cy = 0.0;
        while let Some(t) = q.pop_front() {
            comp.push(t);
            cx += tri_centers[t][0];
            cy += tri_centers[t][1];
            for &nb in &tri_neighbors[t] {
                if nb != u32::MAX && is_outer[nb as usize] && owners[nb as usize] == u16::MAX && !seen[nb as usize] {
                    seen[nb as usize] = true;
                    q.push_back(nb as usize);
                }
            }
        }
        let c = [cx / comp.len() as f64, cy / comp.len() as f64];
        let best_o = assigned
            .iter()
            .min_by(|(ta, oa), (tb, ob)| {
                let da = (tri_centers[*ta][0] - c[0]).powi(2) + (tri_centers[*ta][1] - c[1]).powi(2);
                let db = (tri_centers[*tb][0] - c[0]).powi(2) + (tri_centers[*tb][1] - c[1]).powi(2);
                da.total_cmp(&db).then_with(|| oa.cmp(ob))
            })
            .unwrap()
            .1;
        for t in comp {
            owners[t] = best_o;
        }
    }
}

fn absorb_land_slivers(
    coords: &[[i64; 2]],
    tri_verts: &[[u32; 3]],
    tri_neighbors: &[[u32; 3]],
    is_outer: &[bool],
    tri_areas: &[f64],
    owners: &mut [u16],
    sliver_min_km2: f64,
) {
    let n = owners.len();
    for _pass in 0..4 {
        let mut changed = false;
        // Find largest component area per owner so we never absorb an owner's main body.
        let mut seen = vec![false; n];
        type SliverComp = (u16, f64, Vec<usize>, BTreeMap<u16, f64>);
        let mut comps: Vec<SliverComp> = Vec::new();
        let mut max_comp_by_owner: HashMap<u16, f64> = HashMap::new();
        for s in 0..n {
            if !is_outer[s] || owners[s] == u16::MAX || seen[s] {
                continue;
            }
            let me = owners[s];
            let mut comp = Vec::new();
            let mut adj: BTreeMap<u16, f64> = BTreeMap::new();
            let mut area = 0.0;
            let mut q = VecDeque::new();
            seen[s] = true;
            q.push_back(s);
            while let Some(t) = q.pop_front() {
                comp.push(t);
                area += tri_areas[t];
                for k in 0..3 {
                    let nb = tri_neighbors[t][k];
                    if nb == u32::MAX || !is_outer[nb as usize] {
                        continue;
                    }
                    let o = owners[nb as usize];
                    if o == me {
                        if !seen[nb as usize] {
                            seen[nb as usize] = true;
                            q.push_back(nb as usize);
                        }
                    } else if o != u16::MAX {
                        let p0 = coords[tri_verts[t][k] as usize];
                        let p1 = coords[tri_verts[t][(k + 1) % 3] as usize];
                        let len = ((p1[0] - p0[0]) as f64).hypot((p1[1] - p0[1]) as f64);
                        *adj.entry(o).or_insert(0.0) += len;
                    }
                }
            }
            let entry = max_comp_by_owner.entry(me).or_insert(0.0);
            if area > *entry {
                *entry = area;
            }
            comps.push((me, area, comp, adj));
        }

        // Only absorb non-main components that touch another part inside this province and are tiny.
        comps.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        for (me, area, comp, adj) in comps {
            if adj.is_empty() || area >= sliver_min_km2 {
                continue;
            }
            if area >= max_comp_by_owner.get(&me).copied().unwrap_or(0.0) * 0.999 {
                continue;
            }
            if let Some((best_nb, _)) = adj.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0))) {
                for t in comp {
                    owners[t] = best_nb;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

fn trace_directed_loops(coords: &[[i64; 2]], dir_edges: &[(u32, u32)]) -> Vec<Vec<[i64; 2]>> {
    let mut out_map: HashMap<u32, Vec<usize>> = HashMap::new();
    for (ei, &(u, _)) in dir_edges.iter().enumerate() {
        out_map.entry(u).or_default().push(ei);
    }
    let mut used = vec![false; dir_edges.len()];
    let mut rings = Vec::new();
    for start_ei in 0..dir_edges.len() {
        if used[start_ei] {
            continue;
        }
        let (start_u, mut cur_v) = dir_edges[start_ei];
        used[start_ei] = true;
        let mut prev_u = start_u;
        let mut ring = vec![coords[start_u as usize]];
        let mut closed = false;
        for _ in 0..=dir_edges.len() {
            if cur_v == start_u {
                closed = true;
                break;
            }
            ring.push(coords[cur_v as usize]);
            let Some(cands) = out_map.get(&cur_v) else { break };
            let next_opt = if cands.len() == 1 && !used[cands[0]] {
                Some(cands[0])
            } else {
                // Choose sharpest rightmost turn (minimizes CCW angle from incoming direction) so pinch loops stay simple.
                let inc_x = (coords[cur_v as usize][0] - coords[prev_u as usize][0]) as f64;
                let inc_y = (coords[cur_v as usize][1] - coords[prev_u as usize][1]) as f64;
                let base_ang = (-inc_y).atan2(-inc_x);
                cands.iter().copied().filter(|&ei| !used[ei]).min_by(|&a, &b| {
                    let va = coords[dir_edges[a].1 as usize];
                    let vb = coords[dir_edges[b].1 as usize];
                    let pc = coords[cur_v as usize];
                    let ang_a = ((va[1] - pc[1]) as f64).atan2((va[0] - pc[0]) as f64) - base_ang;
                    let ang_b = ((vb[1] - pc[1]) as f64).atan2((vb[0] - pc[0]) as f64) - base_ang;
                    let na = ang_a.rem_euclid(std::f64::consts::TAU);
                    let nb = ang_b.rem_euclid(std::f64::consts::TAU);
                    na.total_cmp(&nb).then_with(|| a.cmp(&b))
                })
            };
            let Some(next_ei) = next_opt else { break };
            used[next_ei] = true;
            prev_u = cur_v;
            cur_v = dir_edges[next_ei].1;
        }
        if closed && ring.len() >= 3 && signed_area2_i(&ring) != 0 {
            rings.push(ring);
        }
    }
    rings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_square_and_preserves_area_and_outer_splits() {
        let outer = vec![vec![[0, 0], [1000, 0], [1000, 1000], [0, 1000]]];
        // Cut part slightly protrudes past the outer edge so intersection vertices are recorded.
        let p0 = CutPart {
            id: 0,
            rings: vec![vec![[-50, -50], [500, -50], [500, 1050], [-50, 1050]]],
            area_km2: 1.0,
            center_grid: [250.0, 500.0],
        };
        let p1 = CutPart {
            id: 1,
            rings: vec![vec![[500, -50], [1050, -50], [1050, 1050], [500, 1050]]],
            area_km2: 1.0,
            center_grid: [750.0, 500.0],
        };
        let mut splits = OuterSplits::new();
        let pieces = split_polygon_by_parts(&outer, &[p0, p1], 0.0, 0.0, &mut splits).unwrap();
        assert_eq!(pieces.len(), 2);
        let sum_a: f64 = pieces.iter().map(|p| p.area_km2).sum();
        let orig_a = rings_area_km2(&outer);
        assert!((sum_a - orig_a).abs() < 1e-2, "sum={sum_a} orig={orig_a}");
        assert!(splits.contains_key(&([0, 0], [1000, 0])));
        assert!(splits.contains_key(&([0, 1000], [1000, 1000])));

        let mut nb = vec![vec![[0, 1000], [1000, 1000], [1000, 2000], [0, 2000]]];
        apply_outer_splits(&mut nb, &splits);
        assert!(nb[0].contains(&[500, 1000]), "neighbour ring must gain split vertex: {:?}", nb[0]);
    }
}
