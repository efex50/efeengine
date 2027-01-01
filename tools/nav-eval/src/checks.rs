//! Semantic geometry checks: standing clearance, connectivity, storey isolation and tile seams.

use std::collections::VecDeque;

use crate::fixtures::{DOOR_HEIGHTS, DOOR_WIDTHS, SLOPE_ANGLES_DEG};
use crate::types::{BakeSpec, EvalMesh, MeshData};

/// Summary of clearance sampling across all polygons of an `EvalMesh`.
#[derive(Clone, Debug, Default)]
pub struct ClearanceReport {
    pub samples: usize,
    pub unsupported: usize,
    pub wall_violations: usize,
    pub ceiling_violations: usize,
    pub max_height_err: f32,
    pub max_wall_penetration: f32,
    pub max_ceiling_intrusion: f32,
    pub worst_sample: Option<[f32; 3]>,
}

/// Summary of reciprocal portal and winding checks on the raw baker output.
#[derive(Clone, Debug, Default)]
pub struct TopologyReport {
    pub poly_count: usize,
    pub ccw_xz_neg_count: usize,
    pub cw_xz_neg_count: usize,
    pub degenerate_count: usize,
    pub non_convex_count: usize,
    pub over_8_verts: usize,
    pub neighbor_edges: usize,
    pub reciprocal_ok: usize,
    pub reciprocal_mismatch: usize,
    pub edge_endpoint_mismatch: usize,
    pub max_y_spread: f32,
}

struct TriGeom {
    a: [f32; 3],
    b: [f32; 3],
    c: [f32; 3],
    norm_y: f32,
    ymin: f32,
    ymax: f32,
}

/// Exact-enough clearance verification: checks floor support, cylinder wall clearance and headroom.
pub fn check_clearance(mesh: &EvalMesh, src: &MeshData, spec: BakeSpec) -> ClearanceReport {
    let mut rep = ClearanceReport::default();
    // Precompute source triangle normals and Y bounds for fast rejection.
    let tris: Vec<TriGeom> = src
        .indices
        .iter()
        .map(|&[i0, i1, i2]| {
            let a = src.vertices[i0 as usize];
            let b = src.vertices[i1 as usize];
            let c = src.vertices[i2 as usize];
            let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let nx = e1[1] * e2[2] - e1[2] * e2[1];
            let ny = e1[2] * e2[0] - e1[0] * e2[2];
            let nz = e1[0] * e2[1] - e1[1] * e2[0];
            let len = (nx * nx + ny * ny + nz * nz).sqrt();
            let norm_y = if len > 1e-12 { ny / len } else { 0.0 };
            let ymin = a[1].min(b[1]).min(c[1]);
            let ymax = a[1].max(b[1]).max(c[1]);
            TriGeom { a, b, c, norm_y, ymin, ymax }
        })
        .collect();

    let slope_cos = spec.max_slope_deg.to_radians().cos() - 1e-4;
    // Allow small conservative quantization tolerance (half a cell size for walls, one cell_height for ceilings/support).
    let wall_tol = 0.5 * spec.cell_size + 0.02;
    let ceil_tol = 2.0 * spec.cell_height + 0.02;
    let support_tol = spec.max_step + 2.0 * spec.cell_height;

    for poly in &mesh.polys {
        if poly.len() < 3 {
            continue;
        }
        let pts: Vec<[f32; 3]> = poly.iter().map(|&vi| mesh.vertices[vi]).collect();
        let mut c = [0.0f32; 3];
        for p in &pts {
            c[0] += p[0];
            c[1] += p[1];
            c[2] += p[2];
        }
        let inv = 1.0 / pts.len() as f32;
        c[0] *= inv;
        c[1] *= inv;
        c[2] *= inv;

        // Sample centroid and interior points toward each vertex.
        let mut samples = Vec::with_capacity(1 + pts.len());
        samples.push(c);
        for p in &pts {
            samples.push([c[0] + 0.7 * (p[0] - c[0]), c[1] + 0.7 * (p[1] - c[1]), c[2] + 0.7 * (p[2] - c[2])]);
        }

        for s in samples {
            rep.samples += 1;
            // Find closest upward-facing walkable support triangle directly beneath/near s.y.
            let mut best_y: Option<f32> = None;
            let mut best_dist = f32::MAX;
            for t in &tris {
                if t.norm_y < slope_cos || t.ymin > s[1] + support_tol || t.ymax < s[1] - support_tol {
                    continue;
                }
                if let Some(hy) = ray_y_on_tri_xz(s[0], s[2], t.a, t.b, t.c) {
                    let d = (hy - s[1]).abs();
                    if d < best_dist {
                        best_dist = d;
                        best_y = Some(hy);
                    }
                }
            }
            let Some(sy) = best_y else {
                rep.unsupported += 1;
                if rep.worst_sample.is_none() {
                    rep.worst_sample = Some(s);
                }
                continue;
            };
            if best_dist > rep.max_height_err {
                rep.max_height_err = best_dist;
            }
            if best_dist > support_tol {
                rep.unsupported += 1;
            }

            // Cylinder span: [sy + max_step + 0.03, sy + height - 0.03]
            let y_lo = sy + spec.max_step + 0.03;
            let y_hi = sy + spec.height - 0.03;
            let mut wall_bad = false;
            let mut ceil_bad = false;
            for t in &tris {
                if t.ymax <= y_lo || t.ymin >= y_hi {
                    continue;
                }
                // Check exact distance from (s.x, s.z) to triangle clipped to [y_lo, y_hi].
                let d_xz = dist_xz_point_to_clipped_tri(s[0], s[2], t.a, t.b, t.c, y_lo, y_hi);
                if d_xz < spec.radius - wall_tol {
                    // Distinguish downward-facing/horizontal ceiling from vertical wall/obstacle.
                    if t.norm_y < -0.5 {
                        // Ceiling intrusion depth from required standing height down to triangle hit.
                        let intrusion = (sy + spec.height) - t.ymin;
                        if intrusion > ceil_tol {
                            ceil_bad = true;
                            if intrusion > rep.max_ceiling_intrusion {
                                rep.max_ceiling_intrusion = intrusion;
                                rep.worst_sample = Some(s);
                            }
                        }
                    } else if t.norm_y < 0.7 {
                        let pen = spec.radius - d_xz;
                        wall_bad = true;
                        if pen > rep.max_wall_penetration {
                            rep.max_wall_penetration = pen;
                            rep.worst_sample = Some(s);
                        }
                    }
                }
            }
            if wall_bad {
                rep.wall_violations += 1;
            }
            if ceil_bad {
                rep.ceiling_violations += 1;
            }
        }
    }
    rep
}

/// Inspect winding in efeengine's `Ground3D` plane `(x, -z)`, convexity, and neighbor reciprocity.
pub fn check_topology(mesh: &EvalMesh) -> TopologyReport {
    let mut rep = TopologyReport { poly_count: mesh.polys.len(), ..Default::default() };
    for (pi, poly) in mesh.polys.iter().enumerate() {
        if poly.len() > 8 {
            rep.over_8_verts += 1;
        }
        let pts: Vec<(f32, f32)> = poly.iter().map(|&vi| (mesh.vertices[vi][0], -mesh.vertices[vi][2])).collect();
        let mut ymin = f32::MAX;
        let mut ymax = f32::MIN;
        for &vi in poly {
            ymin = ymin.min(mesh.vertices[vi][1]);
            ymax = ymax.max(mesh.vertices[vi][1]);
        }
        let spread = ymax - ymin;
        if spread > rep.max_y_spread {
            rep.max_y_spread = spread;
        }
        let mut area2 = 0.0f64;
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            area2 += f64::from(a.0) * f64::from(b.1) - f64::from(b.0) * f64::from(a.1);
        }
        if area2.abs() < 1e-8 {
            rep.degenerate_count += 1;
        } else if area2 > 0.0 {
            rep.ccw_xz_neg_count += 1;
        } else {
            rep.cw_xz_neg_count += 1;
        }
        let sign = if area2 >= 0.0 { 1.0 } else { -1.0 };
        let mut convex = true;
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            let c = pts[(i + 2) % pts.len()];
            let cross = f64::from(b.0 - a.0) * f64::from(c.1 - a.1) - f64::from(b.1 - a.1) * f64::from(c.0 - a.0);
            if cross * sign < -1e-6 {
                convex = false;
                break;
            }
        }
        if !convex {
            rep.non_convex_count += 1;
        }

        for (ei, nb) in mesh.neighbors[pi].iter().enumerate() {
            let Some(ni) = *nb else { continue };
            rep.neighbor_edges += 1;
            let va = poly[ei];
            let vb = poly[(ei + 1) % poly.len()];
            if ni >= mesh.polys.len() {
                rep.reciprocal_mismatch += 1;
                continue;
            }
            let npoly = &mesh.polys[ni];
            let nnb = &mesh.neighbors[ni];
            let found = nnb.iter().enumerate().find(|&(_, back)| *back == Some(pi));
            match found {
                None => rep.reciprocal_mismatch += 1,
                Some((nei, _)) => {
                    rep.reciprocal_ok += 1;
                    let na = npoly[nei];
                    let nbv = npoly[(nei + 1) % npoly.len()];
                    if na != vb || nbv != va {
                        rep.edge_endpoint_mismatch += 1;
                    }
                }
            }
        }
    }
    rep
}

/// Find a polygon covering `(x, z)` in XZ whose centroid Y lies within `[y_min, y_max]`.
pub fn find_poly_at(mesh: &EvalMesh, x: f32, z: f32, y_min: f32, y_max: f32) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    let y_mid = 0.5 * (y_min + y_max);
    for (pi, poly) in mesh.polys.iter().enumerate() {
        let mut cy = 0.0f32;
        for &vi in poly {
            cy += mesh.vertices[vi][1];
        }
        cy /= poly.len() as f32;
        if cy < y_min || cy > y_max {
            continue;
        }
        if point_in_poly_xz(mesh, poly, x, z) {
            let d = (cy - y_mid).abs();
            if best.is_none_or(|(_, bd)| d < bd) {
                best = Some((pi, d));
            }
        }
    }
    best.map(|(i, _)| i)
}

/// BFS connectivity between `start` and `goal`, skipping any polygon where `blocked[p]` is true.
pub fn reachable(mesh: &EvalMesh, start: usize, goal: usize, blocked: &[bool]) -> bool {
    if blocked.get(start).copied().unwrap_or(true) || blocked.get(goal).copied().unwrap_or(true) {
        return false;
    }
    let mut seen = vec![false; mesh.polys.len()];
    let mut q = VecDeque::new();
    seen[start] = true;
    q.push_back(start);
    while let Some(u) = q.pop_front() {
        if u == goal {
            return true;
        }
        for v in mesh.links_of(u) {
            if v < mesh.polys.len() && !blocked[v] && !seen[v] {
                seen[v] = true;
                q.push_back(v);
            }
        }
    }
    false
}

/// Connected component of every polygon, numbered from 0 in order of the first polygon.
pub fn component_labels(mesh: &EvalMesh) -> Vec<usize> {
    let n = mesh.polys.len();
    let mut labels = vec![usize::MAX; n];
    let mut next = 0usize;
    let mut stack = Vec::new();
    for i in 0..n {
        if labels[i] != usize::MAX {
            continue;
        }
        labels[i] = next;
        stack.push(i);
        while let Some(u) = stack.pop() {
            for v in mesh.links_of(u) {
                if v < n && labels[v] == usize::MAX {
                    labels[v] = next;
                    stack.push(v);
                }
            }
        }
        next += 1;
    }
    labels
}

/// Fixture-specific semantic verdict strings (`"PASS: ..."` or `"FAIL: ..."`).
pub fn check_fixture(name: &str, mesh: &EvalMesh) -> Vec<String> {
    let no_block = vec![false; mesh.polys.len()];
    let mut out = Vec::new();
    match name {
        "flat_obstacles" => {
            let pts = [(2.0, 2.0), (18.0, 2.0), (2.0, 18.0), (18.0, 18.0)];
            let p0 = find_poly_at(mesh, pts[0].0, pts[0].1, -0.5, 0.5);
            for &(x, z) in &pts[1..] {
                let p = find_poly_at(mesh, x, z, -0.5, 0.5);
                let ok = matches!((p0, p), (Some(a), Some(b)) if reachable(mesh, a, b, &no_block));
                out.push(format!("corner({x},{z}) reachable={ok}"));
            }
            let b0 = find_poly_at(mesh, 5.0, 5.0, -0.5, 0.5);
            let b1 = find_poly_at(mesh, 11.5, 9.5, -0.5, 0.5);
            let b2 = find_poly_at(mesh, 15.0, 5.0, -0.5, 0.5);
            let leak = [b0, b1, b2].into_iter().any(|b| matches!((p0, b), (Some(a), Some(bb)) if reachable(mesh, a, bb, &no_block)));
            out.push(format!("hollow_box_islands=[{},{},{}] box_reachable={leak}", b0.is_some(), b1.is_some(), b2.is_some()));
        }
        "slopes" => {
            let run = 4.0f32;
            for (i, &deg) in SLOPE_ANGLES_DEG.iter().enumerate() {
                let cx = i as f32 * 5.0 + 1.5;
                let rise = run * deg.to_radians().tan();
                let s = find_poly_at(mesh, cx, 1.5, -0.5, 0.5);
                let g = find_poly_at(mesh, cx, 3.0 + run + 1.5, rise - 0.5, rise + 0.5);
                let ok = matches!((s, g), (Some(a), Some(b)) if reachable(mesh, a, b, &no_block));
                out.push(format!("slope_{deg}deg={ok}"));
            }
        }
        "stairs" => {
            let s0 = find_poly_at(mesh, 1.5, 1.5, -0.5, 0.5);
            let g0 = find_poly_at(mesh, 1.5, 12.5, 4.5, 5.5);
            out.push(format!("stair20={}", matches!((s0, g0), (Some(a), Some(b)) if reachable(mesh, a, b, &no_block))));
            let s1 = find_poly_at(mesh, 6.5, 1.5, -0.5, 0.5);
            let g1 = find_poly_at(mesh, 6.5, 4.5, -0.1, 0.6);
            out.push(format!("step_0.25m={}", matches!((s1, g1), (Some(a), Some(b)) if reachable(mesh, a, b, &no_block))));
            let s2 = find_poly_at(mesh, 11.5, 1.5, -0.5, 0.5);
            let g2 = find_poly_at(mesh, 11.5, 4.5, 0.1, 0.9);
            out.push(format!("step_0.45m={}", matches!((s2, g2), (Some(a), Some(b)) if reachable(mesh, a, b, &no_block))));
            let s3 = find_poly_at(mesh, 16.5, 2.0, -0.5, 0.5);
            let g3 = find_poly_at(mesh, 16.5, 6.0, -0.5, 0.5);
            out.push(format!("curb_0.05m={}", matches!((s3, g3), (Some(a), Some(b)) if reachable(mesh, a, b, &no_block))));
        }
        "two_storeys" => {
            let ground = find_poly_at(mesh, 6.0, 6.0, -0.5, 0.5);
            let upper = find_poly_at(mesh, 6.0, 6.0, 3.5, 4.5);
            let connected = matches!((ground, upper), (Some(a), Some(b)) if reachable(mesh, a, b, &no_block));
            let mut blocked = vec![false; mesh.polys.len()];
            for (pi, poly) in mesh.polys.iter().enumerate() {
                let cx = poly.iter().map(|&v| mesh.vertices[v][0]).sum::<f32>() / poly.len() as f32;
                let cy = poly.iter().map(|&v| mesh.vertices[v][1]).sum::<f32>() / poly.len() as f32;
                if cx > 12.0 && cy > 0.35 && cy < 3.65 {
                    blocked[pi] = true;
                }
            }
            let without_stairs = matches!((ground, upper), (Some(a), Some(b)) if reachable(mesh, a, b, &blocked));
            out.push(format!("storeys_connected={connected}"));
            out.push(format!("connected_without_stairs={without_stairs}"));
            out.push(format!("has_ground={} has_upper={}", ground.is_some(), upper.is_some()));
        }
        "two_storeys_unconnected" => {
            let ground = find_poly_at(mesh, 6.0, 6.0, -0.5, 0.5);
            let bridge = find_poly_at(mesh, 6.0, 6.0, 3.5, 4.5);
            let leaked = matches!((ground, bridge), (Some(a), Some(b)) if reachable(mesh, a, b, &no_block));
            out.push(format!("has_ground={} has_bridge={} leaked={leaked}", ground.is_some(), bridge.is_some()));
        }
        "low_ceiling" => {
            for (i, &dh) in DOOR_HEIGHTS.iter().enumerate() {
                let cx = i as f32 * 4.0 + 2.0;
                let s = find_poly_at(mesh, cx, 2.0, -0.5, 0.5);
                let g = find_poly_at(mesh, cx, 6.5, -0.5, 0.5);
                let ok = matches!((s, g), (Some(a), Some(b)) if reachable(mesh, a, b, &no_block));
                out.push(format!("door_h_{dh:.2}m={ok}"));
            }
        }
        "narrow_doors" => {
            for (i, &dw) in DOOR_WIDTHS.iter().enumerate() {
                let cx = i as f32 * 4.0 + 2.0;
                let s = find_poly_at(mesh, cx, 2.0, -0.5, 0.5);
                let g = find_poly_at(mesh, cx, 6.5, -0.5, 0.5);
                let ok = matches!((s, g), (Some(a), Some(b)) if reachable(mesh, a, b, &no_block));
                out.push(format!("door_w_{dw:.2}m={ok}"));
            }
        }
        _ => {}
    }
    out
}

/// Compare vertices along tile seam `x = seam_x` between left and right tile meshes.
pub fn check_tile_seam(left: &EvalMesh, right: &EvalMesh, seam_x: f32, eps: f32) -> (usize, usize, usize) {
    let mut left_edges = Vec::new();
    let mut right_edges = Vec::new();
    for poly in &left.polys {
        for i in 0..poly.len() {
            let a = left.vertices[poly[i]];
            let b = left.vertices[poly[(i + 1) % poly.len()]];
            if (a[0] - seam_x).abs() <= eps && (b[0] - seam_x).abs() <= eps {
                left_edges.push((a[2].min(b[2]), a[2].max(b[2]), 0.5 * (a[1] + b[1])));
            }
        }
    }
    for poly in &right.polys {
        for i in 0..poly.len() {
            let a = right.vertices[poly[i]];
            let b = right.vertices[poly[(i + 1) % poly.len()]];
            if (a[0] - seam_x).abs() <= eps && (b[0] - seam_x).abs() <= eps {
                right_edges.push((a[2].min(b[2]), a[2].max(b[2]), 0.5 * (a[1] + b[1])));
            }
        }
    }
    let mut matched = 0usize;
    for &(lz0, lz1, ly) in &left_edges {
        if right_edges.iter().any(|&(rz0, rz1, ry)| (lz0 - rz0).abs() <= eps && (lz1 - rz1).abs() <= eps && (ly - ry).abs() <= 0.1) {
            matched += 1;
        }
    }
    (left_edges.len(), right_edges.len(), matched)
}

fn point_in_poly_xz(mesh: &EvalMesh, poly: &[usize], px: f32, pz: f32) -> bool {
    let mut pos = 0usize;
    let mut neg = 0usize;
    for i in 0..poly.len() {
        let a = mesh.vertices[poly[i]];
        let b = mesh.vertices[poly[(i + 1) % poly.len()]];
        let cross = (b[0] - a[0]) * (pz - a[2]) - (b[2] - a[2]) * (px - a[0]);
        if cross > 1e-5 {
            pos += 1;
        } else if cross < -1e-5 {
            neg += 1;
        }
    }
    pos == 0 || neg == 0
}

pub(crate) fn ray_y_on_tri_xz(px: f32, pz: f32, a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> Option<f32> {
    let v0x = c[0] - a[0];
    let v0z = c[2] - a[2];
    let v1x = b[0] - a[0];
    let v1z = b[2] - a[2];
    let v2x = px - a[0];
    let v2z = pz - a[2];
    let det = v0x * v1z - v1x * v0z;
    if det.abs() < 1e-10 {
        return None;
    }
    let inv = 1.0 / det;
    let u = (v2x * v1z - v1x * v2z) * inv;
    let v = (v0x * v2z - v2x * v0z) * inv;
    if u >= -1e-4 && v >= -1e-4 && u + v <= 1.0001 { Some(a[1] + u * (c[1] - a[1]) + v * (b[1] - a[1])) } else { None }
}

/// Exact distance in XZ from `(px, pz)` to triangle `(a, b, c)` clipped to `y in [y_lo, y_hi]`.
fn dist_xz_point_to_clipped_tri(px: f32, pz: f32, a: [f32; 3], b: [f32; 3], c: [f32; 3], y_lo: f32, y_hi: f32) -> f32 {
    let mut poly = vec![a, b, c];
    poly = clip_poly_y(poly, y_lo, true);
    if poly.is_empty() {
        return f32::MAX;
    }
    poly = clip_poly_y(poly, y_hi, false);
    if poly.is_empty() {
        return f32::MAX;
    }
    // Check if (px, pz) lies inside the projected convex polygon (only if it has non-zero XZ area).
    if poly.len() >= 3 {
        let mut area2 = 0.0f32;
        for i in 0..poly.len() {
            let p = poly[i];
            let q = poly[(i + 1) % poly.len()];
            area2 += p[0] * q[2] - q[0] * p[2];
        }
        if area2.abs() > 1e-6 {
            let mut pos = 0;
            let mut neg = 0;
            for i in 0..poly.len() {
                let p = poly[i];
                let q = poly[(i + 1) % poly.len()];
                let cr = (q[0] - p[0]) * (pz - p[2]) - (q[2] - p[2]) * (px - p[0]);
                if cr > 1e-6 {
                    pos += 1;
                } else if cr < -1e-6 {
                    neg += 1;
                }
            }
            if pos == 0 || neg == 0 {
                return 0.0;
            }
        }
    }
    let mut min_d2 = f32::MAX;
    for i in 0..poly.len() {
        let p = poly[i];
        let q = poly[(i + 1) % poly.len()];
        let dx = q[0] - p[0];
        let dz = q[2] - p[2];
        let len2 = dx * dx + dz * dz;
        let t = if len2 > 1e-12 { ((px - p[0]) * dx + (pz - p[2]) * dz) / len2 } else { 0.0 }.clamp(0.0, 1.0);
        let ex = p[0] + t * dx - px;
        let ez = p[2] + t * dz - pz;
        min_d2 = min_d2.min(ex * ex + ez * ez);
    }
    min_d2.sqrt()
}

fn clip_poly_y(input: Vec<[f32; 3]>, plane_y: f32, keep_above: bool) -> Vec<[f32; 3]> {
    let mut out = Vec::with_capacity(input.len() + 1);
    let inside = |y: f32| if keep_above { y >= plane_y } else { y <= plane_y };
    let n = input.len();
    for i in 0..n {
        let a = input[i];
        let b = input[(i + 1) % n];
        let ia = inside(a[1]);
        let ib = inside(b[1]);
        if ia {
            out.push(a);
        }
        if ia != ib {
            let t = (plane_y - a[1]) / (b[1] - a[1]);
            out.push([a[0] + t * (b[0] - a[0]), plane_y, a[2] + t * (b[2] - a[2])]);
        }
    }
    out
}
