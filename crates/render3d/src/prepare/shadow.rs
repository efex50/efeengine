//! The light's view of one camera: an orthographic box around the part of the view volume that
//! gets shadows, moving in whole shadow map texels, and as deep as its casters need.

use efeengine_core::glam::{DVec3, Mat4, Vec3, Vec4};
use efeengine_core::render::CameraView;

use crate::contract::{ShadowGpu, ShadowSettings};

/// Texels of the map beyond the fitted sphere: room for the snapping and the filter kernel.
const MARGIN: u32 = 4;

#[derive(Clone, Copy, Debug)]
pub(super) struct Fit {
    right: DVec3,
    up: DVec3,
    /// Where the light goes.
    direction: DVec3,
    /// The box's centre across the light, on the texel grid.
    x: f64,
    y: f64,
    half: f64,
    /// Depth along the light: casters pull `near` towards the light.
    near: f64,
    far: f64,
    pub(super) map_size: u32,
}

impl Fit {
    /// `None` if the camera or the distance leave nothing to shadow.
    ///
    /// The box holds the bounding sphere of the camera's frustum up to the distance. Its size
    /// depends on the projection alone, so turning or moving the camera never rescales the texels.
    pub(super) fn new(camera: &CameraView, direction: Vec3, settings: &ShadowSettings, map_size: u32) -> Option<Self> {
        let view = Mat4::from_cols_array_2d(&camera.view);
        let unproject = view * Mat4::from_cols_array_2d(&camera.view_projection).inverse();
        let (mut near, mut far) = ([Vec3::ZERO; 4], [Vec3::ZERO; 4]);
        for (i, (x, y)) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].into_iter().enumerate() {
            near[i] = unproject.project_point3(Vec3::new(x, y, 0.0));
            far[i] = unproject.project_point3(Vec3::new(x, y, 1.0));
        }
        let (n, f) = (-near[0].z, -far[0].z);
        let to = settings.distance.min(f);
        if !(to > n && f > n && direction.is_finite()) {
            return None;
        }
        for (near, far) in near.iter().zip(&mut far) {
            *far = near.lerp(*far, (to - n) / (f - n));
        }
        let axis = |c: &[Vec3; 4]| c.iter().copied().sum::<Vec3>().truncate() / 4.0;
        let (axis_near, axis_far) = (axis(&near), axis(&far));
        let spread = |c: &[Vec3; 4], axis| c.iter().map(|p| p.truncate().distance_squared(axis)).fold(0.0, f32::max);
        // the depth whose sphere touches the near and the far corners alike
        let depth = ((to * to + spread(&far, axis_far)) - (n * n + spread(&near, axis_near))) / (2.0 * (to - n));
        let depth = depth.clamp(n, to);
        let centre = axis_near.lerp(axis_far, (depth - n) / (to - n)).extend(-depth);
        let radius = near.iter().chain(&far).map(|p| p.distance(centre)).fold(0.0, f32::max);
        if !(radius > 0.0 && radius.is_finite()) {
            return None;
        }
        // in steps of 4%, so that the rounding of the unprojection does not reach the texel size
        let radius = f64::from((radius.log2() * 16.0).ceil() / 16.0).exp2();

        let direction = direction.as_dvec3().normalize();
        let reference = if direction.y.abs() < 0.99 { DVec3::Y } else { DVec3::Z };
        let right = direction.cross(reference).normalize();
        let up = right.cross(direction);
        let half = radius * f64::from(map_size) / f64::from(map_size - MARGIN);
        let texel = 2.0 * half / f64::from(map_size);
        let centre = view.inverse().transform_point3(centre).as_dvec3();
        let snap = |v: f64| (v / texel).floor() * texel;
        let along = centre.dot(direction);
        Some(Self {
            right,
            up,
            direction,
            x: snap(centre.dot(right)),
            y: snap(centre.dot(up)),
            half,
            near: along - radius,
            far: along + radius,
            map_size,
        })
    }

    /// Whether a sphere can shadow something in the box; if so the box is made deep enough for it.
    /// Where the camera looks does not matter.
    pub(super) fn cast(&mut self, centre: Vec3, radius: f32) -> bool {
        let (centre, radius) = (centre.as_dvec3(), f64::from(radius));
        let outside = (centre.dot(self.right) - self.x).abs() > self.half + radius
            || (centre.dot(self.up) - self.y).abs() > self.half + radius
            || centre.dot(self.direction) - radius > self.far;
        if !outside {
            self.near = self.near.min(centre.dot(self.direction) - radius);
        }
        !outside
    }

    pub(super) fn uniform(&self, settings: &ShadowSettings, slot: u32) -> ShadowGpu {
        // a little room, so that the nearest caster is not clipped by rounding
        let near = self.near - (self.far - self.near) * 1e-3;
        let range = self.far - near;
        let row = |axis: DVec3, offset: f64, scale: f64| {
            let a = (axis / scale).as_vec3();
            a.extend((-offset / scale) as f32)
        };
        let matrix =
            Mat4::from_cols(row(self.right, self.x, self.half), row(self.up, self.y, self.half), row(self.direction, near, range), Vec4::W)
                .transpose();
        let texel = 2.0 * self.half / f64::from(self.map_size);
        ShadowGpu {
            light_view_projection: matrix.to_cols_array_2d(),
            params: [texel as f32, (1.0 / range) as f32, settings.normal_bias, settings.depth_bias],
            more: [settings.slope_bias, 1.0 / self.map_size as f32, 0.0, 0.0],
            light: [slot, 0, 0, 0],
        }
    }
}

#[cfg(test)]
mod tests {
    use efeengine_core::glam::{Affine3A, Quat};
    use efeengine_core::hecs::World;
    use efeengine_core::prelude::Camera;
    use efeengine_core::render::camera_matrices_3d;

    use super::*;

    fn camera(eye: Vec3, turn: f32) -> CameraView {
        let camera = Camera { near: 0.1, far: 500.0, ..Camera::perspective_3d() };
        let pose = Affine3A::from_rotation_translation(Quat::from_rotation_y(turn), eye);
        let (view, projection) = camera_matrices_3d(&camera, pose, (640, 360)).unwrap();
        CameraView {
            entity: World::new().spawn(()),
            position: eye.truncate(),
            rotation: 0.0,
            zoom: 1.0,
            kind: camera.kind,
            target: 0,
            near: camera.near,
            far: camera.far,
            fov_y: camera.fov_y,
            clear_color: camera.clear_color,
            viewport: (640, 360),
            view: view.to_cols_array_2d(),
            projection: projection.to_cols_array_2d(),
            view_projection: (projection * view).to_cols_array_2d(),
        }
    }

    /// Where world points fall in the map, in texels, for a camera pose.
    fn texels(eye: Vec3, turn: f32) -> Vec<(f64, f64)> {
        let fit = Fit::new(&camera(eye, turn), Vec3::new(0.3, -0.8, -0.5), &ShadowSettings::default(), 1024).unwrap();
        let m = Mat4::from_cols_array_2d(&fit.uniform(&ShadowSettings::default(), 0).light_view_projection);
        [Vec3::ZERO, Vec3::new(3.7, 1.1, -5.3), Vec3::new(-8.0, 0.0, 2.0)]
            .map(|p| {
                let ndc = m.project_point3(p);
                (f64::from(ndc.x) * 512.0, f64::from(ndc.y) * 512.0)
            })
            .to_vec()
    }

    #[test]
    fn the_map_moves_in_whole_texels_when_the_camera_moves() {
        let at = texels(Vec3::new(0.0, 4.0, 10.0), 0.0);
        let mut moved = false;
        for (eye, turn) in [(Vec3::new(0.013, 4.0, 10.0), 0.0), (Vec3::new(2.71, 4.33, 9.1), 0.0), (Vec3::new(0.0, 4.0, 10.0), 0.37)] {
            for (a, b) in at.iter().zip(texels(eye, turn)) {
                for d in [b.0 - a.0, b.1 - a.1] {
                    assert!((d - d.round()).abs() < 0.02, "moved by {d} texels");
                    moved |= d.abs() > 0.5;
                }
            }
        }
        assert!(moved, "the box does follow the camera");
    }

    #[test]
    fn the_box_holds_the_view_up_to_the_distance_and_casters_deepen_it() {
        let camera = camera(Vec3::new(0.0, 4.0, 10.0), 0.0);
        let settings = ShadowSettings::default();
        let direction = Vec3::new(0.0, -1.0, 0.0);
        let mut fit = Fit::new(&camera, direction, &settings, 1024).unwrap();
        let inverse = Mat4::from_cols_array_2d(&camera.view_projection).inverse();
        let shadowed = Mat4::from_cols_array_2d(&fit.uniform(&settings, 0).light_view_projection);
        for x in [-1.0, 1.0] {
            for y in [-1.0, 1.0] {
                let near = inverse.project_point3(Vec3::new(x, y, 0.0));
                let far = inverse.project_point3(Vec3::new(x, y, 1.0));
                let eye = Vec3::new(0.0, 4.0, 10.0);
                let at_distance = eye + (far - eye) * (settings.distance / camera.far);
                for p in [near, at_distance] {
                    let n = shadowed.project_point3(p);
                    assert!(n.x.abs() <= 1.0 && n.y.abs() <= 1.0 && (0.0..=1.0).contains(&n.z), "{p} -> {n}");
                }
            }
        }
        // high above, out of the camera's sight: still a caster, and inside the depth range
        let high = Vec3::new(0.0, 200.0, -10.0);
        assert!(fit.cast(high, 1.0));
        let deeper = Mat4::from_cols_array_2d(&fit.uniform(&settings, 0).light_view_projection);
        assert!((0.0..=1.0).contains(&deeper.project_point3(high).z));
        assert!(!fit.cast(Vec3::new(0.0, -500.0, 0.0), 1.0), "below everything: shadows nothing");
        assert!(!fit.cast(Vec3::new(900.0, 0.0, 0.0), 1.0), "beside the box");
    }
}
