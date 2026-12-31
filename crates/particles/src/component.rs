//! The [`ParticleEmitter2D`] component and global 2D particle limits.

use efeengine_core::glam::Vec2;
use efeengine_core::prelude::{TextureHandle, script_component};

/// Default per-emitter particle cap used when [`ParticleEmitter2D::max_particles`] is `0`.
pub const DEFAULT_MAX_PARTICLES: u32 = 256;
/// Hard per-emitter limit on live particles.
pub const MAX_PARTICLES_PER_EMITTER: usize = 8_192;
/// Hard global limit on live particles across all 2D emitters.
pub const MAX_PARTICLES_TOTAL: usize = 32_768;
/// Draw rank used when pushing particle batches into `Quads2D` (after sprites, before text at 20).
pub const PARTICLE_QUAD_RANK: u8 = 10;

/// CPU-simulated 2D particle emitter component drawn through `Quads2D` at rank [`PARTICLE_QUAD_RANK`].
///
/// Live particle pools live in the [`Particles2D`](crate::Particles2D) resource (not inside this
/// component) and are freed automatically when the entity is despawned or loses this component.
/// Simulation runs in `PostUpdate` (`order::TRANSFORM + 10`) and pushes culled batches in
/// `Stage::RenderExtract` (`order::USER + 50`).
///
/// Zero fields are safe for Büke scripts that omit fields: `max_particles == 0` counts as
/// [`DEFAULT_MAX_PARTICLES`] (256), `paused == 0` runs, `additive == 0` uses alpha blending and
/// `local_space == 0` emits in world space. **`size`, `color_start` and `color_end` have no hidden
/// defaults**, so scripts must set them or particles stay zero-sized / transparent. All colours
/// are linear RGBA with straight alpha, like `Sprite::color`.
#[script_component]
#[derive(Debug, PartialEq)]
pub struct ParticleEmitter2D {
    /// Texture handle in `Textures` (`0` draws plain white quads tinted by particle colour).
    pub texture: TextureHandle,
    /// 2D layer (ascending; drawn after sprites of the same layer and before text and shader hooks).
    pub layer: i32,
    /// Maximum live particles (`0` means [`DEFAULT_MAX_PARTICLES`]; capped at [`MAX_PARTICLES_PER_EMITTER`]).
    pub max_particles: u32,
    /// Continuous spawn rate in particles per second.
    pub rate: f32,
    /// `(min, max)` particle lifetime in seconds.
    pub lifetime: Vec2,
    /// `(min, max)` initial speed in world units per second.
    pub speed: Vec2,
    /// Emission direction in radians, counter-clockwise from `+X`.
    pub direction: f32,
    /// Cone half-angle around `direction` in radians (clamped to `[0, PI]`).
    pub spread: f32,
    /// Constant acceleration (world space when `local_space == 0`, emitter-local otherwise).
    pub gravity: Vec2,
    /// Linear drag rate in `1/s` (`0` uses exact constant-acceleration steps).
    pub drag: f32,
    /// `(birth, death)` quad side length in world units (no hidden default: set this explicitly).
    pub size: Vec2,
    /// `(min, max)` angular velocity in radians per second, counter-clockwise.
    pub spin: Vec2,
    /// Linear RGBA colour at birth with straight alpha (no hidden default: set this explicitly).
    pub color_start: [f32; 4],
    /// Linear RGBA colour at expiry with straight alpha (no hidden default: set this explicitly).
    pub color_end: [f32; 4],
    /// Non-zero uses `Blend::Add`; zero uses `Blend::Alpha`.
    pub additive: u32,
    /// Non-zero keeps particles in emitter-local space (following full transform); zero leaves born particles in world space.
    pub local_space: u32,
    /// Non-zero pauses stepping and spawning while keeping live particles; zero runs.
    pub paused: u32,
    /// Deterministic PRNG seed.
    pub seed: u32,
}

impl Default for ParticleEmitter2D {
    /// Returns a visible white world-space emitter with `max_particles = 256`, `size = (8, 8)`
    /// and `color_start = [1, 1, 1, 1]` fading to `[1, 1, 1, 0]`.
    fn default() -> Self {
        Self {
            texture: TextureHandle::NONE,
            layer: 0,
            max_particles: DEFAULT_MAX_PARTICLES,
            rate: 0.0,
            lifetime: Vec2::splat(1.0),
            speed: Vec2::splat(64.0),
            direction: std::f32::consts::FRAC_PI_2,
            spread: 0.35,
            gravity: Vec2::ZERO,
            drag: 0.0,
            size: Vec2::splat(8.0),
            spin: Vec2::ZERO,
            color_start: [1.0; 4],
            color_end: [1.0, 1.0, 1.0, 0.0],
            additive: 0,
            local_space: 0,
            paused: 0,
            seed: 1,
        }
    }
}
