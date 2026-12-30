//! Validation and construction of Rapier `SharedShape` values from [`ColliderShape2D`].

use efeengine_core::math::Vec2;
use rapier2d::prelude::{SharedShape, TriMeshFlags};

use crate::components::ColliderShape2D;
use crate::convert::{validate_non_negative, validate_positive, validate_vec2, vec2_to_rapier};
use crate::error::Physics2DError;

/// Validate `shape` and `scale` (both axes finite and positive) and build a Rapier `SharedShape`.
///
/// Never panics on invalid inputs such as NaN, negative sizes, empty or degenerate meshes,
/// collinear hulls, or short heightfields.
pub(crate) fn build_shape(shape: &ColliderShape2D, scale: Vec2) -> Result<SharedShape, Physics2DError> {
    if !scale.is_finite() || scale.x <= 0.0 || scale.y <= 0.0 {
        return Err(Physics2DError::InvalidScale { scale: scale.to_array() });
    }
    match shape {
        ColliderShape2D::Ball { radius } => {
            let r = validate_positive(*radius, "Ball.radius")?;
            let max_s = scale.x.max(scale.y);
            let scaled = validate_positive(r * max_s, "Ball.radius * scale")?;
            Ok(SharedShape::ball(scaled))
        }
        ColliderShape2D::Box { half_extents } => {
            let h = validate_vec2(*half_extents, "Box.half_extents")?;
            let hx = validate_positive(h.x * scale.x, "Box.half_extents.x")?;
            let hy = validate_positive(h.y * scale.y, "Box.half_extents.y")?;
            Ok(SharedShape::cuboid(hx, hy))
        }
        ColliderShape2D::Capsule { half_height, radius } => {
            let hh = validate_non_negative(*half_height, "Capsule.half_height")?;
            let r = validate_positive(*radius, "Capsule.radius")?;
            let scaled_hh = validate_non_negative(hh * scale.y, "Capsule.half_height * scale.y")?;
            let scaled_r = validate_positive(r * scale.x, "Capsule.radius * scale.x")?;
            Ok(SharedShape::capsule_y(scaled_hh, scaled_r))
        }
        ColliderShape2D::Segment { a, b } => {
            let a = validate_vec2(*a, "Segment.a")? * scale;
            let b = validate_vec2(*b, "Segment.b")? * scale;
            validate_vec2(a, "Segment.a * scale")?;
            validate_vec2(b, "Segment.b * scale")?;
            if a.distance_squared(b) <= 1e-12 {
                return Err(Physics2DError::InvalidSegment("endpoints are identical or too close"));
            }
            Ok(SharedShape::segment(vec2_to_rapier(a), vec2_to_rapier(b)))
        }
        ColliderShape2D::Polyline { vertices, indices } => {
            if vertices.len() < 2 {
                return Err(Physics2DError::InvalidPolyline("at least 2 vertices are required".into()));
            }
            let mut rverts = Vec::with_capacity(vertices.len());
            for &v in vertices {
                let v = validate_vec2(v, "Polyline.vertices")?;
                let sv = v * scale;
                validate_vec2(sv, "Polyline.vertices * scale")?;
                rverts.push(vec2_to_rapier(sv));
            }
            let vlen = vertices.len();
            let mut non_degenerate = 0usize;
            if let Some(idx) = indices {
                if idx.is_empty() {
                    return Err(Physics2DError::InvalidPolyline("index buffer is empty".into()));
                }
                for &[i0, i1] in idx {
                    if i0 as usize >= vlen || i1 as usize >= vlen {
                        return Err(Physics2DError::InvalidPolyline(format!("edge index [{i0}, {i1}] out of bounds for {vlen} vertices")));
                    }
                    let a = vertices[i0 as usize] * scale;
                    let b = vertices[i1 as usize] * scale;
                    if a.distance_squared(b) > 1e-12 {
                        non_degenerate += 1;
                    }
                }
            } else {
                for w in vertices.windows(2) {
                    let a = w[0] * scale;
                    let b = w[1] * scale;
                    if a.distance_squared(b) > 1e-12 {
                        non_degenerate += 1;
                    }
                }
            }
            if non_degenerate == 0 {
                return Err(Physics2DError::InvalidPolyline("all edges are degenerate (zero length)".into()));
            }
            Ok(SharedShape::polyline(rverts, indices.clone()))
        }
        ColliderShape2D::ConvexHull { points } => {
            if points.len() < 3 {
                return Err(Physics2DError::InvalidConvexHull("at least 3 points are required"));
            }
            let mut rpoints = Vec::with_capacity(points.len());
            let mut scaled = Vec::with_capacity(points.len());
            for &p in points {
                let p = validate_vec2(p, "ConvexHull.points")?;
                let sp = p * scale;
                validate_vec2(sp, "ConvexHull.points * scale")?;
                scaled.push(sp);
                rpoints.push(vec2_to_rapier(sp));
            }
            // Reject collinear or duplicate point sets explicitly.
            let p0 = scaled[0];
            let p1 = scaled.iter().copied().max_by(|a, b| a.distance_squared(p0).total_cmp(&b.distance_squared(p0))).unwrap_or(p0);
            let e1 = p1 - p0;
            let e1_len = e1.length();
            if e1_len <= 1e-6 || !e1_len.is_finite() {
                return Err(Physics2DError::InvalidConvexHull("points are collinear or duplicate"));
            }
            let max_perp = scaled.iter().map(|&p| e1.perp_dot(p - p0).abs() / e1_len).fold(0.0f32, f32::max);
            if max_perp <= 1e-6 {
                return Err(Physics2DError::InvalidConvexHull("points are collinear or duplicate"));
            }
            SharedShape::convex_hull(&rpoints).ok_or(Physics2DError::InvalidConvexHull("points are collinear or degenerate"))
        }
        ColliderShape2D::HeightField { heights, scale: hf_scale } => {
            if heights.len() < 2 {
                return Err(Physics2DError::InvalidHeightField("at least 2 height samples are required"));
            }
            let s = validate_vec2(*hf_scale, "HeightField.scale")?;
            let sx = validate_positive(s.x * scale.x, "HeightField.scale.x")?;
            let sy = validate_positive(s.y * scale.y, "HeightField.scale.y")?;
            for &h in heights {
                if !h.is_finite() || !(h * sy).is_finite() {
                    return Err(Physics2DError::InvalidHeightField("heights contain NaN, infinity, or overflow when scaled"));
                }
            }
            Ok(SharedShape::heightfield(heights.clone(), vec2_to_rapier(Vec2::new(sx, sy))))
        }
        ColliderShape2D::TriMesh { vertices, indices } => {
            if vertices.is_empty() {
                return Err(Physics2DError::InvalidTriMesh("vertex buffer is empty".into()));
            }
            if indices.is_empty() {
                return Err(Physics2DError::InvalidTriMesh("index buffer is empty".into()));
            }
            let mut rverts = Vec::with_capacity(vertices.len());
            for &v in vertices {
                let v = validate_vec2(v, "TriMesh.vertices")?;
                let sv = v * scale;
                validate_vec2(sv, "TriMesh.vertices * scale")?;
                rverts.push(vec2_to_rapier(sv));
            }
            let vlen = vertices.len();
            let mut non_degenerate = 0usize;
            for &[i0, i1, i2] in indices {
                if i0 as usize >= vlen || i1 as usize >= vlen || i2 as usize >= vlen {
                    return Err(Physics2DError::InvalidTriMesh(format!(
                        "triangle index [{i0}, {i1}, {i2}] out of bounds for {vlen} vertices"
                    )));
                }
                let a = vertices[i0 as usize] * scale;
                let b = vertices[i1 as usize] * scale;
                let c = vertices[i2 as usize] * scale;
                if (b - a).perp_dot(c - a).abs() > 1e-8 {
                    non_degenerate += 1;
                }
            }
            if non_degenerate == 0 {
                return Err(Physics2DError::InvalidTriMesh("all triangles are degenerate (zero area)".into()));
            }
            SharedShape::trimesh_with_flags(rverts, indices.clone(), TriMeshFlags::empty())
                .map_err(|e| Physics2DError::InvalidTriMesh(e.to_string()))
        }
    }
}
