//! The [`Particles2D`] resource storing live structure-of-arrays emitter pools.

use std::collections::HashMap;

use efeengine_core::glam::Affine2;
use efeengine_core::hecs::{Entity, World};
use efeengine_core::prelude::{GlobalTransform, Transform, Visibility};
use efeengine_core::render::{Blend, Quad2D, QuadStyle, Quads2D, RenderFrame};

use crate::component::{DEFAULT_MAX_PARTICLES, MAX_PARTICLES_PER_EMITTER, MAX_PARTICLES_TOTAL, PARTICLE_QUAD_RANK, ParticleEmitter2D};
use crate::sim::{CullBounds, EmitterPool, emit_emitter_quads, step_emitter};

struct EmitterStepEntry {
    entity: Entity,
    requested_cap: usize,
}

/// Per-emitter cap before the global limit (`0` means [`DEFAULT_MAX_PARTICLES`]).
pub(crate) fn requested_cap(max_particles: u32) -> usize {
    let raw = if max_particles == 0 { DEFAULT_MAX_PARTICLES } else { max_particles };
    (raw as usize).min(MAX_PARTICLES_PER_EMITTER)
}

/// Highest per-emitter cap with which all emitters together stay within `total`. Emitters that
/// ask for less keep everything, so many or huge emitters of a mod only limit each other.
fn fair_cap(entries: &[EmitterStepEntry], total: usize) -> usize {
    let used = |cap: usize| entries.iter().fold(0usize, |sum, e| sum.saturating_add(e.requested_cap.min(cap)));
    let (mut lo, mut hi) = (0, MAX_PARTICLES_PER_EMITTER);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if used(mid) <= total { lo = mid } else { hi = mid - 1 }
    }
    lo
}

fn world_affine(g: Option<&GlobalTransform>, t: Option<&Transform>) -> Affine2 {
    match (g, t) {
        (Some(g), _) => g.affine(),
        (None, Some(t)) => t.affine(),
        (None, None) => Affine2::IDENTITY,
    }
}

/// Resource storing all live 2D particle pools keyed by emitter entity.
///
/// Pools are created lazily when an emitter is burst or stepped, and dropped on the next
/// [`step_all`](Self::step_all) once their entity is despawned or loses its [`ParticleEmitter2D`]
/// component.
#[derive(Default)]
pub struct Particles2D {
    pub(crate) pools: HashMap<Entity, EmitterPool>,
    step_scratch: Vec<EmitterStepEntry>,
    cameras_scratch: Vec<CullBounds>,
    quad_scratch: Vec<Quad2D>,
    seen_stamp: u64,
}

impl Particles2D {
    /// Creates an empty 2D particle store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues `count` particles to spawn for `entity` on the next simulation step (clamped to
    /// [`MAX_PARTICLES_PER_EMITTER`]). Creates a pool lazily with `seed = 0` if none exists yet;
    /// if the entity has no [`ParticleEmitter2D`] component, the next step drops it.
    pub fn burst(&mut self, entity: Entity, count: u32) {
        let stamp = self.seen_stamp;
        let pool = self.pools.entry(entity).or_insert_with(|| EmitterPool::new(0, stamp));
        pool.clock.queue_burst(count, MAX_PARTICLES_PER_EMITTER);
    }

    /// Removes all live particles, pending bursts and the rate remainder of `entity`. Its random
    /// numbers start again from [`ParticleEmitter2D::seed`].
    pub fn clear(&mut self, entity: Entity) {
        if let Some(pool) = self.pools.get_mut(&entity) {
            pool.clear();
        }
    }

    /// Number of currently live particles belonging to `entity`.
    pub fn count(&self, entity: Entity) -> usize {
        self.pools.get(&entity).map_or(0, EmitterPool::len)
    }

    /// Total number of live particles across all tracked emitters.
    pub fn total_live(&self) -> usize {
        self.pools.values().map(EmitterPool::len).sum()
    }

    /// Number of emitter pools currently allocated.
    pub fn pool_count(&self) -> usize {
        self.pools.len()
    }

    /// Steps every [`ParticleEmitter2D`] in `world` by `dt` seconds, enforcing per-emitter and
    /// global caps and freeing pools for removed entities or components.
    pub fn step_all(&mut self, world: &World, dt: f32) {
        self.seen_stamp = self.seen_stamp.wrapping_add(1);
        let stamp = self.seen_stamp;
        self.step_scratch.clear();

        for (entity, emitter) in &mut world.query::<(Entity, &ParticleEmitter2D)>() {
            let cap = requested_cap(emitter.max_particles);
            self.step_scratch.push(EmitterStepEntry { entity, requested_cap: cap });
        }

        let fair = fair_cap(&self.step_scratch, MAX_PARTICLES_TOTAL);

        // Deterministic stepping and cap order across archetypes.
        self.step_scratch.sort_by_key(|entry| entry.entity.id());

        for entry in &self.step_scratch {
            let mut q = world.query_one::<(&ParticleEmitter2D, Option<&GlobalTransform>, Option<&Transform>)>(entry.entity);
            let Some((emitter, g, t)) = q.get().ok().map(|(e, g, t)| (*e, g.copied(), t.copied())) else {
                continue;
            };
            drop(q);
            let cap = entry.requested_cap.min(fair);
            let affine = world_affine(g.as_ref(), t.as_ref());
            let pool = self.pools.entry(entry.entity).or_insert_with(|| EmitterPool::new(emitter.seed, stamp));
            pool.last_seen = stamp;
            step_emitter(pool, &emitter, affine, dt, cap);
        }

        self.pools.retain(|_, pool| pool.last_seen == stamp);
    }

    /// Collects active 2D cameras from `frame` (main window and secondary windows) for culling.
    pub fn fill_cameras(&mut self, frame: &RenderFrame) {
        fill_cameras_into(frame, &mut self.cameras_scratch);
    }

    /// Returns `true` if at least one active 2D camera was collected by [`fill_cameras`](Self::fill_cameras).
    pub fn has_cameras(&self) -> bool {
        !self.cameras_scratch.is_empty()
    }

    /// Pushes all visible, camera-culled particle quads into `quads` (one push per emitter, rank
    /// [`PARTICLE_QUAD_RANK`]). Does nothing when [`has_cameras`](Self::has_cameras) is `false`.
    pub fn extract_into(&mut self, world: &World, quads: &mut Quads2D) {
        extract_pools_with_scratch(&self.pools, world, &self.cameras_scratch, &mut self.quad_scratch, quads);
    }

    pub(crate) fn extract_with_scratch(&self, world: &World, cameras: &[CullBounds], quad_scratch: &mut Vec<Quad2D>, quads: &mut Quads2D) {
        extract_pools_with_scratch(&self.pools, world, cameras, quad_scratch, quads);
    }
}

fn extract_pools_with_scratch(
    pools: &HashMap<Entity, EmitterPool>,
    world: &World,
    cameras: &[CullBounds],
    quad_scratch: &mut Vec<Quad2D>,
    quads: &mut Quads2D,
) {
    if cameras.is_empty() {
        return;
    }
    for (entity, emitter, g, t, vis) in
        &mut world.query::<(Entity, &ParticleEmitter2D, Option<&GlobalTransform>, Option<&Transform>, Option<&Visibility>)>()
    {
        if vis.is_some_and(|v| v.visible == 0) {
            continue;
        }
        let Some(pool) = pools.get(&entity) else { continue };
        if pool.len() == 0 {
            continue;
        }
        let affine = world_affine(g, t);
        quad_scratch.clear();
        emit_emitter_quads(pool, emitter, affine, cameras, quad_scratch);
        if !quad_scratch.is_empty() {
            let style = QuadStyle {
                layer: emitter.layer,
                rank: PARTICLE_QUAD_RANK,
                texture: emitter.texture,
                blend: if emitter.additive != 0 { Blend::Add } else { Blend::Alpha },
                filter: None,
            };
            quads.push(entity, style, quad_scratch.drain(..));
        }
    }
}

pub(crate) fn fill_cameras_into(frame: &RenderFrame, out: &mut Vec<CullBounds>) {
    out.clear();
    if let Some(cam) = frame.d2.camera.as_ref().and_then(CullBounds::from_camera) {
        out.push(cam);
    }
    for w in &frame.windows {
        if let Some(cam) = w.d2.camera.as_ref().and_then(CullBounds::from_camera) {
            out.push(cam);
        }
    }
}
