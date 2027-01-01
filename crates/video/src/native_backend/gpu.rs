//! GPU YUV 4:2:0 to `Rgba8UnormSrgb` converter and black planar placeholder helper.

use std::num::NonZeroU64;

use efeengine_core::render::{Gpu, YuvImage};

use crate::backend::{ColorMatrix, ColorRange, YuvFrame};

// ---------------------------------------------------------------------------
// GPU YUV 4:2:0 -> RGBA8 Converter
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct YuvParams {
    matrix: u32,
    full_range: u32,
    /// Multiplies a plane sample into the raw integer sample value: 255 for `R8Unorm` planes,
    /// 1 for `R16Float` planes (which hold the raw 10-bit integers).
    raw_scale: f32,
    /// `1 << (bit_depth - 8)`: 1 for 8-bit, 4 for 10-bit.
    depth_k: f32,
}

/// Per-stream GPU resources holding planar `R8Unorm` (8-bit) or `R16Float` (10-bit) Y/U/V inputs and the `Rgba8UnormSrgb` output.
pub struct YuvGpuTarget {
    out_tex: wgpu::Texture,
    out_view: wgpu::TextureView,
    y_tex: wgpu::Texture,
    u_tex: wgpu::Texture,
    v_tex: wgpu::Texture,
    params_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    dims: (u32, u32, u32, u32),
    /// 10-bit planes (`R16Float`) instead of 8-bit (`R8Unorm`).
    wide: bool,
}

impl YuvGpuTarget {
    /// The converted `Rgba8UnormSrgb` output texture.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.out_tex
    }

    /// View of the converted `Rgba8UnormSrgb` output texture.
    pub fn view(&self) -> &wgpu::TextureView {
        &self.out_view
    }

    /// `(width, height, uv_width, uv_height)` the target was allocated for.
    pub fn dims(&self) -> (u32, u32, u32, u32) {
        self.dims
    }
}

/// GPU render pipeline converting 8-bit or 10-bit planar YUV 4:2:0 frames into `Rgba8UnormSrgb` via `yuv.wgsl`.
pub struct YuvGpuConverter {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl YuvGpuConverter {
    /// Creates the `yuv.wgsl` pipeline, bind group layout, and linear sampler on `device`.
    pub fn new(device: &wgpu::Device) -> Self {
        let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("video yuv bind group layout"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(std::mem::size_of::<YuvParams>() as u64),
                    },
                    count: None,
                },
            ],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("video yuv sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("yuv.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../yuv.wgsl").into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("video yuv pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("video yuv pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Self { pipeline, bind_group_layout, sampler }
    }

    /// Allocates plane textures, uniform buffer, output render target, and bind group for the given dimensions.
    pub fn create_target(&self, device: &wgpu::Device, width: u32, height: u32, uv_width: u32, uv_height: u32, wide: bool) -> YuvGpuTarget {
        // 10-bit samples go up as half floats holding the raw integer (exact up to 2048): R16Float
        // is filterable and sampled-only usable without any wgpu feature on Vulkan, Metal, DX12,
        // GL and WebGPU, unlike R16Unorm (needs TEXTURE_FORMAT_16BIT_NORM) or R16Uint (not filterable).
        let plane_format = if wide { wgpu::TextureFormat::R16Float } else { wgpu::TextureFormat::R8Unorm };
        let create_plane = |label: &str, w: u32, h: u32| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: plane_format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };

        let out_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("video rgba output"),
            size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let out_view = out_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let y_tex = create_plane("video y plane", width, height);
        let u_tex = create_plane("video u plane", uv_width, uv_height);
        let v_tex = create_plane("video v plane", uv_width, uv_height);

        let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let u_view = u_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let v_view = v_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("video yuv params"),
            size: std::mem::size_of::<YuvParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video yuv bind group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&y_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&u_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&v_view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 4, resource: params_buf.as_entire_binding() },
            ],
        });

        YuvGpuTarget { out_tex, out_view, y_tex, u_tex, v_tex, params_buf, bind_group, dims: (width, height, uv_width, uv_height), wide }
    }

    /// Uploads `frame` planes and draws into `target`, creating or reallocating `target` on dimension changes.
    ///
    /// Returns `None` when the frame was rejected, else `Some(recreated)`: `recreated` is `true` when
    /// `target` was newly created or reallocated (so callers must re-attach `target.texture()`).
    pub fn render_frame(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &mut Option<YuvGpuTarget>,
        frame: &YuvFrame,
    ) -> Option<bool> {
        let (y_len, uv_len) = validated_plane_sizes(frame, device.limits().max_texture_dimension_2d)?;

        let dims = (frame.width, frame.height, frame.uv_width, frame.uv_height);
        let wide = frame.bytes_per_sample() == 2;
        let recreated = target.as_ref().is_none_or(|t| t.dims != dims || t.wide != wide);
        if recreated {
            *target = Some(self.create_target(device, dims.0, dims.1, dims.2, dims.3, wide));
        }

        let pg = target.as_ref()?;

        upload_plane(queue, &pg.y_tex, &frame.y[..y_len], frame.width, frame.height, wide);
        upload_plane(queue, &pg.u_tex, &frame.u[..uv_len], frame.uv_width, frame.uv_height, wide);
        upload_plane(queue, &pg.v_tex, &frame.v[..uv_len], frame.uv_width, frame.uv_height, wide);

        let params = YuvParams {
            matrix: match frame.matrix {
                ColorMatrix::Bt709 => 0,
                ColorMatrix::Bt601 => 1,
            },
            full_range: match frame.range {
                ColorRange::Limited => 0,
                ColorRange::Full => 1,
            },
            raw_scale: if wide { 1.0 } else { 255.0 },
            depth_k: (1u32 << (frame.bit_depth.clamp(8, 10) - 8)) as f32,
        };
        queue.write_buffer(&pg.params_buf, 0, bytemuck::bytes_of(&params));

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("video yuv encode") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("video yuv pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &pg.out_view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &pg.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit(std::iter::once(encoder.finish()));

        Some(recreated)
    }

    /// Convenience helper creating a standalone `Rgba8UnormSrgb` texture from a single `YuvFrame`.
    pub fn render_to_texture(&self, gpu: &Gpu<'_>, frame: &YuvFrame) -> Option<wgpu::Texture> {
        let mut target = None;
        self.render_frame(gpu.device, gpu.queue, &mut target, frame);
        target.map(|t| t.out_tex)
    }
}

/// Byte lengths `(y, uv)` of the planes to upload, or `None` for a malformed frame or one bigger
/// than the device's texture limit.
/// An all-black limited-range BT.709 frame, shown until the first decoded frame arrives (SDL YUV mode).
pub(super) fn black_yuv_image(width: u32, height: u32) -> YuvImage {
    let (uw, uh) = (width.div_ceil(2) as usize, height.div_ceil(2) as usize);
    YuvImage::new(width, height, vec![16; width as usize * height as usize], vec![128; uw * uh], vec![128; uw * uh], true, false)
        .expect("planes sized from the dimensions")
}

fn validated_plane_sizes(frame: &YuvFrame, max_dim: u32) -> Option<(usize, usize)> {
    if frame.width > max_dim || frame.height > max_dim || frame.uv_width > max_dim || frame.uv_height > max_dim {
        return None;
    }
    frame.plane_byte_lens()
}

/// The IEEE half-float bit pattern of the integer `v` (exact for `v <= 2048`).
pub(super) fn u16_to_f16_bits(v: u16) -> u16 {
    if v == 0 {
        return 0;
    }
    let v = v.min(2048);
    let e = 15 - v.leading_zeros() as u16; // position of the top set bit, 0..=11
    let mantissa = if e <= 10 { (v << (10 - e)) & 0x3ff } else { 0 };
    ((e + 15) << 10) | mantissa
}

/// Uploads one plane. `wide` planes hold little-endian `u16` samples, sent as `R16Float`.
fn upload_plane(queue: &wgpu::Queue, texture: &wgpu::Texture, data: &[u8], width: u32, height: u32, wide: bool) {
    let halves: Vec<u8>;
    let (bytes, bytes_per_row) = if wide {
        halves = data.as_chunks::<2>().0.iter().flat_map(|c| u16_to_f16_bits(u16::from_le_bytes(*c)).to_le_bytes()).collect();
        (&halves[..], width * 2)
    } else {
        (data, width)
    };
    queue.write_texture(
        texture.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bytes_per_row), rows_per_image: Some(height) },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
}
