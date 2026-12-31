//! Shared ring predicates, point-in-polygon tests, link normalization and canonical orderings
//! used by top-down 2D validation, clearance checking and zone overlays.

use std::cmp::Ordering;

use crate::bake::input::{Aabb2Q, NormalizedLink, NormalizedPolygon, NormalizedZone, action_kind_code, normalize_f32_bits};
use crate::bake::types::{RingKind, TopDownInputError};
use crate::geometry::predicates::{on_segment_i64, orient2d_i32, orient2d_i64, segments_intersect_closed_i64};
use crate::graph::region::{LinkDirection, LinkSpec};
use crate::units::{MAX_AREAS, NavMode, Quantizer};

/// Classification of a point relative to a simple closed 2D ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointInRing {
    /// Strictly inside the ring interior.
    Inside,
    /// Strictly outside the ring.
    Outside,
    /// Lies directly on a boundary edge or vertex.
    OnBoundary,
}

/// Exact integer half-open `+X` ray-cast point-in-ring test (zero floats, zero divisions).
pub fn point_in_ring_i64(ring: &[(i64, i64)], p: (i64, i64)) -> PointInRing {
    let mut inside = false;
    let n = ring.len();
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        if on_segment_i64(a, b, p) {
            return PointInRing::OnBoundary;
        }
        if (a.1 > p.1) != (b.1 > p.1) {
            let (lo, hi) = if a.1 < b.1 { (a, b) } else { (b, a) };
            if orient2d_i64(lo, hi, p) > 0 {
                inside = !inside;
            }
        }
    }
    if inside { PointInRing::Inside } else { PointInRing::Outside }
}

/// Exact integer half-open `+X` ray-cast test for `i32` quantized rings.
pub fn point_in_ring_i32(ring: &[(i32, i32)], p: (i32, i32)) -> PointInRing {
    let p64 = (p.0 as i64, p.1 as i64);
    let mut inside = false;
    let n = ring.len();
    for i in 0..n {
        let a = (ring[i].0 as i64, ring[i].1 as i64);
        let b = (ring[(i + 1) % n].0 as i64, ring[(i + 1) % n].1 as i64);
        if on_segment_i64(a, b, p64) {
            return PointInRing::OnBoundary;
        }
        if (a.1 > p64.1) != (b.1 > p64.1) {
            let (lo, hi) = if a.1 < b.1 { (a, b) } else { (b, a) };
            if orient2d_i64(lo, hi, p64) > 0 {
                inside = !inside;
            }
        }
    }
    if inside { PointInRing::Inside } else { PointInRing::Outside }
}

/// Returns `true` when `p` lies strictly inside `outer` and strictly outside every hole.
pub fn point_in_polygon_with_holes_i32(poly: &NormalizedPolygon, p: (i32, i32)) -> bool {
    if !poly.outer.bounds.contains_point(p) {
        return false;
    }
    if point_in_ring_i32(&poly.outer.vertices, p) != PointInRing::Inside {
        return false;
    }
    for hole in &poly.holes {
        if hole.bounds.contains_point(p) && point_in_ring_i32(&hole.vertices, p) != PointInRing::Outside {
            return false;
        }
    }
    true
}

/// Returns `true` when `p2` (doubled integer quanta) lies inside or on a zone's outer ring and
/// outside its holes.
pub fn point_in_zone_q2(zone: &NormalizedZone, p2: (i64, i64)) -> bool {
    let b = zone.outer.bounds;
    if p2.0 < (b.min.0 as i64) * 2 || p2.0 > (b.max.0 as i64) * 2 || p2.1 < (b.min.1 as i64) * 2 || p2.1 > (b.max.1 as i64) * 2 {
        return false;
    }
    if point_in_ring_q2(&zone.outer.vertices, p2) == PointInRing::Outside {
        return false;
    }
    for hole in &zone.holes {
        let hb = hole.bounds;
        if p2.0 >= (hb.min.0 as i64) * 2
            && p2.0 <= (hb.max.0 as i64) * 2
            && p2.1 >= (hb.min.1 as i64) * 2
            && p2.1 <= (hb.max.1 as i64) * 2
            && point_in_ring_q2(&hole.vertices, p2) == PointInRing::Inside
        {
            return false;
        }
    }
    true
}

fn point_in_ring_q2(ring: &[(i32, i32)], p2: (i64, i64)) -> PointInRing {
    let mut inside = false;
    let n = ring.len();
    for i in 0..n {
        let a = ((ring[i].0 as i64) * 2, (ring[i].1 as i64) * 2);
        let b = ((ring[(i + 1) % n].0 as i64) * 2, (ring[(i + 1) % n].1 as i64) * 2);
        if on_segment_i64(a, b, p2) {
            return PointInRing::OnBoundary;
        }
        if (a.1 > p2.1) != (b.1 > p2.1) {
            let (lo, hi) = if a.1 < b.1 { (a, b) } else { (b, a) };
            if orient2d_i64(lo, hi, p2) > 0 {
                inside = !inside;
            }
        }
    }
    if inside { PointInRing::Inside } else { PointInRing::Outside }
}

/// Union of two 2D quantized bounding boxes.
pub const fn union_aabb2q(a: Aabb2Q, b: Aabb2Q) -> Aabb2Q {
    let min_x = if a.min.0 < b.min.0 { a.min.0 } else { b.min.0 };
    let min_y = if a.min.1 < b.min.1 { a.min.1 } else { b.min.1 };
    let max_x = if a.max.0 > b.max.0 { a.max.0 } else { b.max.0 };
    let max_y = if a.max.1 > b.max.1 { a.max.1 } else { b.max.1 };
    Aabb2Q { min: (min_x, min_y), max: (max_x, max_y) }
}

/// Validate that `area` fits in the 32-bit area mask (`0..32`).
pub const fn validate_area(area: u8) -> Result<(), TopDownInputError> {
    if (area as usize) < MAX_AREAS { Ok(()) } else { Err(TopDownInputError::InvalidArea { area }) }
}

/// Extract ring edge `idx` promoted to `i64`.
pub fn ring_edge(verts: &[(i32, i32)], idx: usize) -> ((i64, i64), (i64, i64)) {
    let a = verts[idx];
    let b = verts[(idx + 1) % verts.len()];
    ((a.0 as i64, a.1 as i64), (b.0 as i64, b.1 as i64))
}

/// Reject self-intersections, pinch points, collinear overlaps and 180-degree fold-backs.
pub fn check_pair_self_intersection(
    verts: &[(i32, i32)],
    e1: usize,
    e2: usize,
    ring_kind: RingKind,
    ring_index: usize,
) -> Result<(), TopDownInputError> {
    let n = verts.len();
    let e1_next = (e1 + 1) % n;
    let e2_next = (e2 + 1) % n;
    if e1_next == e2 || e2_next == e1 {
        let (a, b, c) = if e1_next == e2 { (verts[e1], verts[e2], verts[e2_next]) } else { (verts[e2], verts[e1], verts[e1_next]) };
        if orient2d_i32(a, b, c) == 0 {
            let abx = b.0 as i128 - a.0 as i128;
            let aby = b.1 as i128 - a.1 as i128;
            let bcx = c.0 as i128 - b.0 as i128;
            let bcy = c.1 as i128 - b.1 as i128;
            if abx * bcx + aby * bcy <= 0 {
                return Err(TopDownInputError::SelfIntersection { ring_kind, ring_index, edge_a: e1.min(e2), edge_b: e1.max(e2) });
            }
        }
        return Ok(());
    }
    let (a0, a1) = ring_edge(verts, e1);
    let (b0, b1) = ring_edge(verts, e2);
    if segments_intersect_closed_i64(a0, a1, b0, b1) {
        return Err(TopDownInputError::SelfIntersection { ring_kind, ring_index, edge_a: e1.min(e2), edge_b: e1.max(e2) });
    }
    Ok(())
}

/// Validate and normalize one authored [`LinkSpec`] into canonical integer form.
pub fn normalize_link(idx: usize, link: LinkSpec, quantizer: Quantizer) -> Result<NormalizedLink, TopDownInputError> {
    validate_area(link.area)?;
    link.snap_extent.validate().map_err(|_| TopDownInputError::InvalidLink { link_index: idx, reason: "invalid snap extent" })?;
    let from = quantizer
        .quantize_point(NavMode::TopDown2D, link.from)
        .map_err(|_| TopDownInputError::InvalidLink { link_index: idx, reason: "invalid or out-of-range start point" })?;
    let to = quantizer
        .quantize_point(NavMode::TopDown2D, link.to)
        .map_err(|_| TopDownInputError::InvalidLink { link_index: idx, reason: "invalid or out-of-range end point" })?;
    let snap_horizontal_q = quantizer
        .quantize_extent_ceil(link.snap_extent.horizontal)
        .map_err(|_| TopDownInputError::InvalidLink { link_index: idx, reason: "horizontal snap extent out of range" })?;
    let snap_up_q = quantizer
        .quantize_extent_ceil(link.snap_extent.up)
        .map_err(|_| TopDownInputError::InvalidLink { link_index: idx, reason: "up snap extent out of range" })?;
    let snap_down_q = quantizer
        .quantize_extent_ceil(link.snap_extent.down)
        .map_err(|_| TopDownInputError::InvalidLink { link_index: idx, reason: "down snap extent out of range" })?;
    let initial_velocity_bits = match link.initial_velocity {
        None => None,
        Some(vel) => {
            if !vel.matches_mode(NavMode::TopDown2D) || !vel.is_finite() {
                return Err(TopDownInputError::InvalidLink { link_index: idx, reason: "initial velocity must be finite 2D" });
            }
            let v = vel.as_two().ok_or(TopDownInputError::InvalidLink { link_index: idx, reason: "initial velocity must be 2D" })?;
            Some([normalize_f32_bits(v.x), normalize_f32_bits(v.y)])
        }
    };
    let direction = match link.direction {
        LinkDirection::Forward => 0,
        LinkDirection::Both => 1,
    };
    Ok(NormalizedLink {
        id: link.id,
        from,
        to,
        direction,
        kind_code: action_kind_code(link.kind),
        area: link.area,
        traversal_cost: link.traversal_cost,
        required_capabilities: link.required_capabilities,
        initial_velocity_bits,
        duration_ticks: link.duration_ticks,
        user_tag: link.user_tag,
        snap_horizontal_q,
        snap_up_q,
        snap_down_q,
        enabled: link.enabled,
    })
}

/// Canonical order for walkable and obstacle polygons (geometry-first so permutations match).
pub fn cmp_poly(a: &NormalizedPolygon, b: &NormalizedPolygon) -> Ordering {
    a.outer.cmp(&b.outer).then_with(|| a.area.cmp(&b.area)).then_with(|| a.source_id.cmp(&b.source_id)).then_with(|| a.holes.cmp(&b.holes))
}

/// Canonical ascending precedence order for overlay zones (later entries override earlier ones).
pub fn cmp_zone(a: &NormalizedZone, b: &NormalizedZone) -> Ordering {
    a.priority
        .cmp(&b.priority)
        .then_with(|| a.source_id.cmp(&b.source_id))
        .then_with(|| a.outer.cmp(&b.outer))
        .then_with(|| a.area.cmp(&b.area))
        .then_with(|| a.holes.cmp(&b.holes))
}
