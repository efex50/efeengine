//! Shared types, mesh representation, stats and canonical hashing for nav-eval.

/// Agent physical profile and voxelization settings.
#[derive(Clone, Copy, Debug)]
pub struct BakeSpec {
    pub radius: f32,
    pub height: f32,
    pub max_step: f32,
    pub max_slope_deg: f32,
    pub cell_size: f32,
    pub cell_height: f32,
    pub border_size: u16,
    pub min_region_size: u16,
    pub merge_region_size: u16,
    pub max_edge_len_factor: u16,
    pub max_simplification_error: f32,
    pub max_verts_per_poly: u16,
    pub detail_sample_dist: f32,
    pub detail_sample_max_error: f32,
}

impl BakeSpec {
    /// Human-scale indoor settings from docs/reports/2026-12-31-navigation.md section 8.1 / 18.3.
    pub const fn indoor() -> Self {
        Self {
            radius: 0.35,
            height: 1.80,
            max_step: 0.35,
            max_slope_deg: 45.0,
            cell_size: 0.125,
            cell_height: 0.03125,
            border_size: 0,
            min_region_size: 8,
            merge_region_size: 20,
            max_edge_len_factor: 8,
            max_simplification_error: 1.3,
            max_verts_per_poly: 6,
            detail_sample_dist: 6.0,
            detail_sample_max_error: 1.0,
        }
    }

    /// Terrain settings matching section 19.1 (0.25 m horizontal resolution).
    pub const fn terrain() -> Self {
        Self {
            radius: 0.35,
            height: 1.80,
            max_step: 0.35,
            max_slope_deg: 45.0,
            cell_size: 0.25,
            cell_height: 0.125,
            border_size: 0,
            min_region_size: 8,
            merge_region_size: 20,
            max_edge_len_factor: 8,
            max_simplification_error: 1.3,
            max_verts_per_poly: 6,
            detail_sample_dist: 6.0,
            detail_sample_max_error: 1.0,
        }
    }

    pub fn walkable_radius_cells(self) -> u16 {
        (self.radius / self.cell_size).ceil() as u16
    }

    pub fn walkable_height_cells(self) -> u16 {
        (self.height / self.cell_height).ceil() as u16
    }

    pub fn walkable_climb_cells(self) -> u16 {
        (self.max_step / self.cell_height).floor() as u16
    }

    pub fn max_edge_len(self) -> u16 {
        self.walkable_radius_cells() * self.max_edge_len_factor
    }
}

/// Source triangle mesh in right-handed Y-up metres (CCW outward winding).
#[derive(Clone, Debug, Default)]
pub struct MeshData {
    pub vertices: Vec<[f32; 3]>,
    pub indices: Vec<[u32; 3]>,
}

impl MeshData {
    pub fn add_tri(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3]) {
        let base = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&[a, b, c]);
        self.indices.push([base, base + 1, base + 2]);
    }

    /// Add a CCW quad `(a, b, c, d)` viewed from its front normal.
    pub fn add_quad(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]) {
        let base = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&[a, b, c, d]);
        self.indices.push([base, base + 1, base + 2]);
        self.indices.push([base, base + 2, base + 3]);
    }

    /// Add a horizontal slab at top height `y` (thickness downward to `y - thickness`).
    /// For zero thickness, adds only the upward-facing quad (`+Y` normal: CCW from above).
    pub fn add_floor_slab(&mut self, x0: f32, z0: f32, x1: f32, z1: f32, y_top: f32, thickness: f32) {
        if thickness <= 0.0 {
            // Normal of (x0,z0)->(x0,z1)->(x1,z1) is (0,0,1)x(1,0,0) = (0,+1,0)
            self.add_quad([x0, y_top, z0], [x0, y_top, z1], [x1, y_top, z1], [x1, y_top, z0]);
        } else {
            self.add_box(x0, y_top - thickness, z0, x1, y_top, z1);
        }
    }

    /// Add a solid axis-aligned box with outward CCW faces.
    pub fn add_box(&mut self, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32) {
        // +Y top
        self.add_quad([x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]);
        // -Y bottom
        self.add_quad([x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]);
        // +Z front
        self.add_quad([x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]);
        // -Z back
        self.add_quad([x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]);
        // +X right
        self.add_quad([x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]);
        // -X left
        self.add_quad([x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]);
    }

    /// Add a ramp rising along `+Z` from `(z0, y0)` to `(z1, y1)` across `[x0, x1]`.
    pub fn add_ramp_z(&mut self, x0: f32, x1: f32, z0: f32, z1: f32, y0: f32, y1: f32) {
        // Top slope (+Y component)
        self.add_quad([x0, y0, z0], [x0, y1, z1], [x1, y1, z1], [x1, y0, z0]);
        // Back wall at z1
        self.add_quad([x1, y0, z1], [x0, y0, z1], [x0, y1, z1], [x1, y1, z1]);
        // Side triangles
        self.add_tri([x0, y0, z0], [x0, y0, z1], [x0, y1, z1]);
        self.add_tri([x1, y0, z1], [x1, y0, z0], [x1, y1, z1]);
    }

    /// Add a staircase rising along `+Z` starting at `(z0, y0)`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_staircase_z(&mut self, x0: f32, x1: f32, z0: f32, y0: f32, steps: usize, rise: f32, tread: f32) {
        for i in 0..steps {
            let sy_top = y0 + (i + 1) as f32 * rise;
            let sz0 = z0 + i as f32 * tread;
            let sz1 = sz0 + tread;
            self.add_box(x0, y0, sz0, x1, sy_top, sz1);
        }
    }

    pub fn compute_aabb(&self) -> Option<([f32; 3], [f32; 3])> {
        let first = *self.vertices.first()?;
        let mut min = first;
        let mut max = first;
        for v in &self.vertices[1..] {
            for k in 0..3 {
                if v[k] < min[k] {
                    min[k] = v[k];
                }
                if v[k] > max[k] {
                    max[k] = v[k];
                }
            }
        }
        Some((min, max))
    }

    pub fn to_flat_f32_and_i32(&self) -> (Vec<f32>, Vec<i32>) {
        let mut verts = Vec::with_capacity(self.vertices.len() * 3);
        for v in &self.vertices {
            verts.extend_from_slice(v);
        }
        let mut indices = Vec::with_capacity(self.indices.len() * 3);
        for t in &self.indices {
            indices.push(t[0] as i32);
            indices.push(t[1] as i32);
            indices.push(t[2] as i32);
        }
        (verts, indices)
    }
}

/// Normalized polygon mesh extracted from either baker for checks and hashing.
#[derive(Clone, Debug)]
pub struct EvalMesh {
    pub vertices: Vec<[f32; 3]>,
    pub raw_vertices: Vec<[u16; 3]>,
    pub polys: Vec<Vec<usize>>,
    pub neighbors: Vec<Vec<Option<usize>>>,
    /// Links of polygon `i` that `neighbors` cannot hold: a second or later portal on one edge.
    pub extra_links: Vec<Vec<usize>>,
    pub areas: Vec<u8>,
    pub regions: Vec<u32>,
    pub max_verts_per_poly: usize,
    pub bmin: [f32; 3],
    pub bmax: [f32; 3],
    pub cs: f32,
    pub ch: f32,
    pub border_size: u16,
    pub detail_vert_count: usize,
    pub detail_tri_count: usize,
}

impl EvalMesh {
    /// All polygons that polygon `i` links to, including several portals on one edge.
    pub fn links_of(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        let extra = self.extra_links.get(i).map_or(&[][..], Vec::as_slice);
        self.neighbors[i].iter().flatten().chain(extra).copied()
    }

    /// Deterministic FNV-1a 64-bit hash over exact float bits and topology.
    pub fn canonical_hash(&self) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        fn mix(h: &mut u64, bytes: &[u8]) {
            for &b in bytes {
                *h ^= u64::from(b);
                *h = h.wrapping_mul(0x100000001b3);
            }
        }
        mix(&mut h, &(self.vertices.len() as u64).to_le_bytes());
        for v in &self.vertices {
            for &c in v {
                mix(&mut h, &c.to_bits().to_le_bytes());
            }
        }
        mix(&mut h, &(self.polys.len() as u64).to_le_bytes());
        for i in 0..self.polys.len() {
            mix(&mut h, &(self.polys[i].len() as u32).to_le_bytes());
            for &vi in &self.polys[i] {
                mix(&mut h, &(vi as u32).to_le_bytes());
            }
            for &nb in &self.neighbors[i] {
                let raw = nb.map_or(u32::MAX, |n| n as u32);
                mix(&mut h, &raw.to_le_bytes());
            }
            mix(&mut h, &[self.areas[i]]);
            mix(&mut h, &self.regions[i].to_le_bytes());
        }
        h
    }
}

/// Duration of one named stage.
#[derive(Clone, Copy, Debug)]
pub struct StageTiming {
    pub name: &'static str,
    pub micros: u64,
}

/// Timing, memory and output summary for one bake call.
#[derive(Clone, Debug)]
pub struct BakeResult {
    pub ok: bool,
    pub error: Option<String>,
    pub stages: Vec<StageTiming>,
    pub total_micros: u64,
    pub max_stage_name: &'static str,
    pub max_stage_micros: u64,
    pub max_tri_micros: u64,
    pub peak_heap_bytes: usize,
    pub alloc_count: u64,
    pub mesh: Option<EvalMesh>,
}

impl BakeResult {
    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(msg.into()),
            stages: Vec::new(),
            total_micros: 0,
            max_stage_name: "",
            max_stage_micros: 0,
            max_tri_micros: 0,
            peak_heap_bytes: 0,
            alloc_count: 0,
            mesh: None,
        }
    }

    pub fn finalize_stages(&mut self) {
        self.total_micros = self.stages.iter().map(|s| s.micros).sum();
        if let Some(m) = self.stages.iter().max_by_key(|s| s.micros) {
            self.max_stage_name = m.name;
            self.max_stage_micros = m.micros;
        }
    }
}

/// Lightweight cross-platform monotonic timer (no-op returning 0 on wasm32).
#[cfg(not(target_arch = "wasm32"))]
pub struct Timer(std::time::Instant);

#[cfg(not(target_arch = "wasm32"))]
impl Timer {
    pub fn start() -> Self {
        Self(std::time::Instant::now())
    }
    pub fn elapsed_us(&self) -> u64 {
        self.0.elapsed().as_micros() as u64
    }
}

#[cfg(target_arch = "wasm32")]
pub struct Timer;

#[cfg(target_arch = "wasm32")]
impl Timer {
    pub fn start() -> Self {
        Self
    }
    pub fn elapsed_us(&self) -> u64 {
        0
    }
}
