//! Segment deduplication, node-preserving Douglas-Peucker simplification, exact `i128`
//! noding (preserving outer boundary endpoints), and local `spade` CDT construction.

use std::collections::{HashMap, HashSet};

use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, Triangulation};

use crate::bake::geom::{
    bboxes_overlap_i, dequantize, point_on_seg_strict_i, point_to_seg_dist_sq, proper_intersection_rounded_i, seg_bbox_i,
};

/// Canonical edge key `(min(a, b), max(a, b))`.
pub type EdgeKey = ([i64; 2], [i64; 2]);

/// Records split vertices inserted strictly inside original outer boundary edges so neighbours
/// sharing those edges can be updated identically without slivers.
pub type OuterSplits = HashMap<EdgeKey, Vec<[i64; 2]>>;

#[derive(Clone, Copy)]
struct LocalVert {
    id: u32,
    pos: Point2<f64>,
}

impl HasPosition for LocalVert {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.pos
    }
}

#[derive(Clone)]
pub(crate) struct SplitSeg {
    pub a: [i64; 2],
    pub b: [i64; 2],
    pub outer_parity: bool,
    pub orig_outer: Option<EdgeKey>,
    pub inner_ids: Vec<u16>,
}

pub(crate) fn canon_edge(a: [i64; 2], b: [i64; 2]) -> EdgeKey {
    if a <= b { (a, b) } else { (b, a) }
}

pub(crate) fn xor_u16(dst: &mut Vec<u16>, src: &[u16]) {
    if src.is_empty() {
        return;
    }
    let (mut i, mut j) = (0, 0);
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

pub(crate) fn dedup_split_segs(mut segs: Vec<SplitSeg>) -> Vec<SplitSeg> {
    for s in &mut segs {
        s.inner_ids.sort_unstable();
        if s.a > s.b {
            std::mem::swap(&mut s.a, &mut s.b);
        }
    }
    segs.sort_unstable_by_key(|s| (s.a, s.b));
    let mut out: Vec<SplitSeg> = Vec::with_capacity(segs.len());
    for s in segs {
        if s.a == s.b {
            continue;
        }
        if let Some(last) = out.last_mut()
            && last.a == s.a
            && last.b == s.b
        {
            last.outer_parity ^= s.outer_parity;
            if last.orig_outer.is_none() {
                last.orig_outer = s.orig_outer;
            }
            xor_u16(&mut last.inner_ids, &s.inner_ids);
            continue;
        }
        out.push(s);
    }
    out.retain(|s| s.outer_parity || !s.inner_ids.is_empty());
    out
}

/// Simplifies deduplicated inner segment chains with Douglas-Peucker while preserving node
/// vertices and exact `inner_ids` parity.
pub(crate) fn simplify_inner_segs(segs: Vec<SplitSeg>, tol_world: f64) -> Vec<SplitSeg> {
    let mut adj: HashMap<[i64; 2], Vec<usize>> = HashMap::new();
    for (i, s) in segs.iter().enumerate() {
        adj.entry(s.a).or_default().push(i);
        adj.entry(s.b).or_default().push(i);
    }
    let is_node = |p: [i64; 2]| -> bool {
        let inc = &adj[&p];
        if inc.len() != 2 {
            return true;
        }
        segs[inc[0]].inner_ids != segs[inc[1]].inner_ids
    };
    let mut used = vec![false; segs.len()];
    let mut out: Vec<SplitSeg> = Vec::new();
    let tol_sq = tol_world * tol_world;

    let mut nodes: Vec<[i64; 2]> = adj.keys().copied().filter(|&p| is_node(p)).collect();
    nodes.sort_unstable();

    for &start in &nodes {
        for &first_i in &adj[&start] {
            if used[first_i] {
                continue;
            }
            used[first_i] = true;
            let ids = segs[first_i].inner_ids.clone();
            let mut chain = vec![start];
            let mut cur = if segs[first_i].a == start { segs[first_i].b } else { segs[first_i].a };
            chain.push(cur);
            while !is_node(cur) {
                let Some(ni) = adj[&cur].iter().copied().find(|&i| !used[i]) else { break };
                used[ni] = true;
                cur = if segs[ni].a == cur { segs[ni].b } else { segs[ni].a };
                chain.push(cur);
            }
            emit_dp_chain(&chain, tol_sq, false, &ids, &mut out);
        }
    }

    // Handle pure closed loops with no nodes.
    for start_i in 0..segs.len() {
        if used[start_i] {
            continue;
        }
        used[start_i] = true;
        let ids = segs[start_i].inner_ids.clone();
        let start = segs[start_i].a;
        let mut chain = vec![start, segs[start_i].b];
        let mut cur = segs[start_i].b;
        while cur != start {
            let Some(ni) = adj[&cur].iter().copied().find(|&i| !used[i]) else { break };
            used[ni] = true;
            cur = if segs[ni].a == cur { segs[ni].b } else { segs[ni].a };
            if cur != start {
                chain.push(cur);
            }
        }
        emit_dp_chain(&chain, tol_sq, true, &ids, &mut out);
    }
    out
}

fn emit_dp_chain(chain: &[[i64; 2]], tol_sq: f64, closed: bool, ids: &[u16], out: &mut Vec<SplitSeg>) {
    if chain.len() < 2 {
        return;
    }
    let simplified = if closed {
        if chain.len() <= 4 {
            chain.to_vec()
        } else {
            let p0 = chain[0];
            let (far, _) = chain
                .iter()
                .enumerate()
                .skip(1)
                .map(|(i, &p)| (i, ((p[0] - p0[0]) as f64).powi(2) + ((p[1] - p0[1]) as f64).powi(2)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();
            let mut a = dp_polyline(&chain[..=far], tol_sq);
            let mut closed_tail = chain[far..].to_vec();
            closed_tail.push(p0);
            let b = dp_polyline(&closed_tail, tol_sq);
            a.pop();
            a.extend_from_slice(&b[..b.len().saturating_sub(1)]);
            if a.len() < 3 { chain.to_vec() } else { a }
        }
    } else {
        dp_polyline(chain, tol_sq)
    };
    let n = simplified.len();
    let count = if closed { n } else { n - 1 };
    for i in 0..count {
        let a = simplified[i];
        let b = simplified[(i + 1) % n];
        if a != b {
            let (u, v) = canon_edge(a, b);
            out.push(SplitSeg { a: u, b: v, outer_parity: false, orig_outer: None, inner_ids: ids.to_vec() });
        }
    }
}

fn dp_polyline(pts: &[[i64; 2]], tol_sq: f64) -> Vec<[i64; 2]> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    let mut stack = vec![(0usize, pts.len() - 1)];
    while let Some((lo, hi)) = stack.pop() {
        if hi <= lo + 1 {
            continue;
        }
        let a = dequantize(pts[lo]);
        let b = dequantize(pts[hi]);
        let mut best_i = lo;
        let mut best_d = tol_sq;
        for (i, &pt) in pts.iter().enumerate().take(hi).skip(lo + 1) {
            let d = point_to_seg_dist_sq(dequantize(pt), a, b);
            if d > best_d {
                best_d = d;
                best_i = i;
            }
        }
        if best_i != lo {
            keep[best_i] = true;
            stack.push((lo, best_i));
            stack.push((best_i, hi));
        }
    }
    pts.iter().enumerate().filter(|&(i, _)| keep[i]).map(|(_, &p)| p).collect()
}

pub(crate) fn node_split_segs(segs: &mut Vec<SplitSeg>, outer_splits: &mut OuterSplits, max_passes: usize) {
    const CELL: i64 = crate::map::PACK_SCALE as i64;
    const MAX_CELLS_PER_SEG: i64 = 64;

    for pass in 0..max_passes {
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
        let outer_verts: HashSet<[i64; 2]> = segs.iter().filter(|s| s.outer_parity).flat_map(|s| [s.a, s.b]).collect();

        let mut check_pair = |i: usize, j: usize| {
            let (a, b) = (segs[i].a, segs[i].b);
            let (c, d) = (segs[j].a, segs[j].b);
            if a == c || a == d || b == c || b == d {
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
                let i_out = segs[i].outer_parity;
                let j_out = segs[j].outer_parity;
                // Snap intersection near outer endpoints to the outer vertex instead of creating micro-edges.
                if i_out && !j_out {
                    if manhattan(p, a) <= 2 {
                        splits[j].push(a);
                        return;
                    }
                    if manhattan(p, b) <= 2 {
                        splits[j].push(b);
                        return;
                    }
                } else if j_out && !i_out {
                    if manhattan(p, c) <= 2 {
                        splits[i].push(c);
                        return;
                    }
                    if manhattan(p, d) <= 2 {
                        splits[i].push(d);
                        return;
                    }
                } else if pass >= 3 && !i_out && !j_out {
                    let endpoints = [a, b, c, d];
                    for ei in 0..4 {
                        for ej in (ei + 1)..4 {
                            if manhattan(endpoints[ei], endpoints[ej]) <= 4 {
                                let u_is_out = outer_verts.contains(&endpoints[ei]);
                                let v_is_out = outer_verts.contains(&endpoints[ej]);
                                if u_is_out && v_is_out {
                                    continue;
                                }
                                let (keep, drop) = if u_is_out {
                                    (endpoints[ei], endpoints[ej])
                                } else if v_is_out {
                                    (endpoints[ej], endpoints[ei])
                                } else if endpoints[ei] < endpoints[ej] {
                                    (endpoints[ei], endpoints[ej])
                                } else {
                                    (endpoints[ej], endpoints[ei])
                                };
                                snap_merges.entry(drop).or_insert(keep);
                                return;
                            }
                        }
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

        for bucket in grid.values() {
            for xi in 0..bucket.len() {
                let i = bucket[xi] as usize;
                for &jb in &bucket[xi + 1..] {
                    check_pair(i, jb as usize);
                }
            }
        }
        for &li in &large {
            let i = li as usize;
            for j in 0..n {
                if i != j && (j < i || !large.contains(&(j as u32))) {
                    check_pair(i, j);
                }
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
                if !s.outer_parity {
                    let (u, v) = canon_edge(resolve(s.a), resolve(s.b));
                    s.a = u;
                    s.b = v;
                }
            }
            *segs = dedup_split_segs(std::mem::take(segs));
            continue;
        }

        let mut split_count = 0usize;
        let mut next: Vec<SplitSeg> = Vec::with_capacity(n);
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
                if let Some(orig) = s.orig_outer {
                    outer_splits.entry(orig).or_default().push(p);
                }
                let (u, v) = canon_edge(prev, p);
                next.push(SplitSeg { a: u, b: v, outer_parity: s.outer_parity, orig_outer: s.orig_outer, inner_ids: s.inner_ids.clone() });
                prev = p;
                split_count += 1;
            }
            if prev != s.b {
                let (u, v) = canon_edge(prev, s.b);
                next.push(SplitSeg { a: u, b: v, outer_parity: s.outer_parity, orig_outer: s.orig_outer, inner_ids: s.inner_ids.clone() });
            }
        }
        *segs = dedup_split_segs(next);
        if split_count == 0 {
            break;
        }
    }
}

fn manhattan(a: [i64; 2], b: [i64; 2]) -> i64 {
    (a[0] - b[0]).abs() + (a[1] - b[1]).abs()
}

pub(crate) type LocalCdt = (Vec<[i64; 2]>, Vec<[u32; 3]>, Vec<[u32; 3]>, Vec<[bool; 3]>, HashMap<(u32, u32), SplitSeg>);

pub(crate) fn build_local_cdt(segs: &[SplitSeg]) -> Result<LocalCdt, String> {
    let mut coords: Vec<[i64; 2]> = Vec::with_capacity(segs.len() * 2);
    for s in segs {
        coords.push(s.a);
        coords.push(s.b);
    }
    coords.sort_unstable();
    coords.dedup();
    let c2i: HashMap<[i64; 2], u32> = coords.iter().enumerate().map(|(i, &c)| (c, i as u32)).collect();
    let verts: Vec<LocalVert> = coords
        .iter()
        .enumerate()
        .map(|(i, &g)| {
            let p = dequantize(g);
            LocalVert { id: i as u32, pos: Point2::new(p[0], p[1]) }
        })
        .collect();
    let mut cdt_edges = Vec::with_capacity(segs.len());
    let mut edge_map = HashMap::with_capacity(segs.len());
    for s in segs {
        let u = c2i[&s.a];
        let v = c2i[&s.b];
        if u == v {
            continue;
        }
        let key = if u < v { (u, v) } else { (v, u) };
        cdt_edges.push([key.0 as usize, key.1 as usize]);
        edge_map.insert(key, s.clone());
    }
    let cdt: ConstrainedDelaunayTriangulation<LocalVert> =
        ConstrainedDelaunayTriangulation::try_bulk_load_cdt(verts, cdt_edges, |_e| {}).map_err(|e| format!("local CDT failed: {e}"))?;
    let mut face_to_tri: HashMap<usize, u32> = HashMap::with_capacity(cdt.num_inner_faces());
    let mut tri_verts = Vec::with_capacity(cdt.num_inner_faces());
    for face in cdt.inner_faces() {
        let [v0, v1, v2] = face.vertices();
        face_to_tri.insert(face.fix().index(), tri_verts.len() as u32);
        tri_verts.push([v0.data().id, v1.data().id, v2.data().id]);
    }
    let mut tri_neighbors = vec![[u32::MAX; 3]; tri_verts.len()];
    let mut tri_is_constrained = vec![[false; 3]; tri_verts.len()];
    for face in cdt.inner_faces() {
        let t_idx = face_to_tri[&face.fix().index()] as usize;
        for (k, edge) in face.adjacent_edges().iter().enumerate() {
            tri_is_constrained[t_idx][k] = edge.is_constraint_edge();
            let opp = edge.rev().face();
            if let Some(&opp_t) = face_to_tri.get(&opp.fix().index()) {
                tri_neighbors[t_idx][k] = opp_t;
            }
        }
    }
    Ok((coords, tri_verts, tri_neighbors, tri_is_constrained, edge_map))
}
