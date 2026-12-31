//! Offscreen GPU pixel tests for P4 sprite shader textures on Vulkan and GL with WebGL2 limits.
//! A backend without an adapter is skipped and reported.
#![cfg(not(target_arch = "wasm32"))]

use std::process::Command;
use std::sync::{Arc, mpsc};

use efeengine_core::glam::{Mat4, Vec2, Vec4};
use efeengine_core::hecs::Entity;
use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::{CameraView, Frame2D, Gpu, Image, Renderer2D, SpriteInstance, SpriteRenderer, Target, TextureChanges};
use efeengine_core::wgpu;
use efeengine_shaders::{
    ShaderCapabilities, ShaderDesc, ShaderId, ShaderKind, ShaderOwner, ShaderRegistry, ShaderStatus, SpriteBlend, SpriteCommand,
    SpriteFilter, SpriteQuad, SpriteShaderFrame, SpriteTextureDesc, SpriteWrap,
};
use efeengine_sprite_shaders::{PublishedSpriteFrame, ShaderSpriteRenderer};

const CHILD: &str = "EFE_SPRITE_SHADERS_TEX_CHILD";
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

const SAMPLE_TEX0_WGSL: &str = r"
@group(2) @binding(0) var tex0: texture_2d<f32>;
@group(2) @binding(1) var samp0: sampler;
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(tex0, samp0, uv);
}
";

const SAMPLE_UV_RANGE_WGSL: &str = r"
@group(2) @binding(0) var tex0: texture_2d<f32>;
@group(2) @binding(1) var samp0: sampler;
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(tex0, samp0, uv * 2.0);
}
";

const SAMPLE_TWO_SLOTS_WGSL: &str = r"
@group(2) @binding(0) var tex0: texture_2d<f32>;
@group(2) @binding(1) var samp0: sampler;
@group(2) @binding(2) var tex1: texture_2d<f32>;
@group(2) @binding(3) var samp1: sampler;
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(tex0, samp0, uv) * textureSample(tex1, samp1, uv);
}
";

const PLAIN_WGSL: &str = r"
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
            label: Some("sprite-shaders tex test"),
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

    fn canvas(&self, size: (u32, u32)) -> Canvas<'_> {
        let texture = self.handle.create_texture(&wgpu::TextureDescriptor {
            label: Some("sprite-shaders tex target"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Canvas { device: self, size, texture, view }
    }
}

struct Canvas<'a> {
    device: &'a Device,
    size: (u32, u32),
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Canvas<'_> {
    fn gpu(&self) -> Gpu<'_> {
        let d = self.device;
        Gpu {
            window: 0,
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

    fn draw(&self, renderer: &mut dyn Renderer2D, frame: &Frame2D, changes: &TextureChanges) {
        renderer.render(&self.gpu(), &Target { view: &self.view, clear: true }, frame, changes);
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

#[track_caller]
fn assert_near(got: [u8; 3], want: [u8; 3], tolerance: u8, what: &str) {
    assert!(got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= tolerance), "{what}: want {want:?}, got {got:?}");
}

fn sprite_registry() -> ShaderRegistry {
    let reg = ShaderRegistry::default();
    reg.add_capabilities(ShaderCapabilities { scene: false, sprite: true });
    reg
}

fn register(reg: &ShaderRegistry, name: &str, wgsl: &str, textures: Vec<SpriteTextureDesc>) -> ShaderId {
    let id = reg
        .register(
            "tex_test",
            ShaderDesc {
                name: name.into(),
                kind: ShaderKind::Sprite { blend: SpriteBlend::Alpha },
                wgsl: Arc::from(wgsl),
                vertex: None,
                fragment: Some("fs_main".into()),
                compute: None,
                params: Vec::new(),
                textures,
            },
        )
        .expect("register sprite shader");
    assert_eq!(reg.enable(id), ShaderStatus::Pending);
    id
}

fn ortho_frame(size: (u32, u32), sprites: Vec<SpriteInstance>) -> Frame2D {
    let hw = size.0 as f32 * 0.5;
    let hh = size.1 as f32 * 0.5;
    let projection = Mat4::from_cols(
        Vec4::new(1.0 / hw, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 1.0 / hh, 0.0, 0.0),
        Vec4::new(0.0, 0.0, -1.0 / 20.0, 0.0),
        Vec4::new(0.0, 0.0, 0.5, 1.0),
    );
    Frame2D {
        camera: Some(CameraView {
            entity: Entity::DANGLING,
            position: Vec2::ZERO,
            rotation: 0.0,
            zoom: 1.0,
            kind: 0,
            target: 0,
            near: -10.0,
            far: 10.0,
            fov_y: 0.0,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            viewport: size,
            view: Mat4::IDENTITY.to_cols_array_2d(),
            projection: projection.to_cols_array_2d(),
            view_projection: projection.to_cols_array_2d(),
        }),
        ignored_cameras: 0,
        sprites,
        quads: Default::default(),
        draw: Default::default(),
    }
}

fn quad(center: [f32; 2], size: [f32; 2], color: [f32; 4]) -> SpriteQuad {
    SpriteQuad { center, size, radians: 0.0, layer: 0, color, data0: [0.0; 4], data1: [0.0; 4] }
}

fn cmd(id: ShaderId, q: SpriteQuad) -> SpriteCommand {
    SpriteCommand { id, revision: 1, activation: 1, owner: ShaderOwner::Plugin("tex_test"), quad: q }
}

fn set_frame(published: &PublishedSpriteFrame, frame: u64, reg: &ShaderRegistry, commands: Vec<SpriteCommand>) {
    published.set(Arc::new(SpriteShaderFrame { frame, active: reg.sprite_snapshot(), commands }));
}

fn make_renderer(canvas: &Canvas<'_>, reg: ShaderRegistry, published: PublishedSpriteFrame) -> ShaderSpriteRenderer {
    let mut r = ShaderSpriteRenderer::for_test(SpriteRenderer::new(), reg, published);
    r.init(&canvas.gpu());
    r
}

fn slot(filter: SpriteFilter, wrap: SpriteWrap) -> SpriteTextureDesc {
    SpriteTextureDesc { path: None, filter, wrap }
}

fn srgb_parity_with_core_sprite_renderer(device: &Device) {
    let size = (64, 32);
    let canvas = device.canvas(size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    let tex = TextureHandle { id: 1 };
    let img = Arc::new(Image::solid(2, 2, [128, 64, 200, 255]));
    let add = TextureChanges { added: vec![(tex, img)], ..Default::default() };

    let sh = register(&reg, "parity", SAMPLE_TEX0_WGSL, vec![slot(SpriteFilter::Nearest, SpriteWrap::Clamp)]);
    assert_eq!(reg.set_texture(sh, 0, tex), ShaderStatus::Pending);

    // Left half: core SpriteRenderer sprite; right half: sprite shader sampling tex0.
    let sp = SpriteInstance {
        entity: Entity::DANGLING,
        world: Mat4::from_translation(Vec2::new(-16.0, 0.0).extend(0.0)).to_cols_array_2d(),
        size: [28.0, 28.0],
        uv_min: [0.0, 0.0],
        uv_max: [1.0, 1.0],
        color: [1.0; 4],
        texture: tex,
        layer: 0,
        flip: 0,
    };
    let f = ortho_frame(size, vec![sp]);
    set_frame(&published, 1, &reg, vec![cmd(sh, quad([16.0, 0.0], [28.0, 28.0], [1.0; 4]))]);
    canvas.draw(&mut r, &f, &add);
    set_frame(&published, 2, &reg, vec![cmd(sh, quad([16.0, 0.0], [28.0, 28.0], [1.0; 4]))]);
    canvas.draw(&mut r, &f, &TextureChanges::default());

    let px = canvas.read();
    let sprite_px = px.at(16, 16);
    let shader_px = px.at(48, 16);
    assert_near(sprite_px, [128, 64, 200], 2, "core sprite sRGB");
    assert_near(shader_px, sprite_px, 0, "shader matches core sprite pixel identically");
}

fn filters_and_wraps_pixels(device: &Device) {
    let size = (128, 64);
    let canvas = device.canvas(size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    // 2x1 texture: left red [255, 0, 0], right blue [0, 0, 255].
    let tex = TextureHandle { id: 10 };
    let img = Arc::new(Image::new(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255]).unwrap());
    let add = TextureChanges { added: vec![(tex, img)], ..Default::default() };

    let nearest_clamp = register(&reg, "nc", SAMPLE_UV_RANGE_WGSL, vec![slot(SpriteFilter::Nearest, SpriteWrap::Clamp)]);
    let linear_clamp = register(&reg, "lc", SAMPLE_UV_RANGE_WGSL, vec![slot(SpriteFilter::Linear, SpriteWrap::Clamp)]);
    let nearest_repeat = register(&reg, "nr", SAMPLE_UV_RANGE_WGSL, vec![slot(SpriteFilter::Nearest, SpriteWrap::Repeat)]);
    for id in [nearest_clamp, linear_clamp, nearest_repeat] {
        assert_eq!(reg.set_texture(id, 0, tex), ShaderStatus::Pending);
    }

    let cmds = vec![
        cmd(nearest_clamp, quad([-40.0, 0.0], [32.0, 32.0], [1.0; 4])),
        cmd(linear_clamp, quad([0.0, 0.0], [32.0, 32.0], [1.0; 4])),
        cmd(nearest_repeat, quad([40.0, 0.0], [32.0, 32.0], [1.0; 4])),
    ];
    let f = ortho_frame(size, Vec::new());
    set_frame(&published, 1, &reg, cmds.clone());
    canvas.draw(&mut r, &f, &add);
    set_frame(&published, 2, &reg, cmds);
    canvas.draw(&mut r, &f, &TextureChanges::default());

    let px = canvas.read();
    // Quad x=0..32 maps uv.x*2 in [0, 2].
    // Nearest clamp at uv.x*2 == 0.5 (edge between red and blue) is pure red or pure blue (not blended).
    let nc_mid = px.at(24, 32);
    assert!(nc_mid[0] > 240 || nc_mid[2] > 240, "nearest should not blend: {nc_mid:?}");
    assert!(nc_mid[0] < 15 || nc_mid[2] < 15, "nearest should not blend: {nc_mid:?}");
    // Clamp past 1.0 (at uv.x*2 == 1.5) stays blue.
    assert_near(px.at(32, 32), [0, 0, 255], 2, "nearest clamp past 1.0");

    // Linear clamp at uv.x*2 == 0.5 (midpoint between red and blue) blends both channels.
    let lc_mid = px.at(56, 32);
    assert!(lc_mid[0] > 100 && lc_mid[2] > 100 && lc_mid[1] < 10, "linear should blend red+blue: {lc_mid:?}");

    // Repeat at uv.x*2 == 1.25 wraps to 0.25 (red), while clamp would be blue!
    assert_near(px.at(108, 32), [255, 0, 0], 2, "repeat wraps back to red");
}

fn replace_remove_empty_cache_and_plain_coexistence(device: &Device) {
    let size = (64, 32);
    let canvas = device.canvas(size);
    let reg = sprite_registry();
    let published = PublishedSpriteFrame::new();
    let mut r = make_renderer(&canvas, reg.clone(), published.clone());

    let t_green = TextureHandle { id: 20 };
    let t_blue = TextureHandle { id: 21 };
    let add = TextureChanges {
        added: vec![(t_green, Arc::new(Image::solid(1, 1, [0, 255, 0, 255]))), (t_blue, Arc::new(Image::solid(1, 1, [0, 0, 255, 255])))],
        ..Default::default()
    };

    // Slot 1 left empty -> white (multiplying by white leaves slot 0 untouched).
    let sh = register(
        &reg,
        "two",
        SAMPLE_TWO_SLOTS_WGSL,
        vec![slot(SpriteFilter::Nearest, SpriteWrap::Clamp), slot(SpriteFilter::Nearest, SpriteWrap::Clamp)],
    );
    let plain = register(&reg, "plain", PLAIN_WGSL, Vec::new());

    let f = ortho_frame(size, Vec::new());
    let draw_both = |published: &PublishedSpriteFrame, r: &mut ShaderSpriteRenderer, n: u64, ch: &TextureChanges| {
        let cmds =
            vec![cmd(sh, quad([-16.0, 0.0], [28.0, 28.0], [1.0; 4])), cmd(plain, quad([16.0, 0.0], [28.0, 28.0], [1.0, 1.0, 0.0, 1.0]))];
        set_frame(published, n, &reg, cmds);
        canvas.draw(r, &f, ch);
    };

    // Unbound slot 0 + slot 1 -> white, while plain 2-group shader draws yellow.
    draw_both(&published, &mut r, 1, &add);
    draw_both(&published, &mut r, 2, &TextureChanges::default());
    let px = canvas.read();
    assert_near(px.at(16, 16), [255, 255, 255], 2, "unbound slots are white");
    assert_near(px.at(48, 16), [255, 255, 0], 2, "plain 2-group shader");
    let after_first = r.texture_bind_rebuilds();
    assert_eq!(after_first, 1);

    // Steady frame: zero new bind groups.
    draw_both(&published, &mut r, 3, &TextureChanges::default());
    assert_eq!(r.texture_bind_rebuilds(), after_first, "steady frame must not rebuild bind group");

    // Runtime bind to green -> 1 rebuild.
    assert_eq!(reg.set_texture(sh, 0, t_green), ShaderStatus::Ready);
    draw_both(&published, &mut r, 4, &TextureChanges::default());
    assert_near(canvas.read().at(16, 16), [0, 255, 0], 2, "bound green");
    assert_eq!(r.texture_bind_rebuilds(), after_first + 1);

    // Runtime replace with blue -> 1 rebuild.
    assert_eq!(reg.set_texture(sh, 0, t_blue), ShaderStatus::Ready);
    draw_both(&published, &mut r, 5, &TextureChanges::default());
    assert_near(canvas.read().at(16, 16), [0, 0, 255], 2, "replaced blue");
    assert_eq!(r.texture_bind_rebuilds(), after_first + 2);

    // GPU texture content replaced in place (same handle id, new GpuTextures generation) -> rebuilds.
    let upd = TextureChanges { updated: vec![(t_blue, Arc::new(Image::solid(1, 1, [255, 0, 0, 255])))], ..Default::default() };
    draw_both(&published, &mut r, 6, &upd);
    assert_near(canvas.read().at(16, 16), [255, 0, 0], 2, "updated handle content");
    assert_eq!(r.texture_bind_rebuilds(), after_first + 3);

    // Remove texture from store -> falls back to white and rebuilds.
    let rem = TextureChanges { removed: vec![t_blue], ..Default::default() };
    draw_both(&published, &mut r, 7, &rem);
    assert_near(canvas.read().at(16, 16), [255, 255, 255], 2, "removed texture falls back to white");
    assert_eq!(r.texture_bind_rebuilds(), after_first + 4);

    // Re-init drops cached bind groups even when GpuTextures generation restarts at 1.
    r.init(&canvas.gpu());
    assert_eq!(r.texture_bind_rebuilds(), 0);
    let fresh_add = TextureChanges { added: vec![(t_blue, Arc::new(Image::solid(1, 1, [0, 255, 255, 255])))], ..Default::default() };
    draw_both(&published, &mut r, 8, &fresh_add);
    draw_both(&published, &mut r, 9, &TextureChanges::default());
    assert_near(canvas.read().at(16, 16), [0, 255, 255], 2, "re-init rebuilds with new texture");
    assert_eq!(r.texture_bind_rebuilds(), 1);

    // Explicit NONE clears back to white.
    assert_eq!(reg.set_texture(sh, 0, TextureHandle::NONE), ShaderStatus::Ready);
    draw_both(&published, &mut r, 10, &TextureChanges::default());
    assert_near(canvas.read().at(16, 16), [255, 255, 255], 2, "NONE clears to white");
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

gpu_tests!(srgb_parity_with_core_sprite_renderer, filters_and_wraps_pixels, replace_remove_empty_cache_and_plain_coexistence);
