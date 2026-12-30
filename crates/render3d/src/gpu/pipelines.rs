//! The shader modules of the meshes, their bind group layouts and the pipelines made from them
//! on demand.

use std::collections::HashMap;

use efeengine_core::wgpu;

#[cfg(feature = "shadows")]
use crate::contract::{AlphaMode, CasterGpu, ShadowGpu};
use crate::contract::{BlendMode, CullMode, InstanceGpu, MaterialGpu, PassKind, PipelineKey, Vertex, VertexKind, ViewGpu};
#[cfg(feature = "pbr")]
use crate::contract::{EnvGpu, Shading};
#[cfg(feature = "skinning")]
use crate::contract::{JointGpu, MAX_JOINTS, SkinVertex};

/// Generated forward WGSL for the active Cargo features.
#[doc(hidden)]
pub const FORWARD_WGSL: &str = include_str!(concat!(env!("OUT_DIR"), "/forward.wgsl"));
/// Generated shadow caster WGSL.
#[cfg(feature = "shadows")]
#[doc(hidden)]
pub const CASTER_WGSL: &str = include_str!(concat!(env!("OUT_DIR"), "/caster.wgsl"));
/// Generated fullscreen effect vertex WGSL.
#[doc(hidden)]
pub const FULLSCREEN_WGSL: &str = include_str!(concat!(env!("OUT_DIR"), "/fullscreen.wgsl"));
/// Generated particle billboard WGSL.
#[doc(hidden)]
pub const PARTICLE_WGSL: &str = include_str!(concat!(env!("OUT_DIR"), "/particle.wgsl"));
/// Generated projected box decal WGSL.
#[doc(hidden)]
pub const DECAL_WGSL: &str = include_str!(concat!(env!("OUT_DIR"), "/decal.wgsl"));

/// The part of the palette buffer one draw sees.
#[cfg(feature = "skinning")]
pub(super) const PALETTE_BYTES: u64 = (MAX_JOINTS * size_of::<JointGpu>()) as u64;

const VERTEX: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4];
const INSTANCE: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
    4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4, 10 => Float32x4
];

#[cfg(feature = "skinning")]
const SKIN: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![11 => Uint16x4, 12 => Float32x4];

/// Device-bound: dropped and rebuilt with the device.
pub(super) struct Pipelines {
    pub(super) forward: wgpu::ShaderModule,
    #[cfg(feature = "shadows")]
    caster: wgpu::ShaderModule,
    pub(super) view_layout: wgpu::BindGroupLayout,
    pub(super) material_layout: wgpu::BindGroupLayout,
    /// Group 0 of the shadow pass: one [`CasterGpu`] at a dynamic offset.
    #[cfg(feature = "shadows")]
    pub(super) caster_layout: wgpu::BindGroupLayout,
    /// Group 2 of the forward pass: bindings `0..=3` (shadows, when `shadows` is enabled) and
    /// bindings `4..=7` (environment lighting, when `pbr` is enabled).
    #[cfg(feature = "pbr")]
    pub(super) receive_layout: wgpu::BindGroupLayout,
    plain: wgpu::PipelineLayout,
    #[cfg(feature = "pbr")]
    receiving: wgpu::PipelineLayout,
    #[cfg(feature = "shadows")]
    casting: wgpu::PipelineLayout,
    #[cfg(feature = "shadows")]
    casting_masked: wgpu::PipelineLayout,
    /// Group 3 of skinned draws: the palette, at a dynamic offset.
    #[cfg(feature = "skinning")]
    pub(super) joints_layout: wgpu::BindGroupLayout,
    #[cfg(feature = "skinning")]
    skinned_plain: wgpu::PipelineLayout,
    #[cfg(all(feature = "skinning", feature = "pbr"))]
    skinned_receiving: wgpu::PipelineLayout,
    #[cfg(all(feature = "skinning", feature = "shadows"))]
    skinned_casting: wgpu::PipelineLayout,
    #[cfg(all(feature = "skinning", feature = "shadows"))]
    skinned_casting_masked: wgpu::PipelineLayout,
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

pub(super) fn static_vertex_buffers() -> [Option<wgpu::VertexBufferLayout<'static>>; 2] {
    [
        Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &VERTEX,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<InstanceGpu>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &INSTANCE,
        }),
    ]
}

pub(super) fn forward_primitive(cull: CullMode, mirrored: bool) -> wgpu::PrimitiveState {
    wgpu::PrimitiveState {
        // a mirroring transform reverses the winding
        front_face: if mirrored { wgpu::FrontFace::Cw } else { wgpu::FrontFace::Ccw },
        cull_mode: match cull {
            CullMode::Back => Some(wgpu::Face::Back),
            CullMode::None => None,
        },
        ..wgpu::PrimitiveState::default()
    }
}

pub(super) fn forward_depth_with_write(depth: wgpu::TextureFormat, write: bool) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: depth,
        depth_write_enabled: Some(write),
        depth_compare: Some(wgpu::CompareFunction::Less),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

pub(super) fn blend_state(blend: BlendMode) -> Option<wgpu::BlendState> {
    match blend {
        BlendMode::Opaque => None,
        BlendMode::Alpha => Some(wgpu::BlendState::ALPHA_BLENDING),
        BlendMode::Additive => Some(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        }),
    }
}

#[cfg(feature = "shader-registry")]
pub(super) fn color_target(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    color_target_with_blend(format, BlendMode::Opaque)
}

pub(super) fn color_target_with_blend(format: wgpu::TextureFormat, blend: BlendMode) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState { format, blend: blend_state(blend), write_mask: wgpu::ColorWrites::ALL }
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
        let map_count = if cfg!(feature = "pbr") { 3 } else { 1 };
        for map in 0..map_count {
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
        #[cfg(feature = "shadows")]
        let caster_layout = group_layout(
            device,
            "render3d caster",
            &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(size_of::<CasterGpu>() as u64),
                },
                count: None,
            }],
        );
        #[cfg(feature = "pbr")]
        let receive_layout = {
            let mut receive_entries = Vec::with_capacity(8);
            #[cfg(feature = "shadows")]
            receive_entries.extend([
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
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ]);
            receive_entries.extend([
                uniform_entry(4, wgpu::ShaderStages::FRAGMENT, size_of::<EnvGpu>()),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ]);
            group_layout(device, "render3d receive", &receive_entries)
        };
        #[cfg(feature = "skinning")]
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
        #[cfg(feature = "skinning")]
        let skinned_layout = |a: &wgpu::BindGroupLayout, b: Option<&wgpu::BindGroupLayout>, c: Option<&wgpu::BindGroupLayout>| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("render3d skinned"),
                bind_group_layouts: &[Some(a), b, c, Some(&joints_layout)],
                immediate_size: 0,
            })
        };
        #[cfg(feature = "skinning")]
        let skinned_plain = skinned_layout(&view_layout, Some(&material_layout), None);
        #[cfg(all(feature = "skinning", feature = "pbr"))]
        let skinned_receiving = skinned_layout(&view_layout, Some(&material_layout), Some(&receive_layout));
        #[cfg(all(feature = "skinning", feature = "shadows"))]
        let skinned_casting = skinned_layout(&caster_layout, None, None);
        #[cfg(all(feature = "skinning", feature = "shadows"))]
        let skinned_casting_masked = skinned_layout(&caster_layout, Some(&material_layout), None);
        Self {
            forward: module("render3d forward", FORWARD_WGSL),
            #[cfg(feature = "shadows")]
            caster: module("render3d caster", CASTER_WGSL),
            plain: pipeline_layout(device, &[&view_layout, &material_layout]),
            #[cfg(feature = "pbr")]
            receiving: pipeline_layout(device, &[&view_layout, &material_layout, &receive_layout]),
            #[cfg(feature = "shadows")]
            casting: pipeline_layout(device, &[&caster_layout]),
            #[cfg(feature = "shadows")]
            casting_masked: pipeline_layout(device, &[&caster_layout, &material_layout]),
            #[cfg(feature = "skinning")]
            joints_layout,
            #[cfg(feature = "skinning")]
            skinned_plain,
            #[cfg(all(feature = "skinning", feature = "pbr"))]
            skinned_receiving,
            #[cfg(all(feature = "skinning", feature = "shadows"))]
            skinned_casting,
            #[cfg(all(feature = "skinning", feature = "shadows"))]
            skinned_casting_masked,
            view_layout,
            material_layout,
            #[cfg(feature = "shadows")]
            caster_layout,
            #[cfg(feature = "pbr")]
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
        let PipelineKey { color, depth, samples, pass, shading, alpha, blend, cull, mirrored, vertex, shadows } = key;
        let _ = (alpha, shading, shadows, vertex);
        // In the forward pass the alpha test is a flag of the material uniform, so both modes
        // share their code; the shadow pass has a fragment stage only for masked casters.
        let (module, layout, vertex_entry, fragment_entry) = match pass {
            PassKind::Color => {
                #[cfg(feature = "pbr")]
                match (shading, shadows) {
                    (Shading::Unlit, _) => (&self.forward, &self.plain, "vs_main", Some("fs_unlit")),
                    #[cfg(feature = "shadows")]
                    (Shading::Pbr, true) => (&self.forward, &self.receiving, "vs_main", Some("fs_pbr_shadowed")),
                    #[cfg(not(feature = "shadows"))]
                    (Shading::Pbr, true) => (&self.forward, &self.receiving, "vs_main", Some("fs_pbr_env")),
                    (Shading::Pbr, false) => (&self.forward, &self.plain, "vs_main", Some("fs_pbr")),
                }
                #[cfg(not(feature = "pbr"))]
                (&self.forward, &self.plain, "vs_main", Some("fs_unlit"))
            }
            PassKind::Shadow => {
                #[cfg(feature = "shadows")]
                match alpha {
                    AlphaMode::Opaque => (&self.caster, &self.casting, "vs_caster", None),
                    AlphaMode::Mask => (&self.caster, &self.casting_masked, "vs_caster", Some("fs_caster_masked")),
                }
                #[cfg(not(feature = "shadows"))]
                (&self.forward, &self.plain, "vs_main", None)
            }
        };
        let skinned = cfg!(feature = "skinning") && vertex == VertexKind::Skinned;
        #[cfg(feature = "skinning")]
        let (layout, vertex_entry) = if skinned {
            match pass {
                PassKind::Color => {
                    #[cfg(feature = "pbr")]
                    if shading == Shading::Pbr && shadows {
                        (&self.skinned_receiving, "vs_skinned")
                    } else {
                        (&self.skinned_plain, "vs_skinned")
                    }
                    #[cfg(not(feature = "pbr"))]
                    (&self.skinned_plain, "vs_skinned")
                }
                PassKind::Shadow => {
                    #[cfg(feature = "shadows")]
                    match alpha {
                        AlphaMode::Opaque => (&self.skinned_casting, "vs_caster_skinned"),
                        AlphaMode::Mask => (&self.skinned_casting_masked, "vs_caster_skinned"),
                    }
                    #[cfg(not(feature = "shadows"))]
                    (&self.skinned_plain, "vs_skinned")
                }
            }
        } else {
            (layout, vertex_entry)
        };
        let vertex_buffers = static_vertex_buffers();
        #[cfg(feature = "skinning")]
        let skinned_buffers = [
            vertex_buffers[0].clone(),
            vertex_buffers[1].clone(),
            Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<SkinVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &SKIN,
            }),
        ];
        #[cfg(feature = "skinning")]
        let buffers: &[Option<wgpu::VertexBufferLayout<'_>>] = if skinned { &skinned_buffers } else { &vertex_buffers };
        #[cfg(not(feature = "skinning"))]
        let buffers: &[Option<wgpu::VertexBufferLayout<'_>>] = &vertex_buffers;
        let _ = skinned;
        let targets = [(pass == PassKind::Color).then_some(color_target_with_blend(color, blend))];
        let depth_write = pass == PassKind::Shadow || blend == BlendMode::Opaque;
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("render3d mesh"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(vertex_entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers,
            },
            primitive: forward_primitive(cull, mirrored),
            depth_stencil: Some(forward_depth_with_write(depth, depth_write)),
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
