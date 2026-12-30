//! Shadows, environment lighting and the sky: their settings, the cube map asset and the uniforms
//! they add.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use efeengine_core::bytemuck;
use efeengine_core::render::Image;

use super::{Batch, Mat4Cols};

/// Maximum number of directional shadow cascades.
pub const MAX_CASCADES: usize = 4;

/// Maximum number of shadow-casting point lights.
pub const MAX_SHADOW_POINT_LIGHTS: usize = 4;

/// Total number of caster view slots (`MAX_CASCADES` directional + 6 faces per point light).
pub const MAX_CASTER_SLOTS: usize = MAX_CASCADES + MAX_SHADOW_POINT_LIGHTS * 6;

/// Minimum byte stride between [`CasterGpu`] slices in the caster dynamic uniform buffer.
pub const CASTER_ALIGN: usize = 256;

/// Sentinel light slot meaning "no shadowed light".
pub const NO_LIGHT: u32 = u32::MAX;

/// Width and height of the split-sum BRDF lookup texture (`Rgba8Unorm`).
pub const BRDF_LUT_SIZE: u32 = 64;

/// Base face width of the CPU-prefiltered specular environment cubemap (`Rgba8UnormSrgb`).
pub const ENV_PREFILTER_SIZE: u32 = 64;

/// Mip count of the CPU-prefiltered specular environment cubemap (`64, 32, 16, 8, 4`).
pub const ENV_PREFILTER_MIPS: u32 = 5;

/// Total byte size of one prefiltered environment cubemap across all 6 faces and
/// [`ENV_PREFILTER_MIPS`] mip levels (`130_944` bytes).
pub const ENV_PREFILTER_BYTES: u64 = 6 * 4 * (64 * 64 + 32 * 32 + 16 * 16 + 8 * 8 + 4 * 4);

/// Opt-in image-based lighting for PBR materials. Default is [`EnvironmentLight::Off`], which
/// preserves flat ambient and sky-average lighting. Any active environment (other than `Off`, or
/// `FromSky` over `Sky::None`) replaces both the flat `ambient` term and the flat sky-average
/// metallic reflection.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum EnvironmentLight {
    #[default]
    Off,
    /// Analytic step hemisphere IBL (constant `sky` above the horizon, constant `ground` below;
    /// diffuse `0.5 + 0.5 * n.y`, horizon-blurred specular) with the split-sum BRDF LUT.
    Hemisphere {
        /// Linear RGB radiance from +Y.
        sky: [f32; 3],
        /// Linear RGB radiance from -Y.
        ground: [f32; 3],
        intensity: f32,
    },
    /// CPU-prefiltered mipmapped specular cubemap + L2 spherical harmonics diffuse irradiance +
    /// split-sum BRDF LUT.
    Cubemap {
        cubemap: CubemapHandle,
        intensity: f32,
        /// Rotation around world +Y in radians.
        rotation_y: f32,
    },
    /// Derives IBL from [`FrameSettings::sky`](super::FrameSettings::sky):
    /// `Sky::None` -> `Off`, `Sky::Gradient` -> linear vertical gradient sky matching the sky pass
    /// (`mix(bottom, top, 0.5 + 0.5 * d.y)`, diffuse `0.5 + n.y / 3.0`), `Sky::Cube` -> `Cubemap`
    /// (with the sky's own intensity multiplied by `intensity`).
    FromSky { intensity: f32 },
}

/// Shadow settings for a frame, used when an entity carries
/// [`ShadowLight`](crate::components::ShadowLight). Biases are in shadow map texels, so that they
/// hold at any map size and distance. Individual lights can override these with
/// [`ShadowConfig`](crate::components::ShadowConfig).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowSettings {
    /// Directional shadows reach this far from the camera (and never beyond its far plane).
    ///
    /// With `cascades == 1`, there is no hard cutoff at `distance`, so the single cascade's fitted
    /// bounding sphere can shadow geometry beyond `distance` (potentially well past it at wide
    /// fields of view). With `cascades >= 2`, receivers beyond `distance` are cut off cleanly.
    pub distance: f32,
    /// Texels along one side of each directional cascade tile, at most 4096 and clamped so the
    /// cascade atlas fits the device's 2D texture limit.
    pub map_size: u32,
    /// Moves a receiver towards the light, at any angle.
    pub depth_bias: f32,
    /// The same, times the tangent of the angle between surface and light.
    pub slope_bias: f32,
    /// Moves a receiver along its normal, times the sine of that angle.
    pub normal_bias: f32,
    /// Number of directional shadow cascades (`1..=MAX_CASCADES`). Default: `1`.
    pub cascades: u32,
    /// Practical Split Scheme blend factor in `[0.0, 1.0]` (0 = uniform, 1 = logarithmic).
    pub cascade_lambda: f32,
    /// Filter step in texels (`0.0` = single hard comparison tap, `1.0` = 3x3 at 1-texel step).
    pub pcf_radius: f32,
    /// Maximum number of shadow-casting point lights (`0..=MAX_SHADOW_POINT_LIGHTS`). Default: `0`.
    pub max_point_lights: u32,
    /// Texels along one side of each point-light cube face tile (`64..=512`, clamped to fit the
    /// 6-column atlas within the device's 2D texture limit). Default: `256`.
    pub point_map_size: u32,
}

impl Default for ShadowSettings {
    fn default() -> Self {
        Self {
            distance: 40.0,
            map_size: 1024,
            depth_bias: 0.5,
            slope_bias: 1.5,
            normal_bias: 1.0,
            cascades: 1,
            cascade_lambda: 0.65,
            pcf_radius: 1.0,
            max_point_lights: 0,
            point_map_size: 256,
        }
    }
}

/// What is behind everything. Its colours are shown as written (linear), like the clear colour:
/// neither exposure nor the tone curve applies. [`Sky::None`] leaves the camera's clear colour.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Sky {
    #[default]
    None,
    /// From `bottom` straight down to `top` straight up, evenly in the height of the direction.
    Gradient { top: [f32; 3], bottom: [f32; 3] },
    /// A cube map of [`Assets3D::add_cubemap`](crate::Assets3D::add_cubemap), its colours times
    /// `intensity`.
    Cube { cubemap: CubemapHandle, intensity: f32 },
}

/// Nonzero id of a cube map in the asset store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CubemapHandle {
    pub id: u32,
}

/// Six square images of one size, in world directions `+X, -X, +Y, -Y, +Z, -Z`, each as seen from
/// the centre looking that way. The side faces are upright; `+Y` is seen tilting up from `-Z`
/// (`+Z` at its top), `-Y` tilting down from `-Z` (`-Z` at its top).
#[derive(Clone, Debug, PartialEq)]
pub struct Cubemap {
    size: u32,
    faces: [Arc<Image>; 6],
}

impl Cubemap {
    pub fn from_faces(faces: [Image; 6]) -> Result<Self, &'static str> {
        let (w, h) = faces[0].size();
        if w == 0 || w != h || faces.iter().any(|f| f.size() != (w, h)) {
            return Err("the six faces have to be square and of one size");
        }
        Ok(Self { size: w, faces: faces.map(Arc::new) })
    }

    /// One image holding all faces, told apart by its shape:
    ///
    /// ```text
    /// 4:3 cross          [+Y]                  6:1 strip   [+X][-X][+Y][-Y][+Z][-Z]
    ///                [-X][-Z][+X][+Z]          1:6 strip   the same, top to bottom
    ///                    [-Y]
    /// ```
    pub fn from_image(image: &Image) -> Result<Self, &'static str> {
        const SHAPE: &str = "a cube map image is a 4:3 cross, a 6:1 strip or a 1:6 strip";
        let (w, h) = image.size();
        // the cells of +X, -X, +Y, -Y, +Z, -Z, and the grid
        let (cells, (columns, rows)): ([(u32, u32); 6], _) = if u64::from(w) * 3 == u64::from(h) * 4 {
            ([(2, 1), (0, 1), (1, 0), (1, 2), (3, 1), (1, 1)], (4, 3))
        } else if u64::from(w) == u64::from(h) * 6 {
            ([0, 1, 2, 3, 4, 5].map(|i| (i, 0)), (6, 1))
        } else if u64::from(h) == u64::from(w) * 6 {
            ([0, 1, 2, 3, 4, 5].map(|i| (0, i)), (1, 6))
        } else {
            return Err(SHAPE);
        };
        let size = w / columns;
        if size == 0 || size * columns != w || size * rows != h {
            return Err(SHAPE);
        }
        let mut faces = Vec::with_capacity(6);
        for (column, row) in cells {
            let mut rgba = Vec::with_capacity(size as usize * size as usize * 4);
            for y in 0..size {
                let start = ((row * size + y) as usize * w as usize + (column * size) as usize) * 4;
                rgba.extend_from_slice(&image.rgba8()[start..start + size as usize * 4]);
            }
            faces.push(Image::new(size, size, rgba).map_err(|_| SHAPE)?);
        }
        Self::from_faces(faces.try_into().map_err(|_| SHAPE)?)
    }

    /// Convert a 2:1 equirectangular (lat-long) image into 6 square faces of width `face_size`
    /// (`1..=4096`), bilinearly sampled in linear space.
    pub fn from_equirectangular(image: &Image, face_size: u32) -> Result<Self, &'static str> {
        let (w, h) = image.size();
        if w == 0 || h == 0 || u64::from(w) != u64::from(h) * 2 {
            return Err("an equirectangular image must have a 2:1 aspect ratio");
        }
        if face_size == 0 || face_size > 4096 {
            return Err("face_size must be in 1..=4096");
        }
        let lut = srgb_to_linear_lut();
        let src = image.rgba8();
        let (w_i, h_i, w_u) = (w as i64, h as usize, w as usize);
        let sample = |x: usize, y: usize| -> [f32; 3] {
            let p = (y * w_u + x) * 4;
            [lut[usize::from(src[p])], lut[usize::from(src[p + 1])], lut[usize::from(src[p + 2])]]
        };
        let mut faces = Vec::with_capacity(6);
        for face in 0..6 {
            let mut rgba = Vec::with_capacity(face_size as usize * face_size as usize * 4);
            for y in 0..face_size {
                let v = (y as f32 + 0.5) / face_size as f32 * 2.0 - 1.0;
                for x in 0..face_size {
                    let u = (x as f32 + 0.5) / face_size as f32 * 2.0 - 1.0;
                    let d = face_direction(face, u, v);
                    let eq_u = (d[2].atan2(d[0]) / std::f32::consts::TAU + 0.5).rem_euclid(1.0);
                    let eq_v = d[1].clamp(-1.0, 1.0).acos() / std::f32::consts::PI;
                    let fx = eq_u * w as f32 - 0.5;
                    let fy = (eq_v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
                    let x0_floor = fx.floor() as i64;
                    let tx = fx - x0_floor as f32;
                    let x0 = x0_floor.rem_euclid(w_i) as usize;
                    let x1 = (x0_floor + 1).rem_euclid(w_i) as usize;
                    let y0 = fy.floor() as usize;
                    let y1 = (y0 + 1).min(h_i - 1);
                    let ty = fy - y0 as f32;
                    let (c00, c10, c01, c11) = (sample(x0, y0), sample(x1, y0), sample(x0, y1), sample(x1, y1));
                    for ch in 0..3 {
                        let top = c00[ch] + (c10[ch] - c00[ch]) * tx;
                        let bot = c01[ch] + (c11[ch] - c01[ch]) * tx;
                        rgba.push(linear_to_srgb_u8(top + (bot - top) * ty));
                    }
                    rgba.push(255);
                }
            }
            faces.push(Image::new(face_size, face_size, rgba).map_err(|_| "invalid equirectangular face")?);
        }
        Self::from_faces(faces.try_into().map_err(|_| "invalid equirectangular faces")?)
    }

    /// Width and height of a face.
    pub fn size(&self) -> u32 {
        self.size
    }

    pub fn faces(&self) -> &[Arc<Image>; 6] {
        &self.faces
    }

    pub fn bytes(&self) -> u64 {
        self.faces.iter().map(|f| f.rgba8().len() as u64).sum()
    }

    /// The mean linear colour over all directions (of at most 64 x 64 samples a face).
    pub fn average(&self) -> [f32; 3] {
        let linear = srgb_to_linear_lut();
        let samples = self.size.min(64);
        let (mut sum, mut total) = ([0.0f32; 3], 0.0f32);
        for face in &self.faces {
            for j in 0..samples {
                for i in 0..samples {
                    let at = |k: u32| (k as f32 + 0.5) / samples as f32;
                    let (u, v) = (at(i) * 2.0 - 1.0, at(j) * 2.0 - 1.0);
                    // the solid angle of a face texel
                    let d2 = 1.0 + u * u + v * v;
                    let weight = 1.0 / (d2 * d2.sqrt());
                    let (x, y) = ((at(i) * self.size as f32) as u32, (at(j) * self.size as f32) as u32);
                    let p = (y as usize * self.size as usize + x as usize) * 4;
                    for (s, &c) in sum.iter_mut().zip(&face.rgba8()[p..p + 3]) {
                        *s += linear[usize::from(c)] * weight;
                    }
                    total += weight;
                }
            }
        }
        sum.map(|s| s / total)
    }
}

/// A cube map as published.
#[derive(Clone, Debug, PartialEq)]
pub struct PublishedCubemap {
    pub revision: u64,
    pub cubemap: Cubemap,
    /// [`Cubemap::average`], what metals reflect of this sky.
    pub average: [f32; 3],
}

/// One shadow caster pass view (group 0, binding 0, dynamic offset). 64 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct CasterGpu {
    pub light_view_projection: Mat4Cols,
}

/// One directional shadow cascade entry inside [`ShadowGpu`]. 112 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct CascadeGpu {
    pub light_view_projection: Mat4Cols,
    /// Atlas sub-rect: `(u_min, v_min, u_scale, v_scale)`.
    pub atlas_rect: [f32; 4],
    /// `(world_texel, 1 / world_depth_range, normal_bias, depth_bias)`.
    pub params: [f32; 4],
    /// `(slope_bias, pcf_step_u, pcf_step_v, split_far_view_z)`.
    pub more: [f32; 4],
}

/// One point-light shadow atlas row entry inside [`ShadowGpu`]. 64 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct PointShadowGpu {
    /// `xyz`: light world position, `w`: near plane.
    pub pos_near: [f32; 4],
    /// `(far/range, depth_bias, slope_bias, normal_bias)`.
    pub range_bias: [f32; 4],
    /// `(pcf_step_u, pcf_step_v, tile_scale_u, tile_scale_v)`.
    pub pcf_tile: [f32; 4],
    /// `x`: slot in [`ViewGpu::lights`](super::ViewGpu), `y`: atlas row (`0..4`), `z`: pcf enabled (`0|1`), `w`: 0.
    pub info: [u32; 4],
}

/// The shadow receiver uniform (group 2, binding 0). 720 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct ShadowGpu {
    /// `x`: directional light slot (`NO_LIGHT` if none), `y`: cascade count (`0..=4`),
    /// `z`: point shadow count (`0..=4`), `w`: flags (bit 0 = directional PCF enabled).
    pub counts: [u32; 4],
    pub cascades: [CascadeGpu; MAX_CASCADES],
    pub points: [PointShadowGpu; MAX_SHADOW_POINT_LIGHTS],
}

/// The sky pass, group 0, binding 0. 112 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct SkyGpu {
    /// Clip space to world direction: the camera's projection and rotation, undone.
    pub inverse_view_projection: Mat4Cols,
    /// Gradient: the colour straight up. Cube: rgb times the texels.
    pub top: [f32; 4],
    /// Gradient: the colour straight down.
    pub bottom: [f32; 4],
    pub padding: [f32; 4],
}

/// Environment lighting uniform (group 2, binding 4). 192 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct EnvGpu {
    /// `x`: mode (`0` = off, `1` = step hemisphere, `2` = cubemap, `3` = gradient sky),
    /// `y`: intensity, `z`: max mip (`4.0`), `w`: `cos(rotation_y)`.
    pub params: [f32; 4],
    /// `xyz`: hemisphere sky linear RGB, `w`: `sin(rotation_y)`.
    pub sky: [f32; 4],
    /// `xyz`: hemisphere ground linear RGB, `w`: `0.0`.
    pub ground: [f32; 4],
    /// L2 spherical harmonics diffuse irradiance (pre-convolved with cosine lobe / PI).
    pub sh: [[f32; 4]; 9],
}

/// Lookup table mapping sRGB byte values to linear `[0.0, 1.0]`.
pub(crate) fn srgb_to_linear_lut() -> [f32; 256] {
    std::array::from_fn(|i| {
        let c = i as f32 / 255.0;
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    })
}

/// Encodes a linear RGB channel in `[0.0, 1.0]` as an sRGB byte.
pub(crate) fn linear_to_srgb_u8(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let e = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (e * 255.0).round() as u8
}

/// Normalized world-space direction for face `face` (`+X, -X, +Y, -Y, +Z, -Z`) and face
/// coordinates `(u, v)` in `[-1, 1]` (left-to-right, top-to-bottom).
pub(crate) fn face_direction(face: usize, u: f32, v: f32) -> [f32; 3] {
    let raw = match face {
        0 => [1.0, -v, u],
        1 => [-1.0, -v, -u],
        2 => [u, 1.0, -v],
        3 => [u, -1.0, v],
        4 => [-u, -v, 1.0],
        _ => [u, -v, -1.0],
    };
    let inv = 1.0 / (raw[0] * raw[0] + raw[1] * raw[1] + raw[2] * raw[2]).sqrt();
    [raw[0] * inv, raw[1] * inv, raw[2] * inv]
}

/// The shadow passes of one view (directional cascades and optional point-light cube faces).
#[derive(Clone, Debug)]
pub struct PreparedShadow {
    pub uniform: ShadowGpu,
    /// Side of one directional cascade tile in texels (`0` when no directional shadow is active).
    pub map_size: u32,
    /// Number of active directional cascades (`0..=MAX_CASCADES`).
    pub cascade_count: u32,
    /// Side of one point-light cube face tile in texels (`0` when no point shadow is active).
    pub point_map_size: u32,
    /// Number of active point-light shadows (`0..=MAX_SHADOW_POINT_LIGHTS`).
    pub point_count: u32,
    /// Caster matrices in slot order: `0..cascade_count`, then `MAX_CASCADES + point * 6 + face`.
    pub caster_matrices: [Mat4Cols; MAX_CASTER_SLOTS],
    /// `(first, count)` in `batches` for each directional cascade.
    pub cascade_ranges: [(u32, u32); MAX_CASCADES],
    /// `(first, count)` in `batches` for each point-light face (`point * 6 + face`).
    pub point_ranges: [(u32, u32); MAX_SHADOW_POINT_LIGHTS * 6],
    /// Depth-only draws into [`PreparedView::instances`](super::PreparedView). Opaque ones carry
    /// the default material key: they bind none.
    pub batches: Vec<Batch>,
}

impl Default for PreparedShadow {
    fn default() -> Self {
        Self {
            uniform: ShadowGpu::default(),
            map_size: 0,
            cascade_count: 0,
            point_map_size: 0,
            point_count: 0,
            caster_matrices: [[[0.0; 4]; 4]; MAX_CASTER_SLOTS],
            cascade_ranges: [(0, 0); MAX_CASCADES],
            point_ranges: [(0, 0); MAX_SHADOW_POINT_LIGHTS * 6],
            batches: Vec::new(),
        }
    }
}
