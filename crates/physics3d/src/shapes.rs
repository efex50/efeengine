//! Validation and construction of Rapier `SharedShape` values from [`ColliderShape3D`].

use efeengine_core::math::Vec3;
use rapier3d::parry::utils::Array2;
use rapier3d::prelude::{SharedShape, TriMeshFlags};

use crate::components::ColliderShape3D;
use crate::convert::{validate_non_negative, validate_positive, validate_vec3, vec3_to_rapier};
use crate::error::Physics3DError;

/// Validate `shape` and `scale` (all axes finite and positive) and build a Rapier `SharedShape`.
///
/// Never panics on invalid inputs such as NaN, negative sizes, empty or degenerate meshes, or
/// mismatched heightfield buffers.
pub(crate) fn build_shape(shape: &ColliderShape3D, scale: Vec3) -> Result<SharedShape, Physics3DError> {
    if !scale.is_finite() || scale.x <= 0.0 || scale.y <= 0.0 || scale.z <= 0.0 {
        return Err(Physics3DError::InvalidScale { scale: scale.to_array() });
    }
    match shape {
        ColliderShape3D::Ball { radius } => {
            let r = validate_positive(*radius, "Ball.radius")?;
            let max_s = scale.x.max(scale.y).max(scale.z);
            let scaled = validate_positive(r * max_s, "Ball.radius * scale")?;
            Ok(SharedShape::ball(scaled))
        }
        ColliderShape3D::Box { half_extents } => {
            let h = validate_vec3(*half_extents, "Box.half_extents")?;
            let hx = validate_positive(h.x * scale.x, "Box.half_extents.x")?;
            let hy = validate_positive(h.y * scale.y, "Box.half_extents.y")?;
            let hz = validate_positive(h.z * scale.z, "Box.half_extents.z")?;
            Ok(SharedShape::cuboid(hx, hy, hz))
        }
        ColliderShape3D::Capsule { half_height, radius } => {
            let hh = validate_non_negative(*half_height, "Capsule.half_height")?;
            let r = validate_positive(*radius, "Capsule.radius")?;
            let radial_scale = scale.x.max(scale.z);
            let scaled_hh = validate_non_negative(hh * scale.y, "Capsule.half_height * scale.y")?;
            let scaled_r = validate_positive(r * radial_scale, "Capsule.radius * scale")?;
            Ok(SharedShape::capsule_y(scaled_hh, scaled_r))
        }
        ColliderShape3D::Cylinder { half_height, radius } => {
            let hh = validate_positive(*half_height, "Cylinder.half_height")?;
            let r = validate_positive(*radius, "Cylinder.radius")?;
            let radial_scale = scale.x.max(scale.z);
            let scaled_hh = validate_positive(hh * scale.y, "Cylinder.half_height * scale.y")?;
            let scaled_r = validate_positive(r * radial_scale, "Cylinder.radius * scale")?;
            Ok(SharedShape::cylinder(scaled_hh, scaled_r))
        }
        ColliderShape3D::ConvexHull { points } => {
            if points.len() < 4 {
                return Err(Physics3DError::InvalidConvexHull("at least 4 points are required"));
            }
            let mut rpoints = Vec::with_capacity(points.len());
            for &p in points {
                let p = validate_vec3(p, "ConvexHull.points")?;
                let sp = p * scale;
                validate_vec3(sp, "ConvexHull.points * scale")?;
                rpoints.push(vec3_to_rapier(sp));
            }
            // Parry may accept coplanar points as a flat hull; reject collinear/coplanar inputs explicitly.
            let p0 = points[0] * scale;
            let p1 =
                points.iter().map(|&p| p * scale).max_by(|a, b| a.distance_squared(p0).total_cmp(&b.distance_squared(p0))).unwrap_or(p0);
            let e1 = p1 - p0;
            let max_area = points
                .iter()
                .map(|&p| e1.cross(p * scale - p0))
                .max_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))
                .unwrap_or(Vec3::ZERO);
            if e1.length_squared() <= 1e-12 || max_area.length_squared() <= 1e-12 {
                return Err(Physics3DError::InvalidConvexHull("points are collinear, coplanar, or degenerate"));
            }
            let normal = max_area.normalize();
            let max_plane_dist = points.iter().map(|&p| (p * scale - p0).dot(normal).abs()).fold(0.0f32, f32::max);
            if max_plane_dist <= 1e-6 {
                return Err(Physics3DError::InvalidConvexHull("points are collinear, coplanar, or degenerate"));
            }
            SharedShape::convex_hull(&rpoints).ok_or(Physics3DError::InvalidConvexHull("points are collinear, coplanar, or degenerate"))
        }
        ColliderShape3D::TriMesh { vertices, indices } => {
            if vertices.is_empty() {
                return Err(Physics3DError::InvalidTriMesh("vertex buffer is empty".into()));
            }
            if indices.is_empty() {
                return Err(Physics3DError::InvalidTriMesh("index buffer is empty".into()));
            }
            let mut rverts = Vec::with_capacity(vertices.len());
            for &v in vertices {
                let v = validate_vec3(v, "TriMesh.vertices")?;
                let sv = v * scale;
                validate_vec3(sv, "TriMesh.vertices * scale")?;
                rverts.push(vec3_to_rapier(sv));
            }
            let vlen = vertices.len();
            let mut non_degenerate = 0usize;
            for &[i0, i1, i2] in indices {
                if i0 as usize >= vlen || i1 as usize >= vlen || i2 as usize >= vlen {
                    return Err(Physics3DError::InvalidTriMesh(format!(
                        "triangle index [{i0}, {i1}, {i2}] out of bounds for {vlen} vertices"
                    )));
                }
                let a = vertices[i0 as usize] * scale;
                let b = vertices[i1 as usize] * scale;
                let c = vertices[i2 as usize] * scale;
                if (b - a).cross(c - a).length_squared() > 1e-16 {
                    non_degenerate += 1;
                }
            }
            if non_degenerate == 0 {
                return Err(Physics3DError::InvalidTriMesh("all triangles are degenerate (zero area)".into()));
            }
            SharedShape::trimesh_with_flags(rverts, indices.clone(), TriMeshFlags::empty())
                .map_err(|e| Physics3DError::InvalidTriMesh(e.to_string()))
        }
        ColliderShape3D::HeightField { heights, rows, cols, scale: hf_scale } => {
            if *rows < 2 || *cols < 2 {
                return Err(Physics3DError::InvalidHeightField("rows and cols must each be at least 2"));
            }
            let expected = rows.checked_mul(*cols).ok_or(Physics3DError::InvalidHeightField("dimensions overflow usize"))?;
            if heights.len() != expected {
                return Err(Physics3DError::InvalidHeightField("heights length does not equal rows * cols"));
            }
            let s = validate_vec3(*hf_scale, "HeightField.scale")?;
            let sx = validate_positive(s.x * scale.x, "HeightField.scale.x")?;
            let sy = validate_positive(s.y * scale.y, "HeightField.scale.y")?;
            let sz = validate_positive(s.z * scale.z, "HeightField.scale.z")?;
            // Public API accepts row-major (`row` along +Z, `col` along +X); Parry's `Array2` is column-major (`i + j * nrows`).
            let mut col_major = vec![0.0f32; expected];
            for row in 0..*rows {
                for col in 0..*cols {
                    let h = heights[row * *cols + col];
                    if !h.is_finite() || !(h * sy).is_finite() {
                        return Err(Physics3DError::InvalidHeightField("heights contain NaN, infinity, or overflow when scaled"));
                    }
                    col_major[row + col * *rows] = h;
                }
            }
            let grid = Array2::new(*rows, *cols, col_major);
            Ok(SharedShape::heightfield(grid, vec3_to_rapier(Vec3::new(sx, sy, sz))))
        }
    }
}
