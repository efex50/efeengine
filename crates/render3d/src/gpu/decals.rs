//! Lazy GPU resources for projected box decals reading `Depth32Float` directly via a
//! non-filtering `Nearest` sampler (zero `R32Float` copy needed, WebGL2-safe).

use std::collections::{BTreeMap, HashMap};

use efeengine_core::bytemuck;
use efeengine_core::render::Gpu;
use efeengine_core::wgpu::{self, util::DeviceExt};

use super::cache::Cache;
use super::pipelines::{DECAL_WGSL, Pipelines, color_target_with_blend, group_layout, pipeline_layout, uniform_entry};
use crate::contract::{BlendMode, DecalInstanceGpu, DecalPassGpu, PreparedDecalDraw, RenderError};

const MIN_DECAL_INSTANCES: u64 = 16;

/// Unit cube `[-0.5, 0.5]^3`, outward CCW triangles.
const CUBE_VERTICES: [[f32; 3]; 8] = [
    [-0.5, -0.5, 0.5],
    [0.5, -0.5, 0.5],
    [0.5, 0.5, 0.5],
    [-0.5, 0.5, 0.5],
    [-0.5, -0.5, -0.5],
    [0.5, -0.5, -0.5],
    [0.5, 0.5, -0.5],
    [-0.5, 0.5, -0.5],
];
const CUBE_INDICES: [u16; 36] = [
    0, 1, 2, 0, 2, 3, // +Z
    5, 4, 7, 5, 7, 6, // -Z
    1, 5, 6, 1, 6, 2, // +X
    4, 0, 3, 4, 3, 7, // -X
    3, 2, 6, 3, 6, 7, // +Y
    4, 5, 1, 4, 1, 0, // -Y
];

const CUBE_ATTRS: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];
const INSTANCE_ATTRS: [wgpu::VertexAttribute; 9] = wgpu::vertex_attr_array![
    1 => Float32x4,
    2 => Float32x4,
    3 => Float32x4,
    4 => Float32x4,
    5 => Float32x4,
    6 => Float32x4,
    7 => Float32x4,
    8 => Float32x4,
    9 => Float32x4
];

pub(super) struct DecalPass {
    module: wgpu::ShaderModule,
    group0_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    uniform: wgpu::Buffer,
    depth_sampler: wgpu::Sampler,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    instances: Option<wgpu::Buffer>,
    /// Cached per window `(is_post, depth_generation, group0)`.
    groups: BTreeMap<u32, (bool, u64, wgpu::BindGroup)>,
    pipelines: HashMap<(wgpu::TextureFormat, BlendMode, bool), wgpu::RenderPipeline>,
}

impl DecalPass {
    pub(super) fn new(device: &wgpu::Device, shared: &Pipelines) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d decal"),
            source: wgpu::ShaderSource::Wgsl(DECAL_WGSL.into()),
        });
        let group0_layout = group_layout(
            device,
            "render3d decal pass",
            &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, size_of::<DecalPassGpu>()),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                    count: None,
                },
            ],
        );
        let pipeline_layout = pipeline_layout(device, &[&group0_layout, &shared.material_layout]);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d decal pass"),
            size: size_of::<DecalPassGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let depth_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("render3d decal depth"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("render3d decal cube"),
            contents: bytemuck::cast_slice(&CUBE_VERTICES),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("render3d decal indices"),
            contents: bytemuck::cast_slice(&CUBE_INDICES),
            usage: wgpu::BufferUsages::INDEX,
        });
        Self {
            module,
            group0_layout,
            pipeline_layout,
            uniform,
            depth_sampler,
            vertices,
            indices,
            instances: None,
            groups: BTreeMap::new(),
            pipelines: HashMap::new(),
        }
    }

    pub(super) fn pipeline_count(&self) -> usize {
        self.pipelines.len()
    }

    pub(super) fn retain(&mut self, keep: impl Fn(u32) -> bool) {
        self.groups.retain(|&w, _| keep(w));
    }

    pub(super) fn drop_window(&mut self, window: u32) {
        self.groups.remove(&window);
    }

    pub(super) fn upload(
        &mut self,
        gpu: &Gpu<'_>,
        pass: &DecalPassGpu,
        instances: &[DecalInstanceGpu],
        limit: u64,
    ) -> Result<u64, RenderError> {
        let bytes: &[u8] = bytemuck::cast_slice(instances);
        let needed = bytes.len() as u64;
        let limit = limit.min(gpu.device.limits().max_buffer_size);
        if needed > limit {
            return Err(RenderError::Budget { what: "decal instances", needed, limit });
        }
        if needed == 0 {
            return Ok(0);
        }
        let had = self.instances.as_ref().map_or(0, wgpu::Buffer::size);
        if needed > had {
            let size = (had * 2).max(MIN_DECAL_INSTANCES * size_of::<DecalInstanceGpu>() as u64).min(limit).max(needed);
            self.instances = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("render3d decals"),
                size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let uniform = DecalPassGpu { viewport: [0.0, 0.0, gpu.size.0 as f32, gpu.size.1 as f32], ..*pass };
        gpu.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        if let Some(buffer) = &self.instances {
            gpu.queue.write_buffer(buffer, 0, bytes);
        }
        Ok(needed + size_of::<DecalPassGpu>() as u64)
    }

    pub(super) fn ensure_pipeline(&mut self, device: &wgpu::Device, color: wgpu::TextureFormat, blend: BlendMode, mirrored: bool) {
        let blend = match blend {
            BlendMode::Additive => BlendMode::Additive,
            BlendMode::Opaque | BlendMode::Alpha => BlendMode::Alpha,
        };
        let key = (color, blend, mirrored);
        if self.pipelines.contains_key(&key) {
            return;
        }
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("render3d decal"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("vs_decal"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[
                    Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<[f32; 3]>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &CUBE_ATTRS,
                    }),
                    Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<DecalInstanceGpu>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &INSTANCE_ATTRS,
                    }),
                ],
            },
            // Front-face culling draws the back faces so decals keep rendering when the camera is inside the box.
            primitive: wgpu::PrimitiveState {
                front_face: if mirrored { wgpu::FrontFace::Cw } else { wgpu::FrontFace::Ccw },
                cull_mode: Some(wgpu::Face::Front),
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some("fs_decal"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(color_target_with_blend(color, blend))],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert(key, pipeline);
    }

    pub(super) fn prepare_group(
        &mut self,
        device: &wgpu::Device,
        window: u32,
        is_post: bool,
        generation: u64,
        depth_view: &wgpu::TextureView,
    ) {
        if self.groups.get(&window).is_some_and(|&(p, g, _)| p == is_post && g == generation) {
            return;
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d decal pass"),
            layout: &self.group0_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(depth_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.depth_sampler) },
            ],
        });
        self.groups.insert(window, (is_post, generation, group));
    }

    pub(super) fn draw_all(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        window: u32,
        cache: &Cache,
        color: wgpu::TextureFormat,
        draws: &[PreparedDecalDraw],
    ) -> u32 {
        let (Some(buffer), Some((_, _, group0))) = (self.instances.as_ref(), self.groups.get(&window)) else {
            return 0;
        };
        pass.set_bind_group(0, group0, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
        let stride = size_of::<DecalInstanceGpu>() as u64;
        let mut draw_calls = 0u32;
        for draw in draws {
            let blend = match draw.blend {
                BlendMode::Additive => BlendMode::Additive,
                BlendMode::Opaque | BlendMode::Alpha => BlendMode::Alpha,
            };
            let (Some(pipeline), Some(material)) = (self.pipelines.get(&(color, blend, draw.mirrored)), cache.get_material(draw.material))
            else {
                continue;
            };
            let start = u64::from(draw.first_instance) * stride;
            let end = start + u64::from(draw.instance_count) * stride;
            if end > buffer.size() || draw.instance_count == 0 {
                continue;
            }
            pass.set_pipeline(pipeline);
            pass.set_bind_group(1, material, &[]);
            pass.set_vertex_buffer(1, buffer.slice(start..end));
            pass.draw_indexed(0..36, 0, 0..draw.instance_count);
            draw_calls += 1;
        }
        draw_calls
    }
}
