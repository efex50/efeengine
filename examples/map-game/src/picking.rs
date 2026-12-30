//! Fast world-point to province picking over the finest LOD using a uniform CSR triangle grid.
//!
//! Triangles spanning at most `MAX_CELLS_PER_TRI` grid cells are indexed directly into those cells;
//! rare huge triangles go into a small overflow slice so grid memory stays bounded.

use std::sync::Arc;

use crate::map::MapData;

const TARGET_TRIS_PER_CELL: f32 = 12.0;
const MAX_DIM: usize = 256;
const MAX_CELLS: usize = 16_384;
const MAX_CELLS_PER_TRI: usize = 32;
const BOUNDS_PAD: f32 = 1e-3;

#[derive(Clone, Copy)]
struct TriRef {
    province: u16,
    /// Index into `lod.indices` (always a multiple of 3).
    start: u32,
}

/// Spatial index for point-in-province queries on `map.lods[0]`.
pub struct ProvincePicker {
    map: Arc<MapData>,
    bounds: [f32; 4],
    cols: usize,
    rows: usize,
    inv_cell_w: f32,
    inv_cell_h: f32,
    /// CSR offsets of length `cols * rows + 1`.
    offsets: Vec<u32>,
    entries: Vec<TriRef>,
    overflow: Vec<TriRef>,
}

impl ProvincePicker {
    /// Builds a uniform grid over the finest LOD's triangles.
    pub fn new(map: Arc<MapData>) -> Self {
        let bounds = [map.bounds[0] - BOUNDS_PAD, map.bounds[1] - BOUNDS_PAD, map.bounds[2] + BOUNDS_PAD, map.bounds[3] + BOUNDS_PAD];
        let Some(lod) = map.lods.first() else {
            return Self {
                map,
                bounds,
                cols: 0,
                rows: 0,
                inv_cell_w: 0.0,
                inv_cell_h: 0.0,
                offsets: Vec::new(),
                entries: Vec::new(),
                overflow: Vec::new(),
            };
        };

        let tri_count = lod.indices.len() / 3;
        let width = (bounds[2] - bounds[0]).max(1e-3);
        let height = (bounds[3] - bounds[1]).max(1e-3);
        let (cols, rows) = grid_dimensions(width, height, tri_count);
        let cell_count = cols * rows;
        let inv_cell_w = cols as f32 / width;
        let inv_cell_h = rows as f32 / height;

        let cell_range = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| -> Option<(usize, usize, usize, usize)> {
            let min_x = a[0].min(b[0]).min(c[0]);
            let max_x = a[0].max(b[0]).max(c[0]);
            let min_y = a[1].min(b[1]).min(c[1]);
            let max_y = a[1].max(b[1]).max(c[1]);
            let x0 = (((min_x - bounds[0]) * inv_cell_w).floor() as isize).clamp(0, cols as isize - 1) as usize;
            let x1 = (((max_x - bounds[0]) * inv_cell_w).floor() as isize).clamp(0, cols as isize - 1) as usize;
            let y0 = (((min_y - bounds[1]) * inv_cell_h).floor() as isize).clamp(0, rows as isize - 1) as usize;
            let y1 = (((max_y - bounds[1]) * inv_cell_h).floor() as isize).clamp(0, rows as isize - 1) as usize;
            let span = (x1 - x0 + 1).saturating_mul(y1 - y0 + 1);
            (span <= MAX_CELLS_PER_TRI).then_some((x0, x1, y0, y1))
        };

        let mut counts = vec![0u32; cell_count];
        let mut overflow = Vec::new();
        for (prov, range) in lod.ranges.iter().enumerate() {
            let prov_u16 = prov as u16;
            let mut start = range[0] as usize;
            let end = range[1] as usize;
            while start + 2 < end {
                let (a, b, c) = tri_vertices(lod.positions.as_slice(), lod.indices.as_slice(), start);
                if let Some((x0, x1, y0, y1)) = cell_range(a, b, c) {
                    for y in y0..=y1 {
                        let row_off = y * cols;
                        for x in x0..=x1 {
                            counts[row_off + x] += 1;
                        }
                    }
                } else {
                    overflow.push(TriRef { province: prov_u16, start: start as u32 });
                }
                start += 3;
            }
        }

        let mut offsets = Vec::with_capacity(cell_count + 1);
        let mut total = 0u32;
        offsets.push(0);
        for count in counts {
            total += count;
            offsets.push(total);
        }

        let mut entries = vec![TriRef { province: 0, start: 0 }; total as usize];
        let mut cursor = offsets[..cell_count].to_vec();
        for (prov, range) in lod.ranges.iter().enumerate() {
            let prov_u16 = prov as u16;
            let mut start = range[0] as usize;
            let end = range[1] as usize;
            while start + 2 < end {
                let (a, b, c) = tri_vertices(lod.positions.as_slice(), lod.indices.as_slice(), start);
                if let Some((x0, x1, y0, y1)) = cell_range(a, b, c) {
                    let item = TriRef { province: prov_u16, start: start as u32 };
                    for y in y0..=y1 {
                        let row_off = y * cols;
                        for x in x0..=x1 {
                            let idx = row_off + x;
                            let slot = cursor[idx] as usize;
                            entries[slot] = item;
                            cursor[idx] += 1;
                        }
                    }
                }
                start += 3;
            }
        }

        Self { map, bounds, cols, rows, inv_cell_w, inv_cell_h, offsets, entries, overflow }
    }

    /// Returns the province containing `point` in world units, or `None` on the sea / outside bounds.
    pub fn pick(&self, point: [f32; 2]) -> Option<u16> {
        if self.cols == 0 || !point[0].is_finite() || !point[1].is_finite() {
            return None;
        }
        if point[0] < self.bounds[0] || point[0] > self.bounds[2] || point[1] < self.bounds[1] || point[1] > self.bounds[3] {
            return None;
        }
        let lod = self.map.lods.first()?;
        let x = (((point[0] - self.bounds[0]) * self.inv_cell_w).floor() as isize).clamp(0, self.cols as isize - 1) as usize;
        let y = (((point[1] - self.bounds[1]) * self.inv_cell_h).floor() as isize).clamp(0, self.rows as isize - 1) as usize;
        let cell = y * self.cols + x;
        let start = self.offsets[cell] as usize;
        let end = self.offsets[cell + 1] as usize;

        let mut edge_hit: Option<u16> = None;
        let check = |list: &[TriRef], edge_hit: &mut Option<u16>| -> Option<u16> {
            for item in list {
                let (a, b, c) = tri_vertices(&lod.positions, &lod.indices, item.start as usize);
                match point_in_triangle(point, a, b, c) {
                    TriHit::Inside => return Some(item.province),
                    TriHit::Edge => {
                        *edge_hit = Some(edge_hit.map_or(item.province, |p| p.min(item.province)));
                    }
                    TriHit::Outside => {}
                }
            }
            None
        };

        if let Some(p) = check(&self.entries[start..end], &mut edge_hit) {
            return Some(p);
        }
        if let Some(p) = check(&self.overflow, &mut edge_hit) {
            return Some(p);
        }
        edge_hit
    }
}

#[inline]
fn tri_vertices(positions: &[[f32; 2]], indices: &[u32], start: usize) -> ([f32; 2], [f32; 2], [f32; 2]) {
    (positions[indices[start] as usize], positions[indices[start + 1] as usize], positions[indices[start + 2] as usize])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TriHit {
    Outside,
    Edge,
    Inside,
}

#[inline]
fn point_in_triangle(p: [f32; 2], a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> TriHit {
    let cross = |u: [f32; 2], v: [f32; 2]| -> f64 {
        (f64::from(v[0]) - f64::from(u[0])) * (f64::from(p[1]) - f64::from(u[1]))
            - (f64::from(v[1]) - f64::from(u[1])) * (f64::from(p[0]) - f64::from(u[0]))
    };
    let d1 = cross(a, b);
    let d2 = cross(b, c);
    let d3 = cross(c, a);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    if has_neg && has_pos {
        return TriHit::Outside;
    }
    if d1 == 0.0 || d2 == 0.0 || d3 == 0.0 { TriHit::Edge } else { TriHit::Inside }
}

fn grid_dimensions(width: f32, height: f32, tri_count: usize) -> (usize, usize) {
    let desired = ((tri_count.max(1) as f32) / TARGET_TRIS_PER_CELL).ceil().clamp(1.0, MAX_CELLS as f32);
    let aspect = (width / height).clamp(0.1, 10.0);
    let cols = (desired * aspect).sqrt().round().clamp(1.0, MAX_DIM as f32) as usize;
    let rows = (desired / cols as f32).round().clamp(1.0, MAX_DIM as f32) as usize;
    (cols, rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::{Country, Lod, Province, demo};
    use std::time::Instant;

    #[test]
    fn finds_every_province_center_borders_and_sea() {
        let map = Arc::new(demo());
        let picker = ProvincePicker::new(map.clone());

        for (i, p) in map.provinces.iter().enumerate() {
            assert_eq!(picker.pick(p.center), Some(i as u16), "center of {}", p.id);
        }

        // Exact border between two adjacent demo provinces returns the deterministic lower index.
        let p0 = &map.provinces[0];
        let p1 = &map.provinces[1];
        let border = [(p0.center[0] + p1.center[0]) * 0.5, (p0.center[1] + p1.center[1]) * 0.5];
        assert_eq!(picker.pick(border), Some(0));

        // Vertical border between AA and BB.
        let aa = map.province_index("AA-05").unwrap();
        let bb = map.province_index("BB-01").unwrap();
        let mid_ab =
            [(map.provinces[aa as usize].center[0] + map.provinces[bb as usize].center[0]) * 0.5, map.provinces[aa as usize].center[1]];
        assert_eq!(picker.pick(mid_ab), Some(aa.min(bb)));

        // Sea points outside all four coasts and non-finite coordinates return None.
        let [min_x, min_y, max_x, max_y] = map.bounds;
        for sea in [
            [min_x - 0.1, 0.0],
            [max_x + 0.1, 0.0],
            [0.0, min_y - 0.1],
            [0.0, max_y + 0.1],
            [min_x - 100.0, max_y + 100.0],
            [f32::NAN, 0.0],
            [0.0, f32::INFINITY],
        ] {
            assert_eq!(picker.pick(sea), None, "expected sea at {sea:?}");
        }
    }

    #[test]
    fn picks_quickly_on_3200_provinces_and_400k_vertices() {
        // 64 x 50 = 3,200 provinces; each is a 125-vertex fan (400,000 vertices, 393,600 triangles).
        const COLS: usize = 64;
        const ROWS: usize = 50;
        const RING: usize = 124; // + 1 center = 125 vertices per province
        const SIZE: f32 = 40.0;

        let mut positions = Vec::with_capacity(COLS * ROWS * (RING + 1));
        let mut indices = Vec::with_capacity(COLS * ROWS * RING * 3);
        let mut ranges = Vec::with_capacity(COLS * ROWS);
        let mut provinces = Vec::with_capacity(COLS * ROWS);
        let radius = SIZE * 0.48;

        for r in 0..ROWS {
            for c in 0..COLS {
                let cx = c as f32 * SIZE + SIZE * 0.5;
                let cy = r as f32 * SIZE + SIZE * 0.5;
                let center_idx = positions.len() as u32;
                positions.push([cx, cy]);
                for k in 0..RING {
                    let ang = k as f32 * std::f32::consts::TAU / RING as f32;
                    positions.push([cx + ang.cos() * radius, cy + ang.sin() * radius]);
                }
                let start = indices.len() as u32;
                for k in 0..RING {
                    let a = center_idx + 1 + k as u32;
                    let b = center_idx + 1 + ((k + 1) % RING) as u32;
                    indices.extend_from_slice(&[center_idx, a, b]);
                }
                let end = indices.len() as u32;
                ranges.push([start, end]);
                provinces.push(Province {
                    id: format!("P-{:04}", r * COLS + c),
                    name: String::new(),
                    country: 0,
                    center: [cx, cy],
                    bounds: [cx - radius, cy - radius, cx + radius, cy + radius],
                    area_km2: 1.0,
                    neighbours: Vec::new(),
                });
            }
        }
        assert_eq!(provinces.len(), 3200);
        assert_eq!(positions.len(), 400_000);

        let map = Arc::new(MapData {
            bounds: [0.0, 0.0, COLS as f32 * SIZE, ROWS as f32 * SIZE],
            countries: vec![Country { code: "AA".into(), name: "A".into(), color: [100, 100, 100] }],
            provinces,
            lods: vec![Lod { error: 0.0, positions, indices, ranges, borders: Vec::new() }],
        });
        let picker = ProvincePicker::new(map.clone());

        // Check every province center and measure average time across 1,000 queries (hits + sea gaps).
        let queries = 1000usize;
        let t0 = Instant::now();
        for i in 0..queries {
            let p = (i * 3) % map.provinces.len();
            assert_eq!(picker.pick(map.provinces[p].center), Some(p as u16));
        }
        let per_pick = t0.elapsed() / queries as u32;
        // Loose bound so debug CI builds pass reliably; release builds are well under 1 us.
        let budget_us = if cfg!(debug_assertions) { 500 } else { 50 };
        assert!(per_pick.as_micros() < budget_us, "pick took {per_pick:?} (budget {budget_us} us)");
        // Corner between four circular provinces is sea.
        assert_eq!(picker.pick([SIZE, SIZE]), None);
    }
}
