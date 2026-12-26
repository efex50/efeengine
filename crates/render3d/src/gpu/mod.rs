//! The forward renderer in the engine's `Renderer3D` slot: per window a shadow pass if something
//! casts, then one pass with a depth buffer (surfaces, then the sky), before the 2D pass. Only
//! what WebGL2 can do: uniform buffers, sliced instance buffers, base vertex and first instance 0.

mod cache;
#[cfg(feature = "shader-registry")]
mod custom;
#[cfg(feature = "skinning")]
mod joints;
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
#[cfg(feature = "skinning")]
use joints::Joints;
use pipelines::Pipelines;
#[cfg(feature = "shader-registry")]
use post::{DepthSlot, PostTargets, SCENE_COLOR_FORMAT, clear_color_attachment, prepare_post_groups, run_effect_pass};
#[cfg(feature = "shadows")]
use shadow::Shadows;
#[cfg(feature = "sky")]
use sky::SkyPass;
use targets::Targets;

use crate::contract::{
    AlphaMode, Batch, DEPTH_FORMAT, InstanceGpu, PassKind, PipelineKey, PreparedView, Render3DStats, RenderError, Scene3DFrame, Shading,
    VertexKind, ViewGpu,
};
use crate::prepare::{PrepareScratch, prepare_view};
use crate::settings::{Diagnostics, Render3DStatus};
#[cfg(feature = "shader-registry")]
use crate::shader::ShaderId;

/// Instances the buffer holds at least.
const MIN_INSTANCES: u64 = 64;

#[cfg(feature = "shader-registry")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum BoundGroup2 {
    None,
    Shadow,
    Custom(ShaderId),
}

struct ReadyBatch<'b> {
    key: PipelineKey,
    batch: &'b Batch,
    #[cfg(feature = "shader-registry")]
    custom: Option<ShaderId>,
}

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

    /// Upload what `batches` need and make their pipelines; the drawable ones and their keys.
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
        for batch in batches {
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

    /// Record the draws of `ready`; the number of instances drawn.
    fn draw_batches(
        &mut self,
        gpu: &Gpu<'_>,
        pass: &mut wgpu::RenderPass<'_>,
        ready: &[ReadyBatch<'_>],
        #[cfg(feature = "shader-registry")] scene: &Scene3DFrame,
        #[cfg(feature = "shader-registry")] shadow_receive: Option<&wgpu::BindGroup>,
    ) -> (u32, u32) {
        let (mut draws, mut instances) = (0, 0);
        #[cfg(feature = "shader-registry")]
        let mut bound_group2 = if shadow_receive.is_some() { BoundGroup2::Shadow } else { BoundGroup2::None };
        for item in ready {
            let (key, batch) = (item.key, item.batch);
            let bare = key.pass == PassKind::Shadow && key.alpha == AlphaMode::Opaque;
            let (Some(geometry), Some(buffer)) = (self.cache.get_geometry(batch.geometry), self.instances.as_ref()) else { continue };
            if !bare {
                let Some(material) = self.cache.get_material(batch.material) else { continue };
                pass.set_bind_group(1, material, &[]);
            }
            let stride = size_of::<InstanceGpu>() as u64;
            let start = u64::from(batch.first_instance) * stride;
            let end = start + u64::from(batch.instance_count) * stride;
            #[cfg(feature = "skinning")]
            if key.vertex == VertexKind::Skinned {
                let Some(skin) = &geometry.skin else { continue };
                if !self.joints.bind(pass, batch.joints) {
                    continue;
                }
                pass.set_vertex_buffer(2, skin.slice(..));
            }
            #[cfg(feature = "shader-registry")]
            if let Some(id) = item.custom
                && let Some(draw) = scene.shaders.materials.get(&batch.material.owner)
                && let Some(pipeline) = self.custom.material_pipeline(draw, key)
                && let Some(group) = self.custom.material_group(id)
            {
                if bound_group2 != BoundGroup2::Custom(id) {
                    pass.set_bind_group(2, group, &[]);
                    bound_group2 = BoundGroup2::Custom(id);
                }
                pass.set_pipeline(pipeline);
            } else {
                if key.shadows
                    && let Some(receive) = shadow_receive
                    && bound_group2 != BoundGroup2::Shadow
                {
                    pass.set_bind_group(2, receive, &[]);
                    bound_group2 = BoundGroup2::Shadow;
                }
                pass.set_pipeline(self.pipelines.get(gpu.device, key));
            }
            #[cfg(not(feature = "shader-registry"))]
            pass.set_pipeline(self.pipelines.get(gpu.device, key));
            pass.set_vertex_buffer(0, geometry.vertices.slice(..));
            pass.set_vertex_buffer(1, buffer.slice(start..end));
            pass.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..batch.index_count.min(geometry.index_count), 0, 0..batch.instance_count);
            draws += 1;
            instances += batch.instance_count;
        }
        (draws, instances)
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
            shadow_map: s.shadows.map.as_ref().map_or(0, |m| m.size),
            #[cfg(not(feature = "shadows"))]
            shadow_map: 0,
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
        #[cfg(feature = "shadows")]
        let (shadow, casters) = {
            if scene.shadow_light.is_none() {
                state.shadows.map = None;
            }
            let shadow = view.shadow.as_ref().filter(|_| drawable);
            if let Some(shadow) = shadow {
                let size = shadow.map_size.min(gpu.device.limits().max_texture_dimension_2d);
                state.shadows.prepare(gpu.device, gpu.queue, &state.pipelines, size, &shadow.uniform);
            }
            let casters = shadow.map_or(&[][..], |s| &s.batches);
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
            (shadow, casters)
        };
        #[cfg(feature = "shadows")]
        let has_shadow = shadow.is_some();
        #[cfg(not(feature = "shadows"))]
        let has_shadow = false;
        let surfaces = if drawable { &view.batches[..] } else { &[] };
        let surfaces = state.upload_batches(
            gpu,
            scene,
            view,
            surfaces,
            |batch| {
                let mut key = batch.pipeline.pipeline(scene_color_format, DEPTH_FORMAT, 1, PassKind::Color);
                #[cfg(not(feature = "pbr"))]
                {
                    key.shading = Shading::Unlit;
                }
                key.shadows = has_shadow && key.shading == Shading::Pbr;
                key
            },
            &mut stats.missing_assets,
            &mut error,
        );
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

        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("render3d") });
        (stats.shadow_draw_calls, stats.shadow_instances) = (0, 0);
        // taken out while the passes borrow `state` mutably
        #[cfg(feature = "shadows")]
        let map = state.shadows.map.take();
        #[cfg(feature = "shadows")]
        if let (Some(map), Some(_)) = (&map, shadow) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(depth_attachment(&map.view, wgpu::StoreOp::Store)),
                ..Default::default()
            });
            pass.set_bind_group(0, &state.shadows.caster, &[]);
            (stats.shadow_draw_calls, stats.shadow_instances) = state.draw_batches(
                gpu,
                &mut pass,
                &casters,
                #[cfg(feature = "shader-registry")]
                scene,
                #[cfg(feature = "shader-registry")]
                None,
            );
        }
        #[cfg(feature = "shader-registry")]
        let post_views = if use_post { state.post.views(gpu.window) } else { None };
        #[cfg(feature = "shader-registry")]
        let forward_to_post = post_views.is_some();
        #[cfg(not(feature = "shader-registry"))]
        let forward_to_post = false;
        {
            #[cfg(feature = "shader-registry")]
            let (color_att, depth_att) = match post_views {
                Some((color_a, depth, _)) => {
                    (clear_color_attachment(color_a, clear_color), DepthSlot::Borrowed(depth, wgpu::StoreOp::Store))
                }
                None => {
                    let depth = state.targets.depth(gpu.device, gpu.window, gpu.size).clone();
                    (color_attachment(target, clear_color), DepthSlot::Owned(depth))
                }
            };
            #[cfg(not(feature = "shader-registry"))]
            let depth = state.targets.depth(gpu.device, gpu.window, gpu.size).clone();
            #[cfg(feature = "shader-registry")]
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d forward"),
                color_attachments: &[Some(color_att)],
                depth_stencil_attachment: Some(depth_att.as_attachment()),
                ..Default::default()
            });
            #[cfg(not(feature = "shader-registry"))]
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d forward"),
                color_attachments: &[Some(color_attachment(target, clear_color))],
                depth_stencil_attachment: Some(depth_attachment(&depth, wgpu::StoreOp::Discard)),
                ..Default::default()
            });
            pass.set_bind_group(0, &state.view_group, &[]);
            #[cfg(feature = "shadows")]
            let shadow_receive = match (&map, shadow) {
                (Some(map), Some(_)) => {
                    pass.set_bind_group(2, &map.receive, &[]);
                    Some(&map.receive)
                }
                _ => None,
            };
            #[cfg(not(feature = "shadows"))]
            let shadow_receive: Option<&wgpu::BindGroup> = None;
            #[cfg(not(feature = "shader-registry"))]
            let _ = shadow_receive;
            (stats.draw_calls, stats.instances) = state.draw_batches(
                gpu,
                &mut pass,
                &surfaces,
                #[cfg(feature = "shader-registry")]
                scene,
                #[cfg(feature = "shader-registry")]
                shadow_receive,
            );
            #[cfg(feature = "sky")]
            if let Some(sky) = sky {
                state.sky.draw(&mut pass, &state.cache, sky);
            }
        }
        #[cfg(feature = "shader-registry")]
        if forward_to_post && let Some((color_a, _, color_b)) = state.post.views(gpu.window) {
            state.post.copy_depth(&mut encoder, gpu.window);
            for (pos, &eff_idx) in ready_effects.iter().enumerate() {
                let draw = &scene.shaders.effects[eff_idx];
                let is_final = pos + 1 == ready_effects.len();
                let src_is_b = pos % 2 == 1;
                let dst_format = if is_final { gpu.surface_format } else { SCENE_COLOR_FORMAT };
                let Some(pipeline) = state.custom.effect_pipeline(draw, dst_format) else { continue };
                let Some(group) = state.post.effect_group(gpu.window, draw.id, src_is_b) else { continue };
                let dst_attachment = if is_final {
                    color_attachment(target, clear_color)
                } else {
                    clear_color_attachment(if src_is_b { color_a } else { color_b.unwrap_or(color_a) }, [0.0, 0.0, 0.0, 1.0])
                };
                run_effect_pass(&mut encoder, dst_attachment, pipeline, &state.view_group, group);
            }
        }
        #[cfg(not(feature = "shader-registry"))]
        let _ = forward_to_post;
        #[cfg(feature = "shadows")]
        {
            state.shadows.map = map;
        }
        // Submitted per window, so the next one may overwrite the shared buffers.
        gpu.queue.submit([encoder.finish()]);

        stats.uploaded_bytes = instance_bytes.unwrap_or(0) + joint_bytes + size_of::<ViewGpu>() as u64 + state.cache.uploaded;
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

/// Cleared to the far plane.
#[cfg(any(feature = "shadows", not(feature = "shader-registry")))]
fn depth_attachment(view: &wgpu::TextureView, store: wgpu::StoreOp) -> wgpu::RenderPassDepthStencilAttachment<'_> {
    wgpu::RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store }),
        stencil_ops: None,
    }
}

fn color_attachment<'a>(target: &Target<'a>, clear_color: [f32; 4]) -> wgpu::RenderPassColorAttachment<'a> {
    wgpu::RenderPassColorAttachment {
        view: target.view,
        resolve_target: None,
        depth_slice: None,
        ops: wgpu::Operations { load: target.load_op(clear_color), store: wgpu::StoreOp::Store },
    }
}

/// Initialise the target when there is nothing to draw.
fn clear(gpu: &Gpu<'_>, target: &Target<'_>, clear_color: [f32; 4]) {
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("render3d clear") });
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("render3d clear"),
        color_attachments: &[Some(color_attachment(target, clear_color))],
        ..Default::default()
    });
    gpu.queue.submit([encoder.finish()]);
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
