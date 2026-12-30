//! wgpu resources and draw passes for the province map renderer.

use std::collections::HashMap;
use std::sync::Arc;

use efeengine_core::bytemuck::{self, Pod, Zeroable};
use efeengine_core::render::{CameraView, Gpu, Target};
use efeengine_core::wgpu::{self, util::DeviceExt};

use super::geometry::{BorderSegment, ProvinceVertex, build_lod_geometry};
use super::state::{TexLayout, choose_lod, pack_palette, pack_province_state, pixels_per_world_unit, stripe_period, texture_layout};
use crate::map::MapData;
use crate::view::MapView;

const PROVINCE_WGSL: &str = concat!(include_str!("../../shaders/common.wgsl"), "\n", include_str!("../../shaders/province.wgsl"));
const BORDER_WGSL: &str = concat!(include_str!("../../shaders/common.wgsl"), "\n", include_str!("../../shaders/border.wgsl"));
const COMPOSITE_WGSL: &str = concat!(include_str!("../../shaders/common.wgsl"), "\n", include_str!("../../shaders/composite.wgsl"));

const PROVINCE_ATTRS: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![
    0 => Float32x2,
    1 => Uint32,
];

const SEGMENT_ATTRS: [wgpu::VertexAttribute; 3] = wgpu::vertex_attr_array![
    0 => Float32x2,
    1 => Float32x2,
    2 => Uint32,
];

const BORDER_MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const HOME_MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// Mirrors `Uniforms` in `shaders/common.wgsl` (112 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
struct UniformsGpu {
    view_projection: [[f32; 4]; 4],
    viewport: [f32; 2],
    scale_factor: f32,
    ppwu: f32,
    stripe_period: f32,
    province_count: u32,
    country_count: u32,
    target_srgb: u32,
    state_mask: u32,
    state_shift: u32,
    palette_mask: u32,
    palette_shift: u32,
}

struct GpuLod {
    vertex_buffer: Option<wgpu::Buffer>,
    index_buffer: Option<wgpu::Buffer>,
    index_count: u32,
    segment_buffer: Option<wgpu::Buffer>,
    segment_count: u32,
}

struct BorderMask {
    /// Kept to own the texture that `view` references.
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// Kept to own the texture that `home_view` references.
    _home_texture: wgpu::Texture,
    home_view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    size: (u32, u32),
}

struct TargetPipelines {
    format: wgpu::TextureFormat,
    province: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    composite_selected: wgpu::RenderPipeline,
}

/// GPU-side state owned by `MapRenderer`.
pub(super) struct MapGpu {
    pub(super) map: Arc<MapData>,
    lods: Vec<GpuLod>,
    state_tex: wgpu::Texture,
    state_layout: TexLayout,
    palette_layout: TexLayout,
    /// Kept to own the palette texture referenced by `shared_bind_group`.
    _palette_tex: wgpu::Texture,
    uniform_buffer: wgpu::Buffer,
    shared_layout: wgpu::BindGroupLayout,
    shared_bind_group: wgpu::BindGroup,
    border_mask_layout: wgpu::BindGroupLayout,
    border_pipeline: wgpu::RenderPipeline,
    border_selected_pipeline: wgpu::RenderPipeline,
    composite_shader: wgpu::ShaderModule,
    target_pipelines: TargetPipelines,
    border_masks: HashMap<u32, BorderMask>,
    home_countries: Vec<u16>,
    state_staging: Vec<[u16; 4]>,
    uploaded_revision: u64,
    has_selected: bool,
    pub(super) active_lod: usize,
    stripe_step: Option<i32>,
    pub(super) state_uploads: u64,
    pub(super) mesh_uploads: u64,
    pub(super) map_draws: u64,
}

fn max_blend() -> wgpu::BlendState {
    let comp = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Max,
    };
    wgpu::BlendState { color: comp, alpha: comp }
}

fn premultiplied_alpha_blend() -> wgpu::BlendState {
    let comp = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    };
    wgpu::BlendState { color: comp, alpha: comp }
}

fn create_target_pipelines(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    shared_layout: &wgpu::BindGroupLayout,
    border_mask_layout: &wgpu::BindGroupLayout,
    province_shader: &wgpu::ShaderModule,
    composite_shader: &wgpu::ShaderModule,
) -> TargetPipelines {
    let province_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("map province layout"),
        bind_group_layouts: &[Some(shared_layout)],
        immediate_size: 0,
    });
    let province = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("map province pipeline"),
        layout: Some(&province_layout),
        vertex: wgpu::VertexState {
            module: province_shader,
            entry_point: Some("vs_province"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<ProvinceVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &PROVINCE_ATTRS,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: province_shader,
            entry_point: Some("fs_province"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    let composite_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("map composite layout"),
        bind_group_layouts: &[Some(shared_layout), Some(border_mask_layout)],
        immediate_size: 0,
    });
    let make_composite = |label: &str, entry: &str| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&composite_layout),
            vertex: wgpu::VertexState {
                module: composite_shader,
                entry_point: Some("vs_fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: composite_shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(premultiplied_alpha_blend()),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    };
    let composite = make_composite("map border composite", "fs_composite");
    let composite_selected = make_composite("map selection composite", "fs_composite_selected");
    TargetPipelines { format, province, composite, composite_selected }
}

fn create_border_mask(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, size: (u32, u32)) -> BorderMask {
    let make = |label: &str, format: wgpu::TextureFormat| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    };
    let texture = make("map border mask", BORDER_MASK_FORMAT);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let home_texture = make("map home border mask", HOME_MASK_FORMAT);
    let home_view = home_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("map border mask bind"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&home_view) },
        ],
    });
    BorderMask { _texture: texture, view, _home_texture: home_texture, home_view, bind_group, size }
}

impl MapGpu {
    pub(super) fn new(gpu: &Gpu<'_>, view: &MapView) -> Self {
        let device = gpu.device;
        let map = Arc::clone(&view.map);
        let max_dim = device.limits().max_texture_dimension_2d;

        let state_layout = texture_layout(map.provinces.len(), max_dim);
        let palette_layout = texture_layout(map.countries.len(), max_dim);

        let state_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("map state"),
            size: wgpu::Extent3d { width: state_layout.width, height: state_layout.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let state_view = state_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let palette_pixels = pack_palette(&map.countries, palette_layout);
        let palette_tex = device.create_texture_with_data(
            gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("map palette"),
                size: wgpu::Extent3d { width: palette_layout.width, height: palette_layout.height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            bytemuck::cast_slice(&palette_pixels),
        );
        let palette_view = palette_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("map uniforms"),
            size: std::mem::size_of::<UniformsGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let shared_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("map shared layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let shared_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("map shared bind"),
            layout: &shared_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform_buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&state_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&palette_view) },
            ],
        });

        let mask_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let border_mask_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("map border mask layout"),
            entries: &[mask_entry(0), mask_entry(1)],
        });

        let province_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("map province.wgsl"),
            source: wgpu::ShaderSource::Wgsl(PROVINCE_WGSL.into()),
        });
        let border_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("map border.wgsl"),
            source: wgpu::ShaderSource::Wgsl(BORDER_WGSL.into()),
        });
        let composite_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("map composite.wgsl"),
            source: wgpu::ShaderSource::Wgsl(COMPOSITE_WGSL.into()),
        });

        let border_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("map border pipeline layout"),
            bind_group_layouts: &[Some(&shared_layout)],
            immediate_size: 0,
        });
        let make_border = |label: &str, vs: &str, fs: &str, targets: &[Option<wgpu::ColorTargetState>]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&border_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &border_shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<BorderSegment>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &SEGMENT_ATTRS,
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &border_shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets,
                }),
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let border_targets = [
            Some(wgpu::ColorTargetState { format: BORDER_MASK_FORMAT, blend: Some(max_blend()), write_mask: wgpu::ColorWrites::ALL }),
            Some(wgpu::ColorTargetState { format: HOME_MASK_FORMAT, blend: Some(max_blend()), write_mask: wgpu::ColorWrites::ALL }),
        ];
        let selected_targets =
            [Some(wgpu::ColorTargetState { format: BORDER_MASK_FORMAT, blend: Some(max_blend()), write_mask: wgpu::ColorWrites::ALL })];
        let border_pipeline = make_border("map border pipeline", "vs_border", "fs_border", &border_targets);
        let border_selected_pipeline =
            make_border("map selection border pipeline", "vs_border_selected", "fs_border_selected", &selected_targets);

        let target_pipelines =
            create_target_pipelines(device, gpu.surface_format, &shared_layout, &border_mask_layout, &province_shader, &composite_shader);

        let mut lods = Vec::with_capacity(map.lods.len());
        for lod in &map.lods {
            let geom = build_lod_geometry(lod);
            let vertex_buffer = (!geom.vertices.is_empty()).then(|| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("map province vertices"),
                    contents: bytemuck::cast_slice(&geom.vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                })
            });
            let index_buffer = (!geom.indices.is_empty()).then(|| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("map province indices"),
                    contents: bytemuck::cast_slice(&geom.indices),
                    usage: wgpu::BufferUsages::INDEX,
                })
            });
            let segment_buffer = (!geom.segments.is_empty()).then(|| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("map border segments"),
                    contents: bytemuck::cast_slice(&geom.segments),
                    usage: wgpu::BufferUsages::VERTEX,
                })
            });
            lods.push(GpuLod {
                vertex_buffer,
                index_buffer,
                index_count: geom.indices.len() as u32,
                segment_buffer,
                segment_count: geom.segments.len() as u32,
            });
        }

        let home_countries: Vec<u16> = map.provinces.iter().map(|p| p.country).collect();

        let mut this = Self {
            map,
            lods,
            state_tex,
            state_layout,
            palette_layout,
            _palette_tex: palette_tex,
            uniform_buffer,
            shared_layout,
            shared_bind_group,
            border_mask_layout,
            border_pipeline,
            border_selected_pipeline,
            composite_shader,
            target_pipelines,
            border_masks: HashMap::new(),
            home_countries,
            state_staging: Vec::new(),
            uploaded_revision: 0,
            has_selected: false,
            active_lod: 0,
            stripe_step: None,
            state_uploads: 0,
            mesh_uploads: 1,
            map_draws: 0,
        };
        this.sync_state(gpu, view);
        this
    }

    /// Uploads the province state texture only when `view.revision()` has changed.
    pub(super) fn sync_state(&mut self, gpu: &Gpu<'_>, view: &MapView) {
        let rev = view.revision();
        if rev == self.uploaded_revision && self.state_uploads > 0 {
            return;
        }
        self.has_selected = pack_province_state(view.looks(), &self.home_countries, self.state_layout, &mut self.state_staging);
        let bytes_per_row = self.state_layout.width * 8;
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.state_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&self.state_staging),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bytes_per_row), rows_per_image: Some(self.state_layout.height) },
            wgpu::Extent3d { width: self.state_layout.width, height: self.state_layout.height, depth_or_array_layers: 1 },
        );
        self.uploaded_revision = rev;
        self.state_uploads += 1;
    }

    pub(super) fn resize(&mut self, gpu: &Gpu<'_>) {
        let max_dim = gpu.device.limits().max_texture_dimension_2d;
        if gpu.size.0 == 0 || gpu.size.1 == 0 || gpu.size.0 > max_dim || gpu.size.1 > max_dim {
            self.border_masks.remove(&gpu.window);
            return;
        }
        self.border_masks.insert(gpu.window, create_border_mask(gpu.device, &self.border_mask_layout, gpu.size));
    }

    fn ensure_format(&mut self, gpu: &Gpu<'_>) {
        if self.target_pipelines.format == gpu.surface_format {
            return;
        }
        let province_shader = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("map province.wgsl"),
            source: wgpu::ShaderSource::Wgsl(PROVINCE_WGSL.into()),
        });
        self.target_pipelines = create_target_pipelines(
            gpu.device,
            gpu.surface_format,
            &self.shared_layout,
            &self.border_mask_layout,
            &province_shader,
            &self.composite_shader,
        );
    }

    pub(super) fn render_map(&mut self, gpu: &Gpu<'_>, target: &Target<'_>, camera: &CameraView) {
        self.ensure_format(gpu);
        let max_dim = gpu.device.limits().max_texture_dimension_2d;
        let use_mask = gpu.size.0 <= max_dim && gpu.size.1 <= max_dim;
        if use_mask {
            let needs_new = self.border_masks.get(&gpu.window).is_none_or(|m| m.size != gpu.size);
            if needs_new {
                self.border_masks.insert(gpu.window, create_border_mask(gpu.device, &self.border_mask_layout, gpu.size));
            }
        }

        let ppwu = pixels_per_world_unit(camera, gpu.size);
        let scale = if gpu.scale_factor.is_finite() && gpu.scale_factor > 1e-3 { gpu.scale_factor } else { 1.0 };
        self.active_lod = choose_lod(&self.map.lods, ppwu, self.active_lod);
        let (step, period) = stripe_period(ppwu, scale, self.stripe_step);
        self.stripe_step = Some(step);

        let uniforms = UniformsGpu {
            view_projection: camera.view_projection,
            viewport: [gpu.size.0 as f32, gpu.size.1 as f32],
            scale_factor: scale,
            ppwu,
            stripe_period: period,
            province_count: self.map.provinces.len() as u32,
            country_count: self.map.countries.len() as u32,
            target_srgb: u32::from(gpu.surface_format.is_srgb()),
            state_mask: self.state_layout.mask,
            state_shift: self.state_layout.shift,
            palette_mask: self.palette_layout.mask,
            palette_shift: self.palette_layout.shift,
        };
        gpu.queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let lod = &self.lods[self.active_lod];
        let mask = use_mask.then(|| self.border_masks.get(&gpu.window)).flatten();
        let draw_borders = mask.is_some() && lod.segment_buffer.is_some() && lod.segment_count > 0;
        let draw_selected = draw_borders && self.has_selected;

        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("map") });

        if draw_borders && let (Some(mask), Some(seg_buf)) = (mask, lod.segment_buffer.as_ref()) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("map border mask pass"),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: &mask.view,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                        depth_slice: None,
                    }),
                    Some(wgpu::RenderPassColorAttachment {
                        view: &mask.home_view,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                        depth_slice: None,
                    }),
                ],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.border_pipeline);
            pass.set_bind_group(0, &self.shared_bind_group, &[]);
            pass.set_vertex_buffer(0, seg_buf.slice(..));
            pass.draw(0..6, 0..lod.segment_count);
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("map province pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target.view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: target.load_op(camera.clear_color), store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let (Some(vb), Some(ib)) = (lod.vertex_buffer.as_ref(), lod.index_buffer.as_ref())
                && lod.index_count > 0
            {
                pass.set_pipeline(&self.target_pipelines.province);
                pass.set_bind_group(0, &self.shared_bind_group, &[]);
                pass.set_vertex_buffer(0, vb.slice(..));
                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..lod.index_count, 0, 0..1);
            }
            if draw_borders && let Some(mask) = mask {
                pass.set_pipeline(&self.target_pipelines.composite);
                pass.set_bind_group(0, &self.shared_bind_group, &[]);
                pass.set_bind_group(1, &mask.bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
        }

        if draw_selected && let (Some(mask), Some(seg_buf)) = (mask, lod.segment_buffer.as_ref()) {
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("map selection mask pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &mask.view,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.border_selected_pipeline);
                pass.set_bind_group(0, &self.shared_bind_group, &[]);
                pass.set_vertex_buffer(0, seg_buf.slice(..));
                pass.draw(0..6, 0..lod.segment_count);
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("map selection composite pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target.view,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.target_pipelines.composite_selected);
                pass.set_bind_group(0, &self.shared_bind_group, &[]);
                pass.set_bind_group(1, &mask.bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
        }

        gpu.queue.submit(std::iter::once(encoder.finish()));
        self.map_draws += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniforms_match_wgsl_size_and_alignment() {
        assert_eq!(std::mem::size_of::<UniformsGpu>(), 112);
        assert_eq!(std::mem::size_of::<UniformsGpu>() % 16, 0);
    }
}
