//! Preparation of projected box decals, CPU particle draw runs, and back-to-front transparent
//! interleaving. All scratch vectors are retained on [`PrepareScratch`](super::PrepareScratch)
//! so warm frames make zero heap allocations.

use efeengine_core::glam::{Mat3, Mat4, Vec3};
use efeengine_core::hecs::Entity;

use super::cull::{Frustum, world_bounds};
use crate::contract::{
    BillboardMode, BlendMode, DecalInstanceGpu, DecalPassGpu, MaterialKey, ParticleInstanceGpu, PreparedDecalDraw, PreparedParticleDraw,
    Render3DStats, Scene3DFrame, Sphere, TransparentDraw,
};

/// Same singularity threshold as `prepare::batches::normal_matrix`.
const SINGULAR: f32 = 1e-6;
/// Bounding radius of the unit decal cube `[-0.5, 0.5]^3`.
const UNIT_BOX_RADIUS: f32 = 0.866_025_4;

/// Metadata for one `BlendMode::Alpha` emitter awaiting global per-view sorting.
struct AlphaEmitterMeta {
    material: MaterialKey,
    world_space: bool,
    world_xform: Mat4,
    mode_f: f32,
    slice_start: usize,
    slice_len: usize,
}

/// Reusable scratch buffers for particle sorting and interleaving.
#[derive(Default)]
pub(super) struct EffectsScratch {
    pub(super) transparent_depths: Vec<f32>,
    pub(super) vm_transparent_depths: Vec<f32>,
    /// `(view_depth, emitter_index, particle_index)` for global alpha sorting across a view.
    alpha_particles: Vec<(f32, u32, u32)>,
    /// Resolved metadata for each alpha emitter indexed by `emitter_index`.
    alpha_emitters: Vec<AlphaEmitterMeta>,
    /// Scratch indices into `particle_draws` sorted by descending `sort_depth`.
    particle_order: Vec<u32>,
}

impl std::fmt::Debug for EffectsScratch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectsScratch")
            .field("transparent_depths", &self.transparent_depths.len())
            .field("vm_transparent_depths", &self.vm_transparent_depths.len())
            .field("alpha_particles", &self.alpha_particles.len())
            .field("alpha_emitters", &self.alpha_emitters.len())
            .field("particle_order", &self.particle_order.len())
            .finish()
    }
}

fn has_entity(list: &[Entity], entity: Entity) -> bool {
    list.binary_search_by_key(&entity.id(), |e| e.id()).is_ok_and(|at| list[at] == entity)
}

/// Cull, invert, and batch extracted decals in `(layer, entity_id)` order.
pub(super) fn prepare_decals(
    frustum: &Frustum,
    view_projection: Mat4,
    viewport: (u32, u32),
    scene: &Scene3DFrame,
    out_instances: &mut Vec<DecalInstanceGpu>,
    out_draws: &mut Vec<PreparedDecalDraw>,
    stats: &mut Render3DStats,
) -> Option<DecalPassGpu> {
    out_instances.clear();
    out_draws.clear();
    if scene.decals.is_empty() {
        return None;
    }
    let unit_sphere = Sphere { center: [0.0; 3], radius: UNIT_BOX_RADIUS };
    for decal in &scene.decals {
        let opacity = if decal.opacity.is_finite() { decal.opacity.clamp(0.0, 1.0) } else { 0.0 };
        if decal.material == 0 || opacity <= 0.0 {
            continue;
        }
        let Some(published) = scene.assets.materials.get(&decal.material) else {
            stats.missing_assets += 1;
            continue;
        };
        let model = Mat4::from_cols_array_2d(&decal.world);
        let linear = Mat3::from_mat4(model);
        let det = linear.determinant();
        let size = linear.x_axis.length() * linear.y_axis.length() * linear.z_axis.length();
        if !(model.is_finite() && det.is_normal() && det.abs() > size * SINGULAR) {
            stats.degenerate_parts += 1;
            continue;
        }
        let inv = model.inverse();
        if !inv.is_finite() {
            stats.degenerate_parts += 1;
            continue;
        }
        let (center, radius) = world_bounds(&model, &linear, unit_sphere);
        if !frustum.intersects(center, radius) {
            stats.culled_parts += 1;
            continue;
        }
        let normal_fade = if decal.normal_fade.is_finite() { decal.normal_fade.clamp(0.0, 1.0) } else { 0.0 };
        let blend = match published.material.blend {
            BlendMode::Additive => BlendMode::Additive,
            BlendMode::Opaque | BlendMode::Alpha => BlendMode::Alpha,
        };
        let mirrored = det < 0.0;
        let material = MaterialKey { owner: decal.material, revision: published.revision, material: 0, standalone: true };
        let first_instance = out_instances.len() as u32;
        out_instances.push(DecalInstanceGpu {
            model: model.to_cols_array_2d(),
            inv_model: inv.to_cols_array_2d(),
            params: [opacity, normal_fade, 0.0, 0.0],
        });
        let same = out_draws.last().is_some_and(|d| d.material == material && d.blend == blend && d.mirrored == mirrored);
        match out_draws.last_mut() {
            Some(prev) if same => prev.instance_count += 1,
            _ => out_draws.push(PreparedDecalDraw { material, blend, mirrored, first_instance, instance_count: 1 }),
        }
    }
    if out_draws.is_empty() {
        return None;
    }
    let vp_det = view_projection.determinant();
    if !(view_projection.is_finite() && vp_det.is_normal()) {
        out_instances.clear();
        out_draws.clear();
        return None;
    }
    let inv_vp = view_projection.inverse();
    if !inv_vp.is_finite() {
        out_instances.clear();
        out_draws.clear();
        return None;
    }
    Some(DecalPassGpu {
        inv_view_projection: inv_vp.to_cols_array_2d(),
        view_projection: view_projection.to_cols_array_2d(),
        viewport: [0.0, 0.0, viewport.0 as f32, viewport.1 as f32],
    })
}

/// Build GPU particle instances and draw runs for one layer (sorting alpha particles globally
/// across all emitters of the view and splitting runs on material changes or transparent mesh
/// depths; additive and opaque emitters skip per-particle sorting).
///
/// Appends into `out_instances` (caller clears once per frame) and replaces `out_draws`.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_particles(
    view: &Mat4,
    scene: &Scene3DFrame,
    scratch: &mut EffectsScratch,
    layer_viewmodel: bool,
    remaining: &mut usize,
    out_instances: &mut Vec<ParticleInstanceGpu>,
    out_draws: &mut Vec<PreparedParticleDraw>,
    stats: &mut Render3DStats,
) {
    out_draws.clear();
    scratch.alpha_particles.clear();
    scratch.alpha_emitters.clear();
    if scene.particle_emitters.is_empty() || scene.particle_pool.is_empty() || *remaining == 0 {
        return;
    }
    if layer_viewmodel && scene.viewmodels.is_empty() {
        return;
    }
    let mesh_depths = if layer_viewmodel { &scratch.vm_transparent_depths } else { &scratch.transparent_depths };
    for emitter in &scene.particle_emitters {
        if *remaining == 0 || emitter.count == 0 {
            continue;
        }
        if !scene.viewmodels.is_empty() && has_entity(&scene.viewmodels, emitter.entity) != layer_viewmodel {
            continue;
        }
        let material = if emitter.material == 0 {
            MaterialKey::default()
        } else {
            let Some(published) = scene.assets.materials.get(&emitter.material) else {
                stats.missing_assets += 1;
                continue;
            };
            MaterialKey { owner: emitter.material, revision: published.revision, material: 0, standalone: true }
        };
        let start = emitter.first as usize;
        let end = start.saturating_add(emitter.count as usize).min(scene.particle_pool.len());
        let Some(slice) = scene.particle_pool.get(start..end) else { continue };
        let take = slice.len().min(*remaining);
        let slice = &slice[..take];
        if slice.is_empty() {
            continue;
        }
        let world_xform = if emitter.world_space {
            Mat4::IDENTITY
        } else {
            let m = Mat4::from_cols_array_2d(&emitter.world);
            if !m.is_finite() {
                stats.degenerate_parts += 1;
                continue;
            }
            m
        };
        let mode_f = match emitter.billboard {
            BillboardMode::Spherical => 0.0,
            BillboardMode::CylindricalY => 1.0,
        };
        let to_world = |p: [f32; 3]| -> Vec3 {
            let v = Vec3::from_array(p);
            if emitter.world_space { v } else { world_xform.transform_point3(v) }
        };
        let view_depth = |w: Vec3| -> f32 {
            let d = -view.transform_point3(w).z;
            if d.is_finite() { d } else { 0.0 }
        };

        if emitter.blend == BlendMode::Alpha {
            let em_idx = scratch.alpha_emitters.len() as u32;
            let mut accepted = 0usize;
            for (idx, snap) in slice.iter().enumerate() {
                if *remaining == 0 {
                    break;
                }
                let w = to_world(snap.pos);
                if w.is_finite() {
                    scratch.alpha_particles.push((view_depth(w), em_idx, idx as u32));
                    accepted += 1;
                    *remaining -= 1;
                }
            }
            if accepted > 0 {
                scratch.alpha_emitters.push(AlphaEmitterMeta {
                    material,
                    world_space: emitter.world_space,
                    world_xform,
                    mode_f,
                    slice_start: start,
                    slice_len: slice.len(),
                });
            }
        } else {
            // Additive/opaque emitters skip per-particle depth sorting.
            let base = out_instances.len() as u32;
            let mut sum_depth = 0.0f64;
            let mut pushed = 0usize;
            for snap in slice {
                let w = to_world(snap.pos);
                if !w.is_finite() {
                    continue;
                }
                sum_depth += f64::from(view_depth(w));
                out_instances.push(ParticleInstanceGpu {
                    pos_size: [w.x, w.y, w.z, snap.size],
                    color: snap.color,
                    rot_mode: [snap.roll, mode_f, 0.0, 0.0],
                });
                pushed += 1;
            }
            if pushed == 0 {
                continue;
            }
            *remaining -= pushed;
            out_draws.push(PreparedParticleDraw {
                material,
                blend: emitter.blend,
                first_instance: base,
                instance_count: pushed as u32,
                sort_depth: (sum_depth / pushed as f64) as f32,
            });
        }
    }

    if !scratch.alpha_particles.is_empty() {
        scratch.alpha_particles.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
        let mut mesh_cursor = 0usize;
        let mut active_run: Option<(MaterialKey, usize)> = None;
        for &(depth, em_idx, p_idx) in &scratch.alpha_particles {
            while mesh_cursor < mesh_depths.len() && depth <= mesh_depths[mesh_cursor] {
                mesh_cursor += 1;
            }
            let meta = &scratch.alpha_emitters[em_idx as usize];
            debug_assert!((p_idx as usize) < meta.slice_len);
            let snap = scene.particle_pool[meta.slice_start + p_idx as usize];
            let v = Vec3::from_array(snap.pos);
            let w = if meta.world_space { v } else { meta.world_xform.transform_point3(v) };
            let first_instance = out_instances.len() as u32;
            out_instances.push(ParticleInstanceGpu {
                pos_size: [w.x, w.y, w.z, snap.size],
                color: snap.color,
                rot_mode: [snap.roll, meta.mode_f, 0.0, 0.0],
            });
            if active_run == Some((meta.material, mesh_cursor))
                && let Some(prev) = out_draws.last_mut()
            {
                prev.instance_count += 1;
            } else {
                out_draws.push(PreparedParticleDraw {
                    material: meta.material,
                    blend: BlendMode::Alpha,
                    first_instance,
                    instance_count: 1,
                    sort_depth: depth,
                });
                active_run = Some((meta.material, mesh_cursor));
            }
        }
    }
}

/// Merge transparent mesh batches and non-opaque particle draw runs in descending view-depth order.
/// Ties place meshes before particles and preserve original order within each list.
pub(super) fn interleave_transparents(
    scratch: &mut EffectsScratch,
    layer_viewmodel: bool,
    particle_draws: &[PreparedParticleDraw],
    out_order: &mut Vec<TransparentDraw>,
) {
    out_order.clear();
    let mesh_depths = if layer_viewmodel { &scratch.vm_transparent_depths } else { &scratch.transparent_depths };
    let m_len = mesh_depths.len();
    scratch.particle_order.clear();
    for (i, draw) in particle_draws.iter().enumerate() {
        if draw.blend != BlendMode::Opaque {
            scratch.particle_order.push(i as u32);
        }
    }
    let p_len = scratch.particle_order.len();
    if m_len == 0 && p_len == 0 {
        return;
    }
    if p_len == 0 {
        out_order.extend((0..m_len as u32).map(TransparentDraw::Mesh));
        return;
    }
    scratch.particle_order.sort_unstable_by(|&a, &b| {
        particle_draws[b as usize].sort_depth.total_cmp(&particle_draws[a as usize].sort_depth).then_with(|| a.cmp(&b))
    });
    if m_len == 0 {
        out_order.extend(scratch.particle_order.iter().copied().map(TransparentDraw::Particle));
        return;
    }
    let (mut mi, mut pi) = (0usize, 0usize);
    while mi < m_len && pi < p_len {
        let p_idx = scratch.particle_order[pi];
        let md = mesh_depths[mi];
        let pd = particle_draws[p_idx as usize].sort_depth;
        if md.total_cmp(&pd).is_ge() {
            out_order.push(TransparentDraw::Mesh(mi as u32));
            mi += 1;
        } else {
            out_order.push(TransparentDraw::Particle(p_idx));
            pi += 1;
        }
    }
    out_order.extend((mi..m_len).map(|i| TransparentDraw::Mesh(i as u32)));
    out_order.extend(scratch.particle_order[pi..].iter().copied().map(TransparentDraw::Particle));
}
