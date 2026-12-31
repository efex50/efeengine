//! Domain-separated BLAKE3 canonical input hashing with bounded chunked stepping.

use crate::bake::input::{NormalizedPolygon, NormalizedRing, NormalizedTopDown, NormalizedZone, normalize_f32_bits};
use crate::bake::types::{ALGORITHM_REVISION, DEFAULT_HASH_CHUNK_BYTES};
use crate::units::NavMode;

/// Domain separation tag matching design section 13.5.
pub const INPUT_HASH_DOMAIN: &[u8] = b"efeengine-navigation-input-v1";

/// Incremental BLAKE3 hasher processing a canonical byte stream in bounded chunks.
#[derive(Clone, Debug)]
pub struct InputHasher {
    hasher: blake3::Hasher,
    bytes: Vec<u8>,
    cursor: usize,
    chunk_bytes: usize,
}

impl InputHasher {
    /// Start hashing canonical bytes for `normalized` in chunks of `chunk_bytes`.
    pub fn for_topdown(normalized: &NormalizedTopDown, chunk_bytes: usize) -> Self {
        let bytes = encode_normalized_topdown(normalized);
        Self::from_bytes(bytes, chunk_bytes)
    }

    /// Start hashing a pre-encoded canonical byte buffer.
    pub fn from_bytes(bytes: Vec<u8>, chunk_bytes: usize) -> Self {
        Self { hasher: blake3::Hasher::new(), bytes, cursor: 0, chunk_bytes: chunk_bytes.max(1) }
    }

    /// Bytes hashed so far.
    pub const fn bytes_done(&self) -> usize {
        self.cursor
    }

    /// Total canonical bytes queued for hashing.
    pub fn bytes_total(&self) -> usize {
        self.bytes.len()
    }

    /// Scratch bytes held by the buffered stream.
    pub fn memory_bytes_estimate(&self) -> u64 {
        self.bytes.capacity() as u64
    }

    /// Feed at most one chunk into BLAKE3. Returns `Some(digest)` once all bytes are hashed.
    pub fn step_chunk(&mut self) -> Option<[u8; 32]> {
        if self.cursor < self.bytes.len() {
            let end = self.cursor.saturating_add(self.chunk_bytes).min(self.bytes.len());
            self.hasher.update(&self.bytes[self.cursor..end]);
            self.cursor = end;
        }
        if self.cursor >= self.bytes.len() {
            let digest = *self.hasher.finalize().as_bytes();
            self.bytes.clear();
            self.bytes.shrink_to_fit();
            Some(digest)
        } else {
            None
        }
    }

    /// Hash all remaining bytes immediately and return the 32-byte digest.
    pub fn finish_all(mut self) -> [u8; 32] {
        if self.cursor < self.bytes.len() {
            self.hasher.update(&self.bytes[self.cursor..]);
            self.cursor = self.bytes.len();
        }
        *self.hasher.finalize().as_bytes()
    }
}

/// Synchronously compute the domain-separated BLAKE3 hash of a normalized top-down input.
pub fn hash_normalized_topdown(normalized: &NormalizedTopDown) -> [u8; 32] {
    InputHasher::for_topdown(normalized, DEFAULT_HASH_CHUNK_BYTES).finish_all()
}

/// Encode a canonically sorted [`NormalizedTopDown`] into a deterministic little-endian byte stream.
///
/// Includes domain tag, algorithm revision, mode, quantizer, normalized settings, walkable rings,
/// obstacle rings, overlay zones and authored links. Excludes transient IDs, pointers, timestamps
/// and worker counts.
pub fn encode_normalized_topdown(n: &NormalizedTopDown) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    push_bytes(&mut out, INPUT_HASH_DOMAIN);
    out.extend_from_slice(&ALGORITHM_REVISION.to_le_bytes());
    out.push(mode_code(NavMode::TopDown2D));

    let origin = n.quantizer().origin();
    out.extend_from_slice(&normalize_f32_bits(origin.x).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(origin.y).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(origin.z).to_le_bytes());
    out.extend_from_slice(&n.quantizer().quanta_per_unit().to_le_bytes());

    let s = n.settings();
    out.extend_from_slice(&s.radius_q.to_le_bytes());
    out.extend_from_slice(&s.skin_q.to_le_bytes());
    out.extend_from_slice(&s.clearance_q.to_le_bytes());
    out.extend_from_slice(&s.min_cell_q.to_le_bytes());
    out.extend_from_slice(&s.tile_size_q.to_le_bytes());
    out.push(u8::from(s.merge_regions));

    // Movement model revision placeholder (0 for TopDown2D).
    out.extend_from_slice(&0u32.to_le_bytes());

    push_len(&mut out, n.walkable().len());
    for poly in n.walkable() {
        encode_polygon(&mut out, poly);
    }

    push_len(&mut out, n.obstacles().len());
    for poly in n.obstacles() {
        encode_polygon(&mut out, poly);
    }

    push_len(&mut out, n.zones().len());
    for zone in n.zones() {
        encode_zone(&mut out, zone);
    }

    push_len(&mut out, n.links().len());
    for link in n.links() {
        out.extend_from_slice(&link.id.to_le_bytes());
        out.extend_from_slice(&link.from.x.to_le_bytes());
        out.extend_from_slice(&link.from.y.to_le_bytes());
        out.extend_from_slice(&link.from.z.to_le_bytes());
        out.extend_from_slice(&link.to.x.to_le_bytes());
        out.extend_from_slice(&link.to.y.to_le_bytes());
        out.extend_from_slice(&link.to.z.to_le_bytes());
        out.push(link.direction);
        out.push(link.kind_code);
        out.push(link.area);
        out.extend_from_slice(&link.traversal_cost.to_le_bytes());
        out.extend_from_slice(&link.required_capabilities.to_le_bytes());
        match link.initial_velocity_bits {
            None => out.push(0),
            Some([vx, vy]) => {
                out.push(1);
                out.extend_from_slice(&vx.to_le_bytes());
                out.extend_from_slice(&vy.to_le_bytes());
            }
        }
        out.extend_from_slice(&link.duration_ticks.to_le_bytes());
        out.extend_from_slice(&link.user_tag.to_le_bytes());
        out.extend_from_slice(&link.snap_horizontal_q.to_le_bytes());
        out.extend_from_slice(&link.snap_up_q.to_le_bytes());
        out.extend_from_slice(&link.snap_down_q.to_le_bytes());
        out.push(u8::from(link.enabled));
    }

    out
}

const fn mode_code(mode: NavMode) -> u8 {
    match mode {
        NavMode::Ground3D => 0,
        NavMode::TopDown2D => 1,
        NavMode::Platform2D => 2,
    }
}

fn push_len(out: &mut Vec<u8>, len: usize) {
    out.extend_from_slice(&(len as u64).to_le_bytes());
}

fn push_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    push_len(out, bytes.len());
    out.extend_from_slice(bytes);
}

fn encode_ring(out: &mut Vec<u8>, ring: &NormalizedRing) {
    push_len(out, ring.vertices.len());
    for &(x, y) in &ring.vertices {
        out.extend_from_slice(&x.to_le_bytes());
        out.extend_from_slice(&y.to_le_bytes());
    }
}

fn encode_polygon(out: &mut Vec<u8>, poly: &NormalizedPolygon) {
    out.push(poly.area);
    out.extend_from_slice(&poly.source_id.to_le_bytes());
    encode_ring(out, &poly.outer);
    push_len(out, poly.holes.len());
    for hole in &poly.holes {
        encode_ring(out, hole);
    }
}

fn encode_zone(out: &mut Vec<u8>, zone: &NormalizedZone) {
    out.push(zone.area);
    out.extend_from_slice(&zone.priority.to_le_bytes());
    out.extend_from_slice(&zone.source_id.to_le_bytes());
    encode_ring(out, &zone.outer);
    push_len(out, zone.holes.len());
    for hole in &zone.holes {
        encode_ring(out, hole);
    }
}
