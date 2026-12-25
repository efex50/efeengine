//! The shader modules of the meshes, their bind group layouts and the pipelines made from them
//! on demand.

use std::collections::HashMap;

use efeengine_core::wgpu;

use crate::contract::{
    AlphaMode, CullMode, InstanceGpu, JointGpu, MAX_JOINTS, MaterialGpu, PassKind, PipelineKey, Shading, ShadowGpu, SkinVertex, Vertex,
    VertexKind, ViewGpu,
};

/// The whole forward shader: `forward.wgsl` with the lighting, the shadow receiver and the
/// skinned vertex stage appended.
const SHADER: &str = concat!(
    include_str!("../shaders/forward.wgsl"),
    include_str!("../shaders/lighting.wgsl"),
    include_str!("../shaders/receive.wgsl"),
    include_str!("../shaders/skin.wgsl"),
    include_str!("../shaders/skin_forward.wgsl")
);
const CASTER: &str =
    concat!(include_str!("../shaders/caster.wgsl"), include_str!("../shaders/skin.wgsl"), include_str!("../shaders/skin_caster.wgsl"));

/// The part of the palette buffer one draw sees.
pub(super) const PALETTE_BYTES: u64 = (MAX_JOINTS * size_of::<JointGpu>()) as u64;

const VERTEX: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4];
const INSTANCE: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
    4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4, 10 => Float32x4
];

const SKIN: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![11 => Uint16x4, 12 => Float32x4];

/// Device-bound: dropped and rebuilt with the device.
pub(super) struct Pipelines {
    forward: wgpu::ShaderModule,
    caster: wgpu::ShaderModule,
    pub(super) view_layout: wgpu::BindGroupLayout,
    pub(super) material_layout: wgpu::BindGroupLayout,
    /// Group 0 of the shadow pass.
    pub(super) caster_layout: wgpu::BindGroupLayout,
    /// Group 2 of the forward pass: uniform, map, comparison sampler.
    pub(super) receive_layout: wgpu::BindGroupLayout,
    plain: wgpu::PipelineLayout,
    receiving: wgpu::PipelineLayout,
    casting: wgpu::PipelineLayout,
    casting_masked: wgpu::PipelineLayout,
    /// Group 3 of skinned draws: the palette, at a dynamic offset.
    pub(super) joints_layout: wgpu::BindGroupLayout,
    /// The four layouts above with group 3, in the same order.
    skinned: [wgpu::PipelineLayout; 4],
    cache: HashMap<PipelineKey, wgpu::RenderPipeline>,
}

pub(super) fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages, size: usize) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size as u64),
        },
        count: None,
    }
}

pub(super) fn group_layout(device: &wgpu::Device, label: &str, entries: &[wgpu::BindGroupLayoutEntry]) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries })
}

pub(super) fn pipeline_layout(device: &wgpu::Device, groups: &[&wgpu::BindGroupLayout]) -> wgpu::PipelineLayout {
    let groups: Vec<_> = groups.iter().map(|&g| Some(g)).collect();
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("render3d"),
        bind_group_layouts: &groups,
        immediate_size: 0,
    })
}

impl Pipelines {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let module = |label, source: &str| {
            device
                .create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(source.into()) })
        };
        let view_layout =
            group_layout(device, "render3d view", &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, size_of::<ViewGpu>())]);
        let mut entries = vec![uniform_entry(0, wgpu::ShaderStages::FRAGMENT, size_of::<MaterialGpu>())];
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
        let material_layout = group_layout(device, "render3d material", &entries);
        let caster_layout =
            group_layout(device, "render3d caster", &[uniform_entry(0, wgpu::ShaderStages::VERTEX, size_of::<ShadowGpu>())]);
        let receive_layout = group_layout(
            device,
            "render3d receive",
            &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT, size_of::<ShadowGpu>()),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        );
        let joints_layout = group_layout(
            device,
            "render3d joints",
            &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(PALETTE_BYTES),
                },
                count: None,
            }],
        );
        let skinned = [
            [Some(&view_layout), Some(&material_layout), None],
            [Some(&view_layout), Some(&material_layout), Some(&receive_layout)],
            [Some(&caster_layout), None, None],
            [Some(&caster_layout), Some(&material_layout), None],
        ]
        .map(|[a, b, c]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("render3d skinned"),
                bind_group_layouts: &[a, b, c, Some(&joints_layout)],
                immediate_size: 0,
            })
        });
        Self {
            joints_layout,
            skinned,
            forward: module("render3d forward", SHADER),
            caster: module("render3d caster", CASTER),
            plain: pipeline_layout(device, &[&view_layout, &material_layout]),
            receiving: pipeline_layout(device, &[&view_layout, &material_layout, &receive_layout]),
            casting: pipeline_layout(device, &[&caster_layout]),
            casting_masked: pipeline_layout(device, &[&caster_layout, &material_layout]),
            view_layout,
            material_layout,
            caster_layout,
            receive_layout,
            cache: HashMap::new(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.cache.len()
    }

    pub(super) fn get(&mut self, device: &wgpu::Device, key: PipelineKey) -> &wgpu::RenderPipeline {
        if !self.cache.contains_key(&key) {
            let pipeline = self.create(device, key);
            self.cache.insert(key, pipeline);
        }
        &self.cache[&key]
    }

    fn create(&self, device: &wgpu::Device, key: PipelineKey) -> wgpu::RenderPipeline {
        let PipelineKey { color, depth, samples, pass, shading, alpha, cull, mirrored, vertex, shadows } = key;
        // In the forward pass the alpha test is a flag of the material uniform, so both modes
        // share their code; the shadow pass has a fragment stage only for masked casters.
        let (module, layout, vertex_entry, fragment_entry) = match (pass, shading, shadows) {
            (PassKind::Color, Shading::Unlit, _) => (&self.forward, &self.plain, "vs_main", Some("fs_unlit")),
            (PassKind::Color, Shading::Pbr, false) => (&self.forward, &self.plain, "vs_main", Some("fs_pbr")),
            (PassKind::Color, Shading::Pbr, true) => (&self.forward, &self.receiving, "vs_main", Some("fs_pbr_shadowed")),
            (PassKind::Shadow, ..) => match alpha {
                AlphaMode::Opaque => (&self.caster, &self.casting, "vs_caster", None),
                AlphaMode::Mask => (&self.caster, &self.casting_masked, "vs_caster", Some("fs_caster_masked")),
            },
        };
        let skinned = vertex == VertexKind::Skinned;
        let (layout, vertex_entry) = if skinned {
            let [plain, receiving, casting, masked] = &self.skinned;
            match (pass, shading, shadows, alpha) {
                (PassKind::Color, Shading::Pbr, true, _) => (receiving, "vs_skinned"),
                (PassKind::Color, ..) => (plain, "vs_skinned"),
                (PassKind::Shadow, _, _, AlphaMode::Opaque) => (casting, "vs_caster_skinned"),
                (PassKind::Shadow, _, _, AlphaMode::Mask) => (masked, "vs_caster_skinned"),
            }
        } else {
            (layout, vertex_entry)
        };
        let buffer =
            |stride: usize, step_mode, attributes| Some(wgpu::VertexBufferLayout { array_stride: stride as u64, step_mode, attributes });
        let targets = [(pass == PassKind::Color).then_some(wgpu::ColorTargetState {
            format: color,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })];
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("render3d mesh"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(vertex_entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[
                    buffer(size_of::<Vertex>(), wgpu::VertexStepMode::Vertex, &VERTEX),
                    buffer(size_of::<InstanceGpu>(), wgpu::VertexStepMode::Instance, &INSTANCE),
                    buffer(size_of::<SkinVertex>(), wgpu::VertexStepMode::Vertex, &SKIN),
                ][..if skinned { 3 } else { 2 }],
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
            fragment: fragment_entry.map(|entry| wgpu::FragmentState {
                module,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: if pass == PassKind::Color { &targets } else { &[] },
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}
