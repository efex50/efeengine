//! Visual effect types: billboards, CPU particle emitters, projected box decals, and their
//! extracted, prepared, and GPU layouts.

use efeengine_core::bytemuck::{Pod, Zeroable};
use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::hecs::Entity;
use efeengine_shaders::BlendMode;

use crate::components::MaterialHandle;
use crate::contract::{Batch, Mat4Cols, MaterialKey, ViewGpu};

/// Global hard limit on live particles extracted and drawn in one frame across all emitters.
pub const MAX_PARTICLES_PER_FRAME: usize = 16_384;

/// How a particle quad faces each window's camera.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BillboardMode {
    /// Fully faces the camera plane.
    #[default]
    Spherical,
    /// Rotates around world `+Y` to face the camera horizontally.
    CylindricalY,
}

#[derive(Clone, Copy, Debug)]
struct LiveParticle {
    pos: [f32; 3],
    vel: [f32; 3],
    age: f32,
    life: f32,
    roll: f32,
}

/// CPU-simulated particle emitter component drawn with GPU-instanced billboards.
///
/// Stepped in `PostUpdate` (`order::TRANSFORM + 10`) using `Time::delta`. Simulation is
/// deterministic for a given `seed`, uses exact constant-acceleration kinematics for step-size
/// independence, caps particle count at `max_particles.min(MAX_PARTICLES_PER_FRAME)`, and makes
/// no heap allocation per frame once warm. Despawning the entity frees its particle pool.
#[derive(Clone, Debug)]
pub struct ParticleEmitter {
    /// Standalone material handle (id `0` uses a built-in white unlit material).
    pub material: MaterialHandle,
    /// Blend mode (`Alpha` by default; `Additive` skips per-particle depth sorting).
    pub blend: BlendMode,
    /// Camera-facing orientation mode.
    pub billboard: BillboardMode,
    /// Maximum live particles for this emitter (capped at [`MAX_PARTICLES_PER_FRAME`]).
    pub max_particles: u32,
    /// Continuous spawn rate in particles per second.
    pub rate: f32,
    /// `[min, max]` lifetime in seconds.
    pub lifetime: [f32; 2],
    /// `[min, max]` initial speed in units per second.
    pub speed: [f32; 2],
    /// Cone half-angle around local `+Y` in radians (clamped to `[0, pi]`).
    pub spread_angle: f32,
    /// Constant acceleration (world space when `world_space`, emitter-local otherwise).
    pub gravity: [f32; 3],
    /// Quad side length at birth.
    pub size_start: f32,
    /// Quad side length at expiry.
    pub size_end: f32,
    /// Linear RGBA tint at birth.
    pub color_start: [f32; 4],
    /// Linear RGBA tint at expiry.
    pub color_end: [f32; 4],
    /// When `true`, spawned particles detach and move in world space.
    pub world_space: bool,
    /// When `false`, no new particles spawn while existing ones finish expiring.
    pub enabled: bool,
    /// Deterministic PRNG seed.
    pub seed: u64,
    accumulator: f64,
    pending_burst: u32,
    rng_state: u64,
    initialized_rng: bool,
    particles: Vec<LiveParticle>,
}

impl Default for ParticleEmitter {
    fn default() -> Self {
        Self {
            material: MaterialHandle::default(),
            blend: BlendMode::Alpha,
            billboard: BillboardMode::Spherical,
            max_particles: 256,
            rate: 0.0,
            lifetime: [1.0, 1.0],
            speed: [1.0, 1.0],
            spread_angle: 0.0,
            gravity: [0.0; 3],
            size_start: 1.0,
            size_end: 1.0,
            color_start: [1.0; 4],
            color_end: [1.0; 4],
            world_space: true,
            enabled: true,
            seed: 1,
            accumulator: 0.0,
            pending_burst: 0,
            rng_state: 1,
            initialized_rng: false,
            particles: Vec::new(),
        }
    }
}

impl ParticleEmitter {
    /// Queue `count` particles to spawn on the next simulation step (clamped to [`MAX_PARTICLES_PER_FRAME`]).
    pub fn burst(&mut self, count: u32) {
        self.pending_burst = self.pending_burst.saturating_add(count).min(MAX_PARTICLES_PER_FRAME as u32);
    }

    /// Remove all live particles, clear pending bursts and accumulator, and reset the RNG to `seed`.
    pub fn clear(&mut self) {
        self.particles.clear();
        self.accumulator = 0.0;
        self.pending_burst = 0;
        self.rng_state = self.seed;
        self.initialized_rng = true;
    }

    /// Number of currently live particles.
    pub fn live_count(&self) -> usize {
        self.particles.len()
    }

    /// Advance the emitter by `dt` seconds with emitter transform `world`.
    ///
    /// Non-finite, negative or zero `dt` leaves particles untouched (after enforcing
    /// `max_particles`). Hostile parameter values are sanitized without panicking or hanging.
    pub fn step(&mut self, dt: f32, world: Mat4) {
        let cap = (self.max_particles as usize).min(MAX_PARTICLES_PER_FRAME);
        if cap == 0 {
            self.particles.clear();
            self.accumulator = 0.0;
            self.pending_burst = 0;
            return;
        }
        if self.particles.len() > cap {
            self.particles.truncate(cap);
        }
        if !self.initialized_rng {
            self.rng_state = self.seed;
            self.initialized_rng = true;
        }
        if !(dt.is_finite() && dt > 0.0) {
            return;
        }

        let gravity = Vec3::from_array(self.gravity.map(finite_or_zero));
        let dt2_half = 0.5 * dt * dt;
        let mut i = 0;
        while i < self.particles.len() {
            let p = &mut self.particles[i];
            p.age += dt;
            if !(p.age.is_finite() && p.life.is_finite() && p.life > 0.0 && p.age < p.life) {
                self.particles.swap_remove(i);
                continue;
            }
            let vel0 = Vec3::from_array(p.vel);
            let pos = Vec3::from_array(p.pos) + vel0 * dt + gravity * dt2_half;
            let vel = vel0 + gravity * dt;
            if !(pos.is_finite() && vel.is_finite()) {
                self.particles.swap_remove(i);
                continue;
            }
            p.pos = pos.to_array();
            p.vel = vel.to_array();
            i += 1;
        }

        if !self.enabled {
            self.pending_burst = 0;
            self.accumulator = 0.0;
            return;
        }

        let burst_count = (self.pending_burst as usize).min(cap);
        self.pending_burst = 0;
        let rate = if self.rate.is_finite() && self.rate > 0.0 { f64::from(self.rate) } else { 0.0 };
        let (rate_count, rem) = if rate > 0.0 {
            let prev = if self.accumulator.is_finite() && self.accumulator >= 0.0 { self.accumulator } else { 0.0 };
            let acc = prev + rate * f64::from(dt);
            if acc.is_finite() {
                let whole = acc.floor();
                let rem = if acc <= 1e15 { acc - whole } else { 0.0 };
                (whole.min(cap as f64) as usize, rem)
            } else {
                (cap, 0.0)
            }
        } else {
            (0, 0.0)
        };
        self.accumulator = rem;

        let total_req = burst_count.saturating_add(rate_count);
        if total_req == 0 || self.particles.len() >= cap {
            return;
        }
        let (life_lo, life_hi) = ordered_pair(positive_or_zero(self.lifetime[0]), positive_or_zero(self.lifetime[1]));
        if life_hi <= 0.0 {
            return;
        }
        let (speed_lo, speed_hi) = ordered_pair(non_neg_or_zero(self.speed[0]), non_neg_or_zero(self.speed[1]));
        let spread = finite_or_zero(self.spread_angle).clamp(0.0, std::f32::consts::PI);
        let cos_spread = spread.cos();

        let (origin, axis_x, axis_y, axis_z) = if self.world_space {
            let origin = world.w_axis.truncate();
            if !origin.is_finite() {
                return;
            }
            let axis_y = world.y_axis.truncate().try_normalize().unwrap_or(Vec3::Y);
            let raw_x = world.x_axis.truncate();
            let axis_x = (raw_x - axis_y * raw_x.dot(axis_y)).try_normalize().unwrap_or_else(|| {
                let fallback = if axis_y.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
                fallback.cross(axis_y).normalize()
            });
            let axis_z = axis_x.cross(axis_y).normalize();
            (origin, axis_x, axis_y, axis_z)
        } else {
            (Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z)
        };

        let room = cap - self.particles.len();
        let target_len = self.particles.len() + total_req.min(room);
        if self.particles.capacity() < target_len {
            self.particles.reserve(target_len - self.particles.len());
        }

        let spawn_one = |rng: &mut u64, sub_age: f32| -> Option<LiveParticle> {
            let u = next_unit_f32(rng);
            let v = next_unit_f32(rng);
            let cos_theta = 1.0 - u * (1.0 - cos_spread);
            let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
            let phi = std::f32::consts::TAU * v;
            let local = Vec3::new(sin_theta * phi.cos(), cos_theta, sin_theta * phi.sin());
            let dir = axis_x * local.x + axis_y * local.y + axis_z * local.z;
            let life = life_lo + (life_hi - life_lo) * next_unit_f32(rng);
            let speed = speed_lo + (speed_hi - speed_lo) * next_unit_f32(rng);
            if !(life.is_finite() && life > 0.0 && sub_age.is_finite() && sub_age >= 0.0 && sub_age < life) {
                return None;
            }
            let vel0 = dir * speed;
            let pos = origin + vel0 * sub_age + gravity * (0.5 * sub_age * sub_age);
            let vel = vel0 + gravity * sub_age;
            if !(pos.is_finite() && vel.is_finite()) {
                return None;
            }
            Some(LiveParticle { pos: pos.to_array(), vel: vel.to_array(), age: sub_age, life, roll: 0.0 })
        };

        for _ in 0..burst_count {
            if self.particles.len() >= cap {
                break;
            }
            if let Some(p) = spawn_one(&mut self.rng_state, 0.0) {
                self.particles.push(p);
            }
        }
        for k in 0..rate_count {
            if self.particles.len() >= cap {
                break;
            }
            let sub_age = if rate > 0.0 { (((rate_count - 1 - k) as f64 + rem) / rate) as f32 } else { 0.0 };
            if let Some(p) = spawn_one(&mut self.rng_state, sub_age) {
                self.particles.push(p);
            }
        }
    }

    /// Write interpolated particle snapshots into `out`, stopping once `budget` runs out.
    /// Returns the number of snapshots appended.
    pub fn write_snapshots(&self, out: &mut Vec<ParticleSnapshot>, budget: usize) -> usize {
        let size_s = non_neg_or_zero(self.size_start);
        let size_e = non_neg_or_zero(self.size_end);
        let col_s = self.color_start.map(non_neg_or_zero);
        let col_e = self.color_end.map(non_neg_or_zero);
        let count = self.particles.len().min(budget);
        let start = out.len();
        for p in self.particles.iter().take(count) {
            if !(p.life.is_finite() && p.life > 0.0 && p.age.is_finite()) {
                continue;
            }
            let t = (p.age / p.life).clamp(0.0, 1.0);
            let size = size_s + (size_e - size_s) * t;
            if !(size.is_finite() && size > 0.0 && p.pos.iter().all(|v| v.is_finite())) {
                continue;
            }
            let color = std::array::from_fn(|c| col_s[c] + (col_e[c] - col_s[c]) * t);
            out.push(ParticleSnapshot { pos: p.pos, size, color, roll: finite_or_zero(p.roll) });
        }
        out.len() - start
    }
}

fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn non_neg_or_zero(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

fn positive_or_zero(v: f32) -> f32 {
    non_neg_or_zero(v)
}

fn ordered_pair(a: f32, b: f32) -> (f32, f32) {
    if a <= b { (a, b) } else { (b, a) }
}

/// SplitMix64 step (deterministic across native and wasm32).
fn next_u64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn next_unit_f32(state: &mut u64) -> f32 {
    ((next_u64(state) >> 40) as f32) * (1.0 / (1u32 << 24) as f32)
}

/// One interpolated live particle copied into [`Scene3DFrame::particle_pool`](crate::contract::Scene3DFrame::particle_pool).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ParticleSnapshot {
    /// World-space position (when `world_space`) or emitter-local position.
    pub pos: [f32; 3],
    /// Quad side length in world units.
    pub size: f32,
    /// Interpolated linear RGBA tint.
    pub color: [f32; 4],
    /// Roll angle in radians.
    pub roll: f32,
}

/// One visible particle emitter extracted into [`Scene3DFrame`](crate::contract::Scene3DFrame).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtractedEmitter {
    pub entity: Entity,
    /// Start index in `Scene3DFrame::particle_pool`.
    pub first: u32,
    pub count: u32,
    /// Standalone material handle id (`0` = built-in white unlit).
    pub material: u32,
    pub blend: BlendMode,
    pub billboard: BillboardMode,
    pub world: Mat4Cols,
    pub world_space: bool,
}

/// One enabled, visible decal extracted into [`Scene3DFrame`](crate::contract::Scene3DFrame).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtractedDecal {
    pub entity: Entity,
    /// Standalone material handle id (`0` = none / skipped).
    pub material: u32,
    pub layer: i32,
    pub normal_fade: f32,
    pub opacity: f32,
    pub world: Mat4Cols,
}

/// Per-instance vertex data for `particle.wgsl`, shader locations 2 to 4. 48 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct ParticleInstanceGpu {
    /// xyz: world position, w: quad side length.
    pub pos_size: [f32; 4],
    /// Interpolated linear RGBA tint.
    pub color: [f32; 4],
    /// x: roll radians, y: 0.0 spherical / 1.0 cylindrical Y, z,w: 0.0.
    pub rot_mode: [f32; 4],
}

/// One instanced particle draw run in [`PreparedView::particle_draws`](crate::contract::PreparedView::particle_draws).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PreparedParticleDraw {
    /// Standalone material key; `owner == 0` selects the built-in white unlit particle material.
    pub material: MaterialKey,
    pub blend: BlendMode,
    pub first_instance: u32,
    pub instance_count: u32,
    /// View-space depth used when interleaving transparent meshes and particles back-to-front.
    pub sort_depth: f32,
}

/// One draw item in the back-to-front transparent pass order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransparentDraw {
    /// Index into [`PreparedView::transparent_batches`](crate::contract::PreparedView::transparent_batches).
    Mesh(u32),
    /// Index into [`PreparedView::particle_draws`](crate::contract::PreparedView::particle_draws).
    Particle(u32),
}

/// Group 0, binding 0 uniform for `decal.wgsl`. 144 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct DecalPassGpu {
    pub inv_view_projection: Mat4Cols,
    pub view_projection: Mat4Cols,
    /// x: origin_x, y: origin_y, z: width, w: height.
    pub viewport: [f32; 4],
}

/// Per-instance vertex data for `decal.wgsl`, shader locations 1 to 9. 144 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct DecalInstanceGpu {
    pub model: Mat4Cols,
    pub inv_model: Mat4Cols,
    /// x: opacity, y: normal_fade, z: 0.0, w: 0.0.
    pub params: [f32; 4],
}

/// One instanced decal draw in [`PreparedView::decal_draws`](crate::contract::PreparedView::decal_draws).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreparedDecalDraw {
    pub material: MaterialKey,
    pub blend: BlendMode,
    pub mirrored: bool,
    pub first_instance: u32,
    pub instance_count: u32,
}

/// How viewmodel depth is resolved against world geometry.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ViewmodelDepth {
    /// Clear depth to `1.0` before drawing viewmodel meshes (default; zero world clipping).
    #[default]
    Clear,
    /// Keep world depth and compress viewmodel clip Z into `[0.0, max_depth]` via `set_viewport`.
    /// Preserves world depth in the depth attachment for post-processing effects. When
    /// [`ViewmodelSettings::apply_post_effects`] is `false` and post-processing is active, the
    /// viewmodel draws after post effects onto its own cleared depth target with full `[0.0, 1.0]`
    /// viewport depth instead.
    Compressed {
        /// Upper bound of the compressed viewport depth range, clamped to `[1e-4, 1.0]`.
        max_depth: f32,
    },
}

/// Settings for the first-person viewmodel / overlay layer ([`RenderLayer::VIEWMODEL`](crate::RenderLayer::VIEWMODEL)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewmodelSettings {
    /// Optional vertical FOV in radians (`(0, pi)`). `None` inherits the 3D camera's `fov_y`.
    pub fov_y: Option<f32>,
    /// Optional near plane (`> 0`). `None` inherits the camera's `near`.
    pub near: Option<f32>,
    /// Optional far plane (`> near` and finite). `None` inherits the camera's `far`.
    pub far: Option<f32>,
    /// How viewmodel depth separates from world geometry.
    pub depth: ViewmodelDepth,
    /// Whether viewmodel meshes receive world shadows. Default: `true`.
    pub receive_shadows: bool,
    /// `true` (default): drawn before post effects; `false`: drawn after post effects onto the swapchain.
    pub apply_post_effects: bool,
}

impl Default for ViewmodelSettings {
    fn default() -> Self {
        Self { fov_y: None, near: None, far: None, depth: ViewmodelDepth::Clear, receive_shadows: true, apply_post_effects: true }
    }
}

/// Viewmodel layer draws prepared for one view, referencing [`PreparedView::instances`](crate::contract::PreparedView::instances)
/// and [`PreparedView::particle_instances`](crate::contract::PreparedView::particle_instances).
#[derive(Clone, Debug, Default)]
pub struct PreparedViewmodel {
    /// `Some` when FOV or near/far differs from the main camera; `None` reuses `PreparedView::uniform`.
    pub uniform: Option<ViewGpu>,
    /// Opaque and alpha-masked viewmodel batches, in state-sorted draw order.
    pub opaque_batches: Vec<Batch>,
    /// Alpha and additive viewmodel mesh batches, sorted back-to-front by view depth.
    pub transparent_batches: Vec<Batch>,
    /// Instanced particle draw runs for viewmodel emitters.
    pub particle_draws: Vec<PreparedParticleDraw>,
    /// Interleaved back-to-front order of `transparent_batches` and `particle_draws`.
    pub transparent_order: Vec<TransparentDraw>,
}
