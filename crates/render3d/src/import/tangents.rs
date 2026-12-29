//! Per-vertex tangent generation matching the forward shader's basis convention.
//!
//! Each triangle accumulates its position derivatives along `+U` and `+V` (weighted by UV area
//! sign, without dividing by small determinants). Each vertex tangent is Gram-Schmidt
//! orthogonalised against the vertex normal and carries the handedness in `w` so that
//! `bitangent = cross(normal, tangent) * w` points towards `-V` (up in the image).

use efeengine_core::glam::{DVec2, DVec3, Vec2, Vec3};

use super::accessors::reserve;
use super::limits::Result;
use crate::contract::{Location, Vertex};

/// Compute per-vertex tangents for an indexed triangle list from positions, normals and UVs.
///
/// Degenerate triangles and collinear or identical UVs contribute zero and never produce NaN.
/// Vertices without a usable tangent receive an arbitrary unit vector perpendicular to their
/// normal with `w = 1.0`.
///
/// `bitangent = cross(normal, tangent) * w` points towards `-V` (up in the image), matching
/// the engine's forward shader.
pub fn generate_tangents(vertices: &mut [Vertex], indices: &[u32]) {
    let mut tan_u = vec![DVec3::ZERO; vertices.len()];
    let mut tan_v = vec![DVec3::ZERO; vertices.len()];
    let _ = accumulate_and_finalize(vertices, indices, &mut tan_u, &mut tan_v);
}

/// Fallible version used by the importer and model validator (uses `try_reserve_exact`).
/// Returns `true` if at least one vertex received a tangent derived from triangle UVs rather
/// than an arbitrary fallback.
pub(super) fn try_generate_tangents(vertices: &mut [Vertex], indices: &[u32], at: Location) -> Result<bool> {
    if vertices.is_empty() {
        return Ok(false);
    }
    let mut tan_u: Vec<DVec3> = reserve(vertices.len(), at)?;
    tan_u.resize(vertices.len(), DVec3::ZERO);
    let mut tan_v: Vec<DVec3> = reserve(vertices.len(), at)?;
    tan_v.resize(vertices.len(), DVec3::ZERO);
    Ok(accumulate_and_finalize(vertices, indices, &mut tan_u, &mut tan_v))
}

fn accumulate_and_finalize(vertices: &mut [Vertex], indices: &[u32], tan_u: &mut [DVec3], tan_v: &mut [DVec3]) -> bool {
    for &[i0, i1, i2] in indices.as_chunks::<3>().0 {
        let (Some(v0), Some(v1), Some(v2)) = (vertices.get(i0 as usize), vertices.get(i1 as usize), vertices.get(i2 as usize)) else {
            continue;
        };
        let p0 = Vec3::from_array(v0.position).as_dvec3();
        let p1 = Vec3::from_array(v1.position).as_dvec3();
        let p2 = Vec3::from_array(v2.position).as_dvec3();
        let uv0 = Vec2::from_array(v0.uv).as_dvec2();
        let uv1 = Vec2::from_array(v1.uv).as_dvec2();
        let uv2 = Vec2::from_array(v2.uv).as_dvec2();
        if !p0.is_finite() || !p1.is_finite() || !p2.is_finite() || !uv0.is_finite() || !uv1.is_finite() || !uv2.is_finite() {
            continue;
        }
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let edge_prod = e1.length_squared() * e2.length_squared();
        let area2 = e1.cross(e2).length_squared();
        // Reject zero-area or collinear position triangles scale-invariantly (also skips NaN/Inf).
        if !area2.is_finite() || !edge_prod.is_finite() || area2 <= 1e-12 * edge_prod {
            continue;
        }
        let d1: DVec2 = uv1 - uv0;
        let d2: DVec2 = uv2 - uv0;
        let det = d1.x * d2.y - d2.x * d1.y;
        let uv_prod = d1.length_squared() * d2.length_squared();
        // Reject identical or collinear UVs scale-invariantly so float rounding noise is ignored.
        if !det.is_finite() || !uv_prod.is_finite() || det * det <= 1e-12 * uv_prod {
            continue;
        }
        // Weight by sign(det) rather than 1/det: keeps the tangent direction exact while avoiding
        // division blow-up on UV slivers and giving larger triangles proportional influence.
        let sign = if det > 0.0 { 1.0 } else { -1.0 };
        let t = (e1 * d2.y - e2 * d1.y) * sign;
        let b = (e2 * d1.x - e1 * d2.x) * sign;
        if !t.is_finite() || !b.is_finite() {
            continue;
        }
        for i in [i0, i1, i2] {
            if let (Some(su), Some(sv)) = (tan_u.get_mut(i as usize), tan_v.get_mut(i as usize)) {
                *su += t;
                *sv += b;
            }
        }
    }

    let mut generated_any = false;
    for (vertex, (&tu, &tv)) in vertices.iter_mut().zip(tan_u.iter().zip(tan_v.iter())) {
        let n = Vec3::from_array(vertex.normal).as_dvec3().try_normalize().unwrap_or(DVec3::Z);
        let ortho = tu - n * n.dot(tu);
        if ortho.is_finite() && ortho.length_squared() > 1e-24 {
            let t = ortho.normalize();
            // `tv` points along +V (down in the image). The shader computes
            // `bitangent = cross(n, t) * w` pointing towards -V (up in the image), so `w = -1`
            // when `cross(n, t)` aligns with +V.
            let w = if n.cross(t).dot(tv) > 0.0 { -1.0 } else { 1.0 };
            vertex.tangent = [t.x as f32, t.y as f32, t.z as f32, w];
            generated_any = true;
        } else {
            let n3 = n.as_vec3().try_normalize().unwrap_or(Vec3::Z);
            let fallback = n3.any_orthonormal_vector();
            vertex.tangent = [fallback.x, fallback.y, fallback.z, 1.0];
        }
    }
    generated_any
}
