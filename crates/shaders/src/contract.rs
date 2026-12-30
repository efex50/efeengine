//! Shared shader GPU uniform layouts and the [`MaterialHandle`] component shared across renderers
//! and the shader ABI validator.

use efeengine_core::bytemuck::{Pod, Zeroable};
use efeengine_core::prelude::*;

/// A column-major 4x4 matrix, `m[column][row]`: the layout of a WGSL `mat4x4<f32>`.
pub type Mat4Cols = [[f32; 4]; 4];

/// Blend mode for 3D materials (built-in and custom) and particle emitters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BlendMode {
    /// Writes depth and replaces colour (default).
    #[default]
    Opaque,
    /// Standard straight-alpha blending (`SrcAlpha`, `OneMinusSrcAlpha`), no depth write.
    Alpha,
    /// Straight-alpha additive blending (`SrcAlpha`, `One`), no depth write.
    Additive,
}

/// Lights per view, directional and point together.
pub const MAX_LIGHTS: usize = 16;

/// Entity-wide material override for its `MeshHandle`, from `Assets3D::add_material`.
/// 0 (or no component) keeps the model's own materials.
#[script_component]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MaterialHandle {
    /// Material id (0 = none).
    pub id: u32,
}

/// One directional or point light packed for [`ViewGpu`]. 48 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct LightGpu {
    /// xyz: world position (point lights), w: 0 directional, 1 point.
    pub position_kind: [f32; 4],
    /// xyz: emission direction (directional lights), w: range (point lights).
    pub direction_range: [f32; 4],
    /// rgb and intensity.
    pub color_intensity: [f32; 4],
}

/// Group 0, binding 0. 960 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct ViewGpu {
    /// Combined view-projection matrix.
    pub view_projection: Mat4Cols,
    /// Camera view matrix.
    pub view: Mat4Cols,
    /// xyz: world position of the eye, w: exposure.
    pub eye_exposure: [f32; 4],
    /// rgb: ambient radiance, w: 0.
    pub ambient: [f32; 4],
    /// x: number of lights, the rest 0.
    pub counts: [u32; 4],
    /// Active lights in the view.
    pub lights: [LightGpu; MAX_LIGHTS],
    /// rgb: what metals reflect of the sky, w: 1 if there is a sky (else they reflect `ambient`).
    pub sky: [f32; 4],
}

/// Group 1, binding 0. 48 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct MaterialGpu {
    /// Linear RGBA base colour factor.
    pub base_color: [f32; 4],
    /// metallic, roughness, normal scale, alpha cutoff.
    pub factors: [f32; 4],
    /// x: the `FLAG_*` bits, the rest 0.
    pub flags: [u32; 4],
}

impl MaterialGpu {
    /// Unlit shading flag bit.
    pub const FLAG_UNLIT: u32 = 1;
    /// Alpha-mask (`cutoff`) flag bit.
    pub const FLAG_MASK: u32 = 2;
    /// Base-colour texture present flag bit.
    pub const FLAG_BASE_TEXTURE: u32 = 4;
    /// Metallic-roughness texture present flag bit.
    pub const FLAG_MR_TEXTURE: u32 = 8;
    /// Normal-map texture present flag bit.
    pub const FLAG_NORMAL_TEXTURE: u32 = 16;
    /// Double-sided material flag bit.
    pub const FLAG_DOUBLE_SIDED: u32 = 32;
    /// Alpha- or additive-blended material flag bit (preserves base alpha).
    pub const FLAG_BLEND: u32 = 64;
}
