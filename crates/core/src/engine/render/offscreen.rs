//! Offscreen rendering (native only): a GPU context without a window and a render target
//! texture, for tests and screenshots.
//!
//! [`OffscreenGpu::new`] uses a surface-less wgpu device shared by the whole process,
//! [`OffscreenGpu::gpu`] hands out
//! the [`Gpu`] a renderer expects (surface format `Rgba8UnormSrgb`, like a typical window
//! surface), [`OffscreenGpu::render_2d`] runs any [`Renderer2D`] on a [`Frame2D`] and
//! [`OffscreenGpu::read_rgba8`] / [`write_png`] get the pixels out. `SpriteRenderer` frames
//! rendered this way are what the SDL backend (4C.4) is compared against.

use std::sync::{OnceLock, mpsc};

use super::textures::TextureChanges;
use super::{Frame2D, Gpu, Renderer2D, Target};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// The wgpu objects every [`OffscreenGpu`] of the process uses (cheap handles to clone).
#[derive(Clone)]
struct SharedGpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

/// Created on first use and never destroyed. The Vulkan loader walks its instance and device
/// lists without a lock (`loader_get_icd_and_device`), so creating or destroying a device on one
/// thread while another uses one can segfault: parallel tests did exactly that.
fn shared_gpu() -> Result<SharedGpu, String> {
    static GPU: OnceLock<Result<SharedGpu, String>> = OnceLock::new();
    GPU.get_or_init(create_gpu).clone()
}

fn create_gpu() -> Result<SharedGpu, String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::default(),
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .map_err(|e| format!("no graphics adapter: {e}"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("offscreen device"),
        required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    }))
    .map_err(|e| format!("could not create device: {e}"))?;
    Ok(SharedGpu { instance, adapter, device, queue })
}

/// A window-less GPU with one `size` render target. All of them share one device, so code that
/// needs a device without a window (tests, screenshots) should take it from here (`WGPU_BACKEND`
/// picks the backend).
pub struct OffscreenGpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: (u32, u32),
    inited: bool,
}

impl OffscreenGpu {
    /// Create an `Rgba8UnormSrgb` target of `size` pixels on the shared device. Errors when no
    /// adapter is available (a machine without a GPU).
    pub fn new(size: (u32, u32)) -> Result<Self, String> {
        let SharedGpu { instance, adapter, device, queue } = shared_gpu()?;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen target"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(Self { instance, adapter, device, queue, texture, view, size, inited: false })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The borrowed handles a renderer gets (scale factor 1).
    pub fn gpu(&self) -> Gpu<'_> {
        Gpu {
            window: 0,
            adapter: &self.adapter,
            instance: &self.instance,
            backend: self.adapter.get_info().backend,
            device: &self.device,
            queue: &self.queue,
            surface_format: FORMAT,
            size: self.size,
            scale_factor: 1.0,
        }
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    /// Run `renderer` on `frame` into the target as the first (clearing) pass; calls `init` on
    /// the first use.
    pub fn render_2d(&mut self, renderer: &mut dyn Renderer2D, frame: &Frame2D, textures: &TextureChanges) {
        if !self.inited {
            renderer.init(&self.gpu());
            self.inited = true;
        }
        renderer.render(&self.gpu(), &Target { view: &self.view, clear: true }, frame, textures);
    }

    /// The target's pixels as RGBA8 (sRGB-encoded bytes), rows from the top, no padding.
    pub fn read_rgba8(&self) -> Vec<u8> {
        read_rgba8_texture(&self.device, &self.queue, &self.texture)
    }
}

/// The pixels of an RGBA8 `texture` (usage `COPY_SRC`), rows from the top, no padding.
pub(crate) fn read_rgba8_texture(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    let (w, h) = (texture.width(), texture.height());
    let row = (w * 4) as usize;
    let padded = row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("offscreen readback"),
        size: (padded * h as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("readback") });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded as u32), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit(std::iter::once(encoder.finish()));
    let slice = buffer.slice(..);
    let (mapped_tx, mapped_rx) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = mapped_tx.send(r);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    // On a shared device another thread's poll may be the one that runs the callback.
    mapped_rx.recv().expect("map callback").expect("map readback buffer");
    let data = slice.get_mapped_range().expect("mapped range");
    let mut out = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        out.extend_from_slice(&data[y * padded..y * padded + row]);
    }
    out
}

/// Encode RGBA8 pixels as a PNG (fast compression, no row filters).
pub fn encode_png(width: u32, height: u32, rgba8: &[u8]) -> Vec<u8> {
    assert_eq!(rgba8.len(), (width * height * 4) as usize, "pixel buffer size");
    fn crc32(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    for row in rgba8.chunks(width as usize * 4) {
        raw.push(0); // filter: none
        raw.extend_from_slice(row);
    }
    let z = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 1);
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Write RGBA8 pixels to a PNG file.
pub fn write_png(path: impl AsRef<std::path::Path>, width: u32, height: u32, rgba8: &[u8]) -> std::io::Result<()> {
    efeengine_platform::fs::native::write_atomic(path.as_ref(), &encode_png(width, height, rgba8)).map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::components::TextureHandle;
    use crate::engine::render::{Blend, CameraView, Draw2D, DrawList, Image, Rect, RectI, SpriteInstance, SpriteRenderer, Textures};
    use hecs::Entity;

    #[test]
    fn png_encoder_round_trips() {
        let px: Vec<u8> = (0..4 * 5 * 3).map(|i| (i * 7) as u8).collect();
        let png = encode_png(5, 3, &px);
        let img = Image::from_png(&png).expect("decodes");
        assert_eq!((img.size(), img.rgba8()), ((5, 3), &px[..]));
    }

    fn px(p: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [p[i], p[i + 1], p[i + 2], p[i + 3]]
    }

    fn near(a: [u8; 4], b: [u8; 4], tol: i32) -> bool {
        a.iter().zip(&b).all(|(x, y)| (*x as i32 - *y as i32).abs() <= tol)
    }

    fn camera(size: (u32, u32)) -> CameraView {
        // orthographic, 1 pixel per world unit, centred, y up
        let (hw, hh) = (size.0 as f32 / 2.0, size.1 as f32 / 2.0);
        let m = [[1.0 / hw, 0.0, 0.0, 0.0], [0.0, 1.0 / hh, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        CameraView {
            entity: Entity::DANGLING,
            position: glam::Vec2::ZERO,
            rotation: 0.0,
            zoom: 1.0,
            kind: 0,
            target: 0,
            near: -1.0,
            far: 1.0,
            fov_y: 1.0,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            viewport: size,
            view: m,
            projection: m,
            view_projection: m,
        }
    }

    /// Needs a GPU: `cargo test -p efeengine-core -- --ignored draw2d_pixels`.
    #[test]
    #[ignore = "needs a GPU"]
    fn draw2d_pixels() {
        let size = (64, 64);
        let mut off = OffscreenGpu::new(size).expect("a GPU adapter");
        // a 2x2 texture: red, green / blue, white (nearest-sampled, so quadrants stay crisp)
        let mut store = Textures::new();
        let tex = store.add(Image::new(2, 2, vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]).unwrap());
        let changes = store.drain_changes();

        let mut frame = Frame2D { camera: Some(camera(size)), ..Default::default() };
        let d: &mut DrawList = &mut frame.draw;
        d.fill_rect(Rect::new(2.0, 2.0, 10.0, 10.0), [1.0, 0.0, 0.0, 1.0]); // opaque red
        d.fill_rect(Rect::new(14.0, 2.0, 10.0, 10.0), [0.0, 0.0, 1.0, 0.5]); // 50% blue over black
        d.quad(Some(tex), Rect::new(26.0, 2.0, 10.0, 10.0), [0.0, 0.0, 1.0, 1.0], [1.0; 4]); // texture quadrants
        d.set_clip(Some(RectI::new(0, 20, 64, 5))); // clip: only rows 20..25 survive
        d.fill_rect(Rect::new(2.0, 14.0, 20.0, 20.0), [1.0, 1.0, 0.0, 1.0]);
        d.set_clip(None);
        d.set_blend(Blend::Add);
        d.fill_rect(Rect::new(30.0, 30.0, 10.0, 10.0), [0.2, 0.2, 0.2, 1.0]);
        d.fill_rect(Rect::new(30.0, 30.0, 10.0, 10.0), [0.2, 0.2, 0.2, 1.0]);
        d.set_blend(Blend::Alpha);
        d.line([0.0, 50.0], [64.0, 50.0], 2.0, [0.0, 1.0, 0.0, 1.0]);
        // a triangle with per-vertex colours: the centroid is the average
        let v = |x, y, c| crate::engine::render::Vertex2D::new([x, y], [0.0, 0.0], c);
        d.triangles(
            None,
            &[v(44.0, 44.0, [1.0, 0.0, 0.0, 1.0]), v(62.0, 44.0, [0.0, 1.0, 0.0, 1.0]), v(53.0, 62.0, [0.0, 0.0, 1.0, 1.0])],
            &[0, 1, 2],
        );
        // a sprite under it all (drawn before the list): a white 8x8 square at the world origin
        frame.sprites.push(SpriteInstance {
            entity: Entity::DANGLING,
            world: glam::Mat4::from_translation(glam::vec3(-24.0, -24.0, 0.0)).to_cols_array_2d(),
            size: [8.0, 8.0],
            uv_min: [0.0; 2],
            uv_max: [1.0; 2],
            color: [1.0; 4],
            texture: TextureHandle::NONE,
            layer: 0,
            flip: 0,
        });

        let mut r = SpriteRenderer::new();
        off.render_2d(&mut r, &frame, &changes);
        let p = off.read_rgba8();
        let w = size.0;
        assert!(near(px(&p, w, 7, 7), [255, 0, 0, 255], 1), "red rect {:?}", px(&p, w, 7, 7));
        // 50% sRGB blue over black: blending happens in linear space on the sRGB target
        let b = px(&p, w, 19, 7);
        assert!(b[0] == 0 && b[1] == 0 && b[2] > 100 && b[2] < 200, "half blue {b:?}");
        assert!(near(px(&p, w, 28, 4), [255, 0, 0, 255], 1), "texture top-left");
        assert!(near(px(&p, w, 34, 4), [0, 255, 0, 255], 1), "texture top-right");
        assert!(near(px(&p, w, 28, 10), [0, 0, 255, 255], 1), "texture bottom-left");
        assert!(near(px(&p, w, 34, 10), [255, 255, 255, 255], 1), "texture bottom-right");
        assert!(near(px(&p, w, 10, 22), [255, 255, 0, 255], 1), "inside the clip");
        assert!(near(px(&p, w, 10, 16), [0, 0, 0, 255], 0), "above the clip stays clear");
        assert!(near(px(&p, w, 10, 30), [0, 0, 0, 255], 0), "below the clip stays clear");
        assert!(px(&p, w, 35, 35)[0] > 0 && px(&p, w, 35, 35)[0] < 255, "additive adds twice: {:?}", px(&p, w, 35, 35));
        assert!(near(px(&p, w, 20, 49), [0, 255, 0, 255], 1) && near(px(&p, w, 20, 50), [0, 255, 0, 255], 1), "line");
        assert!(near(px(&p, w, 20, 51), [0, 0, 0, 255], 0) && near(px(&p, w, 20, 48), [0, 0, 0, 255], 0), "line is 2 px thick");
        let t = px(&p, w, 53, 50);
        assert!(t[0] > 40 && t[1] > 40 && t[2] > 40 && t[3] == 255, "gradient triangle centre {t:?}");
        // the sprite is at the world origin shifted (-24,-24): pixels around (32-24, 32+24)=(8, 56)
        assert!(near(px(&p, w, 8, 56), [255, 255, 255, 255], 1), "sprite pass still draws");

        if let Ok(dir) = std::env::var("EFE_SCREENSHOT_DIR") {
            write_png(format!("{dir}/draw2d.png"), w, size.1, &p).expect("write png");
        }
    }

    #[test]
    fn gpu_owned_texture_draws_on_sprite() {
        let size = (64, 64);
        let Ok(mut off) = OffscreenGpu::new(size) else {
            return;
        };

        let tex = {
            let gpu = off.gpu();
            let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("gpu owned green"),
                size: wgpu::Extent3d { width: 16, height: 16, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("clear gpu owned") });
            {
                let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("clear gpu owned pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.0, g: 1.0, b: 0.0, a: 1.0 }),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            gpu.queue.submit(std::iter::once(encoder.finish()));
            tex
        };

        let mut store = Textures::new();
        let handle = store.add_gpu(16, 16);
        let mut attach = crate::engine::render::GpuAttachments::new();
        attach.attach(&mut store, handle, tex).unwrap();
        let changes = store.drain_changes();
        assert!(changes.is_empty());

        let mut frame = Frame2D { camera: Some(camera(size)), ..Default::default() };
        frame.sprites.push(SpriteInstance {
            entity: Entity::DANGLING,
            world: glam::Mat4::IDENTITY.to_cols_array_2d(),
            size: [32.0, 32.0],
            uv_min: [0.0; 2],
            uv_max: [1.0; 2],
            color: [1.0; 4],
            texture: handle,
            layer: 0,
            flip: 0,
        });

        let mut r = SpriteRenderer::new();
        // First render runs `init` (which rebuilds the renderer state), as the engine does when
        // graphics come up before any GpuPrepare hook; attach after that.
        off.render_2d(&mut r, &Frame2D::default(), &changes);
        for (h, t) in attach.take() {
            r.attach_gpu_texture(&off.gpu(), h, &t);
        }
        off.render_2d(&mut r, &frame, &changes);
        let p = off.read_rgba8();
        let center = px(&p, size.0, 32, 32);
        assert!(near(center, [0, 255, 0, 255], 1), "center pixel should be green, got {center:?}");
    }
}
