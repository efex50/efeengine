//! Conversion from `Lod` triangles and border polylines into static GPU vertex and instance arrays.

use efeengine_core::bytemuck::{Pod, Zeroable};

use crate::map::{Border, Lod};

/// One vertex of the static province mesh.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct ProvinceVertex {
    pub pos: [f32; 2],
    pub province: u32,
}

/// One border segment instance; `sides` packs `left as u32 | ((right as u32) << 16)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct BorderSegment {
    pub a: [f32; 2],
    pub b: [f32; 2],
    pub sides: u32,
}

impl BorderSegment {
    pub fn new(a: [f32; 2], b: [f32; 2], left: u16, right: u16) -> Self {
        Self { a, b, sides: u32::from(left) | (u32::from(right) << 16) }
    }

    pub fn left(self) -> u16 {
        (self.sides & 0xFFFF) as u16
    }

    pub fn right(self) -> u16 {
        (self.sides >> 16) as u16
    }
}

/// Static CPU-side geometry built once per `Lod`.
#[derive(Debug, Clone, PartialEq)]
pub struct LodGeometry {
    pub vertices: Vec<ProvinceVertex>,
    pub indices: Vec<u32>,
    pub segments: Vec<BorderSegment>,
}

/// Builds province vertices and indices from a `Lod`. If two provinces ever share a vertex index
/// in `lod.positions`, the vertex is duplicated so every vertex carries a single province id.
pub fn build_province_mesh(lod: &Lod) -> (Vec<ProvinceVertex>, Vec<u32>) {
    let mut owner = vec![u32::MAX; lod.positions.len()];
    let mut vertices: Vec<ProvinceVertex> = lod.positions.iter().map(|&pos| ProvinceVertex { pos, province: 0 }).collect();
    let mut indices = Vec::with_capacity(lod.indices.len());

    for (prov, &[start, end]) in lod.ranges.iter().enumerate() {
        let prov = prov as u32;
        let range = start as usize..end as usize;
        for &src in &lod.indices[range] {
            let slot = &mut owner[src as usize];
            if *slot == u32::MAX {
                *slot = prov;
                vertices[src as usize].province = prov;
                indices.push(src);
            } else if *slot == prov {
                indices.push(src);
            } else {
                let copy = vertices.len() as u32;
                vertices.push(ProvinceVertex { pos: lod.positions[src as usize], province: prov });
                indices.push(copy);
            }
        }
    }

    (vertices, indices)
}

/// Expands border polylines into flat drawable segments, skipping zero-length consecutive pairs.
pub fn build_border_segments(borders: &[Border]) -> Vec<BorderSegment> {
    let est: usize = borders.iter().map(|b| b.points.len().saturating_sub(1)).sum();
    let mut out = Vec::with_capacity(est);
    for border in borders {
        for pair in border.points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            if dx * dx + dy * dy <= 0.0 {
                continue;
            }
            out.push(BorderSegment::new(a, b, border.left, border.right));
        }
    }
    out
}

/// Builds both the province mesh and border segment instances for a `Lod`.
pub fn build_lod_geometry(lod: &Lod) -> LodGeometry {
    let (vertices, indices) = build_province_mesh(lod);
    let segments = build_border_segments(&lod.borders);
    LodGeometry { vertices, indices, segments }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::NO_PROVINCE;

    #[test]
    fn structs_have_expected_gpu_layout() {
        assert_eq!(std::mem::size_of::<ProvinceVertex>(), 12);
        assert_eq!(std::mem::size_of::<BorderSegment>(), 20);
        let seg = BorderSegment::new([1.0, 2.0], [3.0, 4.0], 7, NO_PROVINCE);
        assert_eq!(seg.left(), 7);
        assert_eq!(seg.right(), NO_PROVINCE);
    }

    #[test]
    fn build_province_mesh_duplicates_only_conflicting_shared_vertices() {
        let lod = Lod {
            error: 0.0,
            positions: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
            indices: vec![0, 1, 2, 1, 3, 2],
            ranges: vec![[0, 3], [3, 6]],
            borders: vec![],
        };
        let (verts, indices) = build_province_mesh(&lod);
        // Vertices 1 and 2 are referenced by both provinces, so they are duplicated once each.
        assert_eq!(verts.len(), 6);
        assert_eq!(indices.len(), 6);
        for &idx in &indices[0..3] {
            assert_eq!(verts[idx as usize].province, 0);
        }
        for &idx in &indices[3..6] {
            assert_eq!(verts[idx as usize].province, 1);
        }
        assert_eq!(verts[indices[4] as usize].pos, [1.0, 1.0]);
    }

    #[test]
    fn build_border_segments_expands_polylines_and_skips_degenerate_pairs() {
        let borders = vec![
            Border { left: 3, right: 9, points: vec![[0.0, 0.0], [0.0, 0.0], [5.0, 0.0], [5.0, 5.0], [0.0, 0.0]] },
            Border { left: 4, right: NO_PROVINCE, points: vec![[1.0, 1.0]] },
        ];
        let segs = build_border_segments(&borders);
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0], BorderSegment::new([0.0, 0.0], [5.0, 0.0], 3, 9));
        assert_eq!(segs[1], BorderSegment::new([5.0, 0.0], [5.0, 5.0], 3, 9));
        assert_eq!(segs[2], BorderSegment::new([5.0, 5.0], [0.0, 0.0], 3, 9));
    }
}
