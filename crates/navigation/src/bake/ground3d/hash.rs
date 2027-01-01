//! Domain-separated BLAKE3 canonical input encoding and hashing for 3D ground bakes.

use crate::bake::canonical::{INPUT_HASH_DOMAIN, InputHasher};
use crate::bake::ground3d::types::{NormalizedGround3D, NormalizedLink3D, NormalizedTri};
use crate::bake::types::{ALGORITHM_REVISION, normalize_f32_bits};

/// Create a chunked incremental [`InputHasher`] for a normalized 3D ground input.
pub fn for_ground3d(normalized: &NormalizedGround3D, chunk_bytes: usize) -> InputHasher {
    InputHasher::from_bytes(encode_normalized_ground3d(normalized), chunk_bytes)
}

/// Synchronously compute the domain-separated BLAKE3 hash of a normalized 3D ground input.
pub fn hash_normalized_ground3d(normalized: &NormalizedGround3D) -> [u8; 32] {
    let mut job = GroundHashJob::new();
    loop {
        if let Some(hash) = job.step(normalized) {
            return hash;
        }
    }
}

/// Encode a canonically sorted [`NormalizedGround3D`] into a deterministic little-endian byte stream.
///
/// Includes domain tag, algorithm revision, mode byte (`0 = Ground3D`), quantizer, normalized
/// settings, optional explicit bounds, sorted triangles and sorted links.
pub fn encode_normalized_ground3d(n: &NormalizedGround3D) -> Vec<u8> {
    let cap = 256usize.saturating_add(n.triangles().len().saturating_mul(48)).saturating_add(n.links().len().saturating_mul(96));
    let mut out = Vec::with_capacity(cap);
    encode_header(&mut out, n);
    for tri in n.triangles() {
        encode_triangle(&mut out, tri);
    }
    push_len(&mut out, n.links().len());
    for link in n.links() {
        encode_link(&mut out, link);
    }
    out
}

/// Hashes a bounded batch of records without materializing a second copy of the input.
pub(super) struct GroundHashJob {
    hasher: blake3::Hasher,
    buffer: Vec<u8>,
    cursor: usize,
}

impl GroundHashJob {
    pub(super) fn new() -> Self {
        Self { hasher: blake3::Hasher::new(), buffer: Vec::with_capacity(4096), cursor: 0 }
    }

    pub(super) const fn work_done(&self) -> u64 {
        self.cursor as u64
    }

    pub(super) fn total(n: &NormalizedGround3D) -> u64 {
        (n.triangles().len() + n.links().len() + 2) as u64
    }

    pub(super) fn memory_bytes_estimate(&self) -> u64 {
        self.buffer.capacity() as u64 + std::mem::size_of::<Self>() as u64
    }

    pub(super) fn step(&mut self, n: &NormalizedGround3D) -> Option<[u8; 32]> {
        let end = (self.cursor + 32).min(Self::total(n) as usize);
        let link_count_position = n.triangles().len() + 1;
        self.buffer.clear();
        for index in self.cursor..end {
            if index == 0 {
                encode_header(&mut self.buffer, n);
            } else if index < link_count_position {
                encode_triangle(&mut self.buffer, &n.triangles()[index - 1]);
            } else if index == link_count_position {
                push_len(&mut self.buffer, n.links().len());
            } else {
                encode_link(&mut self.buffer, &n.links()[index - link_count_position - 1]);
            }
        }
        self.hasher.update(&self.buffer);
        self.cursor = end;
        (end as u64 == Self::total(n)).then(|| *self.hasher.finalize().as_bytes())
    }
}

fn encode_header(out: &mut Vec<u8>, n: &NormalizedGround3D) {
    push_bytes(out, INPUT_HASH_DOMAIN);
    out.extend_from_slice(&ALGORITHM_REVISION.to_le_bytes());
    out.push(0u8); // NavMode::Ground3D

    let origin = n.quantizer().origin();
    out.extend_from_slice(&normalize_f32_bits(origin.x).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(origin.y).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(origin.z).to_le_bytes());
    out.extend_from_slice(&n.quantizer().quanta_per_unit().to_le_bytes());

    let s = n.settings();
    out.extend_from_slice(&s.radius_q.to_le_bytes());
    out.extend_from_slice(&s.skin_q.to_le_bytes());
    out.extend_from_slice(&s.total_radius_q.to_le_bytes());
    out.extend_from_slice(&s.height_q.to_le_bytes());
    out.extend_from_slice(&s.clearance_q.to_le_bytes());
    out.extend_from_slice(&s.climb_q.to_le_bytes());
    out.extend_from_slice(&s.min_step_width_q.to_le_bytes());
    out.extend_from_slice(&s.drop_q.to_le_bytes());
    out.extend_from_slice(&s.cell_size_q.to_le_bytes());
    out.extend_from_slice(&s.cell_height_q.to_le_bytes());
    out.extend_from_slice(&s.cos_max_slope_sq_q60.to_le_bytes());
    out.extend_from_slice(&s.tan_max_slope_q30.to_le_bytes());
    out.extend_from_slice(&s.max_slope_radians_bits.to_le_bytes());
    out.extend_from_slice(&s.tile_cells.to_le_bytes());
    out.extend_from_slice(&s.max_spans_per_column.to_le_bytes());
    out.extend_from_slice(&s.min_region_cells.to_le_bytes());
    out.push(s.max_vertices_per_region);
    out.push(u8::from(s.filter_hollow_islands));
    out.extend_from_slice(&s.detail_max_error_q.to_le_bytes());

    // Movement model revision placeholder (0 for Ground3D v1).
    out.extend_from_slice(&0u32.to_le_bytes());

    match n.explicit_bounds() {
        None => out.push(0),
        Some(b) => {
            out.push(1);
            for v in [b.min.x, b.min.y, b.min.z, b.max.x, b.max.y, b.max.z] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }

    push_len(out, n.triangles().len());
}

fn encode_triangle(out: &mut Vec<u8>, tri: &NormalizedTri) {
    for p in [tri.a, tri.b, tri.c] {
        out.extend_from_slice(&p.x.to_le_bytes());
        out.extend_from_slice(&p.y.to_le_bytes());
        out.extend_from_slice(&p.z.to_le_bytes());
    }
    out.push(tri.area);
    out.push(tri.role);
    out.push(tri.flags);
    out.push(u8::from(tri.walkable));
    out.extend_from_slice(&tri.source_id.to_le_bytes());
}

fn encode_link(out: &mut Vec<u8>, link: &NormalizedLink3D) {
    out.extend_from_slice(&link.id.to_le_bytes());
    for p in [link.from, link.to] {
        out.extend_from_slice(&p.x.to_le_bytes());
        out.extend_from_slice(&p.y.to_le_bytes());
        out.extend_from_slice(&p.z.to_le_bytes());
    }
    out.push(link.direction);
    out.push(link.kind_code);
    out.push(link.area);
    out.extend_from_slice(&link.traversal_cost.to_le_bytes());
    out.extend_from_slice(&link.required_capabilities.to_le_bytes());
    match link.initial_velocity_bits {
        None => out.push(0),
        Some([vx, vy, vz]) => {
            out.push(1);
            out.extend_from_slice(&vx.to_le_bytes());
            out.extend_from_slice(&vy.to_le_bytes());
            out.extend_from_slice(&vz.to_le_bytes());
        }
    }
    out.extend_from_slice(&link.duration_ticks.to_le_bytes());
    out.extend_from_slice(&link.user_tag.to_le_bytes());
    out.extend_from_slice(&link.snap_horizontal_q.to_le_bytes());
    out.extend_from_slice(&link.snap_up_q.to_le_bytes());
    out.extend_from_slice(&link.snap_down_q.to_le_bytes());
    out.push(u8::from(link.enabled));
}

fn push_len(out: &mut Vec<u8>, len: usize) {
    out.extend_from_slice(&(len as u64).to_le_bytes());
}

fn push_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    push_len(out, bytes.len());
    out.extend_from_slice(bytes);
}
