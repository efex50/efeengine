//! Offscreen GPU tests for `ShaderSpriteRenderer` on Vulkan and GL with WebGL2 limits.
//! A backend without an adapter is skipped and reported.
#![cfg(not(target_arch = "wasm32"))]

use std::f32::consts::FRAC_PI_2;
use std::process::Command;
use std::sync::{Arc, mpsc};

use efeengine_core::glam::{Mat4, Vec2, Vec4};
use efeengine_core::hecs::Entity;
use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::{CameraView, Frame2D, Gpu, Renderer2D, SpriteInstance, SpriteRenderer, Target, TextureChanges};
use efeengine_core::wgpu;
use efeengine_shaders::{
    ShaderCapabilities, ShaderDesc, ShaderDraw, ShaderId, ShaderKind, ShaderOwner, ShaderRegistry, ShaderStatus, SpriteBlend,
    SpriteCommand, SpriteQuad, SpriteShaderFrame,
};
use efeengine_sprite_shaders::{PublishedSpriteFrame, ShaderSpriteRenderer, TRUSTED_VERTEX_WGSL};

const CHILD: &str = "EFE_SPRITE_SHADERS_GPU_CHILD";
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

const PARAMS_WGSL: &str = r"
struct Params {
    slots: array<vec4<f32>, 16>,
}
@group(1) @binding(0) var<uniform> params: Params;

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return params.slots[0];
}
";

const NO_PARAMS_WGSL: &str = r"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 1.0, 0.0, 1.0);
}
";

const DATA0_WGSL: &str = r"
@fragment
fn fs_main(@location(3) data0: vec4<f32>) -> @location(0) vec4<f32> {
    return data0;
}
";

const UV_WGSL: &str = r"
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(uv.x, uv.y, 0.0, 1.0);
}
";

const COLOR_WGSL: &str = r"
@fragment
fn fs_main(@location(2) color: vec4<f32>) -> @location(0) vec4<f32> {
    return color;
}
";

struct Device {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    handle: wgpu::Device,
    queue: wgpu::Queue,
}

impl Device {
    fn new() -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|e| format!("no graphics adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("sprite-shaders test"),
            required_limits: wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| format!("could not create device: {e}"))?;
        Ok(Self { instance, adapter, handle: device, queue })
    }

    fn name(&self) -> String {
        let info = self.adapter.get_info();
        format!("{} ({:?})", info.name, info.backend)
    }

    fn canvas(&self, window: u32, size: (u32, u32)) -> Canvas<'_> {
        let texture = self.handle.create_texture(&wgpu::TextureDescriptor {
            label: Some("sprite-shaders target"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Canvas { device: self, window, size, texture, view }
    }
}

struct Canvas<'a> {
    device: &'a Device,
    window: u32,
    size: (u32, u32),
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Canvas<'_> {
    fn gpu(&self) -> Gpu<'_> {
        let d = self.device;
        Gpu {
            window: self.window,
            adapter: &d.adapter,
            instance: &d.instance,
            backend: d.adapter.get_info().backend,
            device: &d.handle,
            queue: &d.queue,
            surface_format: FORMAT,
            size: self.size,
            scale_factor: 1.0,
        }
    }

    fn draw(&self, renderer: &mut dyn Renderer2D, frame: &Frame2D) {
        renderer.render(&self.gpu(), &Target { view: &self.view, clear: true }, frame, &TextureChanges::default());
    }

    fn read(&self) -> Pixels {
        let d = self.device;
        let (w, h) = self.size;
        let padded = (w * 4).div_ceil(256) * 256;
        let buffer = d.handle.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from(padded * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = d.handle.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
            },
            self.texture.size(),
        );
        d.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).expect("send map result"));
        d.handle.poll(wgpu::PollType::wait_indefinitely()).expect("poll device");
        rx.recv().expect("recv map result").expect("map readback buffer");
        let data = slice.get_mapped_range().expect("mapped range");
        let rgba = data.chunks(padded as usize).flat_map(|row| &row[..(w * 4) as usize]).copied().collect();
        Pixels { size: self.size, rgba }
    }
}

struct Pixels {
    size: (u32, u32),
    rgba: Vec<u8>,
}

impl Pixels {
    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.size.0 + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2]]
    }
}

fn linear_to_srgb_byte(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

fn linear_rgb(rgb: [f32; 3]) -> [u8; 3] {
    [linear_to_srgb_byte(rgb[0]), linear_to_srgb_byte(rgb[1]), linear_to_srgb_byte(rgb[2])]
}

#[track_caller]
fn assert_near(got: [u8; 3], want: [u8; 3], tolerance: u8, what: &str) {
    assert!(got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= tolerance), "{what}: want {want:?}, got {got:?}");
}

fn sprite_registry() -> ShaderRegistry {
    let reg = ShaderRegistry::default();
    reg.add_capabilities(ShaderCapabilities { scene: false, sprite: true });
    reg
}

fn register_sprite(
    reg: &ShaderRegistry,
    owner: &'static str,
    name: &str,
    blend: SpriteBlend,
    wgsl: &str,
    params: Vec<[f32; 4]>,
) -> ShaderId {
    let id = reg
        .register(
            owner,
            ShaderDesc {
                name: name.into(),
                kind: ShaderKind::Sprite { blend },
                wgsl: Arc::from(wgsl),
                vertex: None,
                fragment: Some("fs_main".into()),
                compute: None,
                params,
                textures: Vec::new(),
            },
        )
        .expect("sprite shader validates");
    assert_eq!(reg.enable(id), ShaderStatus::Pending);
    id
}

fn ortho_frame(size: (u32, u32), center: Vec2, clear_color: [f32; 4], sprites: Vec<SpriteInstance>) -> Frame2D {
    let hw = size.0 as f32 * 0.5;
    let hh = size.1 as f32 * 0.5;
    let view = Mat4::from_translation((-center).extend(0.0));
    let projection = Mat4::from_cols(
        Vec4::new(1.0 / hw, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 1.0 / hh, 0.0, 0.0),
        Vec4::new(0.0, 0.0, -1.0 / 20.0, 0.0),
        Vec4::new(0.0, 0.0, 0.5, 1.0),
    );
    let view_projection = projection * view;
    Frame2D {
        camera: Some(CameraView {
            entity: Entity::DANGLING,
            position: center,
            rotation: 0.0,
            zoom: 1.0,
            kind: 0,
            target: 0,
            near: -10.0,
            far: 10.0,
            fov_y: 0.0,
            clear_color,
            viewport: size,
            view: view.to_cols_array_2d(),
            projection: projection.to_cols_array_2d(),
            view_projection: view_projection.to_cols_array_2d(),
        }),
        ignored_cameras: 0,
        sprites,
        quads: Default::default(),
        draw: Default::default(),
    }
}

fn solid_sprite_layer(center: [f32; 2], size: [f32; 2], color: [f32; 4], layer: i32) -> SpriteInstance {
    SpriteInstance {
        entity: Entity::DANGLING,
        world: Mat4::from_translation(Vec2::from_array(center).extend(0.0)).to_cols_array_2d(),
        size,
        uv_min: [0.0, 0.0],
        uv_max: [1.0, 1.0],
        color,
        texture: TextureHandle::NONE,
        layer,
        flip: 0,
    }
}

fn solid_sprite(center: [f32; 2], size: [f32; 2], color: [f32; 4]) -> SpriteInstance {
    solid_sprite_layer(center, size, color, 0)
}

fn cmd(owner: &'static str, id: ShaderId, quad: SpriteQuad) -> SpriteCommand {
    SpriteCommand { id, revision: 1, activation: 1, owner: ShaderOwner::Plugin(owner), quad }
}

fn make_frame(frame: u64, reg: &ShaderRegistry, commands: Vec<SpriteCommand>) -> Arc<SpriteShaderFrame> {
    Arc::new(SpriteShaderFrame { frame, active: reg.sprite_snapshot(), commands })
}

fn make_renderer(canvas: &Canvas<'_>, reg: ShaderRegistry, published: PublishedSpriteFrame) -> ShaderSpriteRenderer {
    let mut r = ShaderSpriteRenderer::for_test(SpriteRenderer::new(), reg, published);
    r.init(&canvas.gpu());
    r
}

fn alpha_and_additive_blending(device: &Device) {
    let size = (128, 64);
    let canvas = device.canvas(0, size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    let alpha_id = register_sprite(&reg, "blend", "alpha", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let add_id = register_sprite(&reg, "blend", "add", SpriteBlend::Additive, COLOR_WGSL, Vec::new());
    let q = |x: f32| SpriteQuad {
        center: [x, 0.0],
        size: [48.0, 48.0],
        radians: 0.0,
        layer: 0,
        color: [1.0, 0.0, 0.0, 0.5],
        data0: [0.0; 4],
        data1: [0.0; 4],
    };
    published.set(make_frame(1, &reg, vec![cmd("blend", alpha_id, q(-32.0)), cmd("blend", add_id, q(32.0))]));
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.2, 0.2, 0.2, 1.0], Vec::new()));

    let px = canvas.read();
    assert_near(px.at(64, 32), linear_rgb([0.2, 0.2, 0.2]), 2, "background");
    assert_near(px.at(32, 32), linear_rgb([0.6, 0.1, 0.1]), 3, "alpha blend");
    assert_near(px.at(96, 32), linear_rgb([0.7, 0.2, 0.2]), 3, "additive blend");
    assert_eq!(reg.status(alpha_id), ShaderStatus::Ready);
    assert_eq!(reg.status(add_id), ShaderStatus::Ready);
}

fn distinct_params_of_two_shaders(device: &Device) {
    let size = (192, 64);
    let canvas = device.canvas(0, size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    let a = register_sprite(&reg, "p", "a", SpriteBlend::Alpha, PARAMS_WGSL, vec![[1.0, 0.0, 0.0, 1.0]]);
    let b = register_sprite(&reg, "p", "b", SpriteBlend::Alpha, PARAMS_WGSL, vec![[0.0, 1.0, 0.0, 1.0]]);
    let c = register_sprite(&reg, "p", "no_params", SpriteBlend::Alpha, NO_PARAMS_WGSL, Vec::new());
    let q = |x: f32| SpriteQuad {
        center: [x, 0.0],
        size: [40.0, 40.0],
        radians: 0.0,
        layer: 0,
        color: [1.0; 4],
        data0: [0.0; 4],
        data1: [0.0; 4],
    };
    let cmds = vec![cmd("p", a, q(-64.0)), cmd("p", b, q(0.0)), cmd("p", c, q(64.0))];

    // Frame 1 starts at most MAX_NEW_PIPELINE_JOBS_PER_FRAME (2) jobs: A and B compile, C waits.
    published.set(make_frame(1, &reg, cmds.clone()));
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));
    let px = canvas.read();
    assert_near(px.at(32, 32), [255, 0, 0], 1, "shader A initial param");
    assert_near(px.at(96, 32), [0, 255, 0], 1, "shader B initial param");
    assert_near(px.at(160, 32), [0, 0, 0], 1, "shader C waits for frame 2 under per-frame job cap");
    assert_eq!(r.diagnostics().snapshot().pipeline_count, 2);

    // Frame 2 compiles C (no params binding), updates A's param in place, and keeps B distinct.
    assert_eq!(reg.set_param(a, 0, [0.0, 0.0, 1.0, 1.0]), ShaderStatus::Ready);
    published.set(make_frame(2, &reg, cmds.clone()));
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));
    let px = canvas.read();
    assert_near(px.at(32, 32), [0, 0, 255], 1, "shader A updated param");
    assert_near(px.at(96, 32), [0, 255, 0], 1, "shader B unchanged param");
    assert_near(px.at(160, 32), [255, 255, 0], 1, "shader C without params binding");
    assert_eq!(r.diagnostics().snapshot().pipeline_count, 3);

    // Frame 3 updates A's param again without creating a new pipeline.
    assert_eq!(reg.set_param(a, 0, [1.0, 0.0, 1.0, 1.0]), ShaderStatus::Ready);
    published.set(make_frame(3, &reg, cmds));
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));
    let px = canvas.read();
    assert_near(px.at(32, 32), [255, 0, 255], 1, "shader A second param update");
    assert_near(px.at(96, 32), [0, 255, 0], 1, "shader B still unchanged");
    assert_eq!(r.diagnostics().snapshot().pipeline_count, 3);
}

fn instance_order(device: &Device) {
    let size = (160, 80);
    let canvas = device.canvas(0, size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    let a = register_sprite(&reg, "ord", "a", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let b = register_sprite(&reg, "ord", "b", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let q = |x: f32, color: [f32; 4]| SpriteQuad {
        center: [x, 0.0],
        size: [50.0, 40.0],
        radians: 0.0,
        layer: 0,
        color,
        data0: [0.0; 4],
        data1: [0.0; 4],
    };
    // Command order A -> B -> A must NOT be sorted by shader id.
    let cmds = vec![
        cmd("ord", a, q(-30.0, [1.0, 0.0, 0.0, 1.0])),
        cmd("ord", b, q(0.0, [0.0, 1.0, 0.0, 1.0])),
        cmd("ord", a, q(30.0, [0.0, 0.0, 1.0, 1.0])),
    ];
    published.set(make_frame(1, &reg, cmds));
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));

    let px = canvas.read();
    assert_near(px.at(35, 40), [255, 0, 0], 1, "first A only");
    assert_near(px.at(65, 40), [0, 255, 0], 1, "B over first A");
    assert_near(px.at(95, 40), [0, 0, 255], 1, "second A over B");
    assert_eq!(r.diagnostics().snapshot().windows.get(&0).map(|s| s.draw_calls), Some(3));
}

fn more_quads_than_one_buffer(device: &Device) {
    let size = (240, 160);
    let canvas = device.canvas(0, size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    let id = register_sprite(&reg, "many", "d0", SpriteBlend::Alpha, DATA0_WGSL, Vec::new());
    let (cols, rows) = (30usize, 20usize);
    let mut cmds = Vec::with_capacity(cols * rows);
    for row in 0..rows {
        for col in 0..cols {
            let cx = -116.0 + col as f32 * 8.0;
            let cy = 76.0 - row as f32 * 8.0;
            let red = col as f32 / (cols - 1) as f32;
            let green = row as f32 / (rows - 1) as f32;
            cmds.push(cmd(
                "many",
                id,
                SpriteQuad {
                    center: [cx, cy],
                    size: [4.0, 4.0],
                    radians: 0.0,
                    layer: 0,
                    color: [1.0; 4],
                    data0: [red, green, 0.5, 1.0],
                    data1: [0.0; 4],
                },
            ));
        }
    }
    assert_eq!(cmds.len(), 600);
    published.set(make_frame(1, &reg, cmds));
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));

    let diag = r.diagnostics().snapshot();
    let stats = diag.windows.get(&0).copied().expect("window 0 stats");
    assert_eq!(stats.drawn_quads, 600);
    assert_eq!(stats.dropped_area, 0);
    assert_eq!(stats.dropped_budget, 0);
    assert_eq!(stats.draw_calls, 1);
    assert!(diag.buffer_bytes > 256 * 72, "instance buffer did not grow: {} bytes", diag.buffer_bytes);

    let px = canvas.read();
    // Quad 0 at world (-116, 76) -> pixel (4, 4); quad 599 at world (116, -76) -> pixel (236, 156).
    assert_near(px.at(4, 4), linear_rgb([0.0, 0.0, 0.5]), 2, "first quad");
    assert_near(px.at(124, 84), linear_rgb([15.0 / 29.0, 10.0 / 19.0, 0.5]), 2, "middle quad");
    assert_near(px.at(236, 156), linear_rgb([1.0, 1.0, 0.5]), 2, "last quad");
}

fn rotation(device: &Device) {
    let size = (128, 128);
    let canvas = device.canvas(0, size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    let id = register_sprite(&reg, "rot", "uv", SpriteBlend::Alpha, UV_WGSL, Vec::new());
    let q = SpriteQuad {
        center: [0.0, 0.0],
        size: [60.0, 20.0],
        radians: FRAC_PI_2,
        layer: 0,
        color: [1.0; 4],
        data0: [0.0; 4],
        data1: [0.0; 4],
    };
    published.set(make_frame(1, &reg, vec![cmd("rot", id, q)]));
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));

    let px = canvas.read();
    // 90° CCW turns the horizontal 60x20 bar vertical: (±22, 0) are empty; (0, ±22) are lit.
    assert_near(px.at(42, 64), [0, 0, 0], 1, "left unrotated arm empty");
    assert_near(px.at(86, 64), [0, 0, 0], 1, "right unrotated arm empty");
    // Top of rotated bar corresponds to original right side (uv.x ~ 0.87).
    let top = px.at(64, 42);
    // Bottom of rotated bar corresponds to original left side (uv.x ~ 0.13).
    let bottom = px.at(64, 86);
    assert!(top[0] > 200 && bottom[0] < 120, "CCW rotation/UV mismatch: top={top:?} bottom={bottom:?}");
    assert!(top[1] > 80 && bottom[1] > 80, "mid V expected along bar centreline: top={top:?} bottom={bottom:?}");
}

fn pipeline_failure_leaves_sprites_and_other_shader_intact(device: &Device) {
    let size = (128, 64);
    let canvas = device.canvas(0, size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    let bad_id = register_sprite(&reg, "iso", "bad", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let good_id = register_sprite(&reg, "iso", "good", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());

    // Passes WGSL module compilation, fails create_render_pipeline (location 0 vec4 vs vertex vec2).
    let mut active = reg.sprite_snapshot();
    let bad_draw: &mut ShaderDraw = active.get_mut(&bad_id).expect("bad shader in snapshot");
    Arc::make_mut(&mut bad_draw.source).wgsl =
        Arc::from("@fragment fn fs_main(@location(0) uv: vec4<f32>) -> @location(0) vec4<f32> { return uv; }");

    let q = |x: f32, color: [f32; 4]| SpriteQuad {
        center: [x, 0.0],
        size: [36.0, 36.0],
        radians: 0.0,
        layer: 0,
        color,
        data0: [0.0; 4],
        data1: [0.0; 4],
    };
    let cmds = vec![cmd("iso", bad_id, q(-32.0, [1.0, 0.0, 0.0, 1.0])), cmd("iso", good_id, q(32.0, [0.0, 1.0, 0.0, 1.0]))];
    let frame_2d =
        ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], vec![solid_sprite([-32.0, 0.0], [36.0, 36.0], [0.0, 0.0, 1.0, 1.0])]);

    published.set(Arc::new(SpriteShaderFrame { frame: 1, active: active.clone(), commands: cmds.clone() }));
    canvas.draw(&mut r, &frame_2d);
    assert_eq!(reg.status(bad_id), ShaderStatus::Pipeline);
    assert_eq!(reg.status(good_id), ShaderStatus::Ready);
    let px = canvas.read();
    assert_near(px.at(32, 32), [0, 0, 255], 1, "base sprite intact under failed shader");
    assert_near(px.at(96, 32), [0, 255, 0], 1, "healthy shader still draws");
    let diag1 = r.diagnostics().snapshot();
    assert_eq!(diag1.failed_count, 1);
    assert_eq!(diag1.pipeline_count, 1);

    // Second frame does not retry the failed revision.
    published.set(Arc::new(SpriteShaderFrame { frame: 2, active, commands: cmds }));
    canvas.draw(&mut r, &frame_2d);
    assert_eq!(reg.status(bad_id), ShaderStatus::Pipeline);
    assert_eq!(r.diagnostics().snapshot().failed_count, 1);
    assert_eq!(r.diagnostics().snapshot().pipeline_count, 1);
}

fn no_quads_leaves_sprites_unchanged(device: &Device) {
    let size = (96, 96);
    let base_canvas = device.canvas(0, size);
    let wrap_canvas = device.canvas(0, size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();

    let mut plain = SpriteRenderer::new();
    plain.init(&base_canvas.gpu());
    let mut wrapped = make_renderer(&wrap_canvas, reg.clone(), published.clone());

    let frame = ortho_frame(size, Vec2::ZERO, [0.1, 0.15, 0.2, 1.0], vec![solid_sprite([0.0, 0.0], [40.0, 24.0], [0.9, 0.4, 0.2, 1.0])]);

    base_canvas.draw(&mut plain, &frame);
    let want = base_canvas.read().rgba;

    // 1. No active shaders, no quads.
    published.clear();
    wrap_canvas.draw(&mut wrapped, &frame);
    assert_eq!(wrap_canvas.read().rgba, want, "empty frame changed base sprites");
    assert_eq!(wrapped.diagnostics().snapshot().buffer_bytes, 0);

    // 2. Active shader with zero quads still compiles to Ready and leaves sprites bit-identical.
    let id = register_sprite(&reg, "idle", "still_compiles", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    published.set(make_frame(1, &reg, Vec::new()));
    wrap_canvas.draw(&mut wrapped, &frame);
    assert_eq!(wrap_canvas.read().rgba, want, "zero-command active shader changed base sprites");
    assert_eq!(reg.status(id), ShaderStatus::Ready);
}

fn two_windows_area_limit_and_buffer_budget(device: &Device) {
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let w0 = device.canvas(0, (100, 100));
    let w1 = device.canvas(1, (80, 80));
    let mut r = make_renderer(&w0, reg.clone(), published.clone());

    let a = register_sprite(&reg, "owner1", "red", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let b = register_sprite(&reg, "owner2", "green", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let q = |center: [f32; 2], size: [f32; 2], color: [f32; 4]| SpriteQuad {
        center,
        size,
        radians: 0.0,
        layer: 0,
        color,
        data0: [0.0; 4],
        data1: [0.0; 4],
    };
    let cmds = vec![
        // Exact 2x owner1 viewport budget on w0 (100*100 each = 20,000).
        cmd("owner1", a, q([0.0, 0.0], [100.0, 100.0], [1.0, 0.0, 0.0, 1.0])),
        cmd("owner1", a, q([0.0, 0.0], [100.0, 100.0], [1.0, 0.0, 0.0, 1.0])),
        // Third owner1 quad exceeds 2x on w0 and is skipped.
        cmd("owner1", a, q([0.0, 0.0], [40.0, 40.0], [0.0, 0.0, 1.0, 1.0])),
        // Separate owner2 quad still fits and renders on w0.
        cmd("owner2", b, q([-30.0, -30.0], [20.0, 20.0], [0.0, 1.0, 0.0, 1.0])),
        // Only visible from w1's camera centered at (200, 0).
        cmd("owner2", b, q([200.0, 0.0], [20.0, 20.0], [0.0, 1.0, 0.0, 1.0])),
    ];
    published.set(make_frame(1, &reg, cmds));

    w0.draw(&mut r, &ortho_frame((100, 100), Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));
    w1.draw(&mut r, &ortho_frame((80, 80), Vec2::new(200.0, 0.0), [0.0, 0.0, 0.0, 1.0], Vec::new()));

    let px0 = w0.read();
    let px1 = w1.read();
    assert_near(px0.at(50, 50), [255, 0, 0], 1, "w0 red (over-budget blue dropped)");
    assert_near(px0.at(20, 80), [0, 255, 0], 1, "w0 owner2 green still drawn");
    assert_near(px1.at(40, 40), [0, 255, 0], 1, "w1 drew same published frame with its own camera");

    let diag = r.diagnostics().snapshot();
    let s0 = diag.windows.get(&0).copied().expect("w0 stats");
    let s1 = diag.windows.get(&1).copied().expect("w1 stats");
    assert_eq!((s0.drawn_quads, s0.dropped_area, s0.culled_empty), (3, 1, 1));
    assert_eq!(s1.drawn_quads, 1);

    // Lower budget so parameter/instance buffers cannot grow; base sprite remains intact.
    let mut r_tight = make_renderer(&w0, reg.clone(), published.clone());
    r_tight.set_buffer_budget(64);
    w0.draw(
        &mut r_tight,
        &ortho_frame((100, 100), Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], vec![solid_sprite([0.0, 0.0], [50.0, 50.0], [0.0, 0.0, 1.0, 1.0])]),
    );
    assert_near(w0.read().at(50, 50), [0, 0, 255], 1, "base sprite intact when budget exceeded");
    assert!(r_tight.diagnostics().snapshot().shared_error.is_some());
}

fn device_recreation_and_removal_purge(device: &Device) {
    let size = (64, 64);
    let canvas = device.canvas(0, size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    let id = register_sprite(&reg, "life", "solid", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let q = SpriteQuad {
        center: [0.0, 0.0],
        size: [32.0, 32.0],
        radians: 0.0,
        layer: 0,
        color: [1.0, 0.25, 0.0, 1.0],
        data0: [0.0; 4],
        data1: [0.0; 4],
    };
    published.set(make_frame(1, &reg, vec![cmd("life", id, q)]));
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));
    assert_eq!(r.diagnostics().snapshot().pipeline_count, 1);
    assert_near(canvas.read().at(32, 32), linear_rgb([1.0, 0.25, 0.0]), 2, "drawn before re-init");

    // Re-init discards every old GPU resource, pipeline and latch; surviving shader recompiles.
    r.init(&canvas.gpu());
    assert_eq!(r.diagnostics().snapshot().pipeline_count, 0);
    assert_eq!(r.diagnostics().snapshot().buffer_bytes, 0);
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));
    assert_eq!(r.diagnostics().snapshot().pipeline_count, 1);
    assert_near(canvas.read().at(32, 32), linear_rgb([1.0, 0.25, 0.0]), 2, "drawn after re-init");

    // Removing the shader purges its pipeline and releases dynamic buffers on the next frame.
    assert!(reg.remove(id));
    published.set(make_frame(2, &reg, Vec::new()));
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));
    let after = r.diagnostics().snapshot();
    assert_eq!(after.pipeline_count, 0);
    assert_eq!(after.buffer_bytes, 64, "only shared camera buffer should remain");
}

fn layer_interleaving_and_multiple_shaders(device: &Device) {
    let size = (160, 80);
    let canvas = device.canvas(0, size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    let a = register_sprite(&reg, "lay", "a", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let b = register_sprite(&reg, "lay", "b", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let q = |x: f32, layer: i32, color: [f32; 4]| SpriteQuad {
        center: [x, 0.0],
        size: [36.0, 36.0],
        radians: 0.0,
        layer,
        color,
        data0: [0.0; 4],
        data1: [0.0; 4],
    };
    // Three columns:
    // - left  (x=-48): shader A layer -1 covered by sprite layer 0 (blue wins).
    // - mid   (x=  0): sprite layer 0 covered by shader A layer 0 (same layer: shader wins, red).
    // - right (x= 48): shader B layer -2 covered by sprite layer -1 covered by shader A layer 2 (green wins).
    // Also extra shader B quad on layer 5 overlapping left corner slightly? Keep columns clean + verify draw_calls.
    let sprites = vec![
        solid_sprite_layer([-48.0, 0.0], [36.0, 36.0], [0.0, 0.0, 1.0, 1.0], 0),
        solid_sprite_layer([0.0, 0.0], [36.0, 36.0], [0.0, 0.0, 1.0, 1.0], 0),
        solid_sprite_layer([48.0, 0.0], [36.0, 36.0], [0.0, 0.0, 1.0, 1.0], -1),
    ];
    let mut sorted_sprites = sprites;
    sorted_sprites.sort_by_key(|s| s.layer);

    let cmds = vec![
        cmd("lay", a, q(48.0, 2, [0.0, 1.0, 0.0, 1.0])),
        cmd("lay", a, q(-48.0, -1, [1.0, 0.0, 0.0, 1.0])),
        cmd("lay", b, q(48.0, -2, [1.0, 1.0, 0.0, 1.0])),
        cmd("lay", a, q(0.0, 0, [1.0, 0.0, 0.0, 1.0])),
    ];
    published.set(make_frame(1, &reg, cmds));
    canvas.draw(&mut r, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], sorted_sprites));

    let px = canvas.read();
    // Pixel x = 80 + world_x.
    assert_near(px.at(32, 40), [0, 0, 255], 1, "sprite layer 0 covers shader quad layer -1");
    assert_near(px.at(80, 40), [255, 0, 0], 1, "shader quad layer 0 covers sprite layer 0");
    assert_near(px.at(128, 40), [0, 255, 0], 1, "shader quad layer 2 covers sprite layer -1 and shader layer -2");

    let stats = r.diagnostics().snapshot().windows.get(&0).copied().expect("window 0 stats");
    assert_eq!(stats.drawn_quads, 4);
    assert_eq!(stats.draw_calls, 4, "shader A split across layers -1, 0 and 2 must be separate draw calls");
}

fn area_budget_drops_same_quads_regardless_of_layers(device: &Device) {
    let size = (100, 100);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let a = register_sprite(&reg, "area", "solid", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let q = |layer: i32, color: [f32; 4]| SpriteQuad {
        center: [0.0, 0.0],
        size: [100.0, 100.0],
        radians: 0.0,
        layer,
        color,
        data0: [0.0; 4],
        data1: [0.0; 4],
    };

    // Order A: red (layer 10), green (layer 5), blue (layer -100). Owner budget = 2 viewports,
    // so blue (3rd submitted) must be dropped even though its layer is lowest.
    let c1 = device.canvas(0, size);
    let mut r1 = make_renderer(&c1, reg.clone(), published.clone());
    published.set(make_frame(
        1,
        &reg,
        vec![
            cmd("area", a, q(10, [1.0, 0.0, 0.0, 1.0])),
            cmd("area", a, q(5, [0.0, 1.0, 0.0, 1.0])),
            cmd("area", a, q(-100, [0.0, 0.0, 1.0, 1.0])),
        ],
    ));
    c1.draw(&mut r1, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));
    let s1 = r1.diagnostics().snapshot().windows.get(&0).copied().expect("s1");
    assert_eq!((s1.drawn_quads, s1.dropped_area), (2, 1));
    // Surviving quads draw in ascending layer order: green (5), then red (10) on top.
    assert_near(c1.read().at(50, 50), [255, 0, 0], 1, "surviving higher layer (red) draws on top");

    // Order B: same submission order, completely inverted layers: red (-50), green (0), blue (500).
    // Blue (3rd submitted) is still the dropped quad; green (0) now draws on top of red (-50).
    let c2 = device.canvas(0, size);
    let mut r2 = make_renderer(&c2, reg.clone(), published.clone());
    published.set(make_frame(
        2,
        &reg,
        vec![
            cmd("area", a, q(-50, [1.0, 0.0, 0.0, 1.0])),
            cmd("area", a, q(0, [0.0, 1.0, 0.0, 1.0])),
            cmd("area", a, q(500, [0.0, 0.0, 1.0, 1.0])),
        ],
    ));
    c2.draw(&mut r2, &ortho_frame(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0], Vec::new()));
    let s2 = r2.diagnostics().snapshot().windows.get(&0).copied().expect("s2");
    assert_eq!((s2.drawn_quads, s2.dropped_area), (2, 1));
    assert_near(c2.read().at(50, 50), [0, 255, 0], 1, "same 3rd quad dropped; higher surviving layer (green) on top");
}

fn no_camera_still_reconciles_and_reports_diagnostics(device: &Device) {
    let size = (64, 64);
    let canvas = device.canvas(0, size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());
    let id = register_sprite(&reg, "nocam", "s", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    published.set(make_frame(
        1,
        &reg,
        vec![cmd(
            "nocam",
            id,
            SpriteQuad {
                center: [0.0, 0.0],
                size: [16.0, 16.0],
                radians: 0.0,
                layer: 0,
                color: [1.0; 4],
                data0: [0.0; 4],
                data1: [0.0; 4],
            },
        )],
    ));
    let frame = Frame2D { camera: None, ignored_cameras: 0, sprites: Vec::new(), quads: Default::default(), draw: Default::default() };
    canvas.draw(&mut r, &frame);
    assert_eq!(reg.status(id), ShaderStatus::Ready);
    let snap = r.diagnostics().snapshot();
    assert_eq!(snap.pipeline_count, 1);
    let w0 = snap.windows.get(&0).copied().expect("window 0 diagnostics recorded without camera");
    assert_eq!((w0.drawn_quads, w0.draw_calls), (0, 0));
}

fn two_windows_interleave_different_layers(device: &Device) {
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let w0 = device.canvas(0, (80, 80));
    let w1 = device.canvas(1, (80, 80));
    let mut r = make_renderer(&w0, reg.clone(), published.clone());
    let a = register_sprite(&reg, "tw", "a", SpriteBlend::Alpha, COLOR_WGSL, Vec::new());
    let q = |center: [f32; 2], layer: i32, color: [f32; 4]| SpriteQuad {
        center,
        size: [30.0, 30.0],
        radians: 0.0,
        layer,
        color,
        data0: [0.0; 4],
        data1: [0.0; 4],
    };
    published.set(make_frame(
        1,
        &reg,
        vec![q([0.0, 0.0], -5, [1.0, 0.0, 0.0, 1.0]), q([200.0, 0.0], 5, [0.0, 1.0, 0.0, 1.0])]
            .into_iter()
            .map(|quad| cmd("tw", a, quad))
            .collect(),
    ));
    // Window 0 sees red quad (layer -5) behind sprite (layer 0) -> blue.
    w0.draw(
        &mut r,
        &ortho_frame(
            (80, 80),
            Vec2::ZERO,
            [0.0, 0.0, 0.0, 1.0],
            vec![solid_sprite_layer([0.0, 0.0], [30.0, 30.0], [0.0, 0.0, 1.0, 1.0], 0)],
        ),
    );
    // Window 1 sees green quad (layer 5) over sprite (layer 0) -> green.
    w1.draw(
        &mut r,
        &ortho_frame(
            (80, 80),
            Vec2::new(200.0, 0.0),
            [0.0, 0.0, 0.0, 1.0],
            vec![solid_sprite_layer([200.0, 0.0], [30.0, 30.0], [0.0, 0.0, 1.0, 1.0], 0)],
        ),
    );

    assert_near(w0.read().at(40, 40), [0, 0, 255], 1, "w0 sprite covers lower shader quad");
    assert_near(w1.read().at(40, 40), [0, 255, 0], 1, "w1 higher shader quad covers sprite");
    let snap = r.diagnostics().snapshot();
    assert_eq!(snap.windows.get(&0).map(|s| (s.drawn_quads, s.draw_calls)), Some((1, 1)));
    assert_eq!(snap.windows.get(&1).map(|s| (s.drawn_quads, s.draw_calls)), Some((1, 1)));
}

fn on(backend: &str, test: &str, check: fn(&Device)) {
    if std::env::var(CHILD).as_deref() == Ok(backend) {
        match Device::new() {
            Ok(device) => {
                let wanted = if backend == "gl" { "(Gl)" } else { "(Vulkan)" };
                assert!(device.name().ends_with(wanted), "asked for {backend}, got {}", device.name());
                check(&device);
                println!("checked on {}", device.name());
            }
            Err(e) => println!("no {backend} adapter here, skipped: {e}"),
        }
        return;
    }
    let out = Command::new(std::env::current_exe().expect("current_exe"))
        .args([&format!("{test}::{backend}"), "--exact", "--nocapture"])
        .env(CHILD, backend)
        .env("WGPU_BACKEND", backend)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("spawn child test");
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{log}");
    assert!(log.contains("1 passed"), "child ran no test: {log}");
    for line in log.lines().filter(|l| l.starts_with("checked on") || l.contains("skipped")) {
        eprintln!("{line}");
    }
}

macro_rules! gpu_tests {
    ($($name:ident),+ $(,)?) => {$(
        mod $name {
            #[test]
            fn vulkan() {
                crate::on("vulkan", stringify!($name), crate::$name);
            }

            #[test]
            fn gl() {
                crate::on("gl", stringify!($name), crate::$name);
            }
        }
    )+};
}

gpu_tests!(
    alpha_and_additive_blending,
    distinct_params_of_two_shaders,
    instance_order,
    more_quads_than_one_buffer,
    rotation,
    pipeline_failure_leaves_sprites_and_other_shader_intact,
    no_quads_leaves_sprites_unchanged,
    two_windows_area_limit_and_buffer_budget,
    device_recreation_and_removal_purge,
    layer_interleaving_and_multiple_shaders,
    area_budget_drops_same_quads_regardless_of_layers,
    no_camera_still_reconciles_and_reports_diagnostics,
    two_windows_interleave_different_layers,
);

#[test]
fn trusted_vertex_wgsl_validates_with_empty_capabilities() {
    let module = naga::front::wgsl::parse_str(TRUSTED_VERTEX_WGSL).expect("sprite.wgsl parses");
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .expect("sprite.wgsl validates with WebGL2 baseline capabilities");
    assert_eq!(module.entry_points.len(), 1);
    assert_eq!(module.entry_points[0].name, "vs_main");
    assert_eq!(module.entry_points[0].stage, naga::ShaderStage::Vertex);
}
