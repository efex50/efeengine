//! The shader module, the two bind group layouts and the pipelines made from them on demand.

use std::collections::HashMap;

use efeengine_core::wgpu;

use crate::contract::{AlphaMode, CullMode, InstanceGpu, PassKind, PipelineKey, Shading, Vertex, VertexKind, ViewGpu};

/// The whole shader: `forward.wgsl` with the lighting appended.
pub(super) const SHADER: &str = concat!(include_str!("../shaders/forward.wgsl"), include_str!("../shaders/lighting.wgsl"));

const VERTEX: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4];
const INSTANCE: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
    4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4, 10 => Float32x4
];

/// Device-bound: dropped and rebuilt with the device.
pub(super) struct Pipelines {
    module: wgpu::ShaderModule,
    pub(super) view_layout: wgpu::BindGroupLayout,
    pub(super) material_layout: wgpu::BindGroupLayout,
    layout: wgpu::PipelineLayout,
    cache: HashMap<PipelineKey, wgpu::RenderPipeline>,
}

impl Pipelines {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d forward"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let uniform = |binding, visibility, size: usize| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size as u64),
            },
            count: None,
        };
        let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("render3d view"),
            entries: &[uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT, size_of::<ViewGpu>())],
        });
        let mut entries = vec![uniform(0, wgpu::ShaderStages::FRAGMENT, size_of::<crate::contract::MaterialGpu>())];
        for map in 0..3 {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 1 + 2 * map,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 2 + 2 * map,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            });
        }
        let material_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("render3d material"), entries: &entries });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("render3d forward"),
            bind_group_layouts: &[Some(&view_layout), Some(&material_layout)],
            immediate_size: 0,
        });
        Self { module, view_layout, material_layout, layout, cache: HashMap::new() }
    }

    pub(super) fn len(&self) -> usize {
        self.cache.len()
    }

    pub(super) fn get(&mut self, device: &wgpu::Device, key: PipelineKey) -> &wgpu::RenderPipeline {
        self.cache.entry(key).or_insert_with(|| create(device, &self.module, &self.layout, key))
    }
}

fn create(device: &wgpu::Device, module: &wgpu::ShaderModule, layout: &wgpu::PipelineLayout, key: PipelineKey) -> wgpu::RenderPipeline {
    let PipelineKey { color, depth, samples, pass, shading, alpha, cull, mirrored, vertex } = key;
    match (pass, vertex) {
        (PassKind::Color, VertexKind::Static) => {}
    }
    // The alpha test is a flag of the material uniform, so both modes share their code.
    match alpha {
        AlphaMode::Opaque | AlphaMode::Mask => {}
    }
    let entry = match shading {
        Shading::Unlit => "fs_unlit",
        Shading::Pbr => "fs_pbr",
    };
    let buffer =
        |stride: usize, step_mode, attributes| Some(wgpu::VertexBufferLayout { array_stride: stride as u64, step_mode, attributes });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("render3d forward"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[
                buffer(size_of::<Vertex>(), wgpu::VertexStepMode::Vertex, &VERTEX),
                buffer(size_of::<InstanceGpu>(), wgpu::VertexStepMode::Instance, &INSTANCE),
            ],
        },
        primitive: wgpu::PrimitiveState {
            // a mirroring transform reverses the winding
            front_face: if mirrored { wgpu::FrontFace::Cw } else { wgpu::FrontFace::Ccw },
            cull_mode: match cull {
                CullMode::Back => Some(wgpu::Face::Back),
                CullMode::None => None,
            },
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: depth,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState { count: samples, ..wgpu::MultisampleState::default() },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(entry),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState { format: color, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    })
}
