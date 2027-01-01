//! Canonical little-endian encoding and domain-separated BLAKE3 hashing for platformer inputs.

use crate::bake::canonical::{INPUT_HASH_DOMAIN, InputHasher};
use crate::bake::input::{NormalizedLink, normalize_f32_bits};
use crate::bake::platformer::settings::{
    NormalizedLadder, NormalizedPlatform2D, NormalizedSolid, NormalizedSurface, NormalizedZone2D, NormalizedZoneEffect,
};
use crate::bake::platformer::types::PLATFORM_MOVEMENT_REVISION;
use crate::bake::types::{ALGORITHM_REVISION, DEFAULT_HASH_CHUNK_BYTES};

/// Mode byte for `NavMode::Platform2D` matching `bake/canonical.rs`.
const PLATFORM_MODE_CODE: u8 = 2;

/// Start a bounded incremental BLAKE3 hasher for `normalized`.
pub fn platformer_input_hasher(normalized: &NormalizedPlatform2D, chunk_bytes: usize) -> InputHasher {
    InputHasher::from_bytes(encode_normalized_platformer(normalized), chunk_bytes)
}

/// Synchronously compute the canonical BLAKE3 hash of `normalized`.
pub fn hash_normalized_platformer(normalized: &NormalizedPlatform2D) -> [u8; 32] {
    platformer_input_hasher(normalized, DEFAULT_HASH_CHUNK_BYTES).finish_all()
}

/// Encode a canonically sorted [`NormalizedPlatform2D`] into deterministic little-endian bytes.
///
/// Includes domain tag, algorithm revision, mode code, quantizer, normalized settings, movement
/// model revision, bounds, surfaces, solids, ladders, zones and authored links. Excludes transient
/// entity IDs, pointers, timestamps, input slice order and worker counts.
pub fn encode_normalized_platformer(n: &NormalizedPlatform2D) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    push_bytes(&mut out, INPUT_HASH_DOMAIN);
    out.extend_from_slice(&ALGORITHM_REVISION.to_le_bytes());
    out.push(PLATFORM_MODE_CODE);

    let origin = n.quantizer().origin();
    out.extend_from_slice(&normalize_f32_bits(origin.x).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(origin.y).to_le_bytes());
    out.extend_from_slice(&normalize_f32_bits(origin.z).to_le_bytes());
    out.extend_from_slice(&n.quantizer().quanta_per_unit().to_le_bytes());

    let s = n.settings();
    out.extend_from_slice(&s.radius_q.to_le_bytes());
    out.extend_from_slice(&s.height_q.to_le_bytes());
    out.extend_from_slice(&s.skin_q.to_le_bytes());
    out.extend_from_slice(&s.max_step_q.to_le_bytes());
    out.extend_from_slice(&s.min_step_width_q.to_le_bytes());
    out.extend_from_slice(&s.jump_height_q.to_le_bytes());
    out.extend_from_slice(&s.safe_fall_q.to_le_bytes());
    out.extend_from_slice(&s.cos_max_slope_bits.to_le_bytes());
    out.extend_from_slice(&s.max_slope_bits.to_le_bytes());
    out.extend_from_slice(&s.max_walk_speed_bits.to_le_bytes());
    out.extend_from_slice(&s.max_air_speed_bits.to_le_bytes());
    out.extend_from_slice(&s.gravity_bits.to_le_bytes());
    out.extend_from_slice(&s.jump_height_bits.to_le_bytes());
    out.extend_from_slice(&s.jump_speed_bits.to_le_bytes());
    out.extend_from_slice(&s.fixed_dt_bits.to_le_bytes());
    out.extend_from_slice(&s.ladder_speed_bits.to_le_bytes());
    out.extend_from_slice(&s.length_unit_bits.to_le_bytes());
    out.push(u8::from(s.allow_drop_through));
    out.extend_from_slice(&s.samples_per_interval.to_le_bytes());
    out.extend_from_slice(&s.max_links_per_pair.to_le_bytes());
    out.extend_from_slice(&s.max_arc_ticks.to_le_bytes());
    out.extend_from_slice(&s.max_candidates.to_le_bytes());
    out.extend_from_slice(&s.radius_bits.to_le_bytes());
    out.extend_from_slice(&s.height_bits.to_le_bytes());
    out.extend_from_slice(&s.skin_bits.to_le_bytes());
    out.extend_from_slice(&s.safe_fall_bits.to_le_bytes());
    out.extend_from_slice(&s.max_step_bits.to_le_bytes());
    out.extend_from_slice(&s.min_step_width_bits.to_le_bytes());

    out.extend_from_slice(&PLATFORM_MOVEMENT_REVISION.to_le_bytes());

    match n.bounds() {
        None => out.push(0),
        Some(((min_x, min_y), (max_x, max_y))) => {
            out.push(1);
            out.extend_from_slice(&min_x.to_le_bytes());
            out.extend_from_slice(&min_y.to_le_bytes());
            out.extend_from_slice(&max_x.to_le_bytes());
            out.extend_from_slice(&max_y.to_le_bytes());
        }
    }

    push_len(&mut out, n.surfaces().len());
    for surf in n.surfaces() {
        encode_surface(&mut out, surf);
    }

    push_len(&mut out, n.solids().len());
    for solid in n.solids() {
        encode_solid(&mut out, solid);
    }

    push_len(&mut out, n.ladders().len());
    for ladder in n.ladders() {
        encode_ladder(&mut out, ladder);
    }

    push_len(&mut out, n.zones().len());
    for zone in n.zones() {
        encode_zone(&mut out, zone);
    }

    push_len(&mut out, n.links().len());
    for entry in n.links() {
        encode_link(&mut out, &entry.link);
        out.push(u8::from(entry.validated_physics));
    }

    out
}

fn push_len(out: &mut Vec<u8>, len: usize) {
    out.extend_from_slice(&(len as u64).to_le_bytes());
}

fn push_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    push_len(out, bytes.len());
    out.extend_from_slice(bytes);
}

fn encode_surface(out: &mut Vec<u8>, s: &NormalizedSurface) {
    out.extend_from_slice(&s.a.0.to_le_bytes());
    out.extend_from_slice(&s.a.1.to_le_bytes());
    out.extend_from_slice(&s.b.0.to_le_bytes());
    out.extend_from_slice(&s.b.1.to_le_bytes());
    out.extend_from_slice(&s.normal_bits[0].to_le_bytes());
    out.extend_from_slice(&s.normal_bits[1].to_le_bytes());
    out.extend_from_slice(&s.local_up_bits[0].to_le_bytes());
    out.extend_from_slice(&s.local_up_bits[1].to_le_bytes());
    out.push(u8::from(s.one_way));
    out.push(s.area);
    out.extend_from_slice(&s.source_id.to_le_bytes());
}

fn encode_solid(out: &mut Vec<u8>, s: &NormalizedSolid) {
    match s {
        NormalizedSolid::Segment { a, b, area, source_id } => {
            out.push(0);
            out.push(*area);
            out.extend_from_slice(&source_id.to_le_bytes());
            out.extend_from_slice(&a.0.to_le_bytes());
            out.extend_from_slice(&a.1.to_le_bytes());
            out.extend_from_slice(&b.0.to_le_bytes());
            out.extend_from_slice(&b.1.to_le_bytes());
        }
        NormalizedSolid::Convex { vertices, area, source_id } => {
            out.push(1);
            out.push(*area);
            out.extend_from_slice(&source_id.to_le_bytes());
            push_len(out, vertices.len());
            for &(x, y) in vertices {
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
            }
        }
    }
}

fn encode_ladder(out: &mut Vec<u8>, l: &NormalizedLadder) {
    out.extend_from_slice(&l.id.to_le_bytes());
    out.extend_from_slice(&l.bottom.0.to_le_bytes());
    out.extend_from_slice(&l.bottom.1.to_le_bytes());
    out.extend_from_slice(&l.top.0.to_le_bytes());
    out.extend_from_slice(&l.top.1.to_le_bytes());
    out.extend_from_slice(&l.half_width_q.to_le_bytes());
    out.push(l.direction);
    out.extend_from_slice(&l.required_capabilities.to_le_bytes());
}

fn encode_zone(out: &mut Vec<u8>, z: &NormalizedZone2D) {
    out.extend_from_slice(&z.priority.to_le_bytes());
    out.extend_from_slice(&z.id.to_le_bytes());
    out.extend_from_slice(&z.min.0.to_le_bytes());
    out.extend_from_slice(&z.min.1.to_le_bytes());
    out.extend_from_slice(&z.max.0.to_le_bytes());
    out.extend_from_slice(&z.max.1.to_le_bytes());
    match z.effect {
        NormalizedZoneEffect::Area(a) => {
            out.push(0);
            out.push(a);
        }
        NormalizedZoneEffect::Block => out.push(1),
        NormalizedZoneEffect::RequireCapabilities(mask) => {
            out.push(2);
            out.extend_from_slice(&mask.to_le_bytes());
        }
        NormalizedZoneEffect::PreferredTakeoff => out.push(3),
        NormalizedZoneEffect::ForbiddenTakeoff => out.push(4),
        NormalizedZoneEffect::PreferredLanding => out.push(5),
        NormalizedZoneEffect::ForbiddenLanding => out.push(6),
        NormalizedZoneEffect::NoDrop => out.push(7),
        NormalizedZoneEffect::Ladder(ref ladder) => {
            out.push(8);
            encode_ladder(out, ladder);
        }
        NormalizedZoneEffect::Custom(tag) => {
            out.push(9);
            out.extend_from_slice(&tag.to_le_bytes());
        }
    }
}

fn encode_link(out: &mut Vec<u8>, link: &NormalizedLink) {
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
