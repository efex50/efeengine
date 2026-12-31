//! Camera projection helpers for 2D and 3D world-space UI.

use efeengine_core::glam::Mat4;
use efeengine_core::prelude::{Vec2, Vec3};
use efeengine_core::render::CameraView;

/// A 2D camera the overlay projects through: the active 2D camera of one window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CamView {
    pub position: Vec2,
    pub rotation: f32,
    /// Logical pixels per world unit.
    pub zoom: f32,
}

/// A 3D camera the overlay projects through: the active 3D camera of one window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CamView3D {
    /// World-space position of the camera eye.
    pub eye: Vec3,
    /// World -> view matrix.
    pub view: Mat4,
    /// View -> clip matrix (wgpu clip depth `[0, 1]`).
    pub projection: Mat4,
    /// `projection * view`: world -> clip.
    pub view_projection: Mat4,
    /// `Camera::kind`: `0` = orthographic, `1` = perspective.
    pub kind: u32,
    /// Near plane distance.
    pub near: f32,
    /// Far plane distance.
    pub far: f32,
    /// Window drawable size in physical pixels `(width, height)`.
    pub viewport: (u32, u32),
}

impl CamView3D {
    /// Build a [`CamView3D`] from a core [`CameraView`].
    pub fn from_camera_view(c: &CameraView) -> Self {
        let view = Mat4::from_cols_array_2d(&c.view);
        let projection = Mat4::from_cols_array_2d(&c.projection);
        let view_projection = Mat4::from_cols_array_2d(&c.view_projection);
        let det = view.determinant();
        let eye = if det.is_finite() && det.abs() > 1e-12 {
            let inv = view.inverse();
            let p = inv.w_axis;
            if p.is_finite() && p.w.abs() > 1e-12 { p.truncate() / p.w } else { Vec3::ZERO }
        } else {
            Vec3::ZERO
        };
        Self { eye, view, projection, view_projection, kind: c.kind, near: c.near, far: c.far, viewport: c.viewport }
    }
}

/// Result of projecting a 3D world point onto a logical viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projected3D {
    /// Position in logical pixels from the top-left corner (+y down).
    pub screen: Vec2,
    /// Clip-space depth in `[0, 1]` (or `> 1` past the far plane).
    pub ndc_z: f32,
    /// Distance from the camera eye in world units.
    pub distance: f32,
}

/// 2D world point -> logical pixels on a window of `viewport` logical size. The camera's position
/// is the centre, its rotation turns the view, `zoom` is pixels per world unit, +y is down on
/// screen.
pub fn to_screen(cam: CamView, world: Vec2, viewport: Vec2) -> Vec2 {
    let d = world - cam.position;
    let (s, c) = (-cam.rotation).sin_cos();
    let local = Vec2::new(d.x * c - d.y * s, d.x * s + d.y * c);
    Vec2::new(viewport.x * 0.5 + local.x * cam.zoom, viewport.y * 0.5 - local.y * cam.zoom)
}

/// Returns `true` when `world` is in front of the camera's near plane (`clip.w > 0` and
/// `ndc.z >= 0.0`). Works for both perspective and orthographic projection matrices.
pub fn is_in_front(cam: &CamView3D, world: Vec3) -> bool {
    if !world.is_finite() {
        return false;
    }
    let clip = cam.view_projection * world.extend(1.0);
    if !clip.is_finite() || clip.w <= 1e-6 {
        return false;
    }
    let ndc_z = clip.z / clip.w;
    ndc_z.is_finite() && ndc_z >= 0.0
}

/// 3D world point -> logical pixels on a window of `viewport` logical size (origin top-left,
/// +y down). Returns `None` if `world` or `viewport` is invalid, or if the point is on or behind
/// the camera plane (or closer than the near plane). Works for both perspective and orthographic
/// matrices using wgpu clip depth `[0, 1]`. Points outside the screen bounds still return `Some`
/// so elements overlapping a viewport edge are not popped off early.
pub fn project_3d(cam: &CamView3D, world: Vec3, viewport: Vec2) -> Option<Projected3D> {
    if !world.is_finite() || !viewport.is_finite() || viewport.x <= 0.0 || viewport.y <= 0.0 {
        return None;
    }
    let clip = cam.view_projection * world.extend(1.0);
    if !clip.is_finite() || clip.w <= 1e-6 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    if !ndc.is_finite() || ndc.z < 0.0 {
        return None;
    }
    let screen = Vec2::new((ndc.x * 0.5 + 0.5) * viewport.x, (0.5 - ndc.y * 0.5) * viewport.y);
    if !screen.is_finite() {
        return None;
    }
    let distance = (world - cam.eye).length();
    Some(Projected3D { screen, ndc_z: ndc.z, distance: if distance.is_finite() { distance } else { 0.0 } })
}

#[cfg(test)]
mod tests {
    use efeengine_core::glam::{Affine3A, Quat, vec4};
    use efeengine_core::prelude::Camera;
    use efeengine_core::render::camera_matrices_3d;

    use super::*;

    fn cam2(x: f32, y: f32, zoom: f32, rotation: f32) -> CamView {
        CamView { position: Vec2::new(x, y), rotation, zoom }
    }

    fn persp(eye: Vec3, rot: Quat, fov_y: f32, near: f32, far: f32, viewport: (u32, u32)) -> CamView3D {
        let cam = Camera { fov_y, near, far, ..Camera::perspective_3d() };
        let world = Affine3A::from_rotation_translation(rot, eye);
        let (view, projection) = camera_matrices_3d(&cam, world, viewport).expect("valid 3D camera");
        CamView3D { eye, view, projection, view_projection: projection * view, kind: cam.kind, near, far, viewport }
    }

    fn ortho(eye: Vec3, half_w: f32, half_h: f32, near: f32, far: f32, viewport: (u32, u32)) -> CamView3D {
        let view = Mat4::from_translation(-eye);
        let d = far - near;
        let projection = Mat4::from_cols(
            vec4(1.0 / half_w, 0.0, 0.0, 0.0),
            vec4(0.0, 1.0 / half_h, 0.0, 0.0),
            vec4(0.0, 0.0, -1.0 / d, 0.0),
            vec4(0.0, 0.0, -near / d, 1.0),
        );
        CamView3D { eye, view, projection, view_projection: projection * view, kind: Camera::ORTHOGRAPHIC, near, far, viewport }
    }

    #[test]
    fn projection_centres_the_camera_and_flips_y() {
        let vp = Vec2::new(200.0, 100.0);
        assert_eq!(to_screen(cam2(0.0, 0.0, 1.0, 0.0), Vec2::ZERO, vp), Vec2::new(100.0, 50.0));
        // World +y is up, so it goes to smaller screen y.
        let up = to_screen(cam2(0.0, 0.0, 2.0, 0.0), Vec2::new(10.0, 5.0), vp);
        assert!((up - Vec2::new(120.0, 40.0)).length() < 1e-4, "{up:?}");
    }

    #[test]
    fn projection_follows_camera_position_and_rotation() {
        let vp = Vec2::new(200.0, 100.0);
        assert_eq!(to_screen(cam2(10.0, 0.0, 1.0, 0.0), Vec2::new(10.0, 0.0), vp), Vec2::new(100.0, 50.0));
        let p = to_screen(cam2(0.0, 0.0, 1.0, std::f32::consts::FRAC_PI_2), Vec2::new(0.0, 10.0), vp);
        assert!((p - Vec2::new(110.0, 50.0)).length() < 1e-4, "{p:?}");
    }

    #[test]
    fn perspective_centre_edges_behind_and_near_plane() {
        let vp = Vec2::new(800.0, 400.0);
        let cam = persp(Vec3::ZERO, Quat::IDENTITY, std::f32::consts::FRAC_PI_2, 0.5, 100.0, (800, 400));

        // Centre point at distance 10 along -Z.
        let centre = project_3d(&cam, Vec3::new(0.0, 0.0, -10.0), vp).expect("centre visible");
        assert!((centre.screen - Vec2::new(400.0, 200.0)).length() < 1e-3, "{centre:?}");
        assert!((centre.distance - 10.0).abs() < 1e-4);
        assert!(centre.ndc_z > 0.0 && centre.ndc_z < 1.0);

        // At 90 deg vertical FOV and 2:1 aspect, at z = -10: y = +-10 are top/bottom edges, x = +-20 are left/right edges.
        let top_right = project_3d(&cam, Vec3::new(20.0, 10.0, -10.0), vp).expect("top right");
        assert!((top_right.screen - Vec2::new(800.0, 0.0)).length() < 1e-2, "{top_right:?}");
        let bottom_left = project_3d(&cam, Vec3::new(-20.0, -10.0, -10.0), vp).expect("bottom left");
        assert!((bottom_left.screen - Vec2::new(0.0, 400.0)).length() < 1e-2, "{bottom_left:?}");

        // Outside the edges still projects (so elements spanning the edge stay partially visible).
        let outside = project_3d(&cam, Vec3::new(30.0, 0.0, -10.0), vp).expect("outside still projects");
        assert!(outside.screen.x > 800.0);

        // On eye plane, behind camera, and between eye and near plane are hidden.
        assert!(project_3d(&cam, Vec3::new(0.0, 0.0, 0.0), vp).is_none());
        assert!(project_3d(&cam, Vec3::new(0.0, 0.0, 5.0), vp).is_none());
        assert!(project_3d(&cam, Vec3::new(0.0, 0.0, -0.2), vp).is_none());
        assert!(!is_in_front(&cam, Vec3::new(0.0, 0.0, 5.0)));
        assert!(!is_in_front(&cam, Vec3::new(0.0, 0.0, -0.2)));

        // Exactly on near plane is visible with ndc_z ~= 0.
        let near = project_3d(&cam, Vec3::new(0.0, 0.0, -0.5), vp).expect("near plane");
        assert!(near.ndc_z.abs() < 1e-5, "{near:?}");

        // Non-finite input and empty viewport return None.
        assert!(project_3d(&cam, Vec3::new(f32::NAN, 0.0, -5.0), vp).is_none());
        assert!(project_3d(&cam, Vec3::new(0.0, 0.0, -5.0), Vec2::ZERO).is_none());
    }

    #[test]
    fn perspective_tracks_rotation_and_dpi_logical_viewport() {
        // 1600x800 physical at scale 2.0 == 800x400 logical.
        let cam = persp(
            Vec3::new(0.0, 2.0, 5.0),
            Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2),
            std::f32::consts::FRAC_PI_2,
            0.5,
            100.0,
            (1600, 800),
        );
        // Looking along +X: point at (15, 2, 5) is straight ahead at distance 15.
        let p = project_3d(&cam, Vec3::new(15.0, 2.0, 5.0), Vec2::new(800.0, 400.0)).expect("in front");
        assert!((p.screen - Vec2::new(400.0, 200.0)).length() < 1e-3, "{p:?}");
        assert!((p.distance - 15.0).abs() < 1e-4);
        // Point behind eye along -X is hidden.
        assert!(project_3d(&cam, Vec3::new(-5.0, 2.0, 5.0), Vec2::new(800.0, 400.0)).is_none());
    }

    #[test]
    fn orthographic_centre_edges_and_behind_near() {
        let vp = Vec2::new(400.0, 200.0);
        let cam = ortho(Vec3::new(0.0, 0.0, 10.0), 10.0, 5.0, 1.0, 50.0, (400, 200));

        let c = project_3d(&cam, Vec3::new(0.0, 0.0, 0.0), vp).expect("centre");
        assert!((c.screen - Vec2::new(200.0, 100.0)).length() < 1e-3, "{c:?}");
        // Same x/y at different depth projects to the exact same pixel.
        let far = project_3d(&cam, Vec3::new(0.0, 0.0, -20.0), vp).expect("far");
        assert!((far.screen - Vec2::new(200.0, 100.0)).length() < 1e-3);
        assert!(far.ndc_z > c.ndc_z);

        let edge = project_3d(&cam, Vec3::new(10.0, 5.0, 0.0), vp).expect("edge");
        assert!((edge.screen - Vec2::new(400.0, 0.0)).length() < 1e-3, "{edge:?}");

        // Behind near plane (z > 9.0, including behind eye z = 12.0) is hidden.
        assert!(project_3d(&cam, Vec3::new(0.0, 0.0, 9.5), vp).is_none());
        assert!(project_3d(&cam, Vec3::new(0.0, 0.0, 12.0), vp).is_none());
    }
}
