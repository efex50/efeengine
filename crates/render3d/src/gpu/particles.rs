//! Lazy GPU resources for instanced camera-facing billboard particles.

use std::collections::HashMap;

use efeengine_core::bytemuck;
use efeengine_core::render::Gpu;
use efeengine_core::wgpu::{self, util::DeviceExt};

use super::cache::Cache;
use super::pipelines::{PARTICLE_WGSL, Pipelines, color_target_with_blend, forward_depth_with_write, pipeline_layout};
use crate::contract::{BlendMode, MaterialGpu, ParticleInstanceGpu, PreparedParticleDraw, RenderError};

const MIN_PARTICLE_INSTANCES: u64 = 64;

const QUAD_VERTICES: [[f32; 4]; 4] = [[-0.5, -0.5, 0.0, 1.0], [0.5, -0.5, 1.0, 1.0], [0.5, 0.5, 1.0, 0.0], [-0.5, 0.5, 0.0, 0.0]];
const QUAD_INDICES: [u16; 6] = [0, 1, 2, 0, 2, 3];

const QUAD_ATTRS: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2];
const INSTANCE_ATTRS: [wgpu::VertexAttribute; 3] = wgpu::vertex_attr_array![2 => Float32x4, 3 => Float32x4, 4 => Float32x4];

pub(super) struct ParticlePass {
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    white_material: wgpu::BindGroup,
    instances: Option<wgpu::Buffer>,
    pipelines: HashMap<(wgpu::TextureFormat, wgpu::TextureFormat, BlendMode), wgpu::RenderPipeline>,
}

impl ParticlePass {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue, shared: &Pipelines) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d particle"),
            source: wgpu::ShaderSource::Wgsl(PARTICLE_WGSL.into()),
        });
        let layout = pipeline_layout(device, &[&shared.view_layout, &shared.material_layout]);
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("render3d particle quad"),
            contents: bytemuck::cast_slice(&QUAD_VERTICES),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("render3d particle indices"),
            contents: bytemuck::cast_slice(&QUAD_INDICES),
            usage: wgpu::BufferUsages::INDEX,
        });
        let white_material = create_white_material(device, queue, &shared.material_layout);
        Self { module, layout, vertices, indices, white_material, instances: None, pipelines: HashMap::new() }
    }

    pub(super) fn pipeline_count(&self) -> usize {
        self.pipelines.len()
    }

    pub(super) fn upload(&mut self, gpu: &Gpu<'_>, instances: &[ParticleInstanceGpu], limit: u64) -> Result<u64, RenderError> {
        let bytes: &[u8] = bytemuck::cast_slice(instances);
        let needed = bytes.len() as u64;
        let limit = limit.min(gpu.device.limits().max_buffer_size);
        if needed > limit {
            return Err(RenderError::Budget { what: "particle instances", needed, limit });
        }
        if needed == 0 {
            return Ok(0);
        }
        let had = self.instances.as_ref().map_or(0, wgpu::Buffer::size);
        if needed > had {
            let size = (had * 2).max(MIN_PARTICLE_INSTANCES * size_of::<ParticleInstanceGpu>() as u64).min(limit).max(needed);
            self.instances = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("render3d particles"),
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

    pub(super) fn ensure_pipeline(
        &mut self,
        device: &wgpu::Device,
        color: wgpu::TextureFormat,
        depth: wgpu::TextureFormat,
        blend: BlendMode,
    ) {
        let key = (color, depth, blend);
        if self.pipelines.contains_key(&key) {
            return;
        }
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("render3d particle"),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("vs_particle"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[
                    Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<[f32; 4]>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &QUAD_ATTRS,
                    }),
                    Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<ParticleInstanceGpu>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &INSTANCE_ATTRS,
                    }),
                ],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..wgpu::PrimitiveState::default() },
            depth_stencil: Some(forward_depth_with_write(depth, blend == BlendMode::Opaque)),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some(if blend == BlendMode::Opaque { "fs_particle_opaque" } else { "fs_particle" }),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(color_target_with_blend(color, blend))],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert(key, pipeline);
    }

    pub(super) fn draw_one(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        cache: &Cache,
        color: wgpu::TextureFormat,
        depth: wgpu::TextureFormat,
        draw: &PreparedParticleDraw,
    ) -> Option<u32> {
        let buffer = self.instances.as_ref()?;
        let pipeline = self.pipelines.get(&(color, depth, draw.blend))?;
        let material = if draw.material.owner == 0 { &self.white_material } else { cache.get_material(draw.material)? };
        let stride = size_of::<ParticleInstanceGpu>() as u64;
        let start = u64::from(draw.first_instance) * stride;
        let end = start + u64::from(draw.instance_count) * stride;
        if end > buffer.size() || draw.instance_count == 0 {
            return None;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, material, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_vertex_buffer(1, buffer.slice(start..end));
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
        pass.draw_indexed(0..6, 0, 0..draw.instance_count);
        Some(draw.instance_count)
    }
}

fn create_white_material(device: &wgpu::Device, queue: &wgpu::Queue, layout: &wgpu::BindGroupLayout) -> wgpu::BindGroup {
    let pixel = |format, rgba: [u8; 4]| {
        device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("render3d particle white"),
                    size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &rgba,
            )
            .create_view(&wgpu::TextureViewDescriptor::default())
    };
    let white_srgb = pixel(wgpu::TextureFormat::Rgba8UnormSrgb, [255; 4]);
    #[cfg(feature = "pbr")]
    let white_lin = pixel(wgpu::TextureFormat::Rgba8Unorm, [255; 4]);
    #[cfg(feature = "pbr")]
    let flat_normal = pixel(wgpu::TextureFormat::Rgba8Unorm, [128, 128, 255, 255]);
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("render3d particle sampler"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("render3d particle material"),
        contents: bytemuck::bytes_of(&MaterialGpu {
            base_color: [1.0; 4],
            factors: [0.0, 1.0, 1.0, 0.0],
            flags: [MaterialGpu::FLAG_UNLIT | MaterialGpu::FLAG_BLEND, 0, 0, 0],
        }),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    #[cfg(feature = "pbr")]
    let entries = [
        wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&white_srgb) },
        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&white_lin) },
        wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&sampler) },
        wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&flat_normal) },
        wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(&sampler) },
    ];
    #[cfg(not(feature = "pbr"))]
    let entries = [
        wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&white_srgb) },
        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
    ];
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("render3d particle white"), layout, entries: &entries })
}
