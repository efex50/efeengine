//! The forward renderer in the engine's `Renderer3D` slot: per window a shadow pass if something
//! casts, then one pass with a depth buffer (surfaces, then the sky), before the 2D pass. Only
//! what WebGL2 can do: uniform buffers, sliced instance buffers, base vertex and first instance 0.

mod cache;
#[cfg(feature = "shader-registry")]
mod custom;
mod decals;
#[cfg(feature = "pbr")]
mod env;
#[cfg(feature = "skinning")]
mod joints;
mod lines;
mod particles;
mod pass_helpers;
mod passes;
mod pipelines;
#[cfg(feature = "shader-registry")]
mod post;
#[cfg(feature = "shadows")]
mod shadow;
#[cfg(feature = "sky")]
mod sky;
mod targets;
mod upload;

/// Generated WGSL shader sources for the active Cargo features (used by ABI tests).
#[doc(hidden)]
pub mod shaders {
    pub const FORWARD: &str = super::pipelines::FORWARD_WGSL;
    #[cfg(feature = "shadows")]
    pub const CASTER: &str = super::pipelines::CASTER_WGSL;
    #[cfg(feature = "sky")]
    pub const SKY: &str = super::sky::SKY_WGSL;
    pub const FULLSCREEN: &str = super::pipelines::FULLSCREEN_WGSL;
    pub const PARTICLE: &str = super::pipelines::PARTICLE_WGSL;
    pub const DECAL: &str = super::pipelines::DECAL_WGSL;
    pub const LINES: &str = super::lines::LINES_WGSL;
}

use std::collections::BTreeMap;

use efeengine_core::bytemuck;
use efeengine_core::prelude::global_warn;
use efeengine_core::render::{Frame3D, Gpu, Renderer3D, Target, TextureChanges};
use efeengine_core::wgpu;

use cache::Cache;
pub use cache::Residency;
#[cfg(feature = "shader-registry")]
use custom::CustomShaders;
use decals::DecalPass;
#[cfg(feature = "pbr")]
use env::Env;
#[cfg(feature = "skinning")]
use joints::Joints;
use lines::LinePass;
use particles::ParticlePass;
use pass_helpers::{FramePasses, ViewmodelReceive, clear};
use pipelines::Pipelines;
#[cfg(feature = "shader-registry")]
use post::{PostTargets, SCENE_COLOR_FORMAT, prepare_post_groups};
#[cfg(feature = "shadows")]
use shadow::Shadows;
#[cfg(feature = "sky")]
use sky::SkyPass;
use targets::Targets;

#[cfg(feature = "shadows")]
use crate::contract::PassKind;
#[cfg(feature = "shadows")]
use crate::contract::PipelineKey;
#[cfg(feature = "skinning")]
use crate::contract::VertexKind;
use crate::contract::{DEPTH_FORMAT, PreparedView, Render3DStats, Scene3DFrame, Shading, ViewGpu};
use crate::prepare::{PrepareScratch, prepare_view};
use crate::settings::{Diagnostics, Render3DStatus};

/// Everything that belongs to one device.
struct State {
    pipelines: Pipelines,
    cache: Cache,
    targets: Targets,
    #[cfg(feature = "shader-registry")]
    post: PostTargets,
    #[cfg(feature = "shader-registry")]
    custom: CustomShaders,
    #[cfg(feature = "shadows")]
    shadows: Shadows,
    #[cfg(feature = "pbr")]
    env: Env,
    #[cfg(feature = "pbr")]
    receive: Option<wgpu::BindGroup>,
    #[cfg(all(feature = "pbr", feature = "shadows"))]
    receive_no_shadow: Option<wgpu::BindGroup>,
    #[cfg(all(feature = "pbr", feature = "shadows"))]
    receive_no_shadow_builds: u64,
    #[cfg(feature = "shadows")]
    last_shadow_passes: (u32, u32),
    last_viewmodel_passes: u32,
    #[cfg(feature = "sky")]
    sky: SkyPass,
    #[cfg(feature = "skinning")]
    joints: Joints,
    particles: Option<ParticlePass>,
    decals: Option<DecalPass>,
    lines: Option<LinePass>,
    view_uniform: wgpu::Buffer,
    view_group: wgpu::BindGroup,
    viewmodel_view: Option<(wgpu::Buffer, wgpu::BindGroup)>,
    instances: Option<wgpu::Buffer>,
}

impl State {
    fn new(gpu: &Gpu<'_>) -> Self {
        let pipelines = Pipelines::new(gpu.device);
        let view_uniform = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d view"),
            size: size_of::<ViewGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d view"),
            layout: &pipelines.view_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: view_uniform.as_entire_binding() }],
        });
        Self {
            cache: Cache::new(gpu.device, gpu.queue),
            targets: Targets::default(),
            #[cfg(feature = "shader-registry")]
            post: PostTargets::default(),
            #[cfg(feature = "shader-registry")]
            custom: CustomShaders::default(),
            #[cfg(feature = "shadows")]
            shadows: Shadows::new(gpu.device, &pipelines),
            #[cfg(feature = "pbr")]
            env: Env::new(gpu.device),
            #[cfg(feature = "pbr")]
            receive: None,
            #[cfg(all(feature = "pbr", feature = "shadows"))]
            receive_no_shadow: None,
            #[cfg(all(feature = "pbr", feature = "shadows"))]
            receive_no_shadow_builds: 0,
            #[cfg(feature = "shadows")]
            last_shadow_passes: (0, 0),
            last_viewmodel_passes: 0,
            #[cfg(feature = "sky")]
            sky: SkyPass::new(gpu.device),
            #[cfg(feature = "skinning")]
            joints: Joints::default(),
            particles: None,
            decals: None,
            lines: None,
            pipelines,
            view_uniform,
            view_group,
            viewmodel_view: None,
            instances: None,
        }
    }

    #[cfg(feature = "pbr")]
    fn sync_receive_group(&mut self, device: &wgpu::Device, active: bool, changed: bool) {
        if !active {
            self.receive = None;
            return;
        }
        if !changed && self.receive.is_some() {
            return;
        }
        let mut entries = Vec::with_capacity(8);
        #[cfg(feature = "shadows")]
        {
            let Some((uniform, dir_view, sampler, point_view)) = self.shadows.bind_resources() else {
                self.receive = None;
                return;
            };
            entries.extend([
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(dir_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(point_view) },
            ]);
        }
        let Some((env_uniform, cube_view, env_sampler, lut_view)) = self.env.bind_resources(&self.cache) else {
            self.receive = None;
            return;
        };
        entries.extend([
            wgpu::BindGroupEntry { binding: 4, resource: env_uniform.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(cube_view) },
            wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(env_sampler) },
            wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(lut_view) },
        ]);
        self.receive = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d receive"),
            layout: &self.pipelines.receive_layout,
            entries: &entries,
        }));
    }
}

/// Draws the [`Scene3DFrame`] of each window.
pub struct ForwardRenderer {
    diagnostics: Diagnostics,
    scratch: PrepareScratch,
    state: Option<State>,
    /// Windows whose last draw failed, and why.
    failed: BTreeMap<u32, String>,
}

impl std::fmt::Debug for ForwardRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForwardRenderer").field("failed", &self.failed).finish_non_exhaustive()
    }
}

impl ForwardRenderer {
    pub fn new(diagnostics: Diagnostics) -> Self {
        Self { diagnostics, scratch: PrepareScratch::default(), state: None, failed: BTreeMap::new() }
    }

    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }

    /// The instances the preparation buffers hold without growing.
    #[doc(hidden)]
    pub fn scratch_capacity(&self) -> usize {
        self.scratch.instance_capacity()
    }

    /// `(allocated, build_count)` for the viewmodel no-shadow group 2 bind group.
    #[cfg(all(feature = "pbr", feature = "shadows"))]
    #[doc(hidden)]
    pub fn receive_no_shadow_state(&self) -> (bool, u64) {
        let Some(s) = &self.state else { return (false, 0) };
        (s.receive_no_shadow.is_some(), s.receive_no_shadow_builds)
    }

    /// `(directional, point)` shadow render passes recorded during the last `draw`.
    #[cfg(feature = "shadows")]
    #[doc(hidden)]
    pub fn last_shadow_passes(&self) -> (u32, u32) {
        self.state.as_ref().map_or((0, 0), |s| s.last_shadow_passes)
    }

    /// Viewmodel render passes recorded during the last `draw`.
    #[doc(hidden)]
    pub fn last_viewmodel_passes(&self) -> u32 {
        self.state.as_ref().map_or(0, |s| s.last_viewmodel_passes)
    }

    /// `(viewmodel_view_allocated, no_shadow_uniform_allocated)`.
    #[doc(hidden)]
    pub fn viewmodel_resources_allocated(&self) -> (bool, bool) {
        let Some(s) = &self.state else { return (false, false) };
        #[cfg(feature = "shadows")]
        let no_shadow = s.shadows.has_no_shadow_uniform();
        #[cfg(not(feature = "shadows"))]
        let no_shadow = false;
        (s.viewmodel_view.is_some(), no_shadow)
    }

    /// Capacity in bytes of the dynamic debug line vertex buffer (`0` if never allocated).
    #[doc(hidden)]
    pub fn debug_lines_buffer_capacity(&self) -> u64 {
        self.state.as_ref().and_then(|s| s.lines.as_ref()).map_or(0, LinePass::buffer_capacity)
    }

    /// What is on the device now.
    pub fn residency(&self) -> Residency {
        let Some(s) = &self.state else { return Residency::default() };
        #[cfg(feature = "shader-registry")]
        let custom_pipelines = s.custom.pipeline_count();
        #[cfg(not(feature = "shader-registry"))]
        let custom_pipelines = 0;
        let effect_pipelines = s.particles.as_ref().map_or(0, ParticlePass::pipeline_count)
            + s.decals.as_ref().map_or(0, DecalPass::pipeline_count)
            + s.lines.as_ref().map_or(0, LinePass::pipeline_count);
        Residency {
            pipelines: s.pipelines.len() + custom_pipelines + effect_pipelines,
            targets: s.targets.len(),
            instance_capacity: s.instances.as_ref().map_or(0, wgpu::Buffer::size),
            #[cfg(feature = "shadows")]
            shadow_map: s.shadows.dir_tile_size(),
            #[cfg(not(feature = "shadows"))]
            shadow_map: 0,
            #[cfg(feature = "shadows")]
            point_shadow_map: s.shadows.point_tile_size(),
            #[cfg(not(feature = "shadows"))]
            point_shadow_map: 0,
            #[cfg(feature = "shader-registry")]
            custom_pipelines,
            #[cfg(feature = "shader-registry")]
            post_targets: s.post.texture_count(),
            ..s.cache.residency()
        }
    }

    /// The second half of `render`: upload and draw a prepared view of `scene` into the window
    /// `gpu.window`, clearing to `clear_color` if `target.clear`. The target is initialised
    /// whatever goes wrong; a batch that cannot be drawn is left out and reported through the
    /// [`Diagnostics`].
    #[doc(hidden)]
    pub fn draw(&mut self, gpu: &Gpu<'_>, target: &Target<'_>, clear_color: [f32; 4], scene: &Scene3DFrame, view: &PreparedView) {
        if gpu.size.0 == 0 || gpu.size.1 == 0 {
            return;
        }
        let Some(state) = &mut self.state else {
            clear(gpu, target, clear_color);
            self.report(gpu.window, Some("the renderer has not been initialised".into()));
            return;
        };
        let live = &scene.live_windows;
        state.targets.retain(|w| w == gpu.window || live.is_empty() || live.contains(&w));
        if let Some(decals) = &mut state.decals {
            decals.retain(|w| w == gpu.window || live.is_empty() || live.contains(&w));
        }
        self.failed.retain(|w, _| live.is_empty() || live.contains(w));

        let mut error = None;
        let mut stats = view.stats;
        state.cache.begin(&scene.assets, scene.settings.max_gpu_bytes);
        let instance_bytes = match state.upload_instances(gpu, &view.instances, scene.settings.max_instance_bytes) {
            Ok(bytes) => Some(bytes),
            Err(e) => {
                error = Some(e.to_string());
                None
            }
        };
        gpu.queue.write_buffer(&state.view_uniform, 0, bytemuck::bytes_of(&view.uniform));
        let vm_overrides = scene.settings.viewmodel;
        if scene.viewmodels.is_empty() {
            state.viewmodel_view = None;
            #[cfg(feature = "shadows")]
            state.shadows.clear_no_shadow_uniform();
            state.targets.clear_viewmodel();
        } else if vm_overrides.fov_y.is_none() && vm_overrides.near.is_none() && vm_overrides.far.is_none() {
            state.viewmodel_view = None;
        }
        let vm_view_bytes = if instance_bytes.is_some()
            && let Some(vm) = &view.viewmodel
            && let Some(vm_uniform) = &vm.uniform
        {
            state.ensure_viewmodel_view(gpu, vm_uniform)
        } else {
            0
        };
        #[cfg(feature = "skinning")]
        let joint_bytes = {
            let casting = view.shadow.iter().flat_map(|s| &s.batches);
            let vm_batches = view.viewmodel.iter().flat_map(|vm| vm.opaque_batches.iter().chain(&vm.transparent_batches));
            let skinned = view
                .batches
                .iter()
                .chain(&view.transparent_batches)
                .chain(vm_batches)
                .chain(casting)
                .any(|b| b.pipeline.vertex == VertexKind::Skinned);
            let palettes = if skinned { &scene.poses.joints[..] } else { &[] };
            let joint_bytes = state.joints.upload(gpu, &state.pipelines.joints_layout, palettes, scene.settings.max_instance_bytes);
            joint_bytes.unwrap_or_else(|e| {
                error = error.take().or(Some(e.to_string()));
                0
            })
        };
        #[cfg(not(feature = "skinning"))]
        let joint_bytes = 0u64;

        // Uploads first: the passes borrow the caches.
        let drawable = instance_bytes.is_some();
        state.touch_view_assets(drawable, view);
        #[cfg(feature = "shader-registry")]
        let (ready_effects, use_post) = {
            state.post.note_window(gpu.window, gpu.surface_format, live);
            state.custom.poll_and_purge(&scene.shaders, &state.post.active_formats());
            state.post.retain_shaders(|id| scene.shaders.effects.iter().any(|d| d.id == id));
            let tentative_format = if state.custom.ready_effects(&scene.shaders, gpu.surface_format).is_empty() {
                gpu.surface_format
            } else {
                SCENE_COLOR_FORMAT
            };
            let vm_tentative_format = if scene.settings.viewmodel.apply_post_effects { tentative_format } else { gpu.surface_format };
            let material_requests = upload::collect_material_requests(drawable, scene, view, tentative_format, vm_tentative_format);
            state.custom.reconcile(
                gpu.device,
                &state.pipelines,
                scene.frame,
                gpu.window,
                &scene.shaders,
                gpu.surface_format,
                tentative_format,
                &material_requests,
            );
            let ready_effects = state.custom.ready_effects(&scene.shaders, gpu.surface_format);
            let param_needed = state.custom.needed_param_bytes(gpu.device, &scene.shaders);
            let try_params = |cache: &mut Cache, custom: &mut CustomShaders, base: u64| {
                if cache.try_set_extra_bytes("shader params", base.saturating_add(param_needed)).is_ok() {
                    custom.upload_params(gpu.device, gpu.queue, &scene.shaders);
                } else {
                    custom.drop_params_for_budget(param_needed, scene.settings.max_gpu_bytes);
                }
            };
            let use_post = if ready_effects.is_empty() {
                state.post.clear_targets();
                try_params(&mut state.cache, &mut state.custom, 0);
                false
            } else if let Err(msg) = PostTargets::check_dimensions(gpu.device, gpu.size) {
                state.post.drop_window(gpu.window);
                state.post.warn_once(gpu.window, gpu.size, &msg);
                let others = state.post.bytes();
                try_params(&mut state.cache, &mut state.custom, others);
                false
            } else {
                let need_b = ready_effects.len() >= 2;
                let copy_depth = PostTargets::needs_depth_copy(gpu.adapter, gpu.backend);
                let total_extra = state.post.projected_bytes(gpu.window, gpu.size, need_b, copy_depth).saturating_add(param_needed);
                match state.cache.try_set_extra_bytes("post-processing targets", total_extra) {
                    Ok(()) => {
                        state.custom.upload_params(gpu.device, gpu.queue, &scene.shaders);
                        if let (Some(buf), Some(layout), Some(sampler)) =
                            (state.custom.param_buffer(), state.custom.effect_layout(), state.custom.effect_sampler())
                        {
                            let mut effects = Vec::with_capacity(ready_effects.len());
                            let mut ok = true;
                            for (pos, &eff_idx) in ready_effects.iter().enumerate() {
                                let id = scene.shaders.effects[eff_idx].id;
                                match state.custom.param_offset(id) {
                                    Some(offset) => effects.push((id, offset, pos % 2 == 1)),
                                    None => ok = false,
                                }
                            }
                            if ok {
                                prepare_post_groups(
                                    gpu.device,
                                    &mut state.post,
                                    gpu.window,
                                    gpu.size,
                                    gpu.surface_format,
                                    need_b,
                                    copy_depth,
                                    layout,
                                    sampler,
                                    buf,
                                    size_of::<crate::shader::ShaderParams>() as u64,
                                    effects,
                                );
                                state.targets.drop_window_depth(gpu.window);
                            }
                            ok
                        } else {
                            state.post.drop_window(gpu.window);
                            false
                        }
                    }
                    Err(e) => {
                        state.post.drop_window(gpu.window);
                        state.post.warn_once(gpu.window, gpu.size, &format!("{e}; drawing directly"));
                        let others = state.post.bytes();
                        try_params(&mut state.cache, &mut state.custom, others);
                        false
                    }
                }
            };
            state.cache.set_extra_bytes(state.post.bytes().saturating_add(state.custom.param_bytes()));
            (ready_effects, use_post)
        };
        #[cfg(feature = "shader-registry")]
        let scene_color_format = if use_post { SCENE_COLOR_FORMAT } else { gpu.surface_format };
        #[cfg(not(feature = "shader-registry"))]
        let scene_color_format = gpu.surface_format;
        let vm_apply_post = scene.settings.viewmodel.apply_post_effects;
        let vm_color_format = if vm_apply_post { scene_color_format } else { gpu.surface_format };
        let surfaces = if drawable { &view.batches[..] } else { &[] };
        let transparent_input = if drawable { &view.transparent_batches[..] } else { &[] };
        let (vm_opaque_in, vm_transparent_in, vm_particle_in, vm_order_in, vm_use_own_uniform) = match view.viewmodel.as_ref() {
            Some(vm) if drawable => (
                &vm.opaque_batches[..],
                &vm.transparent_batches[..],
                &vm.particle_draws[..],
                &vm.transparent_order[..],
                vm.uniform.is_some(),
            ),
            _ => (&[][..], &[][..], &[][..], &[][..], false),
        };
        // Upload surface geometries and materials before `env.prepare`; `Cache::reserve` evicts strictly
        // oldest unused entries across all caches.
        let surface_assets = state.upload_batch_assets(gpu, scene, view, surfaces, &mut stats.missing_assets, &mut error);
        let transparent_assets = state.upload_batch_assets(gpu, scene, view, transparent_input, &mut stats.missing_assets, &mut error);
        let vm_surface_assets = state.upload_batch_assets(gpu, scene, view, vm_opaque_in, &mut stats.missing_assets, &mut error);
        let vm_transparent_assets = state.upload_batch_assets(gpu, scene, view, vm_transparent_in, &mut stats.missing_assets, &mut error);
        let (particle_bytes, active_particles, active_vm_particles) =
            if drawable && (!view.particle_draws.is_empty() || !vm_particle_in.is_empty()) && !view.particle_instances.is_empty() {
                let pass = state.particles.get_or_insert_with(|| ParticlePass::new(gpu.device, gpu.queue, &state.pipelines));
                match pass.upload(gpu, &view.particle_instances, scene.settings.max_instance_bytes) {
                    Ok(bytes) => {
                        for draw in &view.particle_draws {
                            pass.ensure_pipeline(gpu.device, scene_color_format, DEPTH_FORMAT, draw.blend);
                        }
                        for draw in vm_particle_in {
                            pass.ensure_pipeline(gpu.device, vm_color_format, DEPTH_FORMAT, draw.blend);
                        }
                        state.upload_effect_materials(
                            gpu,
                            scene,
                            view.particle_draws.iter().chain(vm_particle_in).map(|d| d.material),
                            &mut stats.missing_assets,
                            &mut error,
                        );
                        (bytes, &view.particle_draws[..], vm_particle_in)
                    }
                    Err(e) => {
                        error = error.take().or(Some(e.to_string()));
                        (0, &[][..], &[][..])
                    }
                }
            } else {
                (0, &[][..], &[][..])
            };
        let (decal_bytes, active_decals) = if drawable
            && let Some(decal_pass) = view.decal_pass.as_ref()
            && !view.decal_draws.is_empty()
        {
            let pass = state.decals.get_or_insert_with(|| DecalPass::new(gpu.device, &state.pipelines));
            match pass.upload(gpu, decal_pass, &view.decal_instances, scene.settings.max_instance_bytes) {
                Ok(bytes) => {
                    for draw in &view.decal_draws {
                        pass.ensure_pipeline(gpu.device, scene_color_format, draw.blend, draw.mirrored);
                    }
                    state.upload_effect_materials(
                        gpu,
                        scene,
                        view.decal_draws.iter().map(|d| d.material),
                        &mut stats.missing_assets,
                        &mut error,
                    );
                    (bytes, &view.decal_draws[..])
                }
                Err(e) => {
                    error = error.take().or(Some(e.to_string()));
                    (0, &[][..])
                }
            }
        } else {
            (0, &[][..])
        };
        let (line_bytes, line_vertices) = if drawable && !scene.debug_lines.is_empty() {
            let pass = state.lines.get_or_insert_with(|| LinePass::new(gpu.device, &state.pipelines));
            match pass.upload(gpu, &scene.debug_lines, scene.settings.max_instance_bytes) {
                Ok((bytes, count)) => {
                    if count > 0 {
                        pass.ensure_pipeline(gpu.device, scene_color_format, DEPTH_FORMAT, scene.debug_lines_on_top);
                    }
                    (bytes, count)
                }
                Err(e) => {
                    error = error.take().or(Some(e.to_string()));
                    (0, 0)
                }
            }
        } else {
            (0, 0)
        };
        #[cfg(feature = "shadows")]
        let (has_dir_light, has_point_light) =
            (scene.shadow_light.is_some(), !scene.point_shadow_lights.is_empty() && scene.settings.shadows.max_point_lights > 0);
        #[cfg(feature = "shadows")]
        let (shadow, casters, has_shadow, shadow_changed) = {
            let shadow = view.shadow.as_ref().filter(|_| drawable);
            let changed = match shadow {
                Some(shadow) => state.shadows.prepare(gpu.device, gpu.queue, shadow, has_dir_light, has_point_light),
                None => false,
            };
            let has_shadow = shadow.is_some() && state.shadows.has_atlas();
            let casters = if has_shadow { shadow.map_or(&[][..], |s| &s.batches) } else { &[][..] };
            let casters = state.upload_batches(
                gpu,
                scene,
                view,
                casters,
                |batch| PipelineKey {
                    color: wgpu::TextureFormat::Rgba8Unorm,
                    ..batch.pipeline.pipeline(gpu.surface_format, DEPTH_FORMAT, 1, PassKind::Shadow)
                },
                &mut stats.missing_assets,
                &mut error,
            );
            (shadow.filter(|_| has_shadow), casters, has_shadow, changed)
        };
        #[cfg(not(feature = "shadows"))]
        let (has_shadow, shadow_changed) = (false, false);
        #[cfg(feature = "pbr")]
        let (has_group2, vm_receive_mode, env_uploaded) = {
            let (has_env, env_changed) = state.env.prepare(
                gpu.device,
                gpu.queue,
                &mut state.cache,
                scene.settings.environment,
                scene.settings.sky,
                &scene.assets,
                has_shadow,
                &mut stats.missing_assets,
                &mut error,
            );
            #[cfg(feature = "shadows")]
            let shadow_changed = if has_shadow {
                shadow_changed
            } else {
                state.shadows.retain_for_lights(gpu.device, gpu.queue, has_dir_light, has_point_light, has_env)
            };
            let active = has_shadow || has_env;
            state.sync_receive_group(gpu.device, active, shadow_changed || env_changed);
            let world_ok = active && state.receive.is_some();
            #[cfg(feature = "shadows")]
            let need_no_shadow =
                has_env && !scene.settings.viewmodel.receive_shadows && !scene.viewmodels.is_empty() && (has_dir_light || has_point_light);
            #[cfg(feature = "shadows")]
            let vm_mode = {
                let bind_no_shadow =
                    world_ok && !scene.settings.viewmodel.receive_shadows && has_shadow && has_env && view.viewmodel.is_some();
                if bind_no_shadow {
                    state.sync_receive_no_shadow(gpu.device, gpu.queue, true, env_changed);
                } else if !need_no_shadow {
                    state.sync_receive_no_shadow(gpu.device, gpu.queue, false, false);
                    state.shadows.clear_no_shadow_uniform();
                } else if env_changed {
                    state.receive_no_shadow = None;
                }
                if !world_ok {
                    ViewmodelReceive::None
                } else if scene.settings.viewmodel.receive_shadows || !has_shadow {
                    ViewmodelReceive::Same
                } else if bind_no_shadow {
                    if state.receive_no_shadow.is_some() { ViewmodelReceive::NoShadow } else { ViewmodelReceive::None }
                } else {
                    ViewmodelReceive::None
                }
            };
            #[cfg(not(feature = "shadows"))]
            let vm_mode = if world_ok { ViewmodelReceive::Same } else { ViewmodelReceive::None };
            (world_ok, vm_mode, state.env.uploaded)
        };
        #[cfg(not(feature = "pbr"))]
        let (has_group2, vm_receive_mode, env_uploaded) = {
            let _ = (has_shadow, shadow_changed);
            (false, ViewmodelReceive::None, 0u64)
        };
        let make_key = |batch: &crate::contract::Batch| {
            let mut key = batch.pipeline.pipeline(scene_color_format, DEPTH_FORMAT, 1, crate::contract::PassKind::Color);
            #[cfg(not(feature = "pbr"))]
            {
                key.shading = Shading::Unlit;
            }
            key.shadows = has_group2 && key.shading == Shading::Pbr;
            key
        };
        #[cfg(feature = "pbr")]
        let vm_has_group2 = !matches!(vm_receive_mode, ViewmodelReceive::None);
        #[cfg(not(feature = "pbr"))]
        let _ = vm_receive_mode;
        let vm_make_key = |batch: &crate::contract::Batch| {
            let mut key = batch.pipeline.pipeline(vm_color_format, DEPTH_FORMAT, 1, crate::contract::PassKind::Color);
            #[cfg(not(feature = "pbr"))]
            {
                key.shading = Shading::Unlit;
            }
            #[cfg(feature = "pbr")]
            {
                key.shadows = vm_has_group2 && key.shading == Shading::Pbr;
            }
            key
        };
        let surfaces = state.build_ready_batches(gpu, scene, surface_assets, make_key);
        let transparent_surfaces = state.build_ready_batches(gpu, scene, transparent_assets, make_key);
        let vm_surfaces = state.build_ready_batches(gpu, scene, vm_surface_assets, vm_make_key);
        let vm_transparent_surfaces = state.build_ready_batches(gpu, scene, vm_transparent_assets, vm_make_key);
        #[cfg(feature = "sky")]
        let sky = match state.sky.prepare(
            gpu.device,
            gpu.queue,
            &mut state.cache,
            scene_color_format,
            scene.settings.sky,
            &scene.assets,
            &view.uniform,
            &mut stats.missing_assets,
        ) {
            Ok(sky) => sky,
            Err(e) => {
                error = error.or(Some(e.to_string()));
                None
            }
        };

        state.record_and_submit(
            gpu,
            target,
            scene,
            FramePasses {
                clear_color,
                scene_color_format,
                #[cfg(feature = "shadows")]
                shadow,
                #[cfg(feature = "shadows")]
                casters: &casters,
                surfaces: &surfaces,
                transparent_surfaces: &transparent_surfaces,
                particle_draws: active_particles,
                transparent_order: if drawable { &view.transparent_order } else { &[] },
                decal_draws: active_decals,
                line_vertices,
                lines_on_top: scene.debug_lines_on_top,
                vm_surfaces: &vm_surfaces,
                vm_transparent_surfaces: &vm_transparent_surfaces,
                vm_particle_draws: active_vm_particles,
                vm_transparent_order: vm_order_in,
                vm_color_format,
                vm_use_own_uniform,
                #[cfg(feature = "pbr")]
                vm_receive_mode,
                vm_apply_post_effects: vm_apply_post,
                vm_depth: scene.settings.viewmodel.depth,
                #[cfg(feature = "sky")]
                sky,
                #[cfg(feature = "shader-registry")]
                use_post,
                #[cfg(feature = "shader-registry")]
                ready_effects: &ready_effects,
            },
            &mut stats,
        );

        stats.uploaded_bytes = instance_bytes.unwrap_or(0)
            + particle_bytes
            + decal_bytes
            + line_bytes
            + joint_bytes
            + size_of::<ViewGpu>() as u64
            + vm_view_bytes
            + state.cache.uploaded
            + env_uploaded;
        self.diagnostics.publish(gpu.window, stats);
        self.report(gpu.window, error);
    }

    fn report(&mut self, window: u32, error: Option<String>) {
        match error {
            Some(e) => {
                if self.failed.get(&window) != Some(&e) {
                    global_warn(&format!("render3d, window {window}: {e}"));
                }
                self.failed.insert(window, e);
            }
            None => {
                self.failed.remove(&window);
            }
        }
        let status = match self.failed.values().next() {
            Some(e) => Render3DStatus::Failed(e.clone()),
            None => Render3DStatus::Ready,
        };
        self.diagnostics.set_status(status);
    }
}

impl Renderer3D for ForwardRenderer {
    fn init(&mut self, gpu: &Gpu<'_>) {
        // A new device: nothing made on the old one survives.
        self.state = Some(State::new(gpu));
        self.scratch.max_shadow_map = gpu.device.limits().max_texture_dimension_2d;
        self.failed.clear();
        self.diagnostics.set_status(Render3DStatus::Ready);
    }

    fn resize(&mut self, gpu: &Gpu<'_>) {
        if let Some(s) = &mut self.state {
            s.targets.retain(|w| w != gpu.window);
            if let Some(decals) = &mut s.decals {
                decals.drop_window(gpu.window);
            }
            #[cfg(feature = "shader-registry")]
            {
                s.post.drop_window(gpu.window);
                s.cache.set_extra_bytes(s.post.bytes().saturating_add(s.custom.param_bytes()));
            }
        }
    }

    // The dispatcher expects the target to be initialised by this call.
    fn render(&mut self, gpu: &Gpu<'_>, target: &Target<'_>, frame: &Frame3D, _textures: &TextureChanges) {
        if gpu.size.0 == 0 || gpu.size.1 == 0 {
            return;
        }
        let clear_color = frame.camera.as_ref().map_or([0.0, 0.0, 0.0, 1.0], |c| c.clear_color);
        let (Some(camera), Some(scene)) = (&frame.camera, frame.data::<Scene3DFrame>()) else {
            clear(gpu, target, clear_color);
            // without a camera there is nothing to report: it is not an error
            if frame.camera.is_some() {
                self.report(gpu.window, Some("the frame carries no 3D scene (is Render3DPlugin installed?)".into()));
            }
            return;
        };
        match prepare_view(camera, &frame.meshes, scene, &mut self.scratch) {
            Ok(view) => {
                self.draw(gpu, target, clear_color, scene, &view);
                self.scratch.recycle(view);
            }
            Err(e) => {
                clear(gpu, target, clear_color);
                self.diagnostics.publish(gpu.window, Render3DStats::default());
                self.report(gpu.window, Some(e.to_string()));
            }
        }
    }
}
