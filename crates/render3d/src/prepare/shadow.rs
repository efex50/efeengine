//! Light views for one camera: directional shadow cascades (orthographic boxes moving in whole
//! shadow map texels, as deep as their casters need) and point-light cube face frustums.

use efeengine_core::glam::{DVec3, Mat4, Vec3, Vec4};
use efeengine_core::render::CameraView;

use crate::components::ShadowConfig;
use crate::contract::{CascadeGpu, MAX_CASCADES, PointShadowGpu, ShadowSettings};

/// Texels of a directional map beyond the fitted sphere: room for snapping and the filter kernel.
const MARGIN: u32 = 4;

/// Larger directional cascade tiles are not made, whatever the settings say.
const MAX_DIR_TILE: u32 = 4096;

/// Right-handed cube face basis `(side/+x, up/+y, forward/-z)` for faces `+X, -X, +Y, -Y, +Z, -Z`.
/// Matches the analytical face selection in `shaders/receive.wesl`.
pub(super) const POINT_FACES: [(Vec3, Vec3, Vec3); 6] = [
    (Vec3::Z, Vec3::Y, Vec3::X),         // +X
    (Vec3::NEG_Z, Vec3::Y, Vec3::NEG_X), // -X
    (Vec3::X, Vec3::Z, Vec3::Y),         // +Y
    (Vec3::X, Vec3::NEG_Z, Vec3::NEG_Y), // -Y
    (Vec3::NEG_X, Vec3::Y, Vec3::Z),     // +Z
    (Vec3::X, Vec3::Y, Vec3::NEG_Z),     // -Z
];

/// Effective shadow parameters for one light after applying optional [`ShadowConfig`] overrides.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ResolvedShadow {
    pub(super) distance: f32,
    pub(super) cascades: u32,
    pub(super) lambda: f32,
    pub(super) depth_bias: f32,
    pub(super) slope_bias: f32,
    pub(super) normal_bias: f32,
    pub(super) pcf_radius: f32,
}

impl ResolvedShadow {
    pub(super) fn resolve(global: &ShadowSettings, override_cfg: Option<&ShadowConfig>) -> Self {
        let non_neg = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
        let (distance, cascades, depth_bias, slope_bias, normal_bias, pcf_radius) = match override_cfg {
            Some(c) => (
                if c.distance > 0.0 && c.distance.is_finite() { c.distance } else { global.distance },
                if c.cascades > 0 { c.cascades } else { global.cascades },
                if c.depth_bias >= 0.0 && c.depth_bias.is_finite() { c.depth_bias } else { global.depth_bias },
                if c.slope_bias >= 0.0 && c.slope_bias.is_finite() { c.slope_bias } else { global.slope_bias },
                if c.normal_bias >= 0.0 && c.normal_bias.is_finite() { c.normal_bias } else { global.normal_bias },
                if c.pcf_radius >= 0.0 && c.pcf_radius.is_finite() { c.pcf_radius } else { global.pcf_radius },
            ),
            None => (global.distance, global.cascades, global.depth_bias, global.slope_bias, global.normal_bias, global.pcf_radius),
        };
        let lambda = if global.cascade_lambda.is_finite() { global.cascade_lambda.clamp(0.0, 1.0) } else { 0.65 };
        Self {
            distance,
            cascades: cascades.clamp(1, MAX_CASCADES as u32),
            lambda,
            depth_bias: non_neg(depth_bias),
            slope_bias: non_neg(slope_bias),
            normal_bias: non_neg(normal_bias),
            pcf_radius: non_neg(pcf_radius),
        }
    }
}

/// Grid `(cols, rows)` of the directional shadow atlas for `count` cascades (`1..=4`).
pub(super) fn dir_atlas_grid(count: u32) -> (u32, u32) {
    match count {
        0 | 1 => (1, 1),
        2 => (2, 1),
        _ => (2, 2),
    }
}

/// Per-cascade tile size clamped to `16..=4096` and fitting within `max_shadow_map`.
pub(super) fn dir_tile_size(requested: u32, cascade_count: u32, max_shadow_map: u32) -> Option<u32> {
    let (cols, _) = dir_atlas_grid(cascade_count);
    let cap = max_shadow_map / cols;
    if cap <= MARGIN {
        return None;
    }
    Some(if cap < 16 { cap } else { requested.clamp(16, MAX_DIR_TILE).min(cap) })
}

/// Per-face point shadow tile size clamped to `64..=512` and fitting 6 columns within
/// `max_shadow_map` (falling back down to `max_shadow_map / 6`, as low as `1`, on tiny devices,
/// or `None` when `max_shadow_map < 6`).
pub(super) fn point_tile_size(requested: u32, max_shadow_map: u32) -> Option<u32> {
    let cap = max_shadow_map / 6;
    if cap == 0 {
        return None;
    }
    Some(if cap < 64 { cap } else { requested.clamp(64, 512).min(cap) })
}

/// Compute Practical Split Scheme distances into `out[0..=count]` (strictly increasing).
pub(super) fn cascade_splits(near: f32, far: f32, count: u32, lambda: f32, out: &mut [f32; MAX_CASCADES + 1]) -> usize {
    let n = count.clamp(1, MAX_CASCADES as u32) as usize;
    out[0] = near;
    out[n] = far;
    let span = far - near;
    let use_log = near > 0.0 && lambda > 0.0;
    let ratio = if use_log { far / near } else { 1.0 };
    for (i, slot) in out.iter_mut().enumerate().take(n).skip(1) {
        let p = i as f32 / n as f32;
        let uni_split = near + span * p;
        let log_split = if use_log { near * ratio.powf(p) } else { uni_split };
        *slot = log_split * lambda + uni_split * (1.0 - lambda);
    }
    n
}

/// Unproject the camera frustum's 4 near and 4 far corners into camera view space.
pub(super) fn camera_frustum_corners(camera: &CameraView) -> ([Vec3; 4], [Vec3; 4], f32, f32) {
    let view = Mat4::from_cols_array_2d(&camera.view);
    let unproject = view * Mat4::from_cols_array_2d(&camera.view_projection).inverse();
    let (mut near, mut far) = ([Vec3::ZERO; 4], [Vec3::ZERO; 4]);
    for (i, (x, y)) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].into_iter().enumerate() {
        near[i] = unproject.project_point3(Vec3::new(x, y, 0.0));
        far[i] = unproject.project_point3(Vec3::new(x, y, 1.0));
    }
    let (n, f) = (-near[0].z, -far[0].z);
    (near, far, n, f)
}

/// Symmetric perspective viewmodel frustum parameters used to widen cascade 0 when the viewmodel
/// projection reaches closer or wider than the main camera.
#[derive(Clone, Copy, Debug)]
pub(super) struct ViewmodelCascadeFrustum {
    pub(super) fov_y: f32,
    pub(super) near: f32,
    pub(super) far: f32,
    pub(super) aspect: f32,
}

#[derive(Clone, Copy, Debug, Default)]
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
    pub(super) split_far: f32,
}

impl Fit {
    /// Fit a single cascade covering view-space depth `[slice_near, slice_far]`.
    ///
    /// The box holds the bounding sphere of that frustum slice. Its size depends on the projection
    /// and slice range alone, so turning or moving the camera never rescales the texels.
    #[cfg(test)]
    pub(super) fn new_slice(camera: &CameraView, direction: Vec3, slice_near: f32, slice_far: f32, map_size: u32) -> Option<Self> {
        Self::new_slice_with_extra(camera, direction, slice_near, slice_far, map_size, None)
    }

    /// Fit a single cascade covering view-space depth `[slice_near, slice_far]`, optionally
    /// expanding its bounding sphere around a wider or nearer viewmodel perspective frustum slice
    /// `[vm.near, slice_far.min(vm.far)]` without altering `split_far`.
    pub(super) fn new_slice_with_extra(
        camera: &CameraView,
        direction: Vec3,
        slice_near: f32,
        slice_far: f32,
        map_size: u32,
        extra: Option<ViewmodelCascadeFrustum>,
    ) -> Option<Self> {
        let (near_full, far_full, full_near, full_far) = camera_frustum_corners(camera);
        let s0 = slice_near.max(full_near);
        let s1 = slice_far.min(full_far);
        if !(s1 > s0 && full_far > full_near && direction.is_finite() && map_size > MARGIN) {
            return None;
        }
        let span = full_far - full_near;
        let t0 = (s0 - full_near) / span;
        let t1 = (s1 - full_near) / span;
        let (mut near, mut far) = ([Vec3::ZERO; 4], [Vec3::ZERO; 4]);
        for i in 0..4 {
            near[i] = if s0 == full_near { near_full[i] } else { near_full[i].lerp(far_full[i], t0) };
            far[i] = near_full[i].lerp(far_full[i], t1);
        }
        let axis = |c: &[Vec3; 4]| c.iter().copied().sum::<Vec3>().truncate() / 4.0;
        let (axis_near, axis_far) = (axis(&near), axis(&far));
        let spread = |c: &[Vec3; 4], a| c.iter().map(|p| p.truncate().distance_squared(a)).fold(0.0, f32::max);
        let (centre, radius) = match extra.filter(|vm| s1.min(vm.far) > vm.near && vm.near > 0.0 && vm.fov_y > 0.0) {
            None => {
                // the depth whose sphere touches the near and the far corners alike
                let depth = ((s1 * s1 + spread(&far, axis_far)) - (s0 * s0 + spread(&near, axis_near))) / (2.0 * (s1 - s0));
                let depth = depth.clamp(s0, s1);
                let centre = axis_near.lerp(axis_far, (depth - s0) / (s1 - s0)).extend(-depth);
                let radius = near.iter().chain(&far).map(|p| p.distance(centre)).fold(0.0, f32::max);
                (centre, radius)
            }
            Some(vm) => {
                let vm_s0 = vm.near;
                let vm_s1 = s1.min(vm.far);
                let tan_y = (vm.fov_y * 0.5).tan();
                let (hy0, hy1) = (vm_s0 * tan_y, vm_s1 * tan_y);
                let (hx0, hx1) = (hy0 * vm.aspect, hy1 * vm.aspect);
                let vm_near = [
                    Vec3::new(-hx0, -hy0, -vm_s0),
                    Vec3::new(hx0, -hy0, -vm_s0),
                    Vec3::new(-hx0, hy0, -vm_s0),
                    Vec3::new(hx0, hy0, -vm_s0),
                ];
                let vm_far = [
                    Vec3::new(-hx1, -hy1, -vm_s1),
                    Vec3::new(hx1, -hy1, -vm_s1),
                    Vec3::new(-hx1, hy1, -vm_s1),
                    Vec3::new(hx1, hy1, -vm_s1),
                ];
                let z0 = s0.min(vm_s0);
                let z1 = s1.max(vm_s1);
                let center_xy = (axis_near + axis_far) * 0.5;
                let r2_0 = spread(&near, center_xy).max(spread(&vm_near, center_xy));
                let r2_1 = spread(&far, center_xy).max(spread(&vm_far, center_xy));
                let depth = ((z1 * z1 + r2_1) - (z0 * z0 + r2_0)) / (2.0 * (z1 - z0));
                let depth = depth.clamp(z0, z1);
                let centre = center_xy.extend(-depth);
                let radius = near.iter().chain(&far).chain(&vm_near).chain(&vm_far).map(|p| p.distance(centre)).fold(0.0, f32::max);
                (centre, radius)
            }
        };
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
        let view = Mat4::from_cols_array_2d(&camera.view);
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
            split_far: s1,
        })
    }

    /// Fit the entire shadow distance as a single cascade.
    #[cfg(test)]
    pub(super) fn new(camera: &CameraView, direction: Vec3, settings: &ShadowSettings, map_size: u32) -> Option<Self> {
        let (_, _, full_near, full_far) = camera_frustum_corners(camera);
        let to = settings.distance.min(full_far);
        Self::new_slice(camera, direction, full_near, to, map_size)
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

    pub(super) fn cascade_gpu(&self, resolved: &ResolvedShadow, atlas_rect: [f32; 4], atlas_size: (u32, u32)) -> CascadeGpu {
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
        let step_u = resolved.pcf_radius / atlas_size.0 as f32;
        let step_v = resolved.pcf_radius / atlas_size.1 as f32;
        CascadeGpu {
            light_view_projection: matrix.to_cols_array_2d(),
            atlas_rect,
            params: [texel as f32, (1.0 / range) as f32, resolved.normal_bias, resolved.depth_bias],
            more: [resolved.slope_bias, step_u, step_v, self.split_far],
        }
    }
}

/// Right-handed view matrix for one point-light cube face (`s` = +x, `up` = +y, `dir` = -z).
fn point_face_view(pos: Vec3, s: Vec3, up: Vec3, dir: Vec3) -> Mat4 {
    Mat4::from_cols(
        Vec4::new(s.x, up.x, -dir.x, 0.0),
        Vec4::new(s.y, up.y, -dir.y, 0.0),
        Vec4::new(s.z, up.z, -dir.z, 0.0),
        Vec4::new(-s.dot(pos), -up.dot(pos), dir.dot(pos), 1.0),
    )
}

/// 90-degree square right-handed perspective projection, clip depth `[0, 1]`.
fn point_face_proj(near: f32, far: f32) -> Mat4 {
    Mat4::from_cols(
        Vec4::new(1.0, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 1.0, 0.0, 0.0),
        Vec4::new(0.0, 0.0, far / (near - far), -1.0),
        Vec4::new(0.0, 0.0, near * far / (near - far), 0.0),
    )
}

/// Fitted parameters for one shadow-casting point light.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PointFit {
    pub(super) light_slot: u32,
    pub(super) position: Vec3,
    pub(super) near: f32,
    pub(super) far: f32,
    pub(super) resolved: ResolvedShadow,
}

impl PointFit {
    pub(super) fn new(light_slot: u32, position: Vec3, range: f32, resolved: ResolvedShadow) -> Option<Self> {
        if !(range > 0.0 && range.is_finite() && position.is_finite()) {
            return None;
        }
        let near = 0.05_f32.min(range * 0.1).max(1e-3);
        if range <= near {
            return None;
        }
        Some(Self { light_slot, position, near, far: range, resolved })
    }

    pub(super) fn face_vp(&self, face: usize) -> Mat4 {
        let (s, up, dir) = POINT_FACES[face];
        point_face_proj(self.near, self.far) * point_face_view(self.position, s, up, dir)
    }

    pub(super) fn in_range(&self, center: Vec3, radius: f32) -> bool {
        let limit = self.far + radius;
        center.distance_squared(self.position) <= limit * limit
    }

    /// Whether a sphere overlaps face `face`'s 90-degree view frustum.
    pub(super) fn cast_face(&self, face: usize, center: Vec3, radius: f32) -> bool {
        let v = center - self.position;
        let (s, u, dir) = POINT_FACES[face];
        let d = v.dot(dir);
        if d + radius < self.near {
            return false;
        }
        let lim = radius * std::f32::consts::SQRT_2;
        v.dot(s).abs() - d <= lim && v.dot(u).abs() - d <= lim
    }

    pub(super) fn gpu(&self, row: u32, atlas_size: (u32, u32), point_count: u32) -> PointShadowGpu {
        let step_u = self.resolved.pcf_radius / atlas_size.0 as f32;
        let step_v = self.resolved.pcf_radius / atlas_size.1 as f32;
        PointShadowGpu {
            pos_near: [self.position.x, self.position.y, self.position.z, self.near],
            range_bias: [self.far, self.resolved.depth_bias, self.resolved.slope_bias, self.resolved.normal_bias],
            pcf_tile: [step_u, step_v, 1.0 / 6.0, 1.0 / point_count.max(1) as f32],
            info: [self.light_slot, row, u32::from(self.resolved.pcf_radius > 0.0), 0],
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

    fn texels_for(eye: Vec3, turn: f32, slice_near: f32, slice_far: f32) -> Vec<(f64, f64)> {
        let fit = Fit::new_slice(&camera(eye, turn), Vec3::new(0.3, -0.8, -0.5), slice_near, slice_far, 1024).unwrap();
        let resolved = ResolvedShadow::resolve(&ShadowSettings::default(), None);
        let m = Mat4::from_cols_array_2d(&fit.cascade_gpu(&resolved, [0.0, 0.0, 1.0, 1.0], (1024, 1024)).light_view_projection);
        [Vec3::ZERO, Vec3::new(3.7, 1.1, -5.3), Vec3::new(-8.0, 0.0, 2.0)]
            .map(|p| {
                let ndc = m.project_point3(p);
                (f64::from(ndc.x) * 512.0, f64::from(ndc.y) * 512.0)
            })
            .to_vec()
    }

    #[test]
    fn the_map_moves_in_whole_texels_when_the_camera_moves() {
        let at = texels_for(Vec3::new(0.0, 4.0, 10.0), 0.0, 0.1, 40.0);
        let mut moved = false;
        for (eye, turn) in [(Vec3::new(0.013, 4.0, 10.0), 0.0), (Vec3::new(2.71, 4.33, 9.1), 0.0), (Vec3::new(0.0, 4.0, 10.0), 0.37)] {
            for (a, b) in at.iter().zip(texels_for(eye, turn, 0.1, 40.0)) {
                for d in [b.0 - a.0, b.1 - a.1] {
                    assert!((d - d.round()).abs() < 0.02, "moved by {d} texels");
                    moved |= d.abs() > 0.5;
                }
            }
        }
        assert!(moved, "the box does follow the camera");
    }

    #[test]
    fn every_cascade_snaps_in_whole_texels() {
        let mut splits = [0.0; MAX_CASCADES + 1];
        let count = cascade_splits(0.1, 80.0, 4, 0.65, &mut splits);
        assert_eq!(count, 4);
        for c in 0..count {
            let at = texels_for(Vec3::new(0.0, 4.0, 10.0), 0.0, splits[c], splits[c + 1]);
            let moved = texels_for(Vec3::new(0.37, 4.19, 9.73), 0.21, splits[c], splits[c + 1]);
            for (a, b) in at.iter().zip(moved) {
                for d in [b.0 - a.0, b.1 - a.1] {
                    assert!((d - d.round()).abs() < 0.02, "cascade {c} moved by {d} texels");
                }
            }
        }
    }

    #[test]
    fn practical_splits_strictly_increase_and_cover_range() {
        let mut splits = [0.0; MAX_CASCADES + 1];
        for lambda in [0.0, 0.5, 0.65, 1.0] {
            let count = cascade_splits(0.1, 100.0, 4, lambda, &mut splits);
            assert_eq!(count, 4);
            assert_eq!(splits[0], 0.1);
            assert_eq!(splits[4], 100.0);
            for w in splits[..=count].windows(2) {
                assert!(w[1] > w[0], "lambda={lambda}: {splits:?}");
            }
        }
        // Uniform (lambda=0) yields equal intervals.
        let mut uni = [0.0; MAX_CASCADES + 1];
        cascade_splits(0.0, 40.0, 4, 0.0, &mut uni);
        assert!((uni[1] - 10.0).abs() < 1e-4 && (uni[2] - 20.0).abs() < 1e-4 && (uni[3] - 30.0).abs() < 1e-4);
        // Positive lambda pulls near split closer to camera than uniform.
        let mut practical = [0.0; MAX_CASCADES + 1];
        cascade_splits(0.1, 40.0, 4, 0.65, &mut practical);
        assert!(practical[1] < 10.0);
    }

    #[test]
    fn the_box_holds_the_view_up_to_the_distance_and_casters_deepen_it() {
        let camera = camera(Vec3::new(0.0, 4.0, 10.0), 0.0);
        let settings = ShadowSettings::default();
        let resolved = ResolvedShadow::resolve(&settings, None);
        let direction = Vec3::new(0.0, -1.0, 0.0);
        let mut fit = Fit::new(&camera, direction, &settings, 1024).unwrap();
        let inverse = Mat4::from_cols_array_2d(&camera.view_projection).inverse();
        let shadowed = Mat4::from_cols_array_2d(&fit.cascade_gpu(&resolved, [0.0, 0.0, 1.0, 1.0], (1024, 1024)).light_view_projection);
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
        let deeper = Mat4::from_cols_array_2d(&fit.cascade_gpu(&resolved, [0.0, 0.0, 1.0, 1.0], (1024, 1024)).light_view_projection);
        assert!((0.0..=1.0).contains(&deeper.project_point3(high).z));
        assert!(!fit.cast(Vec3::new(0.0, -500.0, 0.0), 1.0), "below everything: shadows nothing");
        assert!(!fit.cast(Vec3::new(900.0, 0.0, 0.0), 1.0), "beside the box");
    }

    #[test]
    fn shadow_config_overrides_and_inherits() {
        let global = ShadowSettings {
            distance: 40.0,
            cascades: 2,
            depth_bias: 0.5,
            slope_bias: 1.5,
            normal_bias: 1.0,
            pcf_radius: 1.0,
            ..ShadowSettings::default()
        };
        let cfg = ShadowConfig { distance: 15.0, normal_bias: 2.25, pcf_radius: 0.0, ..ShadowConfig::default() };
        let r = ResolvedShadow::resolve(&global, Some(&cfg));
        assert_eq!(r.distance, 15.0);
        assert_eq!(r.cascades, 2);
        assert_eq!(r.depth_bias, 0.5);
        assert_eq!(r.slope_bias, 1.5);
        assert_eq!(r.normal_bias, 2.25);
        assert_eq!(r.pcf_radius, 0.0);

        let clamped = ResolvedShadow::resolve(
            &ShadowSettings { cascades: 99, cascade_lambda: 2.0, ..global },
            Some(&ShadowConfig { distance: f32::NAN, cascades: 0, depth_bias: f32::NAN, ..ShadowConfig::default() }),
        );
        assert_eq!(clamped.distance, 40.0);
        assert_eq!(clamped.cascades, MAX_CASCADES as u32);
        assert_eq!(clamped.lambda, 1.0);
        assert_eq!(clamped.depth_bias, 0.5);
    }

    #[test]
    fn tile_clamping_respects_webgl2_and_tiny_devices() {
        assert_eq!(dir_tile_size(1024, 1, 2048), Some(1024));
        assert_eq!(dir_tile_size(1024, 4, 2048), Some(1024));
        assert_eq!(dir_tile_size(2048, 4, 2048), Some(1024));
        assert_eq!(point_tile_size(256, 2048), Some(256));
        assert_eq!(point_tile_size(512, 2048), Some(341));
        assert_eq!(point_tile_size(256, 300), Some(50));
        assert_eq!(point_tile_size(256, 3), None);
    }

    /// Analytic face selection matching `shaders/receive.wesl` agrees with `PointFit::face_vp`
    /// on all 6 faces (both UV orientation and perspective depth).
    #[test]
    fn point_face_matrices_match_analytic_shader_math() {
        let pos = Vec3::new(1.5, -0.7, 2.3);
        let resolved = ResolvedShadow::resolve(&ShadowSettings::default(), None);
        let pf = PointFit::new(0, pos, 12.0, resolved).unwrap();
        let samples = [
            Vec3::new(5.0, 1.2, -1.7),
            Vec3::new(-4.0, 0.8, 1.1),
            Vec3::new(0.9, 6.0, -1.4),
            Vec3::new(-1.3, -5.0, 1.6),
            Vec3::new(1.2, -0.9, 4.5),
            Vec3::new(-1.8, 1.1, -6.0),
        ];
        for (expected_face, offset) in samples.into_iter().enumerate() {
            let world = pos + offset;
            let a = offset.abs();
            let (face, px, py, d) = if a.x >= a.y && a.x >= a.z {
                if offset.x >= 0.0 { (0, offset.z, offset.y, offset.x) } else { (1, -offset.z, offset.y, -offset.x) }
            } else if a.y >= a.z {
                if offset.y >= 0.0 { (2, offset.x, offset.z, offset.y) } else { (3, offset.x, -offset.z, -offset.y) }
            } else if offset.z >= 0.0 {
                (4, -offset.x, offset.y, offset.z)
            } else {
                (5, offset.x, offset.y, -offset.z)
            };
            assert_eq!(face, expected_face);
            let want_u = 0.5 + 0.5 * (px / d);
            let want_v = 0.5 - 0.5 * (py / d);
            let (near, far) = (pf.near, pf.far);
            let want_z = far / (far - near) - (near * far) / ((far - near) * d);

            let vp = pf.face_vp(face);
            let clip = vp * world.extend(1.0);
            let ndc = clip.truncate() / clip.w;
            let got_u = ndc.x * 0.5 + 0.5;
            let got_v = 0.5 - ndc.y * 0.5;
            assert!((got_u - want_u).abs() < 1e-5, "face {face} u: {got_u} vs {want_u}");
            assert!((got_v - want_v).abs() < 1e-5, "face {face} v: {got_v} vs {want_v}");
            assert!((ndc.z - want_z).abs() < 1e-5, "face {face} z: {} vs {want_z}", ndc.z);
            assert!(pf.cast_face(face, world, 0.1));
            assert!(!pf.cast_face(face ^ 1, world, 0.1), "opposite face should cull");
            // Right-handed check: determinant of the face view is +1 so CCW winding is preserved.
            let (s, up, dir) = POINT_FACES[face];
            assert!(point_face_view(pos, s, up, dir).determinant() > 0.0);
        }
    }
}
