//! Uploading batch assets (geometries, materials), instance buffers, and custom material lookup.

use efeengine_core::bytemuck;
use efeengine_core::render::Gpu;
use efeengine_core::wgpu;

use super::State;
use super::passes::ReadyBatch;
#[cfg(feature = "shadows")]
use crate::contract::AlphaMode;
#[cfg(any(feature = "shadows", feature = "shader-registry"))]
use crate::contract::PassKind;
use crate::contract::{Batch, InstanceGpu, MaterialKey, PipelineKey, PreparedView, RenderError, Scene3DFrame, VertexKind};
#[cfg(feature = "shader-registry")]
use crate::shader::ShaderId;

/// Instances the buffer holds at least.
const MIN_INSTANCES: u64 = 64;

impl State {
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
}
