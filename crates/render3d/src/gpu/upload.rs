//! Uploading batch assets (geometries, materials), instance buffers, and custom material lookup.

use efeengine_core::bytemuck;
use efeengine_core::render::Gpu;
use efeengine_core::wgpu;

use super::State;
#[cfg(feature = "shader-registry")]
use super::custom::MaterialRequest;
use super::pass_helpers::ReadyBatch;
#[cfg(feature = "shadows")]
use crate::contract::AlphaMode;
#[cfg(any(feature = "shadows", feature = "shader-registry"))]
use crate::contract::PassKind;
use crate::contract::{Batch, InstanceGpu, MaterialKey, PipelineKey, PreparedView, RenderError, Scene3DFrame, VertexKind, ViewGpu};
#[cfg(feature = "shader-registry")]
use crate::shader::ShaderId;

/// Instances the buffer holds at least.
const MIN_INSTANCES: u64 = 64;

impl State {
    /// Stamp already-resident geometries, materials, and textures referenced by `view` with the
    /// current draw generation before any allocation invokes `Cache::reserve`. Performs no heap
    /// allocation.
    pub(super) fn touch_view_assets(&mut self, drawable: bool, view: &PreparedView) {
        if !drawable {
            return;
        }
        let instance_count = view.instances.len();
        #[cfg(feature = "skinning")]
        let joints = &self.joints;
        let cache = &mut self.cache;
        let mut touch_batch = |batch: &Batch, with_material: bool| {
            let end = batch.first_instance.checked_add(batch.instance_count);
            if batch.instance_count == 0 || end.is_none_or(|e| e as usize > instance_count) {
                return;
            }
            let skinned = batch.pipeline.vertex == VertexKind::Skinned;
            #[cfg(not(feature = "skinning"))]
            if skinned {
                return;
            }
            #[cfg(feature = "skinning")]
            if skinned && !joints.holds(batch.joints) {
                return;
            }
            cache.touch_geometry(batch.geometry);
            if with_material {
                cache.touch_material(batch.material);
            }
        };
        for batch in view.batches.iter().chain(&view.transparent_batches) {
            touch_batch(batch, true);
        }
        if let Some(vm) = &view.viewmodel {
            for batch in vm.opaque_batches.iter().chain(&vm.transparent_batches) {
                touch_batch(batch, true);
            }
        }
        #[cfg(feature = "shadows")]
        if let Some(shadow) = &view.shadow {
            for batch in &shadow.batches {
                touch_batch(batch, batch.pipeline.alpha != AlphaMode::Opaque);
            }
        }
        if !view.particle_instances.is_empty() {
            for draw in view.particle_draws.iter().chain(view.viewmodel.iter().flat_map(|vm| &vm.particle_draws)) {
                if draw.material.owner != 0 {
                    cache.touch_material(draw.material);
                }
            }
        }
        if view.decal_pass.is_some() {
            for draw in &view.decal_draws {
                if draw.material.owner != 0 {
                    cache.touch_material(draw.material);
                }
            }
        }
    }

    /// Upload geometries and materials for forward color `batches` before `env.prepare` runs so
    /// tight GPU budgets never evict active meshes to make room for an environment cubemap.
    pub(super) fn upload_batch_assets<'b>(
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

    pub(super) fn build_ready_batches<'b>(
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
    pub(super) fn upload_batches<'b>(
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

    #[cfg(feature = "shader-registry")]
    pub(super) fn pick_custom_material(&mut self, scene: &Scene3DFrame, batch: &Batch, key: PipelineKey) -> Option<ShaderId> {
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

    /// Upload standalone materials (and their owned images) referenced by particles or decals.
    pub(super) fn upload_effect_materials(
        &mut self,
        gpu: &Gpu<'_>,
        scene: &Scene3DFrame,
        keys: impl IntoIterator<Item = MaterialKey>,
        missing: &mut u32,
        error: &mut Option<String>,
    ) {
        let layout = &self.pipelines.material_layout;
        for key in keys {
            if key.owner == 0 {
                continue;
            }
            let Some(material) = scene.assets.material(key) else {
                *missing += 1;
                continue;
            };
            if let Err(e) = self.cache.material(gpu.device, gpu.queue, layout, &scene.assets, key, material) {
                *error = error.take().or(Some(e.to_string()));
            }
        }
    }

    /// Write the view's instances, growing the buffer geometrically up to `limit` bytes.
    pub(super) fn upload_instances(&mut self, gpu: &Gpu<'_>, instances: &[InstanceGpu], limit: u64) -> Result<u64, RenderError> {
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

    /// Lazily allocate and update the viewmodel `ViewGpu` uniform buffer and bind group.
    pub(super) fn ensure_viewmodel_view(&mut self, gpu: &Gpu<'_>, uniform: &ViewGpu) -> u64 {
        let (buffer, _) = self.viewmodel_view.get_or_insert_with(|| {
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("render3d viewmodel view"),
                size: size_of::<ViewGpu>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("render3d viewmodel view"),
                layout: &self.pipelines.view_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
            });
            (buffer, group)
        });
        gpu.queue.write_buffer(buffer, 0, bytemuck::bytes_of(uniform));
        size_of::<ViewGpu>() as u64
    }

    /// Maintain the lazy no-shadow group 2 bind group used by viewmodels with
    /// `receive_shadows == false` while environment IBL is active alongside world shadows.
    #[cfg(all(feature = "pbr", feature = "shadows"))]
    pub(super) fn sync_receive_no_shadow(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, active: bool, env_changed: bool) {
        if !active {
            self.receive_no_shadow = None;
            return;
        }
        let ((uniform, dir_view, sampler, point_view), created) = self.shadows.no_shadow_bind_resources(device, queue);
        if !created && !env_changed && self.receive_no_shadow.is_some() {
            return;
        }
        let Some((env_uniform, cube_view, env_sampler, lut_view)) = self.env.bind_resources(&self.cache) else {
            self.receive_no_shadow = None;
            return;
        };
        let entries = [
            wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(dir_view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(point_view) },
            wgpu::BindGroupEntry { binding: 4, resource: env_uniform.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(cube_view) },
            wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(env_sampler) },
            wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(lut_view) },
        ];
        self.receive_no_shadow = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d receive no shadow"),
            layout: &self.pipelines.receive_layout,
            entries: &entries,
        }));
        self.receive_no_shadow_builds += 1;
    }
}

/// Collect unique custom-material pipeline requests for both world and viewmodel batches.
#[cfg(feature = "shader-registry")]
pub(super) fn collect_material_requests(
    drawable: bool,
    scene: &Scene3DFrame,
    view: &PreparedView,
    world_format: wgpu::TextureFormat,
    vm_format: wgpu::TextureFormat,
) -> Vec<MaterialRequest> {
    let mut requests = Vec::new();
    if !drawable || scene.shaders.materials.is_empty() {
        return requests;
    }
    let mut seen = std::collections::HashSet::new();
    let mut push = |batches: &[Batch], color: wgpu::TextureFormat| {
        for batch in batches {
            if batch.material.standalone
                && batch.pipeline.vertex == VertexKind::Static
                && let Some(draw) = scene.shaders.materials.get(&batch.material.owner)
            {
                let req = MaterialRequest {
                    id: draw.id,
                    color,
                    blend: batch.pipeline.blend,
                    cull: batch.pipeline.cull,
                    mirrored: batch.pipeline.mirrored,
                };
                if seen.insert(req) {
                    requests.push(req);
                }
            }
        }
    };
    push(&view.batches, world_format);
    push(&view.transparent_batches, world_format);
    if let Some(vm) = &view.viewmodel {
        push(&vm.opaque_batches, vm_format);
        push(&vm.transparent_batches, vm_format);
    }
    requests
}
