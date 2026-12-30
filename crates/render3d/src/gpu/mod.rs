//! The forward renderer in the engine's `Renderer3D` slot: per window a shadow pass if something
//! casts, then one pass with a depth buffer (surfaces, then the sky), before the 2D pass. Only
//! what WebGL2 can do: uniform buffers, sliced instance buffers, base vertex and first instance 0.

mod cache;
#[cfg(feature = "shader-registry")]
mod custom;
#[cfg(feature = "pbr")]
mod env;
#[cfg(feature = "skinning")]
mod joints;
mod passes;
mod pipelines;
#[cfg(feature = "shader-registry")]
mod post;
#[cfg(feature = "shadows")]
mod shadow;
#[cfg(feature = "sky")]
mod sky;
mod targets;

/// Generated WGSL shader sources for the active Cargo features (used by ABI tests).
#[doc(hidden)]
pub mod shaders {
    pub const FORWARD: &str = super::pipelines::FORWARD_WGSL;
    #[cfg(feature = "shadows")]
    pub const CASTER: &str = super::pipelines::CASTER_WGSL;
    #[cfg(feature = "sky")]
    pub const SKY: &str = super::sky::SKY_WGSL;
    pub const FULLSCREEN: &str = super::pipelines::FULLSCREEN_WGSL;
}

use std::collections::BTreeMap;

use efeengine_core::bytemuck;
use efeengine_core::prelude::global_warn;
use efeengine_core::render::{Frame3D, Gpu, Renderer3D, Target, TextureChanges};
use efeengine_core::wgpu;

use cache::Cache;
pub use cache::Residency;
#[cfg(feature = "shader-registry")]
use custom::{CustomShaders, MaterialRequest};
#[cfg(feature = "pbr")]
use env::Env;
#[cfg(feature = "skinning")]
use joints::Joints;
use passes::{FramePasses, ReadyBatch, clear};
use pipelines::Pipelines;
#[cfg(feature = "shader-registry")]
use post::{PostTargets, SCENE_COLOR_FORMAT, prepare_post_groups};
#[cfg(feature = "shadows")]
use shadow::Shadows;
#[cfg(feature = "sky")]
use sky::SkyPass;
use targets::Targets;

#[cfg(feature = "shadows")]
use crate::contract::AlphaMode;
use crate::contract::{
    Batch, DEPTH_FORMAT, InstanceGpu, PassKind, PipelineKey, PreparedView, Render3DStats, RenderError, Scene3DFrame, Shading, VertexKind,
    ViewGpu,
};
use crate::prepare::{PrepareScratch, prepare_view};
use crate::settings::{Diagnostics, Render3DStatus};
#[cfg(feature = "shader-registry")]
use crate::shader::ShaderId;

/// Instances the buffer holds at least.
const MIN_INSTANCES: u64 = 64;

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
    #[cfg(feature = "sky")]
    sky: SkyPass,
    #[cfg(feature = "skinning")]
    joints: Joints,
    view_uniform: wgpu::Buffer,
    view_group: wgpu::BindGroup,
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
            #[cfg(feature = "sky")]
            sky: SkyPass::new(gpu.device),
            #[cfg(feature = "skinning")]
            joints: Joints::default(),
            pipelines,
            view_uniform,
            view_group,
            instances: None,
        }
    }

    /// Upload geometries and materials for forward color `batches` before `env.prepare` runs so
    /// tight GPU budgets never evict active meshes to make room for an environment cubemap.
    fn upload_batch_assets<'b>(
        &mut self,
        gpu: &Gpu<'_>,
        scene: &Scene3DFrame,
        view: &PreparedView,
        batches: &'b [Batch],
        missing: &mut u32,
        error: &mut Option<String>,
    ) -> Vec<(usize, &'b Batch)> {
        let mut uploaded_batches = Vec::with_capacity(batches.len());
        for (index, batch) in batches.iter().enumerate() {
            let end = batch.first_instance.checked_add(batch.instance_count);
            if batch.instance_count == 0 || end.is_none_or(|end| end as usize > view.instances.len()) {
                continue;
            }
            let geometry = scene.assets.geometry(batch.geometry);
            let material = scene.assets.material(batch.material);
            let skinned = batch.pipeline.vertex == VertexKind::Skinned;
            #[cfg(not(feature = "skinning"))]
            if skinned {
                *missing += 1;
                *error = error.take().or(Some("skinned draw skipped (the `skinning` feature is disabled)".into()));
                continue;
            }
            #[cfg(feature = "skinning")]
            let posed = !skinned || (self.joints.holds(batch.joints) && geometry.is_some_and(|g| !g.skin.is_empty()));
            #[cfg(not(feature = "skinning"))]
            let posed = true;
            let (Some(geometry), Some(material)) = (geometry.filter(|_| posed), material) else {
                *missing += 1;
                continue;
            };
            let layout = &self.pipelines.material_layout;
            let uploaded = self
                .cache
                .geometry(gpu.device, batch.geometry, geometry)
                .and_then(|()| self.cache.material(gpu.device, gpu.queue, layout, &scene.assets, batch.material, material));
            match uploaded {
                Ok(()) => uploaded_batches.push((index, batch)),
                Err(e) => *error = error.take().or(Some(e.to_string())),
            }
        }
        uploaded_batches
    }

    fn build_ready_batches<'b>(
        &mut self,
        gpu: &Gpu<'_>,
        #[cfg(feature = "shader-registry")] scene: &Scene3DFrame,
        #[cfg(not(feature = "shader-registry"))] _scene: &Scene3DFrame,
        uploaded: Vec<(usize, &'b Batch)>,
        key: impl Fn(&Batch) -> PipelineKey,
    ) -> Vec<ReadyBatch<'b>> {
        let mut ready = Vec::with_capacity(uploaded.len());
        for (index, batch) in uploaded {
            #[cfg(not(feature = "shadows"))]
            let _ = index;
            let key = key(batch);
            #[cfg(feature = "shader-registry")]
            let custom = self.pick_custom_material(scene, batch, key);
            #[cfg(feature = "shader-registry")]
            if custom.is_none() {
                self.pipelines.get(gpu.device, key);
            }
            #[cfg(not(feature = "shader-registry"))]
            self.pipelines.get(gpu.device, key);
            ready.push(ReadyBatch {
                #[cfg(feature = "shadows")]
                index: index as u32,
                key,
                batch,
                #[cfg(feature = "shader-registry")]
                custom,
            });
        }
        ready
    }

    /// Upload what `batches` need and make their pipelines; the drawable ones and their keys.
    #[cfg(feature = "shadows")]
    fn upload_batches<'b>(
        &mut self,
        gpu: &Gpu<'_>,
        scene: &Scene3DFrame,
        view: &PreparedView,
        batches: &'b [Batch],
        key: impl Fn(&Batch) -> PipelineKey,
        missing: &mut u32,
        error: &mut Option<String>,
    ) -> Vec<ReadyBatch<'b>> {
        let mut ready = Vec::with_capacity(batches.len());
        for (index, batch) in batches.iter().enumerate() {
            #[cfg(not(feature = "shadows"))]
            let _ = index;
            let end = batch.first_instance.checked_add(batch.instance_count);
            if batch.instance_count == 0 || end.is_none_or(|end| end as usize > view.instances.len()) {
                continue;
            }
            let key = key(batch);
            #[cfg(not(feature = "shadows"))]
            if key.pass == PassKind::Shadow {
                continue;
            }
            let geometry = scene.assets.geometry(batch.geometry);
            // an opaque caster binds no material
            let bare = key.pass == PassKind::Shadow && key.alpha == AlphaMode::Opaque;
            let material = if bare { None } else { scene.assets.material(batch.material) };
            let skinned = key.vertex == VertexKind::Skinned;
            #[cfg(not(feature = "skinning"))]
            if skinned {
                *missing += 1;
                *error = error.take().or(Some("skinned draw skipped (the `skinning` feature is disabled)".into()));
                continue;
            }
            #[cfg(feature = "skinning")]
            let posed = !skinned || (self.joints.holds(batch.joints) && geometry.is_some_and(|g| !g.skin.is_empty()));
            #[cfg(not(feature = "skinning"))]
            let posed = true;
            let Some(geometry) = geometry.filter(|_| posed && (bare || material.is_some())) else {
                *missing += 1;
                continue;
            };
            let mut uploaded = self.cache.geometry(gpu.device, batch.geometry, geometry);
            if let Some(material) = material {
                let layout = &self.pipelines.material_layout;
                uploaded =
                    uploaded.and_then(|()| self.cache.material(gpu.device, gpu.queue, layout, &scene.assets, batch.material, material));
            }
            match uploaded {
                Ok(()) => {
                    #[cfg(feature = "shader-registry")]
                    let custom = self.pick_custom_material(scene, batch, key);
                    #[cfg(feature = "shader-registry")]
                    if custom.is_none() {
                        self.pipelines.get(gpu.device, key);
                    }
                    #[cfg(not(feature = "shader-registry"))]
                    self.pipelines.get(gpu.device, key);
                    ready.push(ReadyBatch {
                        #[cfg(feature = "shadows")]
                        index: index as u32,
                        key,
                        batch,
                        #[cfg(feature = "shader-registry")]
                        custom,
                    });
                }
                Err(e) => *error = error.take().or(Some(e.to_string())),
            }
        }
        ready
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

    #[cfg(feature = "shader-registry")]
    fn pick_custom_material(&mut self, scene: &Scene3DFrame, batch: &Batch, key: PipelineKey) -> Option<ShaderId> {
        if key.pass != PassKind::Color || !batch.material.standalone {
            return None;
        }
        let draw = scene.shaders.materials.get(&batch.material.owner)?;
        if key.vertex == VertexKind::Skinned {
            self.custom.warn_skinned_material(draw.id, draw.revision);
            return None;
        }
        let _ = self.custom.material_pipeline(draw, key)?;
        let _ = self.custom.material_group(draw.id)?;
        Some(draw.id)
    }

    /// Write the view's instances, growing the buffer geometrically up to `limit` bytes.
    fn upload_instances(&mut self, gpu: &Gpu<'_>, instances: &[InstanceGpu], limit: u64) -> Result<u64, RenderError> {
        let bytes: &[u8] = bytemuck::cast_slice(instances);
        let needed = bytes.len() as u64;
        let limit = limit.min(gpu.device.limits().max_buffer_size);
        if needed > limit {
            return Err(RenderError::Budget { what: "instance data", needed, limit });
        }
        if needed == 0 {
            return Ok(0);
        }
        let had = self.instances.as_ref().map_or(0, wgpu::Buffer::size);
        if needed > had {
            let size = (had * 2).max(MIN_INSTANCES * size_of::<InstanceGpu>() as u64).min(limit).max(needed);
            self.instances = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("render3d instances"),
                size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = &self.instances {
            gpu.queue.write_buffer(buffer, 0, bytes);
        }
        Ok(needed)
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

    /// What is on the device now.
    pub fn residency(&self) -> Residency {
        let Some(s) = &self.state else { return Residency::default() };
        #[cfg(feature = "shader-registry")]
        let custom_pipelines = s.custom.pipeline_count();
        #[cfg(not(feature = "shader-registry"))]
        let custom_pipelines = 0;
        Residency {
            pipelines: s.pipelines.len() + custom_pipelines,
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
        #[cfg(feature = "skinning")]
        let joint_bytes = {
            let casting = view.shadow.iter().flat_map(|s| &s.batches);
            let skinned = view.batches.iter().chain(casting).any(|b| b.pipeline.vertex == VertexKind::Skinned);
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
            let mut material_requests = Vec::new();
            let mut seen_requests = std::collections::HashSet::new();
            if drawable && !scene.shaders.materials.is_empty() {
                for batch in &view.batches {
                    if batch.material.standalone
                        && batch.pipeline.vertex == VertexKind::Static
                        && let Some(draw) = scene.shaders.materials.get(&batch.material.owner)
                    {
                        let req = MaterialRequest {
                            id: draw.id,
                            color: tentative_format,
                            cull: batch.pipeline.cull,
                            mirrored: batch.pipeline.mirrored,
                        };
                        if seen_requests.insert(req) {
                            material_requests.push(req);
                        }
                    }
                }
            }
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
                                state.targets.retain(|w| w != gpu.window);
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
        let surfaces = if drawable { &view.batches[..] } else { &[] };
        // Upload surface geometries and materials before `env.prepare` so a tight GPU budget
        // falls back to hemisphere IBL instead of evicting active meshes.
        let surface_assets = state.upload_batch_assets(gpu, scene, view, surfaces, &mut stats.missing_assets, &mut error);
        #[cfg(feature = "shadows")]
        let (shadow, casters, has_shadow, shadow_changed) = {
            let shadow = view.shadow.as_ref().filter(|_| drawable);
            let changed = match shadow {
                Some(shadow) => state.shadows.prepare(gpu.device, gpu.queue, shadow),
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
        let (has_group2, env_uploaded) = {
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
            } else if has_env {
                state.shadows.clear_for_env(gpu.device, gpu.queue)
            } else {
                state.shadows.clear();
                false
            };
            let active = has_shadow || has_env;
            state.sync_receive_group(gpu.device, active, shadow_changed || env_changed);
            (active && state.receive.is_some(), state.env.uploaded)
        };
        #[cfg(not(feature = "pbr"))]
        let (has_group2, env_uploaded) = {
            let _ = (has_shadow, shadow_changed);
            (false, 0u64)
        };
        let surfaces = state.build_ready_batches(gpu, scene, surface_assets, |batch| {
            let mut key = batch.pipeline.pipeline(scene_color_format, DEPTH_FORMAT, 1, PassKind::Color);
            #[cfg(not(feature = "pbr"))]
            {
                key.shading = Shading::Unlit;
            }
            key.shadows = has_group2 && key.shading == Shading::Pbr;
            key
        });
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
                #[cfg(feature = "shadows")]
                shadow,
                #[cfg(feature = "shadows")]
                casters: &casters,
                surfaces: &surfaces,
                #[cfg(feature = "sky")]
                sky,
                #[cfg(feature = "shader-registry")]
                use_post,
                #[cfg(feature = "shader-registry")]
                ready_effects: &ready_effects,
            },
            &mut stats,
        );

        stats.uploaded_bytes =
            instance_bytes.unwrap_or(0) + joint_bytes + size_of::<ViewGpu>() as u64 + state.cache.uploaded + env_uploaded;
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
