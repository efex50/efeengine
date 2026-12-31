//! `RenderFrame`: the plain-data description of one frame, built by the render extract
//! (`Stage::RenderExtract`) and handed to the renderers ([`Renderer2D`](super::Renderer2D) with `d2`, [`Renderer3D`](super::Renderer3D) with `d3`, or a [`CustomRenderer`](super::CustomRenderer) with the whole frame).
//!
//! Matrix convention (everywhere in this module): a 4x4 matrix is `[[f32; 4]; 4]` in
//! COLUMN-MAJOR order, `m[column][row]`, exactly the memory layout of a WGSL `mat4x4<f32>`,
//! so it can be uploaded as-is. Vectors are columns (`p' = M * p`). World space is y up,
//! x right, rotation counter-clockwise. Clip space is wgpu's: x, y in [-1, 1] (y up), z in [0, 1].

use std::any::Any;
use std::fmt::Debug;
use std::sync::Arc;

use glam::{DMat3, DMat4, DVec3, DVec4, Mat4, Vec2, Vec3, Vec4};
use hecs::Entity;

use super::draw2d::DrawList;
use super::quads::QuadList;
use super::textures::TextureChanges;
use crate::engine::components::{Camera, MeshHandle, TextureHandle};

/// A half-line in 3D world space: `origin + direction * t` for `t >= 0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    /// Start point of the ray (for a perspective camera, the camera eye).
    pub origin: Vec3,
    /// Unit direction vector.
    pub direction: Vec3,
}

impl Ray {
    /// Point along the ray at distance `t` from [`origin`](Self::origin).
    pub fn at(self, t: f32) -> Vec3 {
        self.origin + self.direction * t
    }
}

fn dmat4_from_cols(m: [[f32; 4]; 4]) -> DMat4 {
    DMat4::from_cols_array_2d(&m.map(|col| col.map(f64::from)))
}

/// One camera of the frame, ready to use (the active one of its kind).
#[derive(Clone, Debug, PartialEq)]
pub struct CameraView {
    /// The camera entity.
    pub entity: Entity,
    /// World position (from the entity's `GlobalTransform`, else `Transform`). For a camera with
    /// a 3D pose: the eye's x and y; take the real pose from `view`.
    pub position: Vec2,
    /// World rotation in radians, counter-clockwise. For a camera with a 3D pose: the angle of
    /// its right axis in the xy plane.
    pub rotation: f32,
    pub zoom: f32,
    /// `Camera::kind`: 0 = orthographic 2D, 1 = perspective. A 2D camera lands in
    /// [`Frame2D::camera`], a perspective one in [`Frame3D::camera`].
    pub kind: u32,
    /// `Camera::target`: which window the camera renders to (0 = the main window).
    pub target: u32,
    pub near: f32,
    pub far: f32,
    pub fov_y: f32,
    pub clear_color: [f32; 4],
    /// Size of the window's drawable area in physical pixels (0 in a headless engine that
    /// has had no resize event; matrices then use a 1x1 viewport).
    pub viewport: (u32, u32),
    /// World -> view: inverse of the camera's transform. Column-major.
    pub view: [[f32; 4]; 4],
    /// View -> clip. Orthographic: `zoom` pixels per world unit, centred on the camera, y up.
    /// Column-major.
    pub projection: [[f32; 4]; 4],
    /// `projection * view`, column-major: world -> clip in one upload.
    pub view_projection: [[f32; 4]; 4],
}

impl CameraView {
    fn viewport_size(&self) -> Option<Vec2> {
        if self.viewport.0 == 0 || self.viewport.1 == 0 { None } else { Some(Vec2::new(self.viewport.0 as f32, self.viewport.1 as f32)) }
    }

    /// Convert a 2D world point (`z = 0`) to physical screen pixels (origin top-left, +y down).
    /// Returns `None` if the viewport is empty, `world` is not finite, or the matrix cannot project it.
    pub fn world_to_screen_2d(&self, world: Vec2) -> Option<Vec2> {
        let size = self.viewport_size()?;
        if !world.is_finite() {
            return None;
        }
        let m = Mat4::from_cols_array_2d(&self.view_projection);
        let clip = m * Vec4::new(world.x, world.y, 0.0, 1.0);
        if !clip.is_finite() || clip.w.abs() <= 1e-12 {
            return None;
        }
        let ndc_x = clip.x / clip.w;
        let ndc_y = clip.y / clip.w;
        let screen = Vec2::new((ndc_x * 0.5 + 0.5) * size.x, (0.5 - ndc_y * 0.5) * size.y);
        screen.is_finite().then_some(screen)
    }

    /// Convert a physical screen pixel position (origin top-left, +y down) to a 2D world point on
    /// the `z = 0` plane. Returns `None` if the viewport is empty, `screen` is not finite, or the
    /// camera matrix does not invert cleanly on `z = 0`.
    pub fn screen_to_world_2d(&self, screen: Vec2) -> Option<Vec2> {
        let size = self.viewport_size()?;
        if !screen.is_finite() {
            return None;
        }
        let ndc_x = f64::from(screen.x) / f64::from(size.x) * 2.0 - 1.0;
        let ndc_y = 1.0 - f64::from(screen.y) / f64::from(size.y) * 2.0;
        let m = dmat4_from_cols(self.view_projection);
        // Solve the 2D homography `m * (x, y, 0, 1) = w * (ndc_x, ndc_y, _, 1)` independent of near/far.
        let h = DMat3::from_cols(
            DVec3::new(m.x_axis.x, m.x_axis.y, m.x_axis.w),
            DVec3::new(m.y_axis.x, m.y_axis.y, m.y_axis.w),
            DVec3::new(m.w_axis.x, m.w_axis.y, m.w_axis.w),
        );
        let det = h.determinant();
        if !det.is_finite() || det.abs() <= 1e-30 {
            return None;
        }
        let p = h.inverse() * DVec3::new(ndc_x, ndc_y, 1.0);
        if !p.is_finite() || p.z.abs() <= 1e-12 {
            return None;
        }
        let world = Vec2::new((p.x / p.z) as f32, (p.y / p.z) as f32);
        world.is_finite().then_some(world)
    }

    /// Convert a 3D world point to physical screen pixels (origin top-left, +y down).
    /// Returns `None` if the viewport is empty, `world` is not finite, or the point is on or
    /// behind the camera plane (`clip.w <= 0`). Points outside the screen bounds or past the far
    /// plane still return `Some`.
    pub fn world_to_screen_3d(&self, world: Vec3) -> Option<Vec2> {
        let size = self.viewport_size()?;
        if !world.is_finite() {
            return None;
        }
        let m = Mat4::from_cols_array_2d(&self.view_projection);
        let clip = m * world.extend(1.0);
        if !clip.is_finite() || clip.w <= 1e-6 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        let screen = Vec2::new((ndc.x * 0.5 + 0.5) * size.x, (0.5 - ndc.y * 0.5) * size.y);
        screen.is_finite().then_some(screen)
    }

    /// Cast a world-space [`Ray`] from a physical screen pixel position (origin top-left, +y down).
    /// For a perspective camera the origin is the eye; for an orthographic camera it lies on the
    /// near plane. Returns `None` if the viewport is empty, `screen` is not finite, or the matrix
    /// is singular.
    pub fn screen_ray(&self, screen: Vec2) -> Option<Ray> {
        let size = self.viewport_size()?;
        if !screen.is_finite() {
            return None;
        }
        let ndc_x = f64::from(screen.x) / f64::from(size.x) * 2.0 - 1.0;
        let ndc_y = 1.0 - f64::from(screen.y) / f64::from(size.y) * 2.0;
        let vp = dmat4_from_cols(self.view_projection);
        let det = vp.determinant();
        if !det.is_finite() || det.abs() <= 1e-30 {
            return None;
        }
        let inv_vp = vp.inverse();
        let unproject = |z: f64| -> Option<DVec3> {
            let p = inv_vp * DVec4::new(ndc_x, ndc_y, z, 1.0);
            (p.is_finite() && p.w.abs() > 1e-12).then(|| p.truncate() / p.w)
        };
        let near = unproject(0.0)?;
        // Sample z = 0.5 instead of 1.0 so large far/near ratios stay well-conditioned.
        let mid = unproject(0.5)?;
        let direction = (mid - near).try_normalize()?;
        let origin = if self.kind == Camera::PERSPECTIVE {
            let view = dmat4_from_cols(self.view);
            let vdet = view.determinant();
            if !vdet.is_finite() || vdet.abs() <= 1e-30 {
                near
            } else {
                let eye = view.inverse() * DVec4::W;
                if eye.is_finite() && eye.w.abs() > 1e-12 { eye.truncate() / eye.w } else { near }
            }
        } else {
            near
        };
        let (origin, direction) = (origin.as_vec3(), direction.as_vec3());
        (origin.is_finite() && direction.is_finite()).then_some(Ray { origin, direction })
    }
}

/// One sprite to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct SpriteInstance {
    pub entity: Entity,
    /// Quad -> world, column-major. The entity's world transform (translation, rotation,
    /// scale); the quad itself is the unit square centred on the origin, scaled by `size`.
    pub world: [[f32; 4]; 4],
    /// Size in world units: `Sprite::size`, or the texture's pixel size (1x1 for no texture)
    /// when `Sprite::auto_size` is set. May be zero for a sprite sized 0 on purpose.
    pub size: [f32; 2],
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub color: [f32; 4],
    pub texture: TextureHandle,
    pub layer: i32,
    /// Bit 0 = mirror x, bit 1 = mirror y (not applied to `uv_*`: the renderer does it).
    pub flip: u32,
}

/// One mesh entity.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshInstance {
    pub entity: Entity,
    pub mesh: MeshHandle,
    /// Local -> world, column-major: from `GlobalTransform3D` (else `Transform3D`), else the 2D
    /// transform lifted to 4x4.
    pub world: [[f32; 4]; 4],
}

/// What a [`Renderer2D`](super::Renderer2D) draws: the active 2D (orthographic) camera and the
/// sprites. Later also shapes, text runs and tilemap chunks in the same layer-sorted list.
#[derive(Clone, Debug, Default)]
pub struct Frame2D {
    /// The 2D camera used, or `None` when no entity has an active orthographic `Camera`.
    pub camera: Option<CameraView>,
    /// How many further active 2D cameras were ignored this frame.
    pub ignored_cameras: usize,
    /// Visible sprites ordered by `layer` (ascending: first drawn first), ties by entity id.
    pub sprites: Vec<SpriteInstance>,
    /// World-space textured quads (particles, text, custom batches), shared across all windows.
    /// Filled by [`quads_extract`](super::quads_extract) at `Stage::RenderExtract` (`order::LATE`).
    pub quads: Arc<QuadList>,
    /// Extra 2D drawing in **screen pixels**, drawn after (over) the sprites and quads: the debug
    /// draw (`DebugDraw2D`) is converted into it by the extract. Cleared and refilled every frame.
    pub draw: DrawList,
}

/// What one [`Renderer3D`](super::Renderer3D) needs beyond the camera and the meshes (lights,
/// materials, asset snapshots), attached to [`Frame3D::data`] by its plugin so a copy of the
/// frame is enough to draw it. Implemented for every `Send + Sync + Debug` type.
pub trait Frame3DData: Any + Send + Sync + Debug {
    fn as_any(&self) -> &dyn Any;
}

impl<T: Any + Send + Sync + Debug> Frame3DData for T {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// What a [`Renderer3D`](super::Renderer3D) draws: the active perspective camera and the meshes,
/// plus the installed renderer's own payload.
#[derive(Clone, Debug, Default)]
pub struct Frame3D {
    /// The 3D camera used, or `None` when no entity has an active perspective `Camera`.
    pub camera: Option<CameraView>,
    /// How many further active 3D cameras were ignored this frame.
    pub ignored_cameras: usize,
    /// Mesh entities, by entity id.
    pub meshes: Vec<MeshInstance>,
    /// The renderer plugin's payload. Cleared by every core extraction; attach it in
    /// `Stage::RenderExtract` after `order::USER`.
    pub data: Option<Arc<dyn Frame3DData>>,
}

impl Frame3D {
    /// The payload, if it is a `T`.
    pub fn data<T: Frame3DData>(&self) -> Option<&T> {
        // `as_deref` first: the `Arc` itself also implements `Frame3DData`.
        self.data.as_deref().and_then(|d| d.as_any().downcast_ref())
    }
}

/// The 2D and 3D parts of one SECONDARY window (see [`RenderFrame::windows`]).
#[derive(Clone, Debug, Default)]
pub struct WindowFrame {
    /// The window id (never 0; the main window's parts are `RenderFrame::d2` / `d3`).
    pub window: u32,
    pub d2: Frame2D,
    pub d3: Frame3D,
}

/// Everything a renderer needs for one frame. A resource, rebuilt every frame in
/// `Stage::RenderExtract`.
#[derive(Clone, Debug, Default)]
pub struct RenderFrame {
    /// The 2D part of the MAIN window: drawn after the 3D part.
    pub d2: Frame2D,
    /// The 3D part of the MAIN window: drawn first.
    pub d3: Frame3D,
    /// One entry per open secondary window, by window id. Each has its own camera (an active
    /// `Camera` whose `target` is that window; none = the window is cleared) and shares the
    /// sprites / meshes of the world. No debug draw in these (it belongs to the main window).
    pub windows: Vec<WindowFrame>,
    /// Texture store changes since the previous frame; delivered once. Every renderer of the
    /// frame gets the same list.
    pub textures: TextureChanges,
    /// `Time::frame` of this frame.
    pub frame: u64,
    /// `Time::elapsed` in seconds.
    pub time: f64,
}

impl RenderFrame {
    /// The 2D and 3D parts of a window (`0` = the main window).
    pub fn window(&self, window: u32) -> Option<(&Frame2D, &Frame3D)> {
        if window == 0 { Some((&self.d2, &self.d3)) } else { self.windows.iter().find(|w| w.window == window).map(|w| (&w.d2, &w.d3)) }
    }
}

/// Latched "already warned" flags: each problem is logged once, not every frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderWarnings {
    /// More than one active 2D camera was found.
    pub multiple_cameras: bool,
    /// More than one active 3D camera was found.
    pub multiple_cameras_3d: bool,
    /// A 3D camera with a 3D transform had an unusable projection or pose (it draws nothing).
    pub invalid_camera_3d: bool,
    /// A 3D camera is active but no `Renderer3D` is installed.
    pub no_renderer_3d: bool,
    /// A secondary window's surface format differs from the main window's (it is not drawn).
    pub window_format_mismatch: bool,
}

#[cfg(test)]
mod tests {
    use glam::{Affine3A, Quat};

    use super::*;
    use crate::engine::render::{camera_matrices, camera_matrices_3d};

    fn view_2d(pos: Vec2, rot: f32, zoom: f32, viewport: (u32, u32)) -> CameraView {
        let cam = Camera::new_2d().zoom(zoom);
        let (view, projection) = camera_matrices(&cam, pos, rot, viewport);
        CameraView {
            entity: Entity::DANGLING,
            position: pos,
            rotation: rot,
            zoom,
            kind: cam.kind,
            target: 0,
            near: cam.near,
            far: cam.far,
            fov_y: cam.fov_y,
            clear_color: cam.clear_color,
            viewport,
            view: view.to_cols_array_2d(),
            projection: projection.to_cols_array_2d(),
            view_projection: (projection * view).to_cols_array_2d(),
        }
    }

    fn view_3d(pos: Vec3, rot: Quat, fov_y: f32, viewport: (u32, u32)) -> CameraView {
        let cam = Camera { fov_y, ..Camera::perspective_3d() };
        let world = Affine3A::from_rotation_translation(rot, pos);
        let (view, projection) = camera_matrices_3d(&cam, world, viewport).unwrap();
        CameraView {
            entity: Entity::DANGLING,
            position: pos.truncate(),
            rotation: 0.0,
            zoom: 1.0,
            kind: cam.kind,
            target: 0,
            near: cam.near,
            far: cam.far,
            fov_y: cam.fov_y,
            clear_color: cam.clear_color,
            viewport,
            view: view.to_cols_array_2d(),
            projection: projection.to_cols_array_2d(),
            view_projection: (projection * view).to_cols_array_2d(),
        }
    }

    #[test]
    fn round_trip_2d_with_zoom_rotation_resize_and_hidpi() {
        // Basic centre, zoom, and rotation.
        let cam = view_2d(Vec2::new(10.0, -5.0), 0.7, 2.5, (800, 600));
        let centre = cam.world_to_screen_2d(Vec2::new(10.0, -5.0)).unwrap();
        assert!(centre.abs_diff_eq(Vec2::new(400.0, 300.0), 1e-4), "{centre}");
        for w in [Vec2::ZERO, Vec2::new(10.0, -5.0), Vec2::new(-37.25, 81.5), Vec2::new(120.0, -90.0)] {
            let s = cam.world_to_screen_2d(w).unwrap();
            let back = cam.screen_to_world_2d(s).unwrap();
            assert!(back.abs_diff_eq(w, 1e-3), "{w} -> {s} -> {back}");
        }

        // Camera rotated 90 deg CCW: world +Y relative to camera appears on the right (+screen X).
        let rot90 = view_2d(Vec2::ZERO, std::f32::consts::FRAC_PI_2, 2.0, (400, 300));
        let s = rot90.world_to_screen_2d(Vec2::new(0.0, 10.0)).unwrap();
        assert!(s.abs_diff_eq(Vec2::new(220.0, 150.0), 1e-3), "{s}");
        let back = rot90.screen_to_world_2d(s).unwrap();
        assert!(back.abs_diff_eq(Vec2::new(0.0, 10.0), 1e-3), "{back}");

        // Resized window shifts the centre and keeps world units per pixel constant.
        let resized = view_2d(Vec2::new(10.0, -5.0), 0.7, 2.5, (1280, 720));
        let rcentre = resized.world_to_screen_2d(Vec2::new(10.0, -5.0)).unwrap();
        assert!(rcentre.abs_diff_eq(Vec2::new(640.0, 360.0), 1e-4), "{rcentre}");
        let off = resized.screen_to_world_2d(Vec2::new(665.0, 335.0)).unwrap();
        let orig_off = cam.screen_to_world_2d(Vec2::new(425.0, 275.0)).unwrap();
        assert!(off.abs_diff_eq(orig_off, 1e-3), "{off} vs {orig_off}");

        // HiDPI: physical viewport is 2x logical with zoom = scale_factor (2.0), so 1 world unit = 1 logical pixel.
        let hidpi = view_2d(Vec2::ZERO, 0.0, 2.0, (1600, 1200));
        let logical_corner = hidpi.screen_to_world_2d(Vec2::new(0.0, 0.0)).unwrap();
        assert!(logical_corner.abs_diff_eq(Vec2::new(-400.0, 300.0), 1e-3), "{logical_corner}");
        let px = hidpi.world_to_screen_2d(Vec2::new(100.0, -50.0)).unwrap();
        assert!(px.abs_diff_eq(Vec2::new(1000.0, 700.0), 1e-3), "{px}");
        assert!(hidpi.screen_to_world_2d(px).unwrap().abs_diff_eq(Vec2::new(100.0, -50.0), 1e-3));

        // Very small zoom still inverts accurately regardless of near/far span.
        let wide = view_2d(Vec2::ZERO, 0.0, 0.001, (1000, 1000));
        let w = Vec2::new(250_000.0, -125_000.0);
        let s = wide.world_to_screen_2d(w).unwrap();
        assert!(wide.screen_to_world_2d(s).unwrap().abs_diff_eq(w, 1e-1));
    }

    #[test]
    fn world_to_screen_3d_and_screen_ray_with_rotation_and_resize() {
        let rot = Quat::from_rotation_y(-0.6) * Quat::from_rotation_x(-0.35);
        let eye = Vec3::new(3.0, 2.5, 5.0);
        let cam = view_3d(eye, rot, 60.0_f32.to_radians(), (800, 600));

        // A point straight ahead projects to the exact centre; behind or on the eye plane returns None.
        let forward = rot * Vec3::NEG_Z;
        let ahead = eye + forward * 10.0;
        let centre = cam.world_to_screen_3d(ahead).unwrap();
        assert!(centre.abs_diff_eq(Vec2::new(400.0, 300.0), 1e-3), "{centre}");
        assert_eq!(cam.world_to_screen_3d(eye), None);
        assert_eq!(cam.world_to_screen_3d(eye - forward * 2.0), None);

        // Ray from the centre starts at the eye and points down forward.
        let ray = cam.screen_ray(Vec2::new(400.0, 300.0)).unwrap();
        assert!(ray.origin.abs_diff_eq(eye, 1e-4), "{}", ray.origin);
        assert!(ray.direction.abs_diff_eq(forward, 1e-5), "{}", ray.direction);

        // Any screen pixel's ray re-projects back onto that pixel at arbitrary positive distances.
        for s in [Vec2::new(0.0, 0.0), Vec2::new(123.0, 456.0), Vec2::new(799.0, 599.0), Vec2::new(640.0, 120.0)] {
            let r = cam.screen_ray(s).unwrap();
            assert!((r.direction.length() - 1.0).abs() < 1e-5);
            for t in [0.5, 5.0, 50.0] {
                let back = cam.world_to_screen_3d(r.at(t)).unwrap();
                assert!(back.abs_diff_eq(s, 1e-2), "{s} t={t} -> {back}");
            }
        }

        // Resized viewport updates aspect ratio and ray directions consistently.
        let resized = view_3d(eye, rot, 60.0_f32.to_radians(), (1600, 600));
        let world_pt = eye + forward * 12.0 + (rot * Vec3::X) * 4.0 + (rot * Vec3::Y) * 2.0;
        let s = resized.world_to_screen_3d(world_pt).unwrap();
        let r = resized.screen_ray(s).unwrap();
        let dist = (world_pt - eye).length();
        assert!(r.at(dist).abs_diff_eq(world_pt, 1e-2), "{} vs {world_pt}", r.at(dist));
        // Wider viewport keeps vertical FOV constant so the projected height in pixels stays 300-relative.
        let s_old = cam.world_to_screen_3d(world_pt).unwrap();
        assert!((s.y - s_old.y).abs() < 1e-3, "{} vs {}", s.y, s_old.y);

        // Narrower vertical FOV zooms in: the same off-axis point moves farther from the screen centre.
        let zoomed = view_3d(eye, rot, 30.0_f32.to_radians(), (800, 600));
        let sz = zoomed.world_to_screen_3d(world_pt).unwrap();
        let d_wide = (s_old - Vec2::new(400.0, 300.0)).length();
        let d_zoom = (sz - Vec2::new(400.0, 300.0)).length();
        assert!(d_zoom > d_wide * 1.9, "{d_zoom} vs {d_wide}");
        let rz = zoomed.screen_ray(sz).unwrap();
        assert!(rz.at(dist).abs_diff_eq(world_pt, 1e-2));
    }

    #[test]
    fn screen_ray_handles_orthographic_and_rejects_degenerate_inputs() {
        let zero = view_2d(Vec2::ZERO, 0.0, 1.0, (0, 600));
        assert_eq!(zero.world_to_screen_2d(Vec2::ZERO), None);
        assert_eq!(zero.screen_to_world_2d(Vec2::ZERO), None);
        assert_eq!(zero.world_to_screen_3d(Vec3::ZERO), None);
        assert_eq!(zero.screen_ray(Vec2::ZERO), None);

        let mut singular = view_2d(Vec2::ZERO, 0.0, 1.0, (100, 100));
        singular.view_projection = [[0.0; 4]; 4];
        assert_eq!(singular.world_to_screen_2d(Vec2::ZERO), None);
        assert_eq!(singular.screen_to_world_2d(Vec2::new(50.0, 50.0)), None);
        assert_eq!(singular.world_to_screen_3d(Vec3::ZERO), None);
        assert_eq!(singular.screen_ray(Vec2::new(50.0, 50.0)), None);

        let ortho = view_2d(Vec2::new(5.0, -3.0), 0.0, 2.0, (200, 100));
        assert_eq!(ortho.world_to_screen_2d(Vec2::new(f32::NAN, 0.0)), None);
        assert_eq!(ortho.screen_to_world_2d(Vec2::new(f32::INFINITY, 0.0)), None);
        assert_eq!(ortho.world_to_screen_3d(Vec3::new(0.0, f32::NAN, 0.0)), None);
        assert_eq!(ortho.screen_ray(Vec2::new(f32::NAN, 0.0)), None);
        let ray = ortho.screen_ray(Vec2::new(120.0, 40.0)).unwrap();
        assert!(ray.origin.truncate().abs_diff_eq(Vec2::new(15.0, 2.0), 1e-3), "{}", ray.origin);
        assert!(ray.direction.abs_diff_eq(Vec3::NEG_Z, 1e-5), "{}", ray.direction);
    }
}
