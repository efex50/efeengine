//! Shadows and the sky: their settings, the cube map asset and the uniforms they add.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use efeengine_core::bytemuck;
use efeengine_core::render::Image;

use super::{Batch, Mat4Cols};

/// The one directional shadow, used when an entity has a
/// [`ShadowLight`](crate::components::ShadowLight). Biases are in shadow map texels, so that they
/// hold at any map size and distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowSettings {
    /// Shadows reach this far from the camera (and never beyond its far plane).
    pub distance: f32,
    /// Texels along one side, at most 4096 and the device's texture limit.
    pub map_size: u32,
    /// Moves a receiver towards the light, at any angle.
    pub depth_bias: f32,
    /// The same, times the tangent of the angle between surface and light.
    pub slope_bias: f32,
    /// Moves a receiver along its normal, times the sine of that angle.
    pub normal_bias: f32,
}

impl Default for ShadowSettings {
    fn default() -> Self {
        Self { distance: 40.0, map_size: 1024, depth_bias: 0.5, slope_bias: 1.5, normal_bias: 1.0 }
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
        let linear: [f32; 256] = std::array::from_fn(|i| {
            let c = i as f32 / 255.0;
            if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        });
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

/// The shadow pass (group 0) and its receivers (group 2, binding 0). 112 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct ShadowGpu {
    pub light_view_projection: Mat4Cols,
    /// World size of a texel, 1 / world depth range, normal bias, depth bias.
    pub params: [f32; 4],
    /// Slope bias, 1 / map size, 0, 0.
    pub more: [f32; 4],
    /// x: the slot of the shadowed light in [`ViewGpu::lights`](super::ViewGpu), the rest 0.
    pub light: [u32; 4],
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

/// The shadow pass of one view.
#[derive(Clone, Debug, Default)]
pub struct PreparedShadow {
    pub uniform: ShadowGpu,
    pub map_size: u32,
    /// Depth-only draws into [`PreparedView::instances`](super::PreparedView). Opaque ones carry
    /// the default material key: they bind none.
    pub batches: Vec<Batch>,
}
