//! Offscreen `Rgba8UnormSrgb` bridge for surfaces that offer neither an sRGB format nor sRGB
//! surface views (`DownlevelFlags::SURFACE_VIEW_FORMATS`), such as Android GLES, WebGL2 without
//! sRGB, or Android Vulkan without view formats.
//!
//! Passes render linearly and blend in linear space into [`SrgbBlit::FORMAT`]; on present, one
//! fullscreen triangle samples that texture (hardware sRGB -> linear decode), encodes linear ->
//! sRGB once, and writes directly to the surface's storage format (`Rgba8Unorm` / `Bgra8Unorm`).
//! Devices whose surface is sRGB or supports an sRGB view never construct this bridge.

use wgpu::TextureFormat;

const BLIT_WGSL: &str = r"
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    let uv = vec2<f32>(f32(idx & 2u), f32((idx & 1u) << 1u));
    var out: VsOut;
    out.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let x = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = x * 12.92;
    // Clamp the base strictly positive: some GLES drivers evaluate both `select` branches.
    let hi = 1.055 * pow(max(x, vec3<f32>(0.0031308)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, x <= vec3<f32>(0.0031308));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(src_tex, src_sampler, in.uv);
    return vec4<f32>(linear_to_srgb(c.rgb), c.a);
}
";

/// Holds the intermediate `Rgba8UnormSrgb` target and the single fullscreen encode pass into a
/// non-sRGB surface storage texture.
pub(crate) struct SrgbBlit {
    #[cfg(test)]
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    size: (u32, u32),
}

impl SrgbBlit {
    /// Intermediate linear-blending format (`GL_SRGB8_ALPHA8`, required on GLES 3.0 and WebGL2).
    pub(crate) const FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

    /// Create the intermediate target and the encode pipeline targeting `dst_format`.
    pub(crate) fn new(device: &wgpu::Device, dst_format: TextureFormat, size: (u32, u32)) -> Self {
        let size = (size.0.max(1), size.1.max(1));
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("srgb blit layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("srgb blit sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("srgb blit shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("srgb blit pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("srgb blit pipeline"),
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
                targets: &[Some(wgpu::ColorTargetState { format: dst_format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let (texture, view, bind_group) = create_target(device, &bind_group_layout, &sampler, size);
        #[cfg(not(test))]
        let _ = texture;
        Self {
            #[cfg(test)]
            texture,
            view,
            bind_group_layout,
            sampler,
            bind_group,
            pipeline,
            size,
        }
    }

    /// The `Rgba8UnormSrgb` view that all frame passes draw into.
    pub(crate) fn view(&self) -> wgpu::TextureView {
        self.view.clone()
    }

    /// Resize the intermediate target (no-op for zero sides or unchanged size).
    pub(crate) fn resize(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        if size.0 == 0 || size.1 == 0 || size == self.size {
            return;
        }
        let (texture, view, bind_group) = create_target(device, &self.bind_group_layout, &self.sampler, size);
        #[cfg(test)]
        {
            self.texture = texture;
        }
        #[cfg(not(test))]
        let _ = texture;
        self.view = view;
        self.bind_group = bind_group;
        self.size = size;
    }

    /// Encode and submit the single linear -> sRGB pass from the intermediate target into `dst`.
    pub(crate) fn encode_and_submit(&self, device: &wgpu::Device, queue: &wgpu::Queue, dst: &wgpu::TextureView) {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("srgb blit") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("srgb blit pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: dst,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit(std::iter::once(encoder.finish()));
    }
}

fn create_target(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    size: (u32, u32),
) -> (wgpu::Texture, wgpu::TextureView, wgpu::BindGroup) {
    let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    if cfg!(test) {
        usage |= wgpu::TextureUsages::COPY_DST;
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("srgb blit target"),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SrgbBlit::FORMAT,
        usage,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("srgb blit bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    });
    (texture, view, bind_group)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::engine::render::{OffscreenGpu, read_rgba8_texture};
    use std::process::Command;

    const CHILD: &str = "EFE_SRGB_BLIT_CHILD";

    fn check_roundtrip(backend: &str) {
        let Ok(off) = OffscreenGpu::new((16, 16)) else {
            println!("no {backend} adapter here, skipped");
            return;
        };
        let gpu = off.gpu();
        let wanted = if backend == "gl" { wgpu::Backend::Gl } else { wgpu::Backend::Vulkan };
        assert_eq!(gpu.backend, wanted, "asked for {backend}, got {:?}", gpu.backend);

        let blit = SrgbBlit::new(gpu.device, TextureFormat::Rgba8Unorm, (16, 16));
        let mut src = Vec::with_capacity(16 * 16 * 4);
        for i in 0u32..256 {
            let b = i as u8;
            src.extend_from_slice(&[b, 255 - b, b.wrapping_mul(3), b]);
        }
        gpu.queue.write_texture(
            blit.texture.as_image_copy(),
            &src,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(16 * 4), rows_per_image: Some(16) },
            wgpu::Extent3d { width: 16, height: 16, depth_or_array_layers: 1 },
        );
        let dst = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("srgb blit test dst"),
            size: wgpu::Extent3d { width: 16, height: 16, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let dst_view = dst.create_view(&wgpu::TextureViewDescriptor::default());
        blit.encode_and_submit(gpu.device, gpu.queue, &dst_view);
        let got = read_rgba8_texture(gpu.device, gpu.queue, &dst);
        let mut max_diff = 0u8;
        for (i, (a, b)) in src.as_chunks::<4>().0.iter().zip(got.as_chunks::<4>().0.iter()).enumerate() {
            assert_eq!(a[3], b[3], "alpha mismatch at {i}: want {}, got {}", a[3], b[3]);
            for c in 0..3 {
                let d = a[c].abs_diff(b[c]);
                max_diff = max_diff.max(d);
                assert!(d <= 1, "channel {c} at {i}: want {a:?}, got {b:?}");
            }
        }
        println!("srgb blit roundtrip on {backend}: max_diff={max_diff}");
    }

    fn run_on(backend: &str, test: &str) {
        if std::env::var(CHILD).as_deref() == Ok(backend) {
            check_roundtrip(backend);
            return;
        }
        let out = Command::new(std::env::current_exe().unwrap())
            .args([test, "--exact", "--nocapture"])
            .env(CHILD, backend)
            .env("WGPU_BACKEND", backend)
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .unwrap();
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{log}");
    }

    #[test]
    fn roundtrips_all_srgb_bytes_on_vulkan() {
        run_on("vulkan", "engine::render::srgb_blit::tests::roundtrips_all_srgb_bytes_on_vulkan");
    }

    #[test]
    fn roundtrips_all_srgb_bytes_on_gl() {
        run_on("gl", "engine::render::srgb_blit::tests::roundtrips_all_srgb_bytes_on_gl");
    }

    #[test]
    fn gpu_context_bridges_only_when_surface_is_non_srgb() {
        let env_key = "EFE_TEST_NON_SRGB_SURFACE";
        let child_key = "EFE_SRGB_CTX_CHILD";
        let run_case = |forced: Option<&str>| {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["engine::render::srgb_blit::tests::gpu_context_bridges_only_when_surface_is_non_srgb", "--exact", "--nocapture"])
                .env(child_key, forced.unwrap_or("normal"))
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY");
            match forced {
                Some(v) => {
                    cmd.env(env_key, v);
                }
                None => {
                    cmd.env_remove(env_key);
                }
            }
            let out = cmd.output().unwrap();
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success(), "{log}");
        };
        let Ok(mode) = std::env::var(child_key) else {
            run_case(None);
            run_case(Some("1"));
            return;
        };
        let mut engine = crate::engine::Engine::with_config(crate::engine::EngineConfig {
            offscreen: true,
            size: (16, 16),
            ..crate::engine::EngineConfig::new("srgb bridge check")
        })
        .unwrap();
        pollster::block_on(engine.init_graphics());
        let Some(gpu) = engine.gpu.as_ref() else {
            println!("no GPU adapter here, skipped");
            return;
        };
        if mode == "normal" {
            assert_eq!(gpu.config.format, TextureFormat::Rgba8UnormSrgb);
            assert_eq!(gpu.gpu().surface_format, TextureFormat::Rgba8UnormSrgb);
            assert!(gpu.srgb_blit.is_none(), "sRGB surface must not allocate SrgbBlit");
        } else {
            assert_eq!(gpu.config.format, TextureFormat::Rgba8Unorm);
            assert_eq!(gpu.gpu().surface_format, TextureFormat::Rgba8UnormSrgb);
            assert!(gpu.srgb_blit.is_some(), "non-sRGB surface must activate SrgbBlit");
            assert_eq!(gpu.offscreen_texture().unwrap().format(), TextureFormat::Rgba8Unorm);
            assert!(gpu.config.view_formats.is_empty());
        }
    }
}
