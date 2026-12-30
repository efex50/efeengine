//! The components games and scripts write. Lights are posed by their entity's 3D transform and
//! hidden by `Visibility` like meshes.

use efeengine_core::ecs::{entity_from_bits, entity_to_bits};
use efeengine_core::prelude::*;

pub use efeengine_shaders::MaterialHandle;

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
    /// 0: only `clip`, 1: only `blend_clip`. Ramped automatically while `blend_duration > 0.0`.
    pub blend: f32,
    /// Crossfade duration in seconds. `0.0` (default) preserves manual `blend` control.
    pub blend_duration: f32,
    /// Non-zero: `blend_clip` loops during crossfade. Default: `1`.
    pub blend_looping: u32,
}

impl Default for AnimationPlayer {
    fn default() -> Self {
        Self {
            clip: 0,
            time: 0.0,
            speed: 1.0,
            looping: 1,
            playing: 1,
            blend_clip: 0,
            blend_time: 0.0,
            blend: 0.0,
            blend_duration: 0.0,
            blend_looping: 1,
        }
    }
}

impl AnimationPlayer {
    /// Start a crossfade from the current pose into `next_clip` over `duration` seconds.
    ///
    /// A non-positive or non-finite `duration` snaps immediately. Calling this while already
    /// fading into `next_clip` resumes playback if paused and otherwise leaves the fade unchanged
    /// (as does calling it while already playing `next_clip` with matching `looping` and no active
    /// blend). Redirecting mid-fade once `blend >= 0.5` promotes `blend_clip` first to avoid
    /// popping.
    pub fn crossfade_to(&mut self, next_clip: u32, duration: f32, looping: bool) {
        let next_looping = u32::from(looping);
        if !(duration.is_finite() && duration > 0.0) {
            self.clip = next_clip;
            self.time = 0.0;
            self.looping = next_looping;
            self.playing = 1;
            self.blend = 0.0;
            self.blend_time = 0.0;
            self.blend_duration = 0.0;
            return;
        }
        if self.is_crossfading() && self.blend_clip == next_clip {
            self.playing = 1;
            return;
        }
        if !self.is_crossfading() && self.blend <= 0.0 && self.clip == next_clip && self.playing != 0 && self.looping == next_looping {
            return;
        }
        if self.is_crossfading() && self.blend >= 0.5 {
            self.clip = self.blend_clip;
            self.time = self.blend_time;
            self.looping = self.blend_looping;
        }
        self.blend_clip = next_clip;
        self.blend_time = 0.0;
        self.blend = 0.0;
        self.blend_duration = duration;
        self.blend_looping = next_looping;
        self.playing = 1;
    }

    /// Whether an automatic crossfade is active (`blend_duration` is finite and positive).
    pub fn is_crossfading(&self) -> bool {
        self.blend_duration.is_finite() && self.blend_duration > 0.0
    }
}

/// Attaches this entity's `Transform3D` to `node` of `target`'s rigged model.
///
/// Updated in `PostUpdate` (`order::TRANSFORM - 10`), right before core `propagate_transforms`
/// (`order::TRANSFORM = 900`). To follow smooth `FixedUpdate` motion, attach
/// `PreviousTransform3D` to `target` (not to the socket entity itself): unparented and
/// reparented sockets match the target's interpolated world pose with zero frame lag.
#[script_component]
#[derive(Debug, PartialEq)]
pub struct BoneSocket {
    /// Target entity (`entity_to_bits`, 0 = none).
    #[script(entity)]
    pub target: u64,
    /// Model node index (from `Assets3D::find_node` or `Assets3D::find_joint`).
    pub node: u32,
    /// Local position offset relative to the attached node.
    pub offset_position: [f32; 3],
    /// Local rotation offset as a unit quaternion (xyzw).
    pub offset_rotation: [f32; 4],
    /// Local scale offset relative to the attached node.
    pub offset_scale: [f32; 3],
    /// Non-zero: the socket updates its transform each frame.
    pub enabled: u32,
}

impl Default for BoneSocket {
    fn default() -> Self {
        Self { target: 0, node: 0, offset_position: [0.0; 3], offset_rotation: [0.0, 0.0, 0.0, 1.0], offset_scale: [1.0; 3], enabled: 1 }
    }
}

impl BoneSocket {
    /// Create an enabled socket attached to `node` of `target` with an identity offset.
    pub fn new(target: Entity, node: u32) -> Self {
        Self { target: entity_to_bits(target), node, ..Self::default() }
    }

    /// Decode [`target`](Self::target) into an entity, or `None` for 0 or invalid bits.
    pub fn target_entity(&self) -> Option<Entity> {
        entity_from_bits(self.target)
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

/// Makes the [`DirectionalLight`] or [`PointLight`] of its entity cast shadows.
///
/// For directional lights, one light casts at a time: of several, the one with the lowest entity
/// id. For point lights, shadows are opt-in through
/// [`ShadowSettings::max_point_lights`](crate::contract::ShadowSettings::max_point_lights)
/// (up to 4, chosen by eye contribution). Without any casting light there is no shadow pass at all.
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

/// Optional per-light shadow override on an entity with [`ShadowLight`] (either a
/// [`DirectionalLight`] or a [`PointLight`]).
///
/// Non-positive `distance`, `0` `cascades`, or negative biases / `pcf_radius` (or non-finite
/// values) inherit from [`ShadowSettings`](crate::contract::ShadowSettings).
#[script_component]
#[derive(Debug, PartialEq)]
pub struct ShadowConfig {
    /// Shadow distance override in world units (directional lights; non-positive inherits).
    pub distance: f32,
    /// Cascade count override (directional lights, clamped to `1..=4`; `0` inherits).
    pub cascades: u32,
    /// Constant depth bias override in shadow map texels (negative inherits).
    pub depth_bias: f32,
    /// Slope-scaled depth bias override in shadow map texels (negative inherits).
    pub slope_bias: f32,
    /// Normal-offset bias override in shadow map texels (negative inherits).
    pub normal_bias: f32,
    /// PCF filter step override in texels (`0.0` = hard 1-tap; negative inherits).
    pub pcf_radius: f32,
}

impl Default for ShadowConfig {
    fn default() -> Self {
        Self { distance: 0.0, cascades: 0, depth_bias: -1.0, slope_bias: -1.0, normal_bias: -1.0, pcf_radius: -1.0 }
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

/// Makes an entity's mesh face each window's camera.
#[script_component]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Billboard {
    /// `0` = spherical (faces the camera plane), `1` = cylindrical around world `+Y`.
    pub mode: u32,
}

impl Billboard {
    /// Face the camera plane completely.
    pub const SPHERICAL: u32 = 0;
    /// Rotate only around world `+Y` to face the camera horizontally.
    pub const CYLINDRICAL_Y: u32 = 1;

    /// A spherical billboard facing the camera completely.
    pub const fn spherical() -> Self {
        Self { mode: Self::SPHERICAL }
    }

    /// A cylindrical billboard locked upright around world `+Y`.
    pub const fn cylindrical_y() -> Self {
        Self { mode: Self::CYLINDRICAL_Y }
    }
}

/// Projects a standalone material onto opaque geometry inside the entity's unit box
/// (`[-0.5, 0.5]^3`) along local `-Y` (`uv = local.xz + 0.5`).
#[script_component]
#[derive(Debug, PartialEq)]
pub struct Decal {
    /// Standalone material id from [`Assets3D::add_material`](crate::Assets3D::add_material) or
    /// [`Assets3D::add_material_with_images`](crate::Assets3D::add_material_with_images).
    pub material: u32,
    /// Draw order (ascending; higher draws on top).
    pub layer: i32,
    /// Smooth fade on surfaces steeper than `acos(normal_fade)` from local `+Y` (`0.0` = no fade;
    /// faces turned away are always discarded).
    pub normal_fade: f32,
    /// Opacity multiplier in `[0, 1]`.
    pub opacity: f32,
    /// Non-zero: the decal is drawn.
    pub enabled: u32,
}

impl Default for Decal {
    fn default() -> Self {
        Self { material: 0, layer: 0, normal_fade: 0.25, opacity: 1.0, enabled: 1 }
    }
}

/// Which 3D render layer a mesh or particle emitter belongs to. Absent = [`RenderLayer::WORLD`] (`0`).
#[script_component]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RenderLayer {
    /// Layer index: [`Self::WORLD`] (`0`) or [`Self::VIEWMODEL`] (`1`). Other values draw in the world layer.
    pub layer: u32,
}

impl RenderLayer {
    /// The default world layer (`0`).
    pub const WORLD: u32 = 0;
    /// The first-person viewmodel / overlay layer (`1`), drawn on top of world geometry.
    pub const VIEWMODEL: u32 = 1;

    /// The default world layer.
    pub const fn world() -> Self {
        Self { layer: Self::WORLD }
    }

    /// The viewmodel / overlay layer.
    pub const fn viewmodel() -> Self {
        Self { layer: Self::VIEWMODEL }
    }
}
