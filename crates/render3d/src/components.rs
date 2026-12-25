//! The components games and scripts write. Lights are posed by their entity's 3D transform and
//! hidden by `Visibility` like meshes.

use efeengine_core::prelude::*;

/// Entity-wide material override for its `MeshHandle`, from
/// [`Assets3D::add_material`](crate::Assets3D::add_material). 0 (or no component) keeps the
/// model's own materials.
#[script_component]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MaterialHandle {
    /// Material id (0 = none).
    pub id: u32,
}

/// A light from infinitely far away, shining along its entity's local -Z.
#[script_component]
#[derive(Debug, PartialEq)]
pub struct DirectionalLight {
    /// Linear RGB.
    pub color: [f32; 3],
    /// Irradiance on a surface facing the light; pi shows a white diffuse surface at 1.0 before
    /// the tone curve.
    pub intensity: f32,
    /// Non-zero: it shines.
    pub enabled: u32,
}

impl Default for DirectionalLight {
    fn default() -> Self {
        Self { color: [1.0; 3], intensity: std::f32::consts::PI, enabled: 1 }
    }
}

/// Makes the [`DirectionalLight`] of its entity cast shadows. One light casts at a time: of
/// several, the one with the lowest entity id. Without one there is no shadow pass at all.
#[script_component]
#[derive(Debug, PartialEq)]
pub struct ShadowLight {
    /// Non-zero: it casts.
    pub enabled: u32,
}

impl Default for ShadowLight {
    fn default() -> Self {
        Self { enabled: 1 }
    }
}

/// Whether a mesh casts a shadow. Without the component it does; `enabled: 0` opts out.
#[script_component]
#[derive(Debug, PartialEq)]
pub struct ShadowCaster {
    /// Non-zero: it casts.
    pub enabled: u32,
}

impl Default for ShadowCaster {
    fn default() -> Self {
        Self { enabled: 1 }
    }
}

/// A light at its entity's world position, fading with the inverse square of the distance and
/// reaching zero at `range`.
#[script_component]
#[derive(Debug, PartialEq)]
pub struct PointLight {
    /// Linear RGB.
    pub color: [f32; 3],
    /// Irradiance at distance 1.
    pub intensity: f32,
    /// World units; must be positive.
    pub range: f32,
    /// Non-zero: it shines.
    pub enabled: u32,
}

impl Default for PointLight {
    fn default() -> Self {
        Self { color: [1.0; 3], intensity: 30.0, range: 10.0, enabled: 1 }
    }
}
