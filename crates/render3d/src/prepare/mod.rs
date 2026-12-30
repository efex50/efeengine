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

#[cfg(feature = "shadows")]
use efeengine_core::glam::Vec3;
use efeengine_core::glam::{Mat4, Vec4};
use efeengine_core::hecs::Entity;
use efeengine_core::prelude::global_warn;
use efeengine_core::render::{CameraView, MeshInstance};

#[cfg(feature = "shadows")]
use crate::components::ShadowConfig;
#[cfg(feature = "sky")]
use crate::contract::Sky;
use crate::contract::{
    Batch, DecalInstanceGpu, InstanceGpu, MAX_LIGHTS, MAX_PARTICLES_PER_FRAME, ParticleInstanceGpu, PrepareError, PreparedDecalDraw,
    PreparedParticleDraw, PreparedView, PreparedViewmodel, Render3DStats, Scene3DFrame, TransparentDraw, ViewGpu, ViewmodelSettings,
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
    vm_opaque_batches: Vec<Batch>,
    vm_transparent_batches: Vec<Batch>,
    vm_particle_draws: Vec<PreparedParticleDraw>,
    vm_transparent_order: Vec<TransparentDraw>,
    effects: effects::EffectsScratch,
    warned_lights: bool,
    warned_degenerate: bool,
    warned_viewmodel: bool,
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
            vm_opaque_batches: Vec::new(),
            vm_transparent_batches: Vec::new(),
            vm_particle_draws: Vec::new(),
            vm_transparent_order: Vec::new(),
            effects: Default::default(),
            warned_lights: false,
            warned_degenerate: false,
            warned_viewmodel: false,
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
        if let Some(vm) = view.viewmodel {
            if vm.opaque_batches.capacity() > self.vm_opaque_batches.capacity() {
                self.vm_opaque_batches = vm.opaque_batches;
            }
            if vm.transparent_batches.capacity() > self.vm_transparent_batches.capacity() {
                self.vm_transparent_batches = vm.transparent_batches;
            }
            if vm.particle_draws.capacity() > self.vm_particle_draws.capacity() {
                self.vm_particle_draws = vm.particle_draws;
            }
            if vm.transparent_order.capacity() > self.vm_transparent_order.capacity() {
                self.vm_transparent_order = vm.transparent_order;
            }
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

    let vm_proj = if scene.viewmodels.is_empty() {
        ViewmodelProj::default()
    } else {
        resolve_viewmodel_projection(camera, &view, &uniform, &scene.settings.viewmodel, scratch)
    };
    let vm_uniform = vm_proj.uniform;
    let vm_frustum = vm_proj.frustum.as_ref().unwrap_or(&frustum);

    #[cfg(feature = "shadows")]
    let vm_cascade = vm_proj.cascade.filter(|_| !scene.viewmodels.is_empty() && scene.settings.viewmodel.receive_shadows);
    #[cfg(feature = "shadows")]
    let fits = fit_shadows(camera, scene, &scratch.lights, selected, scratch.max_shadow_map, vm_cascade);
    #[cfg(feature = "shadows")]
    let mut dir_fits = fits.dir_fits;
    #[cfg(feature = "shadows")]
    scratch.records.collect(
        &frustum,
        vm_frustum,
        &view,
        eye,
        &mut dir_fits[..fits.dir_count],
        &fits.point_fits[..fits.point_count],
        meshes,
        scene,
        &mut stats,
    );
    #[cfg(not(feature = "shadows"))]
    scratch.records.collect(&frustum, vm_frustum, &view, eye, meshes, scene, &mut stats);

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
    let mut vm_opaque_batches = std::mem::take(&mut scratch.vm_opaque_batches);
    let mut vm_transparent_batches = std::mem::take(&mut scratch.vm_transparent_batches);
    let mut casters = std::mem::take(&mut scratch.shadow_batches);
    let (has_world_particles, has_vm_particles) = particle_layer_presence(scene);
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
            has_world_particles,
            &mut vm_opaque_batches,
            &mut vm_transparent_batches,
            &mut scratch.effects.vm_transparent_depths,
            has_vm_particles,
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
            has_world_particles,
            &mut vm_opaque_batches,
            &mut vm_transparent_batches,
            &mut scratch.effects.vm_transparent_depths,
            has_vm_particles,
            &mut casters,
        );
        scratch.shadow_batches = casters;
        None
    };

    let mut particle_instances = std::mem::take(&mut scratch.particle_instances);
    particle_instances.clear();
    let mut particle_draws = std::mem::take(&mut scratch.particle_draws);
    let mut transparent_order = std::mem::take(&mut scratch.transparent_order);
    let mut vm_particle_draws = std::mem::take(&mut scratch.vm_particle_draws);
    let mut vm_transparent_order = std::mem::take(&mut scratch.vm_transparent_order);
    let mut decal_instances = std::mem::take(&mut scratch.decal_instances);
    let mut decal_draws = std::mem::take(&mut scratch.decal_draws);
    let mut particle_remaining = MAX_PARTICLES_PER_FRAME;
    effects::prepare_particles(
        &view,
        scene,
        &mut scratch.effects,
        false,
        &mut particle_remaining,
        &mut particle_instances,
        &mut particle_draws,
        &mut stats,
    );
    effects::interleave_transparents(&mut scratch.effects, false, &particle_draws, &mut transparent_order);
    if has_vm_particles {
        effects::prepare_particles(
            &view,
            scene,
            &mut scratch.effects,
            true,
            &mut particle_remaining,
            &mut particle_instances,
            &mut vm_particle_draws,
            &mut stats,
        );
    } else {
        vm_particle_draws.clear();
    }
    let has_viewmodel = !vm_opaque_batches.is_empty() || !vm_transparent_batches.is_empty() || !vm_particle_draws.is_empty();
    let viewmodel = if has_viewmodel {
        effects::interleave_transparents(&mut scratch.effects, true, &vm_particle_draws, &mut vm_transparent_order);
        Some(PreparedViewmodel {
            uniform: vm_uniform,
            opaque_batches: vm_opaque_batches,
            transparent_batches: vm_transparent_batches,
            particle_draws: vm_particle_draws,
            transparent_order: vm_transparent_order,
        })
    } else {
        vm_transparent_order.clear();
        scratch.vm_opaque_batches = vm_opaque_batches;
        scratch.vm_transparent_batches = vm_transparent_batches;
        scratch.vm_particle_draws = vm_particle_draws;
        scratch.vm_transparent_order = vm_transparent_order;
        None
    };
    let decal_pass = effects::prepare_decals(
        &frustum,
        Mat4::from_cols_array_2d(&camera.view_projection),
        camera.viewport,
        scene,
        &mut decal_instances,
        &mut decal_draws,
        &mut stats,
    );

    let vm_draws = viewmodel.as_ref().map_or(0, |vm| vm.opaque_batches.len() + vm.transparent_batches.len() + vm.particle_draws.len());
    stats.instances = (instances.len() - stats.shadow_instances as usize + particle_instances.len()) as u32;
    stats.draw_calls = (draws.len() + transparent_batches.len() + particle_draws.len() + decal_draws.len() + vm_draws) as u32;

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
        viewmodel,
        stats,
        shadow,
    })
}

fn has_entity(list: &[Entity], entity: Entity) -> bool {
    list.binary_search_by_key(&entity.id(), |e| e.id()).is_ok_and(|at| list[at] == entity)
}

fn particle_layer_presence(scene: &Scene3DFrame) -> (bool, bool) {
    if scene.particle_emitters.is_empty() || scene.particle_pool.is_empty() {
        return (false, false);
    }
    if scene.viewmodels.is_empty() {
        return (true, false);
    }
    let (mut world, mut vm) = (false, false);
    for em in &scene.particle_emitters {
        if has_entity(&scene.viewmodels, em.entity) {
            vm = true;
        } else {
            world = true;
        }
        if world && vm {
            break;
        }
    }
    (world, vm)
}

#[derive(Default)]
struct ViewmodelProj {
    uniform: Option<ViewGpu>,
    frustum: Option<Frustum>,
    #[cfg(feature = "shadows")]
    cascade: Option<shadow::ViewmodelCascadeFrustum>,
}

fn resolve_viewmodel_projection(
    camera: &CameraView,
    view: &Mat4,
    main_uniform: &ViewGpu,
    settings: &ViewmodelSettings,
    scratch: &mut PrepareScratch,
) -> ViewmodelProj {
    if settings.fov_y.is_none() && settings.near.is_none() && settings.far.is_none() {
        return ViewmodelProj::default();
    }
    let fov_y = settings.fov_y.unwrap_or(camera.fov_y);
    let near = settings.near.unwrap_or(camera.near);
    let far = settings.far.unwrap_or(camera.far);
    let (w, h) = camera.viewport;
    let valid = w > 0
        && h > 0
        && fov_y.is_finite()
        && fov_y > 0.0
        && fov_y < std::f32::consts::PI
        && near.is_finite()
        && far.is_finite()
        && near > 0.0
        && far > near;
    if !valid {
        if !scratch.warned_viewmodel {
            scratch.warned_viewmodel = true;
            global_warn("3D: invalid ViewmodelSettings projection override (fov_y/near/far); falling back to camera projection");
        }
        return ViewmodelProj::default();
    }
    if fov_y == camera.fov_y && near == camera.near && far == camera.far {
        return ViewmodelProj::default();
    }
    let aspect = w as f32 / h as f32;
    let projection = perspective(fov_y, aspect, near, far);
    let view_projection = projection * *view;
    if !(projection.is_finite() && view_projection.is_finite()) {
        if !scratch.warned_viewmodel {
            scratch.warned_viewmodel = true;
            global_warn("3D: non-finite ViewmodelSettings projection matrix; falling back to camera projection");
        }
        return ViewmodelProj::default();
    }
    let vm_uniform = ViewGpu { view_projection: view_projection.to_cols_array_2d(), ..*main_uniform };
    #[cfg(feature = "shadows")]
    let cascade = (fov_y > camera.fov_y || near < camera.near).then_some(shadow::ViewmodelCascadeFrustum { fov_y, near, far, aspect });
    ViewmodelProj {
        uniform: Some(vm_uniform),
        frustum: Some(Frustum::new(view_projection)),
        #[cfg(feature = "shadows")]
        cascade,
    }
}

/// Right-handed perspective, clip depth `[0, 1]` (identical to core `camera3d::perspective`).
fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    Mat4::from_cols(
        Vec4::new(f / aspect, 0.0, 0.0, 0.0),
        Vec4::new(0.0, f, 0.0, 0.0),
        Vec4::new(0.0, 0.0, far / (near - far), -1.0),
        Vec4::new(0.0, 0.0, near * far / (near - far), 0.0),
    )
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
fn fit_shadows(
    camera: &CameraView,
    scene: &Scene3DFrame,
    ranked: &lights::Ranked,
    selected: u32,
    max_shadow_map: u32,
    vm_cascade: Option<shadow::ViewmodelCascadeFrustum>,
) -> ShadowFits {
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
                    let extra = if c == 0 { vm_cascade } else { None };
                    if let Some(fit) = shadow::Fit::new_slice_with_extra(camera, dir, splits[c], splits[c + 1], tile, extra) {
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
