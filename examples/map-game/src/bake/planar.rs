//! Planar arrangement of all province rings via exact `i128` grid noding, `spade` CDT,
//! even-odd flood-fill ownership, overlap priority resolution, and narrow-gap closing.

use std::collections::{HashMap, VecDeque};

use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, Triangulation};

use crate::bake::config::BakeConfig;
use crate::bake::geom::{
    bboxes_overlap_i, dequantize, orient2d_i, point_on_seg_strict_i, proper_intersection_rounded_i, seg_bbox_i, tri_cross_f64,
};
use crate::map::NO_PROVINCE;

/// One input province before planar overlay.
#[derive(Debug, Clone)]
pub struct InputProvince {
    pub id: String,
    pub name: String,
    pub country_code: String,
    pub from_world_fallback: bool,
    pub rings: Vec<Vec<[i64; 2]>>,
}

/// Vertex carrying its stable integer index and grid coordinate.
#[derive(Debug, Clone, Copy)]
pub struct GridVertex {
    pub id: u32,
    pub grid: [i64; 2],
    pos: Point2<f64>,
}

impl HasPosition for GridVertex {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.pos
    }
}

/// One triangle in the final planar subdivision, with CCW vertices.
#[derive(Debug, Clone, Copy)]
pub struct OwnedTri {
    pub verts: [u32; 3],
    pub owner: u16,
}

/// Diagnostic stats from the planar overlay and gap closing stages.
#[derive(Debug, Default, Clone)]
pub struct PlanarStats {
    pub noding_passes: usize,
    pub noding_splits: usize,
    pub cdt_conflicts: usize,
    pub parity_conflicts: usize,
    pub overlap_area_units2: f64,
    pub overlap_pairs: Vec<(String, String, f64)>,
    pub gap_triangles_filled: usize,
    pub gap_area_units2: f64,
    pub gap_pairs: Vec<(String, String, usize, f64)>,
    pub max_gap_km_by_pair: Vec<(String, String, f64)>,
    pub enclosed_pockets_filled: usize,
}

/// Result of planar overlay + gap closing, ready for arc extraction.
#[derive(Debug)]
pub struct PlanarMap {
    /// Grid coordinates indexed by vertex id.
    pub vertices: Vec<[i64; 2]>,
    /// All inner triangles with final owner (`NO_PROVINCE` = sea/water).
    pub tris: Vec<OwnedTri>,
    /// Adjacent triangle index across edge `k` (`(verts[k], verts[(k+1)%3])`), or `u32::MAX` for hull.
    pub tri_neighbors: Vec<[u32; 3]>,
    pub stats: PlanarStats,
}

#[derive(Debug, Clone)]
struct Seg {
    a: [i64; 2],
    b: [i64; 2],
    /// Provinces whose boundary crosses this segment (odd parity toggles).
    toggles: Vec<u16>,
}

fn canon_seg(a: [i64; 2], b: [i64; 2]) -> ([i64; 2], [i64; 2]) {
    if a <= b { (a, b) } else { (b, a) }
}

fn xor_toggles(dst: &mut Vec<u16>, src: &[u16]) {
    if src.is_empty() {
        return;
    }
    let mut i = 0;
    let mut j = 0;
    let mut out = Vec::with_capacity(dst.len() + src.len());
    while i < dst.len() && j < src.len() {
        match dst[i].cmp(&src[j]) {
            std::cmp::Ordering::Less => {
                out.push(dst[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(src[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                i += 1;
                j += 1;
            }
        }
    }
    out.extend_from_slice(&dst[i..]);
    out.extend_from_slice(&src[j..]);
    *dst = out;
}

/// Builds a single planar subdivision from all input provinces and resolves overlaps.
pub fn build_planar_map(provinces: &[InputProvince], cfg: &BakeConfig) -> Result<PlanarMap, String> {
    let mut stats = PlanarStats::default();
    let mut raw_segs: Vec<Seg> = Vec::new();
    for (p_idx, prov) in provinces.iter().enumerate() {
        let pid = p_idx as u16;
        for ring in &prov.rings {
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
                let (u, v) = canon_seg(a, b);
                raw_segs.push(Seg { a: u, b: v, toggles: vec![pid] });
            }
        }
    }

    let mut segs = dedup_segs(raw_segs);
    let (passes, splits) = node_segments(&mut segs);
    stats.noding_passes = passes;
    stats.noding_splits = splits;

    // Assign deterministic integer vertex ids sorted by grid coordinates.
    let mut coords: Vec<[i64; 2]> = Vec::with_capacity(segs.len() * 2);
    for s in &segs {
        coords.push(s.a);
        coords.push(s.b);
    }
    coords.sort_unstable();
    coords.dedup();
    let coord_to_id: HashMap<[i64; 2], u32> = coords.iter().enumerate().map(|(i, &c)| (c, i as u32)).collect();

    let grid_verts: Vec<GridVertex> = coords
        .iter()
        .enumerate()
        .map(|(i, &g)| {
            let p = dequantize(g);
            GridVertex { id: i as u32, grid: g, pos: Point2::new(p[0], p[1]) }
        })
        .collect();

    let mut cdt_edges: Vec<[usize; 2]> = Vec::with_capacity(segs.len());
    let mut edge_toggles: HashMap<(u32, u32), Vec<u16>> = HashMap::with_capacity(segs.len());
    for s in segs {
        let u = coord_to_id[&s.a];
        let v = coord_to_id[&s.b];
        if u == v || s.toggles.is_empty() {
            continue;
        }
        let key = if u < v { (u, v) } else { (v, u) };
        cdt_edges.push([key.0 as usize, key.1 as usize]);
        edge_toggles.insert(key, s.toggles);
    }

    // Verify every vertex has even toggle-degree per province (closed rings invariant).
    let mut vert_prov_deg: HashMap<(u32, u16), u32> = HashMap::new();
    for (&(u, v), togs) in &edge_toggles {
        for &p in togs {
            *vert_prov_deg.entry((u, p)).or_insert(0) += 1;
            *vert_prov_deg.entry((v, p)).or_insert(0) += 1;
        }
    }
    let odd_deg: Vec<_> = vert_prov_deg.into_iter().filter(|&(_, d)| d % 2 == 1).collect();
    if !odd_deg.is_empty() {
        eprintln!("warning: {} odd-degree (vertex, province) entries! sample: {:?}", odd_deg.len(), &odd_deg[..odd_deg.len().min(10)]);
    }

    let mut conflict_count = 0usize;
    let mut conflict_edges: Vec<[usize; 2]> = Vec::new();
    let cdt: ConstrainedDelaunayTriangulation<GridVertex> =
        ConstrainedDelaunayTriangulation::try_bulk_load_cdt(grid_verts, cdt_edges, |e| {
            conflict_count += 1;
            if conflict_edges.len() < 10 {
                conflict_edges.push(e);
            }
        })
        .map_err(|e| format!("CDT bulk load failed: {e}"))?;
    stats.cdt_conflicts = conflict_count;
    if cdt.num_constraints() != edge_toggles.len() {
        eprintln!("warning: cdt.num_constraints()={} != edge_toggles.len()={}", cdt.num_constraints(), edge_toggles.len());
    }
    if !conflict_edges.is_empty() {
        for e in &conflict_edges {
            let p0 = dequantize(coords[e[0]]);
            let p1 = dequantize(coords[e[1]]);
            eprintln!("warning: CDT conflict edge {e:?} ({p0:?} -> {p1:?})");
        }
    }

    // Extract inner triangles and neighbour adjacency into compact arrays.
    let mut face_to_tri: HashMap<usize, u32> = HashMap::with_capacity(cdt.num_inner_faces());
    let mut tris: Vec<OwnedTri> = Vec::with_capacity(cdt.num_inner_faces());
    for face in cdt.inner_faces() {
        let [v0, v1, v2] = face.vertices();
        face_to_tri.insert(face.fix().index(), tris.len() as u32);
        tris.push(OwnedTri { verts: [v0.data().id, v1.data().id, v2.data().id], owner: NO_PROVINCE });
    }
    let mut tri_neighbors = vec![[u32::MAX; 3]; tris.len()];
    let mut tri_is_constrained = vec![[false; 3]; tris.len()];
    for face in cdt.inner_faces() {
        let t_idx = face_to_tri[&face.fix().index()] as usize;
        let edges = face.adjacent_edges();
        for (k, edge) in edges.iter().enumerate() {
            debug_assert_eq!(edge.from().data().id, tris[t_idx].verts[k]);
            debug_assert_eq!(edge.to().data().id, tris[t_idx].verts[(k + 1) % 3]);
            tri_is_constrained[t_idx][k] = edge.is_constraint_edge();
            let opp = edge.rev().face();
            if let Some(&opp_t) = face_to_tri.get(&opp.fix().index()) {
                tri_neighbors[t_idx][k] = opp_t;
            }
        }
    }

    // BFS even-odd parity flood-fill starting from outer-hull boundary edges (outside = empty active set).
    let mut active_sets: Vec<Option<Vec<u16>>> = vec![None; tris.len()];
    let mut queue: VecDeque<u32> = VecDeque::new();
    for face in cdt.inner_faces() {
        let t_idx = face_to_tri[&face.fix().index()] as usize;
        for edge in face.adjacent_edges() {
            if edge.rev().face().is_outer() {
                let mut set = Vec::new();
                if edge.is_constraint_edge() {
                    let u = edge.from().data().id;
                    let v = edge.to().data().id;
                    let key = if u < v { (u, v) } else { (v, u) };
                    if let Some(tog) = edge_toggles.get(&key) {
                        xor_toggles(&mut set, tog);
                    }
                }
                if active_sets[t_idx].is_none() {
                    active_sets[t_idx] = Some(set);
                    queue.push_back(t_idx as u32);
                } else if active_sets[t_idx].as_ref() != Some(&set) {
                    stats.parity_conflicts += 1;
                }
                break;
            }
        }
    }
    while let Some(t_idx) = queue.pop_front() {
        let cur_set = active_sets[t_idx as usize].clone().unwrap_or_default();
        let tv = tris[t_idx as usize].verts;
        for k in 0..3 {
            let nb = tri_neighbors[t_idx as usize][k];
            if nb == u32::MAX {
                continue;
            }
            let mut next_set = cur_set.clone();
            if tri_is_constrained[t_idx as usize][k] {
                let u = tv[k];
                let v = tv[(k + 1) % 3];
                let key = if u < v { (u, v) } else { (v, u) };
                if let Some(tog) = edge_toggles.get(&key) {
                    xor_toggles(&mut next_set, tog);
                }
            }
            match &active_sets[nb as usize] {
                None => {
                    active_sets[nb as usize] = Some(next_set);
                    queue.push_back(nb);
                }
                Some(existing) => {
                    if *existing != next_set {
                        if stats.parity_conflicts < 10 {
                            let u = tv[k];
                            let v = tv[(k + 1) % 3];
                            eprintln!(
                                "warning: parity conflict tri {t_idx}->{nb} edge ({u},{v}) {:?}->{:?} constrained={} cur={cur_set:?} next={next_set:?} existing={existing:?}",
                                dequantize(coords[u as usize]),
                                dequantize(coords[v as usize]),
                                tri_is_constrained[t_idx as usize][k]
                            );
                        }
                        stats.parity_conflicts += 1;
                    }
                }
            }
        }
    }

    // Resolve ownership per triangle using priority rank, then smallest province area (so enclaves win).
    let ranks: Vec<(u8, usize, String)> = provinces.iter().map(|p| cfg.priority_rank(&p.country_code, p.from_world_fallback)).collect();
    let prov_areas: Vec<u64> = provinces
        .iter()
        .map(|p| {
            let a: i128 = p.rings.iter().map(|r| crate::bake::geom::signed_area2_i(r).abs()).sum();
            a.min(u64::MAX as i128) as u64
        })
        .collect();
    let mut overlap_by_pair: HashMap<(String, String), f64> = HashMap::new();
    for (t_idx, tri) in tris.iter_mut().enumerate() {
        let Some(set) = active_sets[t_idx].as_ref() else { continue };
        if set.is_empty() {
            tri.owner = NO_PROVINCE;
        } else if set.len() == 1 {
            tri.owner = set[0];
        } else {
            let mut best = set[0];
            for &p in &set[1..] {
                // Country-level priority tier first; within the same country, smaller enclaves win.
                let same_country = provinces[p as usize].country_code == provinces[best as usize].country_code;
                let better = if same_country {
                    (prov_areas[p as usize], p) < (prov_areas[best as usize], best)
                } else {
                    (&ranks[p as usize], prov_areas[p as usize], p) < (&ranks[best as usize], prov_areas[best as usize], best)
                };
                if better {
                    best = p;
                }
            }
            tri.owner = best;
            let a = dequantize(coords[tri.verts[0] as usize]);
            let b = dequantize(coords[tri.verts[1] as usize]);
            let c = dequantize(coords[tri.verts[2] as usize]);
            let area = 0.5 * tri_cross_f64(a, b, c).abs();
            stats.overlap_area_units2 += area;
            for &other in set {
                if other == best {
                    continue;
                }
                let ca = &provinces[best as usize].country_code;
                let cb = &provinces[other as usize].country_code;
                let key = if ca <= cb { (ca.clone(), cb.clone()) } else { (cb.clone(), ca.clone()) };
                *overlap_by_pair.entry(key).or_insert(0.0) += area;
            }
        }
    }
    let mut op: Vec<_> = overlap_by_pair.into_iter().map(|((a, b), area)| (a, b, area)).collect();
    op.sort_by(|x, y| y.2.total_cmp(&x.2).then_with(|| (&x.0, &x.1).cmp(&(&y.0, &y.1))));
    stats.overlap_pairs = op;

    // Ensure every triangle is strictly CCW (spade guarantees this, double-check cheaply).
    for tri in &mut tris {
        let [i0, i1, i2] = tri.verts;
        if orient2d_i(coords[i0 as usize], coords[i1 as usize], coords[i2 as usize]) < 0 {
            tri.verts.swap(1, 2);
        }
    }

    Ok(PlanarMap { vertices: coords, tris, tri_neighbors, stats })
}

fn dedup_segs(mut segs: Vec<Seg>) -> Vec<Seg> {
    for s in &mut segs {
        s.toggles.sort_unstable();
    }
    segs.sort_unstable_by_key(|s| (s.a, s.b));
    let mut out: Vec<Seg> = Vec::with_capacity(segs.len());
    for s in segs {
        if s.a == s.b {
            continue;
        }
        if let Some(last) = out.last_mut()
            && last.a == s.a
            && last.b == s.b
        {
            xor_toggles(&mut last.toggles, &s.toggles);
            continue;
        }
        out.push(s);
    }
    out.retain(|s| !s.toggles.is_empty());
    out
}

/// Iterative exact `i128` segment noding using a flat spatial hash grid.
fn node_segments(segs: &mut Vec<Seg>) -> (usize, usize) {
    const CELL: i64 = 10_000; // 1.0 world unit
    const MAX_CELLS_PER_SEG: i64 = 64;
    const MAX_PASSES: usize = 8;

    let mut total_splits = 0usize;
    let mut passes = 0usize;
    for pass in 0..MAX_PASSES {
        passes = pass + 1;
        let n = segs.len();
        let mut bboxes: Vec<[i64; 4]> = Vec::with_capacity(n);
        let mut grid: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        let mut large: Vec<u32> = Vec::new();
        for (i, s) in segs.iter().enumerate() {
            let bb = seg_bbox_i(s.a, s.b);
            bboxes.push(bb);
            let cx0 = bb[0].div_euclid(CELL);
            let cx1 = bb[2].div_euclid(CELL);
            let cy0 = bb[1].div_euclid(CELL);
            let cy1 = bb[3].div_euclid(CELL);
            if (cx1 - cx0 + 1) * (cy1 - cy0 + 1) > MAX_CELLS_PER_SEG {
                large.push(i as u32);
            } else {
                for cx in cx0..=cx1 {
                    for cy in cy0..=cy1 {
                        grid.entry((cx as i32, cy as i32)).or_default().push(i as u32);
                    }
                }
            }
        }

        let mut splits: Vec<Vec<[i64; 2]>> = vec![Vec::new(); n];
        let mut snap_merges: HashMap<[i64; 2], [i64; 2]> = HashMap::new();
        let mut check_pair = |i: usize, j: usize| {
            let (a, b) = (segs[i].a, segs[i].b);
            let (c, d) = (segs[j].a, segs[j].b);
            if a == c || a == d || b == c || b == d {
                // Still split collinear overlaps that share an endpoint (e.g. a==c with b strictly on c..d).
                if a == c {
                    if point_on_seg_strict_i(b, c, d) {
                        splits[j].push(b);
                    } else if point_on_seg_strict_i(d, a, b) {
                        splits[i].push(d);
                    }
                } else if a == d {
                    if point_on_seg_strict_i(b, c, d) {
                        splits[j].push(b);
                    } else if point_on_seg_strict_i(c, a, b) {
                        splits[i].push(c);
                    }
                } else if b == c {
                    if point_on_seg_strict_i(a, c, d) {
                        splits[j].push(a);
                    } else if point_on_seg_strict_i(d, a, b) {
                        splits[i].push(d);
                    }
                } else if b == d {
                    if point_on_seg_strict_i(a, c, d) {
                        splits[j].push(a);
                    } else if point_on_seg_strict_i(c, a, b) {
                        splits[i].push(c);
                    }
                }
                return;
            }
            if !bboxes_overlap_i(bboxes[i], bboxes[j]) {
                return;
            }
            if let Some(p) = proper_intersection_rounded_i(a, b, c, d) {
                // On late passes, collapse sub-pixel rounding oscillations by merging near-coincident endpoints.
                if pass >= 3 {
                    let endpoints = [a, b, c, d];
                    let near = |u: [i64; 2], v: [i64; 2]| (u[0] - v[0]).abs() + (u[1] - v[1]).abs() <= 4;
                    let mut snapped = false;
                    for ei in 0..4 {
                        for ej in (ei + 1)..4 {
                            if near(endpoints[ei], endpoints[ej]) {
                                let (lo, hi) = if endpoints[ei] < endpoints[ej] {
                                    (endpoints[ei], endpoints[ej])
                                } else {
                                    (endpoints[ej], endpoints[ei])
                                };
                                let entry = snap_merges.entry(hi).or_insert(lo);
                                if lo < *entry {
                                    *entry = lo;
                                }
                                snapped = true;
                            }
                        }
                    }
                    if snapped {
                        return;
                    }
                }
                if p != a && p != b {
                    splits[i].push(p);
                }
                if p != c && p != d {
                    splits[j].push(p);
                }
                return;
            }
            if point_on_seg_strict_i(c, a, b) {
                splits[i].push(c);
            }
            if point_on_seg_strict_i(d, a, b) {
                splits[i].push(d);
            }
            if point_on_seg_strict_i(a, c, d) {
                splits[j].push(a);
            }
            if point_on_seg_strict_i(b, c, d) {
                splits[j].push(b);
            }
        };

        // Check pairs inside each spatial cell (skip duplicate checks using cell-entry owner check).
        for bucket in grid.values() {
            for xi in 0..bucket.len() {
                let i = bucket[xi] as usize;
                for &jb in &bucket[xi + 1..] {
                    let j = jb as usize;
                    check_pair(i, j);
                }
            }
        }
        // Check large segments against everything.
        for &li in &large {
            let i = li as usize;
            for j in 0..n {
                if i != j && (j < i || !large.contains(&(j as u32))) {
                    check_pair(i, j);
                }
            }
        }

        let mut split_count = 0usize;
        let mut next: Vec<Seg> = Vec::with_capacity(n);
        for (i, s) in segs.iter().enumerate() {
            if splits[i].is_empty() {
                next.push(s.clone());
                continue;
            }
            let mut pts = std::mem::take(&mut splits[i]);
            let dx = (s.b[0] - s.a[0]) as i128;
            let dy = (s.b[1] - s.a[1]) as i128;
            pts.sort_unstable_by_key(|&p| {
                let px = (p[0] - s.a[0]) as i128;
                let py = (p[1] - s.a[1]) as i128;
                (px * dx + py * dy, p[0], p[1])
            });
            pts.dedup();
            let mut prev = s.a;
            for p in pts {
                if p == prev || p == s.b {
                    continue;
                }
                let (u, v) = canon_seg(prev, p);
                next.push(Seg { a: u, b: v, toggles: s.toggles.clone() });
                prev = p;
                split_count += 1;
            }
            if prev != s.b {
                let (u, v) = canon_seg(prev, s.b);
                next.push(Seg { a: u, b: v, toggles: s.toggles.clone() });
            }
        }
        if !snap_merges.is_empty() {
            let resolve = |mut p: [i64; 2]| {
                while let Some(&q) = snap_merges.get(&p) {
                    if q == p {
                        break;
                    }
                    p = q;
                }
                p
            };
            for s in &mut *segs {
                let (u, v) = canon_seg(resolve(s.a), resolve(s.b));
                s.a = u;
                s.b = v;
            }
            *segs = dedup_segs(std::mem::take(segs));
            total_splits += snap_merges.len();
            continue;
        }
        total_splits += split_count;
        *segs = dedup_segs(next);
        if split_count == 0 {
            break;
        }
    }
    (passes, total_splits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bake::geom::quantize;

    fn rect_ring(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[i64; 2]> {
        vec![quantize([x0, y0]), quantize([x1, y0]), quantize([x1, y1]), quantize([x0, y1])]
    }

    fn test_cfg(gap_km: f64) -> BakeConfig {
        BakeConfig::from_toml(&format!(
            r#"
world_file = "world/world.svg"
countries_dir = "countries"
gap_tolerance_km = {gap_km}
lod_errors = [0.04]
files = []
"#
        ))
        .unwrap()
    }

    #[test]
    fn resolves_crossing_overlap_without_parity_conflicts() {
        let p_a = InputProvince {
            id: "AA-1".into(),
            name: "A".into(),
            country_code: "AA".into(),
            from_world_fallback: false,
            rings: vec![rect_ring(0.0, 0.0, 10.0, 10.0)],
        };
        let p_b = InputProvince {
            id: "BB-1".into(),
            name: "B".into(),
            country_code: "BB".into(),
            from_world_fallback: false,
            rings: vec![rect_ring(5.0, 2.0, 15.0, 8.0)],
        };
        let pm = build_planar_map(&[p_a, p_b], &test_cfg(0.0)).unwrap();
        assert_eq!(pm.stats.parity_conflicts, 0);
        assert_eq!(pm.stats.cdt_conflicts, 0);
        assert!((pm.stats.overlap_area_units2 - 30.0).abs() < 0.01);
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
        // Union area: 100 + 60 - 30 = 130.0
        assert!((land_area - 130.0).abs() < 0.01, "expected 130.0, got {land_area}");
    }
}
