//! One view: resolve assets, expand model parts into instances, cull, sort, batch and pick
//! lights. CPU only, deterministic, and free of heap allocation once the scratch is warm.

mod batches;
mod cull;
mod effects;
#[cfg(feature = "pbr")]
pub mod ibl;
mod lights;
mod pose;
#[cfg(feature = "shadows")]
mod shadow;

use efeengine_core::glam::Mat4;
#[cfg(feature = "shadows")]
use efeengine_core::glam::Vec3;
#[cfg(feature = "shadows")]
use efeengine_core::hecs::Entity;
use efeengine_core::prelude::global_warn;
use efeengine_core::render::{CameraView, MeshInstance};

#[cfg(feature = "shadows")]
use crate::components::ShadowConfig;
#[cfg(feature = "sky")]
use crate::contract::Sky;
use crate::contract::{
    Batch, DecalInstanceGpu, InstanceGpu, MAX_LIGHTS, ParticleInstanceGpu, PrepareError, PreparedDecalDraw, PreparedParticleDraw,
    PreparedView, Render3DStats, Scene3DFrame, TransparentDraw, ViewGpu,
};
#[cfg(feature = "shadows")]
use crate::contract::{LightKind, MAX_CASCADES, MAX_SHADOW_POINT_LIGHTS, NO_LIGHT, PreparedShadow, ShadowGpu};

pub use cull::Frustum;
pub(crate) use pose::evaluate_node_globals;
pub use pose::{PoseBuilder, clip_time};

/// Buffers and warn-once latches kept between frames.
#[derive(Debug)]
pub struct PrepareScratch {
    /// The largest shadow map the device can make.
    pub(crate) max_shadow_map: u32,
    shadow_batches: Vec<Batch>,
    records: batches::Records,
    lights: lights::Ranked,
    instances: Vec<InstanceGpu>,
    batches: Vec<Batch>,
    transparent_batches: Vec<Batch>,
    particle_instances: Vec<ParticleInstanceGpu>,
    particle_draws: Vec<PreparedParticleDraw>,
    transparent_order: Vec<TransparentDraw>,
    decal_instances: Vec<DecalInstanceGpu>,
    decal_draws: Vec<PreparedDecalDraw>,
    effects: effects::EffectsScratch,
    warned_lights: bool,
    warned_degenerate: bool,
    #[cfg(not(feature = "skinning"))]
    warned_skinning: bool,
}

impl Default for PrepareScratch {
    fn default() -> Self {
        Self {
            max_shadow_map: u32::MAX,
            shadow_batches: Vec::new(),
            records: Default::default(),
            lights: Default::default(),
            instances: Vec::new(),
            batches: Vec::new(),
            transparent_batches: Vec::new(),
            particle_instances: Vec::new(),
            particle_draws: Vec::new(),
            transparent_order: Vec::new(),
            decal_instances: Vec::new(),
            decal_draws: Vec::new(),
            effects: Default::default(),
            warned_lights: false,
            warned_degenerate: false,
            #[cfg(not(feature = "skinning"))]
            warned_skinning: false,
        }
    }
}

impl PrepareScratch {
    /// Instances the next view can hold without allocating, 0 if a view's buffers were not
    /// given back.
    #[doc(hidden)]
    pub fn instance_capacity(&self) -> usize {
        self.instances.capacity()
    }

    /// Cap the shadow atlas dimension seen by [`prepare_view`].
    #[doc(hidden)]
    pub fn set_max_shadow_map(&mut self, max: u32) {
        self.max_shadow_map = max;
    }

    /// Give the buffers of a drawn view back, so that the next [`prepare_view`] does not
    /// allocate. Without this it still works, with two allocations per view.
    pub fn recycle(&mut self, view: PreparedView) {
        if view.instances.capacity() > self.instances.capacity() {
            self.instances = view.instances;
        }
        if view.batches.capacity() > self.batches.capacity() {
            self.batches = view.batches;
        }
        if view.transparent_batches.capacity() > self.transparent_batches.capacity() {
            self.transparent_batches = view.transparent_batches;
        }
        if view.particle_instances.capacity() > self.particle_instances.capacity() {
            self.particle_instances = view.particle_instances;
        }
        if view.particle_draws.capacity() > self.particle_draws.capacity() {
            self.particle_draws = view.particle_draws;
        }
        if view.transparent_order.capacity() > self.transparent_order.capacity() {
            self.transparent_order = view.transparent_order;
        }
        if view.decal_instances.capacity() > self.decal_instances.capacity() {
            self.decal_instances = view.decal_instances;
        }
        if view.decal_draws.capacity() > self.decal_draws.capacity() {
            self.decal_draws = view.decal_draws;
        }
        if let Some(shadow) = view.shadow
            && shadow.batches.capacity() > self.shadow_batches.capacity()
        {
            self.shadow_batches = shadow.batches;
        }
    }
}

/// Turn one window's camera and meshes into draws. Deterministic: batches are ordered by
/// pipeline, material, geometry, and instances within one by entity id and part index, whatever
/// the order of `meshes`.
pub fn prepare_view(
    camera: &CameraView,
    meshes: &[MeshInstance],
    scene: &Scene3DFrame,
    scratch: &mut PrepareScratch,
) -> Result<PreparedView, PrepareError> {
    let mut stats = Render3DStats::default();
    let frustum = Frustum::new(Mat4::from_cols_array_2d(&camera.view_projection));

    let view = Mat4::from_cols_array_2d(&camera.view);
    let eye = view.inverse().w_axis.truncate();
    let mut uniform = ViewGpu {
        view_projection: camera.view_projection,
        view: camera.view,
        eye_exposure: eye.extend(scene.settings.exposure).to_array(),
        ambient: [scene.settings.ambient[0], scene.settings.ambient[1], scene.settings.ambient[2], 0.0],
        sky: sky_ambient(scene),
        ..ViewGpu::default()
    };
    let (selected, dropped) = scratch.lights.select(&scene.lights, eye, &mut uniform.lights);
    uniform.counts[0] = selected;
    stats.selected_lights = selected;
    stats.dropped_lights = dropped;

    #[cfg(feature = "shadows")]
    let fits = fit_shadows(camera, scene, &scratch.lights, selected, scratch.max_shadow_map);
    #[cfg(feature = "shadows")]
    let mut dir_fits = fits.dir_fits;
    #[cfg(feature = "shadows")]
    scratch.records.collect(
        &frustum,
        &view,
        eye,
        &mut dir_fits[..fits.dir_count],
        &fits.point_fits[..fits.point_count],
        meshes,
        scene,
        &mut stats,
    );
    #[cfg(not(feature = "shadows"))]
    scratch.records.collect(&frustum, &view, eye, meshes, scene, &mut stats);

    let mesh_bytes = scratch.records.len() as u64 * size_of::<InstanceGpu>() as u64;
    let particle_bytes = scene.particle_pool.len() as u64 * size_of::<ParticleInstanceGpu>() as u64;
    let decal_bytes = scene.decals.len() as u64 * size_of::<DecalInstanceGpu>() as u64;
    let needed = mesh_bytes.saturating_add(particle_bytes).saturating_add(decal_bytes);
    let limit = scene.settings.max_instance_bytes;
    if needed > limit {
        return Err(PrepareError::InstanceBudget { needed, limit });
    }

    let mut instances = std::mem::take(&mut scratch.instances);
    let mut draws = std::mem::take(&mut scratch.batches);
    let mut transparent_batches = std::mem::take(&mut scratch.transparent_batches);
    let mut casters = std::mem::take(&mut scratch.shadow_batches);
    let has_particles = !scene.particle_emitters.is_empty() && !scene.particle_pool.is_empty();
    #[cfg(feature = "shadows")]
    let shadow = {
        let active_dir = if fits.dir_count > 0 && scratch.records.has_dir_casters(fits.dir_count) { fits.dir_count } else { 0 };
        let mut point_mask = [false; MAX_SHADOW_POINT_LIGHTS];
        let mut active_points = 0usize;
        for (p, slot) in point_mask.iter_mut().enumerate().take(fits.point_count) {
            if scratch.records.has_point_casters(p) {
                *slot = true;
                active_points += 1;
            }
        }
        let mut cascade_ranges = [(0, 0); MAX_CASCADES];
        let mut point_ranges = [(0, 0); MAX_SHADOW_POINT_LIGHTS * 6];
        scratch.records.batch(
            &mut instances,
            &mut draws,
            &mut transparent_batches,
            &mut scratch.effects.transparent_depths,
            has_particles,
            &mut casters,
            active_dir,
            &point_mask,
            &mut cascade_ranges,
            &mut point_ranges,
        );
        if active_dir > 0 || active_points > 0 {
            let mut prepared = PreparedShadow {
                uniform: ShadowGpu {
                    counts: [
                        if active_dir > 0 { fits.dir_slot } else { NO_LIGHT },
                        active_dir as u32,
                        active_points as u32,
                        u32::from(active_dir > 0 && fits.dir_resolved.pcf_radius > 0.0),
                    ],
                    ..ShadowGpu::default()
                },
                map_size: if active_dir > 0 { dir_fits[0].map_size } else { 0 },
                cascade_count: active_dir as u32,
                point_map_size: if active_points > 0 { fits.point_tile } else { 0 },
                point_count: active_points as u32,
                caster_matrices: [[[0.0; 4]; 4]; crate::contract::MAX_CASTER_SLOTS],
                cascade_ranges,
                point_ranges,
                batches: casters,
            };
            if active_dir > 0 {
                let (cols, rows) = shadow::dir_atlas_grid(active_dir as u32);
                let tile = dir_fits[0].map_size;
                let atlas = (cols * tile, rows * tile);
                let (u_scale, v_scale) = (1.0 / cols as f32, 1.0 / rows as f32);
                for (c, fit) in dir_fits[..active_dir].iter().enumerate() {
                    let (col, row) = (c as u32 % cols, c as u32 / cols);
                    let rect = [col as f32 * u_scale, row as f32 * v_scale, u_scale, v_scale];
                    let gpu = fit.cascade_gpu(&fits.dir_resolved, rect, atlas);
                    prepared.caster_matrices[c] = gpu.light_view_projection;
                    prepared.uniform.cascades[c] = gpu;
                }
            }
            if active_points > 0 {
                let atlas = (6 * fits.point_tile, active_points as u32 * fits.point_tile);
                let mut row = 0usize;
                for (p, &keep) in point_mask.iter().enumerate() {
                    if !keep {
                        continue;
                    }
                    let pf = fits.point_fits[p];
                    prepared.uniform.points[row] = pf.gpu(row as u32, atlas, active_points as u32);
                    for f in 0..6 {
                        prepared.caster_matrices[MAX_CASCADES + row * 6 + f] = pf.face_vp(f).to_cols_array_2d();
                    }
                    row += 1;
                }
            }
            stats.shadow_instances = prepared.batches.iter().map(|b| b.instance_count).sum();
            stats.shadow_draw_calls = prepared.batches.len() as u32;
            Some(prepared)
        } else {
            scratch.shadow_batches = casters;
            None
        }
    };
    #[cfg(not(feature = "shadows"))]
    let shadow = {
        scratch.records.batch(
            &mut instances,
            &mut draws,
            &mut transparent_batches,
            &mut scratch.effects.transparent_depths,
            has_particles,
            &mut casters,
        );
        scratch.shadow_batches = casters;
        None
    };

    let mut particle_instances = std::mem::take(&mut scratch.particle_instances);
    let mut particle_draws = std::mem::take(&mut scratch.particle_draws);
    let mut transparent_order = std::mem::take(&mut scratch.transparent_order);
    let mut decal_instances = std::mem::take(&mut scratch.decal_instances);
    let mut decal_draws = std::mem::take(&mut scratch.decal_draws);
    effects::prepare_particles(&view, scene, &mut scratch.effects, &mut particle_instances, &mut particle_draws, &mut stats);
    effects::interleave_transparents(&mut scratch.effects, &particle_draws, &mut transparent_order);
    let decal_pass = effects::prepare_decals(
        &frustum,
        Mat4::from_cols_array_2d(&camera.view_projection),
        camera.viewport,
        scene,
        &mut decal_instances,
        &mut decal_draws,
        &mut stats,
    );

    stats.instances = (instances.len() - stats.shadow_instances as usize + particle_instances.len()) as u32;
    stats.draw_calls = (draws.len() + transparent_batches.len() + particle_draws.len() + decal_draws.len()) as u32;

    if dropped > 0 && !scratch.warned_lights {
        scratch.warned_lights = true;
        global_warn(&format!("3D: {dropped} light(s) over the limit of {MAX_LIGHTS} are not drawn"));
    }
    if stats.degenerate_parts > 0 && !scratch.warned_degenerate {
        scratch.warned_degenerate = true;
        global_warn(&format!("3D: {} mesh part(s) with a flattened or non-finite transform are not drawn", stats.degenerate_parts));
    }
    #[cfg(not(feature = "skinning"))]
    if scratch.records.skipped_skinned > 0 && !scratch.warned_skinning {
        scratch.warned_skinning = true;
        global_warn(&format!("3D: {} skinned mesh part(s) skipped (the `skinning` feature is disabled)", scratch.records.skipped_skinned));
    }

    Ok(PreparedView {
        uniform,
        instances,
        batches: draws,
        transparent_batches,
        particle_instances,
        particle_draws,
        transparent_order,
        decal_instances,
        decal_draws,
        decal_pass,
        stats,
        shadow,
    })
}

#[cfg(feature = "shadows")]
fn shadow_config(scene: &Scene3DFrame, entity: Entity) -> Option<&ShadowConfig> {
    let at = scene.shadow_configs.binary_search_by_key(&entity.id(), |(e, _)| e.id()).ok()?;
    (scene.shadow_configs[at].0 == entity).then_some(&scene.shadow_configs[at].1)
}

#[cfg(feature = "shadows")]
fn has_point_shadow(scene: &Scene3DFrame, entity: Entity) -> bool {
    scene.point_shadow_lights.binary_search_by_key(&entity.id(), |e| e.id()).is_ok_and(|at| scene.point_shadow_lights[at] == entity)
}

#[cfg(feature = "shadows")]
struct ShadowFits {
    dir_slot: u32,
    dir_resolved: shadow::ResolvedShadow,
    dir_fits: [shadow::Fit; MAX_CASCADES],
    dir_count: usize,
    point_fits: [shadow::PointFit; MAX_SHADOW_POINT_LIGHTS],
    point_count: usize,
    point_tile: u32,
}

/// Fit directional cascades and select up to `max_point_lights` point shadow lights from the
/// ranked view lights.
#[cfg(feature = "shadows")]
fn fit_shadows(camera: &CameraView, scene: &Scene3DFrame, ranked: &lights::Ranked, selected: u32, max_shadow_map: u32) -> ShadowFits {
    let mut out = ShadowFits {
        dir_slot: NO_LIGHT,
        dir_resolved: shadow::ResolvedShadow::default(),
        dir_fits: [shadow::Fit::default(); MAX_CASCADES],
        dir_count: 0,
        point_fits: [shadow::PointFit::default(); MAX_SHADOW_POINT_LIGHTS],
        point_count: 0,
        point_tile: 0,
    };
    let global = &scene.settings.shadows;
    let point_cap = (global.max_point_lights as usize).min(MAX_SHADOW_POINT_LIGHTS);
    let want_points = point_cap > 0 && !scene.point_shadow_lights.is_empty();
    let point_tile = if want_points { shadow::point_tile_size(global.point_map_size, max_shadow_map).unwrap_or(0) } else { 0 };
    out.point_tile = point_tile;

    for (slot, at) in ranked.selected_indices(selected) {
        let light = &scene.lights[at];
        match light.kind {
            LightKind::Directional { direction } if scene.shadow_light == Some(light.entity) && out.dir_count == 0 => {
                let resolved = shadow::ResolvedShadow::resolve(global, shadow_config(scene, light.entity));
                let Some(tile) = shadow::dir_tile_size(global.map_size, resolved.cascades, max_shadow_map) else { continue };
                let (_, _, full_near, full_far) = shadow::camera_frustum_corners(camera);
                let to = resolved.distance.min(full_far);
                if !(resolved.distance.is_finite() && to > full_near && full_near > 0.0) {
                    continue;
                }
                let mut splits = [0.0; MAX_CASCADES + 1];
                let count = shadow::cascade_splits(full_near, to, resolved.cascades, resolved.lambda, &mut splits);
                let dir = Vec3::from_array(direction);
                let mut fitted = 0;
                for c in 0..count {
                    if let Some(fit) = shadow::Fit::new_slice(camera, dir, splits[c], splits[c + 1], tile) {
                        out.dir_fits[fitted] = fit;
                        fitted += 1;
                    }
                }
                if fitted > 0 {
                    out.dir_slot = slot;
                    out.dir_resolved = resolved;
                    out.dir_count = fitted;
                }
            }
            LightKind::Point { position, range }
                if point_tile > 0 && out.point_count < point_cap && has_point_shadow(scene, light.entity) =>
            {
                let resolved = shadow::ResolvedShadow::resolve(global, shadow_config(scene, light.entity));
                if let Some(pf) = shadow::PointFit::new(slot, Vec3::from_array(position), range, resolved) {
                    out.point_fits[out.point_count] = pf;
                    out.point_count += 1;
                }
            }
            _ => {}
        }
    }
    out
}

/// [`ViewGpu::sky`]: the mean colour of the sky that metals reflect.
#[cfg(feature = "sky")]
fn sky_ambient(scene: &Scene3DFrame) -> [f32; 4] {
    match scene.settings.sky {
        Sky::None => [0.0; 4],
        // the height of a uniformly spread direction is uniform, so the mean is the middle
        Sky::Gradient { top, bottom } => {
            let [r, g, b] = std::array::from_fn(|i| f32::midpoint(top[i], bottom[i]));
            [r, g, b, 1.0]
        }
        Sky::Cube { cubemap, intensity } => scene.assets.cubemaps.get(&cubemap.id).map_or([0.0; 4], |c| {
            let [r, g, b] = c.average.map(|v| v * intensity);
            [r, g, b, 1.0]
        }),
    }
}

#[cfg(not(feature = "sky"))]
fn sky_ambient(_scene: &Scene3DFrame) -> [f32; 4] {
    [0.0; 4]
}
