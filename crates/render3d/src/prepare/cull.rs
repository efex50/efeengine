//! View frustum culling with bounding spheres (design section 10, 4B.7).

use efeengine_core::glam::{Mat3, Mat4, Vec3, Vec4};

use crate::contract::Sphere;

/// Slack for the rounding of the transform and of the plane distances, relative to the radius.
const SLACK: f32 = 1.0 + 1e-5;

/// The six planes of a view-projection matrix with clip depth [0, 1], normals pointing inwards.
#[derive(Clone, Copy, Debug)]
pub struct Frustum {
    planes: [Vec4; 6],
}

impl Frustum {
    pub fn new(view_projection: Mat4) -> Self {
        let [r0, r1, r2, r3] = [0, 1, 2, 3].map(|i| view_projection.row(i));
        let planes = [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2].map(|p| {
            let length = p.truncate().length();
            // A plane that cannot be normalised culls nothing.
            if length > 0.0 && length.is_finite() { p / length } else { Vec4::ZERO }
        });
        Self { planes }
    }

    /// `false` only if the sphere is entirely outside one plane. NaN counts as visible.
    pub fn intersects(&self, center: Vec3, radius: f32) -> bool {
        let slack = radius * SLACK + (center.abs().max_element() + radius) * f32::EPSILON * 8.0;
        !self.planes.iter().any(|p| p.truncate().dot(center) + p.w < -slack)
    }
}

/// A world-space sphere around the image of `local` under the affine `model`.
pub(super) fn world_bounds(model: &Mat4, linear: &Mat3, local: Sphere) -> (Vec3, f32) {
    let center = model.transform_point3(Vec3::from_array(local.center));
    (center, local.radius * max_stretch(linear))
}

/// An upper bound of the largest factor by which `m` lengthens a vector. Exact for rotation and
/// scale, never too small under shear (the longest column alone can be).
pub(super) fn max_stretch(m: &Mat3) -> f32 {
    // Gershgorin on transpose(m) * m, whose largest eigenvalue is the square of the answer; the
    // trace (Frobenius norm) is a second bound.
    let c = [m.x_axis, m.y_axis, m.z_axis];
    let rows = c.map(|a| c.iter().map(|b| a.dot(*b).abs()).sum::<f32>());
    let trace = c.iter().map(|a| a.length_squared()).sum::<f32>();
    rows[0].max(rows[1]).max(rows[2]).min(trace).sqrt()
}

#[cfg(test)]
mod tests {
    use efeengine_core::glam::Quat;

    use super::*;

    #[test]
    fn stretch_is_exact_without_shear_and_an_upper_bound_with_it() {
        let trs = Mat3::from_quat(Quat::from_rotation_y(0.7) * Quat::from_rotation_x(0.3)) * Mat3::from_diagonal(Vec3::new(0.5, 4.0, 2.0));
        assert!((max_stretch(&trs) - 4.0).abs() < 1e-4);
        let shear = Mat3::from_cols(Vec3::X, Vec3::new(3.0, 1.0, 0.0), Vec3::new(2.0, 2.0, 1.0));
        let bound = max_stretch(&shear);
        for i in 0..2000 {
            let t = i as f32 * 0.37;
            let v = Vec3::new(t.sin() * (t * 0.31).cos(), t.sin() * (t * 0.31).sin(), t.cos()).normalize();
            assert!((shear * v).length() <= bound * SLACK);
        }
    }
}
