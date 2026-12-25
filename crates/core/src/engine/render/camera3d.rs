//! View and projection of a perspective camera with a 3D pose. Right-handed, +Y up, the camera
//! looks along its local -Z, column vectors, clip depth [0, 1].

use glam::{Affine3A, Mat4, Vec3};

use crate::engine::components::Camera;

/// Why [`camera_matrices_3d`] produced no matrices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CameraError {
    #[error("the viewport is empty")]
    ZeroViewport,
    #[error("the vertical field of view must be between 0 and pi radians")]
    InvalidFov,
    #[error("the near plane must be positive and the far plane finite and beyond it")]
    InvalidPlanes,
    #[error("the camera transform is degenerate or not finite")]
    DegenerateTransform,
}

/// `(view, projection)` of `camera` posed at `world` for a `viewport` in physical pixels. Unlike
/// the 2D-pose [`camera_matrices`](super::camera_matrices) nothing is clamped. Scale (mirroring
/// included) is removed from `world`; `camera.kind` is not looked at.
pub fn camera_matrices_3d(camera: &Camera, world: Affine3A, viewport: (u32, u32)) -> Result<(Mat4, Mat4), CameraError> {
    let (w, h) = viewport;
    if w == 0 || h == 0 {
        return Err(CameraError::ZeroViewport);
    }
    // NaN fails each of these comparisons.
    if !(camera.fov_y > 0.0 && camera.fov_y < std::f32::consts::PI) {
        return Err(CameraError::InvalidFov);
    }
    if !(camera.near > 0.0 && camera.far > camera.near && camera.far.is_finite()) {
        return Err(CameraError::InvalidPlanes);
    }
    let eye = Vec3::from(world.translation);
    let forward = world.transform_vector3(Vec3::NEG_Z).try_normalize();
    let up = world.transform_vector3(Vec3::Y).try_normalize();
    let (Some(forward), Some(up), true) = (forward, up, eye.is_finite()) else { return Err(CameraError::DegenerateTransform) };
    let right = forward.cross(up);
    if right.length_squared() <= 1e-10 {
        return Err(CameraError::DegenerateTransform);
    }
    let right = right.normalize();
    let up = right.cross(forward);
    let view = Mat4::from_cols(
        glam::vec4(right.x, up.x, -forward.x, 0.0),
        glam::vec4(right.y, up.y, -forward.y, 0.0),
        glam::vec4(right.z, up.z, -forward.z, 0.0),
        glam::vec4(-right.dot(eye), -up.dot(eye), forward.dot(eye), 1.0),
    );
    let projection = perspective(camera.fov_y, w as f32 / h as f32, camera.near, camera.far);
    if !projection.is_finite() {
        return Err(CameraError::InvalidFov);
    }
    Ok((view, projection))
}

/// Right-handed perspective, clip depth [0, 1].
pub(super) fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    Mat4::from_cols(
        glam::vec4(f / aspect, 0.0, 0.0, 0.0),
        glam::vec4(0.0, f, 0.0, 0.0),
        glam::vec4(0.0, 0.0, far / (near - far), -1.0),
        glam::vec4(0.0, 0.0, near * far / (near - far), 0.0),
    )
}

#[cfg(test)]
mod tests {
    use glam::{Quat, Vec4};

    use super::*;

    fn camera(near: f32, far: f32) -> Camera {
        Camera { near, far, fov_y: std::f32::consts::FRAC_PI_2, ..Camera::perspective_3d() }
    }

    fn ndc(m: Mat4, p: Vec3) -> Vec3 {
        let c: Vec4 = m * p.extend(1.0);
        c.truncate() / c.w
    }

    #[test]
    fn near_and_far_map_to_depth_zero_and_one() {
        let (view, proj) = camera_matrices_3d(&camera(0.5, 50.0), Affine3A::IDENTITY, (100, 100)).unwrap();
        assert_eq!(view, Mat4::IDENTITY);
        assert!(ndc(proj, Vec3::new(0.0, 0.0, -0.5)).z.abs() < 1e-6);
        assert!((ndc(proj, Vec3::new(0.0, 0.0, -50.0)).z - 1.0).abs() < 1e-5);
        // 90 degrees: the frustum edge at distance d is d away from the axis, y up
        assert!(ndc(proj, Vec3::new(2.0, 2.0, -2.0)).truncate().abs_diff_eq(glam::Vec2::ONE, 1e-5));
    }

    #[test]
    fn aspect_ratio_keeps_pixel_proportions() {
        for (w, h) in [(100, 100), (1600, 900), (600, 900)] {
            let (_, proj) = camera_matrices_3d(&camera(0.1, 100.0), Affine3A::IDENTITY, (w, h)).unwrap();
            let x = ndc(proj, Vec3::new(1.0, 0.0, -5.0)).x * w as f32 * 0.5;
            let y = ndc(proj, Vec3::new(0.0, 1.0, -5.0)).y * h as f32 * 0.5;
            assert!((x - y).abs() < 1e-3, "{w}x{h}: {x} {y}");
        }
    }

    #[test]
    fn translation_orientation_and_roll() {
        let cam = camera(0.1, 100.0);
        // at +x, turned to look along -x
        let world = Affine3A::from_rotation_translation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2), Vec3::new(5.0, 0.0, 0.0));
        let (view, _) = camera_matrices_3d(&cam, world, (10, 10)).unwrap();
        assert!(view.transform_point3(Vec3::ZERO).abs_diff_eq(Vec3::new(0.0, 0.0, -5.0), 1e-5));
        assert!(view.inverse().w_axis.truncate().abs_diff_eq(Vec3::new(5.0, 0.0, 0.0), 1e-5));
        // rolled 90 degrees counter-clockwise: what was right of the camera is now below it
        let rolled = Affine3A::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let (view, _) = camera_matrices_3d(&cam, rolled, (10, 10)).unwrap();
        assert!(view.transform_point3(Vec3::new(1.0, 0.0, -3.0)).abs_diff_eq(Vec3::new(0.0, -1.0, -3.0), 1e-5));
    }

    #[test]
    fn scale_and_mirroring_are_removed() {
        let cam = camera(0.1, 100.0);
        let scaled = Affine3A::from_scale_rotation_translation(Vec3::new(-3.0, 2.0, 7.0), Quat::IDENTITY, Vec3::new(1.0, 2.0, 3.0));
        let plain = Affine3A::from_translation(Vec3::new(1.0, 2.0, 3.0));
        let a = camera_matrices_3d(&cam, scaled, (10, 10)).unwrap().0;
        assert!(a.abs_diff_eq(camera_matrices_3d(&cam, plain, (10, 10)).unwrap().0, 1e-6));
    }

    #[test]
    fn invalid_parameters_are_rejected() {
        let id = Affine3A::IDENTITY;
        let err = |c: &Camera, a, v| camera_matrices_3d(c, a, v).unwrap_err();
        let good = camera(0.1, 100.0);
        assert_eq!(err(&good, id, (0, 10)), CameraError::ZeroViewport);
        for fov_y in [0.0, -1.0, 3.2, f32::NAN] {
            assert_eq!(err(&Camera { fov_y, ..good }, id, (10, 10)), CameraError::InvalidFov);
        }
        for (near, far) in [(0.0, 1.0), (-1.0, 1.0), (1.0, 1.0), (1.0, f32::INFINITY), (f32::NAN, 1.0)] {
            assert_eq!(err(&camera(near, far), id, (10, 10)), CameraError::InvalidPlanes);
        }
        for world in [
            Affine3A::from_scale(Vec3::new(1.0, 1.0, 0.0)),
            Affine3A::from_scale(Vec3::new(1.0, 0.0, 1.0)),
            Affine3A::from_translation(Vec3::new(f32::NAN, 0.0, 0.0)),
            // sheared until forward and up are parallel
            Affine3A::from_mat3(glam::Mat3::from_cols(Vec3::X, Vec3::Y, Vec3::NEG_Y)),
        ] {
            assert_eq!(err(&good, world, (10, 10)), CameraError::DegenerateTransform);
        }
    }
}
