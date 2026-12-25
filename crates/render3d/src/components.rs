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

/// Plays one of its model's animation clips on an entity with a `MeshHandle`; without it a model
/// stands in its rest pose. The plugin's system advances the times with the engine's frame time;
/// clips are listed by [`Assets3D::clips`](crate::Assets3D::clips) and found by name with
/// [`Assets3D::find_clip`](crate::Assets3D::find_clip).
#[script_component]
#[derive(Debug, PartialEq)]
pub struct AnimationPlayer {
    /// Index of the clip. One the model does not have shows the rest pose.
    pub clip: u32,
    /// Seconds into the clip.
    pub time: f32,
    /// Seconds of the clip per second; may be negative.
    pub speed: f32,
    /// Non-zero: starts over at the end. Otherwise the last pose stays and `playing` becomes 0.
    pub looping: u32,
    /// Non-zero: the times advance.
    pub playing: u32,
    /// A second clip, mixed in by `blend`.
    pub blend_clip: u32,
    /// Seconds into the second clip; advances like `time`.
    pub blend_time: f32,
    /// 0: only `clip`, 1: only `blend_clip`. Not changed by the system: ramp it for a cross-fade.
    pub blend: f32,
}

impl Default for AnimationPlayer {
    fn default() -> Self {
        Self { clip: 0, time: 0.0, speed: 1.0, looping: 1, playing: 1, blend_clip: 0, blend_time: 0.0, blend: 0.0 }
    }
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
