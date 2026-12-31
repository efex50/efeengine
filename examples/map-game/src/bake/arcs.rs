//! Arc extraction from the planar subdivision, topology-preserving arc simplification,
//! CDT re-triangulation per LOD, and neighbour derivation.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, VecDeque};

use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, Triangulation};

use crate::bake::geom::{
    dequantize, dist_sq, orient2d_i, point_in_triangle_inclusive_i, point_to_seg_dist_sq, polyline_length, seg_bbox_i,
    segs_intersect_strict_i, tri_cross_f64,
};
use crate::bake::planar::PlanarMap;
use crate::map::{Border, Lod, NO_PROVINCE};

/// One maximal border chain separating `left` (on the left side) from `right` (`NO_PROVINCE` on coasts).
#[derive(Debug, Clone)]
pub struct ArcChain {
    pub left: u16,
    pub right: u16,
    pub closed: bool,
    /// Indices into `ArcGraph::vertices`. When `closed`, the last point is NOT repeated.
    pub verts: Vec<u32>,
}

/// Complete planar arc graph extracted from a [`PlanarMap`].
#[derive(Debug, Clone)]
pub struct ArcGraph {
    pub vertices: Vec<[i64; 2]>,
    pub arcs: Vec<ArcChain>,
}

/// Builds the maximal arc graph where every border is stored once with `left < right`.
pub fn extract_arcs(pm: &PlanarMap) -> ArcGraph {
    #[derive(Clone, Copy)]
    struct DirEdge {
        u: u32,
        v: u32,
        left: u16,
        right: u16,
    }

    let mut edges: Vec<DirEdge> = Vec::new();
    let mut visited_tri_edge = HashSetPair::new();

    for (t_idx, tri) in pm.tris.iter().enumerate() {
        let left_owner = tri.owner;
        for k in 0..3 {
            let nb = pm.tri_neighbors[t_idx][k];
            let right_owner = if nb == u32::MAX { NO_PROVINCE } else { pm.tris[nb as usize].owner };
            if left_owner == right_owner {
                continue;
            }
            let u = tri.verts[k];
            let v = tri.verts[(k + 1) % 3];
            if !visited_tri_edge.insert_undirected(u, v) {
                continue;
            }
            // Keep canonical orientation so `left < right` (thus sea `NO_PROVINCE` is always `right`).
            let edge = if left_owner < right_owner {
                DirEdge { u, v, left: left_owner, right: right_owner }
            } else {
                DirEdge { u: v, v: u, left: right_owner, right: left_owner }
            };
            edges.push(edge);
        }
    }

    let mut adj: HashMap<u32, Vec<usize>> = HashMap::new();
    for (ei, e) in edges.iter().enumerate() {
        adj.entry(e.u).or_default().push(ei);
        adj.entry(e.v).or_default().push(ei);
    }

    // Sort adjacency deterministically by next vertex id for repeatable arc tracing.
    for (v, inc) in &mut adj {
        let v = *v;
        inc.sort_unstable_by_key(|&ei| {
            let e = edges[ei];
            if e.u == v { (0, e.v, e.left, e.right) } else { (1, e.u, e.left, e.right) }
        });
    }

    // A vertex is a node if degree != 2 or its two incident edges do not continue the same (left, right) pair.
    let is_node = |v: u32| -> bool {
        let inc = &adj[&v];
        if inc.len() != 2 {
            return true;
        }
        let e0 = edges[inc[0]];
        let e1 = edges[inc[1]];
        if (e0.left, e0.right) != (e1.left, e1.right) {
            return true;
        }
        // Also require consistent flow direction (one enters v, one leaves v).
        !((e0.v == v && e1.u == v) || (e1.v == v && e0.u == v))
    };

    let mut nodes: Vec<u32> = adj.keys().copied().filter(|&v| is_node(v)).collect();
    nodes.sort_unstable();

    let mut used = vec![false; edges.len()];
    let mut arcs: Vec<ArcChain> = Vec::new();

    // Trace open arcs starting from every node along every unused outgoing (or incoming) edge.
    for &start in &nodes {
        for &first_ei in &adj[&start] {
            if used[first_ei] {
                continue;
            }
            let e0 = edges[first_ei];
            // Trace forward from `start` if `e0.u == start`; otherwise trace from `e0.u` only when `start` is its end.
            if e0.u != start {
                continue;
            }
            used[first_ei] = true;
            let mut chain = vec![e0.u, e0.v];
            let mut cur = e0.v;
            while !is_node(cur) {
                let next_ei = adj[&cur].iter().copied().find(|&ei| !used[ei]).expect("degree-2 non-node must have next edge");
                used[next_ei] = true;
                let ne = edges[next_ei];
                chain.push(ne.v);
                cur = ne.v;
            }
            let closed = chain.first() == chain.last();
            if closed {
                chain.pop();
            }
            arcs.push(ArcChain { left: e0.left, right: e0.right, closed, verts: chain });
        }
    }

    // Remaining unused edges form pure degree-2 cycles (islands / enclaves).
    let mut edge_order: Vec<usize> = (0..edges.len()).collect();
    edge_order.sort_unstable_by_key(|&ei| (edges[ei].left, edges[ei].right, edges[ei].u, edges[ei].v));
    for start_ei in edge_order {
        if used[start_ei] {
            continue;
        }
        let e0 = edges[start_ei];
        used[start_ei] = true;
        let mut chain = vec![e0.u];
        let mut cur = e0.v;
        while cur != e0.u {
            chain.push(cur);
            let next_ei = adj[&cur].iter().copied().find(|&ei| !used[ei]).expect("cycle edge must continue");
            used[next_ei] = true;
            cur = edges[next_ei].v;
        }
        arcs.push(ArcChain { left: e0.left, right: e0.right, closed: true, verts: chain });
    }

    arcs.sort_by_key(|a| (a.left, a.right, !a.closed, a.verts.first().copied().unwrap_or(0), a.verts.len()));
    ArcGraph { vertices: pm.vertices.clone(), arcs }
}

struct HashSetPair {
    seen: std::collections::HashSet<(u32, u32)>,
}

impl HashSetPair {
    fn new() -> Self {
        Self { seen: std::collections::HashSet::new() }
    }
    fn insert_undirected(&mut self, a: u32, b: u32) -> bool {
        let key = if a < b { (a, b) } else { (b, a) };
        self.seen.insert(key)
    }
}

/// Simplifies an arc graph with maximum Hausdorff error `max_err` (world units) without creating crossings
/// or collapsing closed rings / parallel-arc lunes.
pub fn simplify_arcs(base: &ArcGraph, max_err: f64) -> ArcGraph {
    if max_err <= 0.0 {
        return base.clone();
    }
    let coords = &base.vertices;
    let n_verts = coords.len();
    let fcoords: Vec<[f64; 2]> = coords.iter().map(|&p| dequantize(p)).collect();

    // Spatial grid of all currently active vertices (cell size = 1.0 world unit).
    const CELL: i64 = crate::map::PACK_SCALE as i64;
    let mut vert_active = vec![false; n_verts];
    let mut vert_use_count = vec![0u32; n_verts];
    for arc in &base.arcs {
        for &v in &arc.verts {
            vert_active[v as usize] = true;
            vert_use_count[v as usize] += 1;
        }
    }
    let mut vert_grid: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
    for (v, &active) in vert_active.iter().enumerate() {
        if active {
            let p = coords[v];
            vert_grid.entry((p[0].div_euclid(CELL) as i32, p[1].div_euclid(CELL) as i32)).or_default().push(v as u32);
        }
    }

    // Track unordered endpoint pairs of open arcs so two arcs sharing {u, v} never both collapse to a straight segment.
    let mut endpoint_pair_counts: HashMap<(u32, u32), usize> = HashMap::new();
    for arc in &base.arcs {
        if !arc.closed && arc.verts.len() >= 2 {
            let u = arc.verts[0];
            let v = *arc.verts.last().unwrap();
            let key = if u < v { (u, v) } else { (v, u) };
            *endpoint_pair_counts.entry(key).or_insert(0) += 1;
        }
    }

    // Linked-list representation per arc, plus exact slice of original indices replaced by each vertex span.
    struct ArcState {
        closed: bool,
        orig: Vec<u32>,
        prev: Vec<usize>,
        next: Vec<usize>,
        alive: Vec<bool>,
        alive_count: usize,
        /// Counts distinct active non-incident crossings guard.
        open_endpoints: Option<(u32, u32)>,
    }

    let mut states: Vec<ArcState> = Vec::with_capacity(base.arcs.len());
    // Track segments in a spatial hash only for long chords that could cross edges with endpoints outside triangle.
    let mut seg_grid: HashMap<(i32, i32), Vec<(u32, u32)>> = HashMap::new();
    let add_seg = |grid: &mut HashMap<(i32, i32), Vec<(u32, u32)>>, u: u32, v: u32| {
        let bb = seg_bbox_i(coords[u as usize], coords[v as usize]);
        let (x0, x1) = (bb[0].div_euclid(CELL), bb[2].div_euclid(CELL));
        let (y0, y1) = (bb[1].div_euclid(CELL), bb[3].div_euclid(CELL));
        if (x1 - x0 + 1) * (y1 - y0 + 1) <= 128 {
            for cx in x0..=x1 {
                for cy in y0..=y1 {
                    grid.entry((cx as i32, cy as i32)).or_default().push((u, v));
                }
            }
        }
    };

    for arc in &base.arcs {
        let m = arc.verts.len();
        let mut prev = vec![0usize; m];
        let mut next = vec![0usize; m];
        for i in 0..m {
            prev[i] = if i == 0 { if arc.closed { m - 1 } else { usize::MAX } } else { i - 1 };
            next[i] = if i + 1 == m { if arc.closed { 0 } else { usize::MAX } } else { i + 1 };
            if arc.closed || i + 1 < m {
                add_seg(&mut seg_grid, arc.verts[i], arc.verts[(i + 1) % m]);
            }
        }
        let open_endpoints = if !arc.closed && m >= 2 {
            let (u, v) = (arc.verts[0], arc.verts[m - 1]);
            Some(if u < v { (u, v) } else { (v, u) })
        } else {
            None
        };
        states.push(ArcState {
            closed: arc.closed,
            orig: arc.verts.clone(),
            prev,
            next,
            alive: vec![true; m],
            alive_count: m,
            open_endpoints,
        });
    }

    // Collect candidate vertex removals ranked by true Hausdorff error against original vertices.
    let span_error = |st: &ArcState, li: usize, ri: usize| -> f64 {
        let a = fcoords[st.orig[li] as usize];
        let b = fcoords[st.orig[ri] as usize];
        let mut max_d_sq = 0.0_f64;
        let m = st.orig.len();
        let mut k = (li + 1) % m;
        while k != ri {
            let d_sq = point_to_seg_dist_sq(fcoords[st.orig[k] as usize], a, b);
            if d_sq > max_d_sq {
                max_d_sq = d_sq;
            }
            k = (k + 1) % m;
        }
        max_d_sq.sqrt()
    };

    let mut heap: BinaryHeap<Reverse<(u64, usize, usize)>> = BinaryHeap::new();
    for (ai, st) in states.iter().enumerate() {
        let min_keep = if st.closed { 3 } else { 2 };
        if st.alive_count <= min_keep {
            continue;
        }
        for i in 0..st.orig.len() {
            if !st.closed && (i == 0 || i + 1 == st.orig.len()) {
                continue;
            }
            if vert_use_count[st.orig[i] as usize] > 1 {
                continue;
            }
            let err = span_error(st, st.prev[i], st.next[i]);
            if err <= max_err {
                heap.push(Reverse((err.to_bits(), ai, i)));
            }
        }
    }

    while let Some(Reverse((err_bits, ai, i))) = heap.pop() {
        let err = f64::from_bits(err_bits);
        if err > max_err {
            break;
        }
        if !states[ai].alive[i] {
            continue;
        }
        let min_keep = if states[ai].closed { 3 } else { 2 };
        if states[ai].alive_count <= min_keep {
            continue;
        }
        let li = states[ai].prev[i];
        let ri = states[ai].next[i];
        if li == usize::MAX || ri == usize::MAX || li == ri {
            continue;
        }
        // Recompute current error because neighbours may have moved since push.
        let cur_err = span_error(&states[ai], li, ri);
        if cur_err > max_err {
            continue;
        }
        if cur_err > err + 1e-12 {
            heap.push(Reverse((cur_err.to_bits(), ai, i)));
            continue;
        }
        // Prevent collapsing a 2-arc lune onto a sibling arc sharing the same endpoints.
        if !states[ai].closed
            && states[ai].alive_count == 3
            && let Some(ep) = states[ai].open_endpoints
            && endpoint_pair_counts.get(&ep).copied().unwrap_or(0) > 1
        {
            continue;
        }
        let a_id = states[ai].orig[li];
        let b_id = states[ai].orig[i];
        let c_id = states[ai].orig[ri];
        if a_id == c_id || a_id == b_id || b_id == c_id || vert_use_count[b_id as usize] > 1 {
            continue;
        }
        let (pa, pb, pc) = (coords[a_id as usize], coords[b_id as usize], coords[c_id as usize]);
        // Ensure no other active vertex falls inside or on triangle (a, b, c).
        let tbb = [pa[0].min(pb[0]).min(pc[0]), pa[1].min(pb[1]).min(pc[1]), pa[0].max(pb[0]).max(pc[0]), pa[1].max(pb[1]).max(pc[1])];
        let (cx0, cx1) = (tbb[0].div_euclid(CELL), tbb[2].div_euclid(CELL));
        let (cy0, cy1) = (tbb[1].div_euclid(CELL), tbb[3].div_euclid(CELL));
        let mut blocked = false;
        'outer: for cx in cx0..=cx1 {
            for cy in cy0..=cy1 {
                let Some(bucket) = vert_grid.get(&(cx as i32, cy as i32)) else { continue };
                for &q in bucket {
                    if !vert_active[q as usize] || q == a_id || q == b_id || q == c_id {
                        continue;
                    }
                    let pq = coords[q as usize];
                    if pq[0] < tbb[0] || pq[0] > tbb[2] || pq[1] < tbb[1] || pq[1] > tbb[3] {
                        continue;
                    }
                    if point_in_triangle_inclusive_i(pq, pa, pb, pc) {
                        blocked = true;
                        break 'outer;
                    }
                }
            }
        }
        if blocked {
            continue;
        }
        // Double-check the new chord (a, c) does not cross any nearby segment (guards against ultra-long chords).
        let sbb = seg_bbox_i(pa, pc);
        let (sx0, sx1) = (sbb[0].div_euclid(CELL), sbb[2].div_euclid(CELL));
        let (sy0, sy1) = (sbb[1].div_euclid(CELL), sbb[3].div_euclid(CELL));
        if (sx1 - sx0 + 1) * (sy1 - sy0 + 1) <= 128 {
            'seg_check: for cx in sx0..=sx1 {
                for cy in sy0..=sy1 {
                    let Some(bucket) = seg_grid.get(&(cx as i32, cy as i32)) else { continue };
                    for &(u, v) in bucket {
                        if !vert_active[u as usize] || !vert_active[v as usize] {
                            continue;
                        }
                        if u == a_id || u == b_id || u == c_id || v == a_id || v == b_id || v == c_id {
                            continue;
                        }
                        if segs_intersect_strict_i(pa, pc, coords[u as usize], coords[v as usize]) {
                            blocked = true;
                            break 'seg_check;
                        }
                    }
                }
            }
        }
        if blocked {
            continue;
        }
        // Also ensure closed 3-vertex ring never becomes collinear.
        if states[ai].closed && states[ai].alive_count == 4 {
            let other = states[ai].next[ri];
            let pd = coords[states[ai].orig[other] as usize];
            if orient2d_i(pa, pc, pd) == 0 {
                continue;
            }
        }

        // Apply removal.
        let st = &mut states[ai];
        st.alive[i] = false;
        st.alive_count -= 1;
        st.next[li] = ri;
        st.prev[ri] = li;
        vert_use_count[b_id as usize] -= 1;
        if vert_use_count[b_id as usize] == 0 {
            vert_active[b_id as usize] = false;
        }
        add_seg(&mut seg_grid, a_id, c_id);

        // Re-enqueue neighbours whose error just changed.
        for &nb in &[li, ri] {
            if !st.closed && (nb == 0 || nb + 1 == st.orig.len()) {
                continue;
            }
            let pl = st.prev[nb];
            let pr = st.next[nb];
            if pl != usize::MAX && pr != usize::MAX && pl != pr {
                let ne = span_error(st, pl, pr);
                if ne <= max_err {
                    heap.push(Reverse((ne.to_bits(), ai, nb)));
                }
            }
        }
    }

    let out_arcs = base
        .arcs
        .iter()
        .zip(states.iter())
        .map(|(arc, st)| {
            let verts: Vec<u32> = st.orig.iter().enumerate().filter(|(i, _)| st.alive[*i]).map(|(_, &v)| v).collect();
            ArcChain { left: arc.left, right: arc.right, closed: arc.closed, verts }
        })
        .collect();
    ArcGraph { vertices: base.vertices.clone(), arcs: out_arcs }
}

#[derive(Debug, Clone, Copy)]
struct LodVertex {
    id: u32,
    pos: Point2<f64>,
}

impl HasPosition for LodVertex {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.pos
    }
}

/// Triangulates an [`ArcGraph`] into one [`Lod`] with per-province vertices (no shared vertex indices across provinces).
pub fn build_lod(graph: &ArcGraph, n_provinces: usize, reported_error: f32) -> Result<(Lod, usize), String> {
    // Compact used vertices.
    let mut used = vec![u32::MAX; graph.vertices.len()];
    let mut compact_verts: Vec<LodVertex> = Vec::new();
    let mut compact_f32: Vec<[f32; 2]> = Vec::new();
    let mut compact_f64: Vec<[f64; 2]> = Vec::new();
    let mut get_vid = |old: u32| -> u32 {
        let slot = &mut used[old as usize];
        if *slot == u32::MAX {
            let nid = compact_verts.len() as u32;
            let p64 = dequantize(graph.vertices[old as usize]);
            compact_verts.push(LodVertex { id: nid, pos: Point2::new(p64[0], p64[1]) });
            compact_f64.push(p64);
            compact_f32.push([p64[0] as f32, p64[1] as f32]);
            *slot = nid;
        }
        *slot
    };

    let mut edges: Vec<[usize; 2]> = Vec::new();
    let mut edge_sides: HashMap<(u32, u32), (u16, u16, bool)> = HashMap::new();
    let mut borders: Vec<Border> = Vec::with_capacity(graph.arcs.len());
    for arc in &graph.arcs {
        let mut pts: Vec<[f32; 2]> = Vec::with_capacity(arc.verts.len() + usize::from(arc.closed));
        let mut vids: Vec<u32> = Vec::with_capacity(arc.verts.len());
        for &old_v in &arc.verts {
            let v = get_vid(old_v);
            vids.push(v);
            let p64 = dequantize(graph.vertices[old_v as usize]);
            pts.push([p64[0] as f32, p64[1] as f32]);
        }
        if arc.closed && !pts.is_empty() {
            pts.push(pts[0]);
        }
        let seg_count = if arc.closed { vids.len() } else { vids.len().saturating_sub(1) };
        for i in 0..seg_count {
            let u = vids[i];
            let v = vids[(i + 1) % vids.len()];
            if u == v {
                continue;
            }
            let (key, forward) = if u < v { ((u, v), true) } else { ((v, u), false) };
            edges.push([key.0 as usize, key.1 as usize]);
            // Store (left_when_going_key0_to_key1, right_when_going_key0_to_key1).
            let (l, r) = if forward { (arc.left, arc.right) } else { (arc.right, arc.left) };
            edge_sides.insert(key, (l, r, true));
        }
        borders.push(Border { left: arc.left, right: arc.right, points: pts });
    }

    let mut conflicts = 0usize;
    let cdt: ConstrainedDelaunayTriangulation<LodVertex> = ConstrainedDelaunayTriangulation::try_bulk_load_cdt(compact_verts, edges, |e| {
        if conflicts < 5 {
            eprintln!("warning: LOD {reported_error} conflict {:?} -> {:?}", compact_f64[e[0]], compact_f64[e[1]]);
        }
        conflicts += 1;
    })
    .map_err(|e| format!("LOD CDT failed: {e}"))?;

    let n_faces = cdt.num_inner_faces();
    let mut face_to_tri: HashMap<usize, u32> = HashMap::with_capacity(n_faces);
    let mut tri_verts: Vec<[u32; 3]> = Vec::with_capacity(n_faces);
    for face in cdt.inner_faces() {
        let [v0, v1, v2] = face.vertices();
        face_to_tri.insert(face.fix().index(), tri_verts.len() as u32);
        tri_verts.push([v0.data().id, v1.data().id, v2.data().id]);
    }
    let mut owners = vec![NO_PROVINCE; n_faces];
    let mut tri_nb = vec![[u32::MAX; 3]; n_faces];
    let mut tri_c = vec![[false; 3]; n_faces];
    let mut queue: VecDeque<u32> = VecDeque::new();
    let mut owner_conflicts = 0usize;

    for face in cdt.inner_faces() {
        let t_idx = face_to_tri[&face.fix().index()] as usize;
        for (k, edge) in face.adjacent_edges().iter().enumerate() {
            let is_c = edge.is_constraint_edge();
            tri_c[t_idx][k] = is_c;
            if let Some(&opp) = face_to_tri.get(&edge.rev().face().fix().index()) {
                tri_nb[t_idx][k] = opp;
            }
            if is_c {
                let u = edge.from().data().id;
                let v = edge.to().data().id;
                let (key, forward) = if u < v { ((u, v), true) } else { ((v, u), false) };
                if let Some(&(l, r, _)) = edge_sides.get(&key) {
                    let side_owner = if forward { l } else { r };
                    if owners[t_idx] == NO_PROVINCE {
                        if side_owner != NO_PROVINCE {
                            owners[t_idx] = side_owner;
                            queue.push_back(t_idx as u32);
                        }
                    } else if side_owner != NO_PROVINCE && owners[t_idx] != side_owner {
                        owner_conflicts += 1;
                    }
                }
            }
        }
    }

    // Also mark faces explicitly stamped as sea (`NO_PROVINCE`) so flood-fill cannot bleed across sea edges.
    let mut seen_sea = vec![false; n_faces];
    for face in cdt.inner_faces() {
        let t_idx = face_to_tri[&face.fix().index()] as usize;
        for edge in face.adjacent_edges() {
            if edge.is_constraint_edge() {
                let u = edge.from().data().id;
                let v = edge.to().data().id;
                let (key, forward) = if u < v { ((u, v), true) } else { ((v, u), false) };
                if let Some(&(l, r, _)) = edge_sides.get(&key)
                    && (if forward { l } else { r }) == NO_PROVINCE
                {
                    seen_sea[t_idx] = true;
                }
            }
        }
    }

    while let Some(t) = queue.pop_front() {
        let own = owners[t as usize];
        for k in 0..3 {
            if tri_c[t as usize][k] {
                continue;
            }
            let nb = tri_nb[t as usize][k];
            if nb == u32::MAX || seen_sea[nb as usize] {
                continue;
            }
            if owners[nb as usize] == NO_PROVINCE {
                owners[nb as usize] = own;
                queue.push_back(nb);
            } else if owners[nb as usize] != own {
                owner_conflicts += 1;
            }
        }
    }
    if owner_conflicts > 0 {
        eprintln!("warning: LOD error={reported_error}: {owner_conflicts} face owner conflicts");
    }

    // Bucket triangles per province and emit per-province vertex slices (ensures strict ownership per vertex).
    let mut prov_tris: Vec<Vec<[u32; 3]>> = vec![Vec::new(); n_provinces];
    for (t_idx, &own) in owners.iter().enumerate() {
        if own == NO_PROVINCE {
            continue;
        }
        let mut tv = tri_verts[t_idx];
        // Confirm CCW winding in f32 (rounding from f64 could flatten sub-ulp slivers).
        let a = compact_f32[tv[0] as usize];
        let b = compact_f32[tv[1] as usize];
        let c = compact_f32[tv[2] as usize];
        let cross32 = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if cross32 == 0.0 {
            let a64 = compact_f64[tv[0] as usize];
            let b64 = compact_f64[tv[1] as usize];
            let c64 = compact_f64[tv[2] as usize];
            if tri_cross_f64(a64, b64, c64) <= 0.0 {
                tv.swap(1, 2);
            }
            continue;
        }
        if cross32 < 0.0 {
            tv.swap(1, 2);
        }
        prov_tris[own as usize].push(tv);
    }

    // Collect border arc indices touching each province so vertices are emitted in border-walk order
    // (dramatically improves packed delta compression and cache locality).
    let mut prov_arc_verts: Vec<Vec<u32>> = vec![Vec::new(); n_provinces];
    for arc in &graph.arcs {
        if (arc.left as usize) < n_provinces {
            for &old_v in &arc.verts {
                prov_arc_verts[arc.left as usize].push(used[old_v as usize]);
            }
        }
        if arc.right != NO_PROVINCE && (arc.right as usize) < n_provinces {
            for &old_v in arc.verts.iter().rev() {
                prov_arc_verts[arc.right as usize].push(used[old_v as usize]);
            }
        }
    }

    let mut positions: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut ranges: Vec<[u32; 2]> = Vec::with_capacity(n_provinces);
    let mut remap_val = vec![0u32; compact_f32.len()];
    let mut remap_gen = vec![0u32; compact_f32.len()];
    for (p, tlist) in prov_tris.iter().enumerate() {
        let epoch = (p + 1) as u32;
        let start = indices.len() as u32;
        // Mark vertices actually referenced by this province's triangles, then emit them in border order.
        let mut used_in_p: HashMap<u32, ()> = HashMap::with_capacity(tlist.len() * 2);
        for &tv in tlist {
            for v in tv {
                used_in_p.insert(v, ());
            }
        }
        for &v in &prov_arc_verts[p] {
            let vi = v as usize;
            if used_in_p.contains_key(&v) && remap_gen[vi] != epoch {
                let nv = positions.len() as u32;
                positions.push(compact_f32[vi]);
                remap_gen[vi] = epoch;
                remap_val[vi] = nv;
            }
        }
        // Emit any remaining vertex (e.g. interior Steiner point) deterministically.
        for &tv in tlist {
            for v in tv {
                let vi = v as usize;
                if remap_gen[vi] != epoch {
                    let nv = positions.len() as u32;
                    positions.push(compact_f32[vi]);
                    remap_gen[vi] = epoch;
                    remap_val[vi] = nv;
                }
            }
        }

        // Order triangles in dual-graph DFS order so consecutive triangles share edges (rotated to [u, v, w]).
        let ordered = order_tris_dfs(tlist, &remap_val);
        for tv in ordered {
            indices.push(tv[0]);
            indices.push(tv[1]);
            indices.push(tv[2]);
        }
        let end = indices.len() as u32;
        ranges.push([start, end]);
    }

    Ok((Lod { error: reported_error, positions, indices, ranges, borders }, conflicts))
}

/// Orders one province's CCW triangles by DFS over internal shared edges, rotating each child
/// triangle to `[u, v, w]` where `(u, v)` matches the popped parent opposite edge.
fn order_tris_dfs(tlist: &[[u32; 3]], remap: &[u32]) -> Vec<[u32; 3]> {
    if tlist.is_empty() {
        return Vec::new();
    }
    let tris: Vec<[u32; 3]> = tlist.iter().map(|t| [remap[t[0] as usize], remap[t[1] as usize], remap[t[2] as usize]]).collect();
    let mut dir_edge_to_tri: HashMap<(u32, u32), Vec<usize>> = HashMap::with_capacity(tris.len() * 3);
    for (ti, t) in tris.iter().enumerate() {
        dir_edge_to_tri.entry((t[0], t[1])).or_default().push(ti);
        dir_edge_to_tri.entry((t[1], t[2])).or_default().push(ti);
        dir_edge_to_tri.entry((t[2], t[0])).or_default().push(ti);
    }

    let mut visited = vec![false; tris.len()];
    let mut out = Vec::with_capacity(tris.len());
    let mut stack: Vec<(u32, u32)> = Vec::new();

    for root in 0..tris.len() {
        if visited[root] {
            continue;
        }
        visited[root] = true;
        let t = tris[root];
        out.push(t);
        stack.push((t[0], t[2]));
        stack.push((t[2], t[1]));
        stack.push((t[1], t[0]));

        while let Some((u, v)) = stack.pop() {
            let Some(cands) = dir_edge_to_tri.get(&(u, v)) else { continue };
            let Some(&next_ti) = cands.iter().find(|&&ti| !visited[ti]) else { continue };
            visited[next_ti] = true;
            let nt = tris[next_ti];
            let rot = if nt[0] == u && nt[1] == v {
                [nt[0], nt[1], nt[2]]
            } else if nt[1] == u && nt[2] == v {
                [nt[1], nt[2], nt[0]]
            } else {
                [nt[2], nt[0], nt[1]]
            };
            out.push(rot);
            stack.push((rot[0], rot[2]));
            stack.push((rot[2], rot[1]));
        }
    }
    out
}

/// Computes symmetric sorted land-neighbour lists from a LOD's borders.
pub fn neighbours_from_borders(borders: &[Border], n_provinces: usize, min_border_units: f64) -> Vec<Vec<u16>> {
    let mut lengths: HashMap<(u16, u16), f64> = HashMap::new();
    for b in borders {
        if b.right == NO_PROVINCE || b.left == b.right {
            continue;
        }
        let key = if b.left < b.right { (b.left, b.right) } else { (b.right, b.left) };
        let pts64: Vec<[f64; 2]> = b.points.iter().map(|p| [p[0] as f64, p[1] as f64]).collect();
        *lengths.entry(key).or_insert(0.0) += polyline_length(&pts64);
    }
    let mut out = vec![Vec::new(); n_provinces];
    for ((a, b), len) in lengths {
        if len >= min_border_units {
            out[a as usize].push(b);
            out[b as usize].push(a);
        }
    }
    for nbs in &mut out {
        nbs.sort_unstable();
        nbs.dedup();
    }
    out
}

/// Computes the exact maximum distance between vertices of `fine` and simplified polylines of `coarse` (for LOD reporting).
pub fn max_arc_deviation(fine: &ArcGraph, coarse: &ArcGraph) -> f64 {
    let mut max_d = 0.0_f64;
    for (fa, ca) in fine.arcs.iter().zip(coarse.arcs.iter()) {
        let cpts: Vec<[f64; 2]> = ca.verts.iter().map(|&v| dequantize(coarse.vertices[v as usize])).collect();
        let segs = if ca.closed { cpts.len() } else { cpts.len().saturating_sub(1) };
        for &fv in &fa.verts {
            let p = dequantize(fine.vertices[fv as usize]);
            let mut best = f64::INFINITY;
            for i in 0..segs {
                best = best.min(point_to_seg_dist_sq(p, cpts[i], cpts[(i + 1) % cpts.len()]));
            }
            if best.is_finite() {
                max_d = max_d.max(best.sqrt());
            }
        }
    }
    max_d
}

/// Total Euclidean length of a list of points using `f64` coords (utility for tests/checks).
pub fn _check_dist_helper(a: [f32; 2], b: [f32; 2]) -> f64 {
    dist_sq([a[0] as f64, a[1] as f64], [b[0] as f64, b[1] as f64]).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bake::config::BakeConfig;
    use crate::bake::geom::quantize;
    use crate::bake::planar::{InputProvince, build_planar_map};

    #[test]
    fn builds_shared_arcs_and_simplifies_without_losing_tiny_province() {
        let mut ring_big = Vec::new();
        for i in 0..=20 {
            let x = i as f64 * 0.5;
            let y = if i % 2 == 0 { 0.0 } else { 0.02 };
            ring_big.push(quantize([x, y]));
        }
        ring_big.extend([quantize([10.0, 10.0]), quantize([0.0, 10.0])]);
        let ring_small = vec![quantize([10.0, 0.0]), quantize([10.4, 0.0]), quantize([10.4, 0.4]), quantize([10.0, 0.4])];
        let cfg = BakeConfig::from_toml(
            r#"
source_geojson = "ne.geojson"
gap_tolerance_km = 0.0
lod_errors = [0.05]
"#,
        )
        .unwrap();
        let pm = build_planar_map(
            &[
                InputProvince { id: "AA-1".into(), name: "Big".into(), country_code: "AA".into(), rings: vec![ring_big] },
                InputProvince { id: "SM-1".into(), name: "Tiny".into(), country_code: "SM".into(), rings: vec![ring_small] },
            ],
            &cfg,
        )
        .unwrap();
        let graph = extract_arcs(&pm);
        assert!(graph.arcs.iter().any(|a| a.left == 0 && a.right == 1), "shared border arc expected");
        let simp = simplify_arcs(&graph, 0.05);
        let (lod, conflicts) = build_lod(&simp, 2, 0.0).unwrap();
        assert_eq!(conflicts, 0);
        assert!(lod.ranges[0][1] > lod.ranges[0][0]);
        assert!(lod.ranges[1][1] > lod.ranges[1][0], "tiny province must keep triangles");
        let nbs = neighbours_from_borders(&lod.borders, 2, 0.01);
        assert_eq!(nbs, vec![vec![1], vec![0]]);
    }
}
