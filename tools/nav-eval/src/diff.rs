//! Differences between two baked meshes: connectivity of sample points and a walkable cell map.

use std::collections::BTreeMap;

use crate::checks::{component_labels, ray_y_on_tri_xz};
use crate::types::EvalMesh;

/// How far a sample point may be from a polygon, horizontally and vertically, and how far two
/// heights of one cell may differ and still be the same floor.
pub const TOLERANCE_M: f32 = 0.5;

/// Edge length of a cell of the difference map.
pub const CELL_M: f32 = 0.125;

/// SplitMix64: a small fixed generator, so every run samples the same points.
pub struct Rng(pub u64);

impl Rng {
    /// Next value in `[0, 1)`.
    pub fn unit(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }
}

type Triangle = [[f32; 3]; 3];

fn fan<'a>(mesh: &'a EvalMesh, poly: &'a [usize]) -> impl Iterator<Item = Triangle> + 'a {
    (1..poly.len().saturating_sub(1)).map(move |i| [mesh.vertices[poly[0]], mesh.vertices[poly[i]], mesh.vertices[poly[i + 1]]])
}

fn area_xz([a, b, c]: Triangle) -> f32 {
    0.5 * ((b[0] - a[0]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[0] - a[0])).abs()
}

/// `n` points on the mesh, uniform by horizontal area.
pub fn sample_points(mesh: &EvalMesh, n: usize, rng: &mut Rng) -> Vec<[f32; 3]> {
    let triangles: Vec<Triangle> = mesh.polys.iter().flat_map(|p| fan(mesh, p)).collect();
    let total: f32 = triangles.iter().map(|&t| area_xz(t)).sum();
    if total <= 0.0 {
        return Vec::new();
    }
    (0..n)
        .map(|_| {
            let mut left = rng.unit() * total;
            let mut chosen = triangles[triangles.len() - 1];
            for &t in &triangles {
                left -= area_xz(t);
                if left < 0.0 {
                    chosen = t;
                    break;
                }
            }
            let [a, b, c] = chosen;
            let (mut u, mut v) = (rng.unit(), rng.unit());
            if u + v > 1.0 {
                (u, v) = (1.0 - u, 1.0 - v);
            }
            std::array::from_fn(|k| a[k] + u * (b[k] - a[k]) + v * (c[k] - a[k]))
        })
        .collect()
}

/// Horizontal distance from `p` to the polygon and the polygon height at the closest place.
fn closest(mesh: &EvalMesh, poly: &[usize], p: [f32; 3]) -> (f32, f32) {
    if let Some(y) = fan(mesh, poly).find_map(|[a, b, c]| ray_y_on_tri_xz(p[0], p[2], a, b, c)) {
        return (0.0, y);
    }
    let mut best = (f32::MAX, 0.0);
    for i in 0..poly.len() {
        let a = mesh.vertices[poly[i]];
        let b = mesh.vertices[poly[(i + 1) % poly.len()]];
        let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
        let len2 = dx * dx + dz * dz;
        let t = if len2 > 1e-12 { (((p[0] - a[0]) * dx + (p[2] - a[2]) * dz) / len2).clamp(0.0, 1.0) } else { 0.0 };
        let distance = (a[0] + t * dx - p[0]).hypot(a[2] + t * dz - p[2]);
        if distance < best.0 {
            best = (distance, a[1] + t * (b[1] - a[1]));
        }
    }
    best
}

/// The nearest polygon with a height difference and a horizontal distance of at most `TOLERANCE_M`.
pub fn locate(mesh: &EvalMesh, p: [f32; 3]) -> Option<usize> {
    mesh.polys
        .iter()
        .enumerate()
        .filter_map(|(i, poly)| {
            let (distance, y) = closest(mesh, poly, p);
            let dy = (y - p[1]).abs();
            (distance <= TOLERANCE_M && dy <= TOLERANCE_M).then_some((i, distance, dy))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)))
        .map(|(i, ..)| i)
}

/// A point pair that is connected in exactly one of the two meshes.
#[derive(Clone, Copy, Debug)]
pub struct PairDiff {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub in_a: bool,
    pub in_b: bool,
}

/// Result of comparing which sample points are connected.
#[derive(Debug, Default)]
pub struct Connectivity {
    pub points: usize,
    pub differing: Vec<PairDiff>,
    /// Points with no polygon of mesh A (B) in reach. A pair with such a point is not connected there.
    pub missing_a: Vec<[f32; 3]>,
    pub missing_b: Vec<[f32; 3]>,
}

/// Compare the connectivity of `per_mesh` points sampled from each mesh.
pub fn connectivity(a: &EvalMesh, b: &EvalMesh, per_mesh: usize, rng: &mut Rng) -> Connectivity {
    let mut points = sample_points(a, per_mesh, rng);
    points.extend(sample_points(b, per_mesh, rng));
    let mut out = Connectivity { points: points.len(), ..Default::default() };
    let components = |mesh: &EvalMesh, missing: &mut Vec<[f32; 3]>| -> Vec<Option<usize>> {
        let labels = component_labels(mesh);
        points
            .iter()
            .map(|&p| {
                let found = locate(mesh, p).map(|i| labels[i]);
                if found.is_none() {
                    missing.push(p);
                }
                found
            })
            .collect()
    };
    let in_a = components(a, &mut out.missing_a);
    let in_b = components(b, &mut out.missing_b);
    for i in 0..points.len() {
        for j in i + 1..points.len() {
            let a = in_a[i].is_some() && in_a[i] == in_a[j];
            let b = in_b[i].is_some() && in_b[i] == in_b[j];
            if a != b {
                out.differing.push(PairDiff { from: points[i], to: points[j], in_a: a, in_b: b });
            }
        }
    }
    out
}

/// Which mesh alone covers a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    A,
    B,
}

/// Connected cells covered by only one mesh.
#[derive(Clone, Copy, Debug)]
pub struct Cluster {
    pub side: Side,
    pub area: f32,
    /// Mean of the cell centres; for a ring shaped cluster it lies outside the cells.
    pub centre: [f32; 3],
    pub min: [f32; 3],
    pub max: [f32; 3],
}

/// Difference of the walkable cells of two meshes.
#[derive(Debug, Default)]
pub struct CellDiff {
    pub only_a: f32,
    pub only_b: f32,
    /// Largest first.
    pub clusters: Vec<Cluster>,
}

type Cells = BTreeMap<(i32, i32), Vec<f32>>;

/// Floor heights of the mesh at every cell centre `(ix, iz)`.
fn rasterize(mesh: &EvalMesh) -> Cells {
    let mut cells = Cells::new();
    let cell = |v: f32| (v / CELL_M).floor() as i32;
    for poly in &mesh.polys {
        for [a, b, c] in fan(mesh, poly) {
            for ix in cell(a[0].min(b[0]).min(c[0]))..=cell(a[0].max(b[0]).max(c[0])) {
                for iz in cell(a[2].min(b[2]).min(c[2]))..=cell(a[2].max(b[2]).max(c[2])) {
                    let (x, z) = ((ix as f32 + 0.5) * CELL_M, (iz as f32 + 0.5) * CELL_M);
                    if let Some(y) = ray_y_on_tri_xz(x, z, a, b, c) {
                        let heights = cells.entry((ix, iz)).or_default();
                        if heights.iter().all(|h| (h - y).abs() > TOLERANCE_M) {
                            heights.push(y);
                        }
                    }
                }
            }
        }
    }
    cells
}

/// Cells covered by only one mesh, clustered over 4-neighbours on the same floor.
pub fn cell_diff(a: &EvalMesh, b: &EvalMesh) -> CellDiff {
    let (cells_a, cells_b) = (rasterize(a), rasterize(b));
    let mut only: BTreeMap<(Side, i32, i32), Vec<f32>> = BTreeMap::new();
    for (side, mine, other) in [(Side::A, &cells_a, &cells_b), (Side::B, &cells_b, &cells_a)] {
        for (&(ix, iz), heights) in mine {
            let theirs = other.get(&(ix, iz)).map_or(&[][..], Vec::as_slice);
            for &y in heights {
                if theirs.iter().all(|h| (h - y).abs() > TOLERANCE_M) {
                    only.entry((side, ix, iz)).or_default().push(y);
                }
            }
        }
    }
    let cell_area = CELL_M * CELL_M;
    let mut out = CellDiff::default();
    // Every cell is removed from the map when it joins a cluster.
    while let Some((&first, _)) = only.first_key_value() {
        let mut take = |key: (Side, i32, i32), near: Option<f32>| -> Option<f32> {
            let heights = only.get_mut(&key)?;
            let at = heights.iter().position(|h| near.is_none_or(|y| (h - y).abs() <= TOLERANCE_M))?;
            let y = heights.swap_remove(at);
            if heights.is_empty() {
                only.remove(&key);
            }
            Some(y)
        };
        let side = first.0;
        let Some(y) = take(first, None) else { break };
        let mut stack = vec![(first.1, first.2, y)];
        let (mut count, mut sum) = (0u32, [0.0f64; 3]);
        let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
        while let Some((ix, iz, y)) = stack.pop() {
            let centre = [(ix as f32 + 0.5) * CELL_M, y, (iz as f32 + 0.5) * CELL_M];
            count += 1;
            for k in 0..3 {
                sum[k] += f64::from(centre[k]);
                min[k] = min[k].min(centre[k]);
                max[k] = max[k].max(centre[k]);
            }
            for (nx, nz) in [(ix - 1, iz), (ix + 1, iz), (ix, iz - 1), (ix, iz + 1)] {
                if let Some(ny) = take((side, nx, nz), Some(y)) {
                    stack.push((nx, nz, ny));
                }
            }
        }
        let area = count as f32 * cell_area;
        match side {
            Side::A => out.only_a += area,
            Side::B => out.only_b += area,
        }
        let centre = std::array::from_fn(|k| (sum[k] / f64::from(count)) as f32);
        out.clusters.push(Cluster { side, area, centre, min, max });
    }
    out.clusters.sort_by(|a, b| b.area.total_cmp(&a.area));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One square polygon `[x0, x0 + 2] x [0, 2]` per entry `(x0, y)`.
    fn squares(at: &[(f32, f32)]) -> EvalMesh {
        let mut mesh = EvalMesh {
            vertices: Vec::new(),
            raw_vertices: Vec::new(),
            polys: Vec::new(),
            neighbors: Vec::new(),
            extra_links: Vec::new(),
            areas: Vec::new(),
            regions: Vec::new(),
            max_verts_per_poly: 4,
            bmin: [0.0; 3],
            bmax: [0.0; 3],
            cs: 0.0,
            ch: 0.0,
            border_size: 0,
            detail_vert_count: 0,
            detail_tri_count: 0,
        };
        for &(x, y) in at {
            let base = mesh.vertices.len();
            mesh.vertices.extend([[x, y, 0.0], [x, y, 2.0], [x + 2.0, y, 2.0], [x + 2.0, y, 0.0]]);
            mesh.polys.push(vec![base, base + 1, base + 2, base + 3]);
            mesh.neighbors.push(vec![None; 4]);
        }
        mesh
    }

    #[test]
    fn missing_floor_is_one_cluster_and_storeys_stay_apart() {
        let a = squares(&[(0.0, 0.0), (0.0, 4.0)]);
        // A height difference below the tolerance is the same floor.
        let b = squares(&[(0.0, 0.03)]);
        let diff = cell_diff(&a, &b);
        assert_eq!((diff.only_a, diff.only_b, diff.clusters.len()), (4.0, 0.0, 1));
        let c = diff.clusters[0];
        assert_eq!((c.centre, c.side), ([1.0, 4.0, 1.0], Side::A));
    }

    #[test]
    fn a_lost_link_is_a_connectivity_difference_and_extra_links_count() {
        let mut a = squares(&[(0.0, 0.0), (2.0, 0.0)]);
        let b = squares(&[(0.0, 0.0), (2.0, 0.0)]);
        a.extra_links = vec![vec![1], vec![0]];
        assert_eq!(component_labels(&a), [0, 0]);
        let found = connectivity(&a, &b, 20, &mut Rng(1));
        assert!(!found.differing.is_empty() && found.differing.iter().all(|d| d.in_a && !d.in_b));
        assert!(found.missing_a.is_empty() && found.missing_b.is_empty());
        assert_eq!(locate(&a, [5.0, 0.0, 1.0]), None);
        assert_eq!(locate(&a, [4.4, 0.4, 1.0]), Some(1));
    }
}
