//! Tests for 2D layer merging, `Quads2D` / `quads_extract`, `SpriteLayerHook`, `GpuTextures`
//! view/generation, and wgpu / SDL pixel output.
//!
//! GPU tests skip (printing a line) when no adapter is available.
#![cfg(feature = "client")]

use std::sync::{Arc, Mutex};

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::engine::render::quads_extract;
use efeengine_core::engine::window::WindowDesc;
use efeengine_core::math::Mat4;
use efeengine_core::prelude::*;
use efeengine_core::render::{
    Blend, CameraView, Draw2D, Filter, Frame2D, Gpu, GpuTextures, Image, Quad2D, QuadBatch, QuadList, QuadStyle, Quads2D, Rect, Renderer2D,
    SpriteInstance, SpriteLayerHook, SpriteRenderer, Target, TextureChanges, TexturePatch, Textures,
};

#[cfg(not(target_arch = "wasm32"))]
use efeengine_core::render::{OffscreenGpu, SdlDraw2D, SdlSpriteRenderer};

fn ortho_camera(size: (u32, u32), center: Vec2, clear_color: [f32; 4]) -> CameraView {
    let (hw, hh) = (size.0 as f32 * 0.5, size.1 as f32 * 0.5);
    let view = Mat4::from_translation((-center).extend(0.0));
    let projection = Mat4::from_cols(
        Vec4::new(1.0 / hw, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 1.0 / hh, 0.0, 0.0),
        Vec4::new(0.0, 0.0, 1.0, 0.0),
        Vec4::new(0.0, 0.0, 0.0, 1.0),
    );
    CameraView {
        entity: Entity::DANGLING,
        position: center,
        rotation: 0.0,
        zoom: 1.0,
        kind: Camera::ORTHOGRAPHIC,
        target: 0,
        near: -1.0,
        far: 1.0,
        fov_y: 0.0,
        clear_color,
        viewport: size,
        view: view.to_cols_array_2d(),
        projection: projection.to_cols_array_2d(),
        view_projection: (projection * view).to_cols_array_2d(),
    }
}

fn solid_sprite(layer: i32, center: [f32; 2], size: [f32; 2], color: [f32; 4]) -> SpriteInstance {
    SpriteInstance {
        entity: Entity::DANGLING,
        world: Mat4::from_translation(Vec3::new(center[0], center[1], 0.0)).to_cols_array_2d(),
        size,
        uv_min: [0.0, 0.0],
        uv_max: [1.0, 1.0],
        color,
        texture: TextureHandle::NONE,
        layer,
        flip: 0,
    }
}

fn solid_quad(center: [f32; 2], size: [f32; 2], color: [f32; 4]) -> Quad2D {
    Quad2D { center, axis_x: [size[0], 0.0], axis_y: [0.0, size[1]], uv_min: [0.0, 0.0], uv_max: [1.0, 1.0], color }
}

fn quad_list(items: Vec<(QuadStyle, u32, Vec<Quad2D>)>) -> Arc<QuadList> {
    let mut list = QuadList::default();
    for (style, entity, qs) in items {
        let start = list.quads.len() as u32;
        list.quads.extend(qs);
        let end = list.quads.len() as u32;
        list.batches.push(QuadBatch { style, entity, range: start..end });
    }
    Arc::new(list)
}

fn px(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
}

#[track_caller]
fn assert_near(got: [u8; 4], want: [u8; 4], tol: i32, what: &str) {
    assert!(got.iter().zip(want).all(|(a, b)| (i32::from(*a) - i32::from(b)).abs() <= tol), "{what}: want {want:?}, got {got:?}");
}

fn four_color_texture() -> Image {
    // 2x2: top-left red, top-right green, bottom-left blue, bottom-right white.
    Image::new(2, 2, vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]).unwrap()
}

#[test]
fn headless_quads_extract_sorts_and_shares_across_windows() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.create_window(WindowDesc::new("second")).expect("secondary window");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let push_enabled = Arc::new(Mutex::new(true));
    let push_flag = Arc::clone(&push_enabled);
    engine
        .add_system(Stage::RenderExtract, move |cx| {
            if !*push_flag.lock().unwrap() {
                return;
            }
            let quads = cx.resources.get_mut::<Quads2D>().expect("Quads2D resource");
            let e_hi = Entity::DANGLING;
            quads.push(
                e_hi,
                QuadStyle { layer: 5, rank: 20, texture: TextureHandle::NONE, blend: Blend::Alpha, filter: None },
                [solid_quad([1.0, 0.0], [2.0, 2.0], [1.0; 4])],
            );
            quads.push(
                e_hi,
                QuadStyle { layer: -2, rank: 10, texture: TextureHandle::NONE, blend: Blend::Add, filter: Some(Filter::Linear) },
                [solid_quad([f32::NAN, 0.0], [2.0, 2.0], [1.0; 4]), solid_quad([2.0, 0.0], [4.0, 4.0], [0.5; 4])],
            );
            quads.push(
                e_hi,
                QuadStyle { layer: -2, rank: 5, texture: TextureHandle { id: 3 }, blend: Blend::Alpha, filter: None },
                [solid_quad([3.0, 0.0], [1.0, 1.0], [1.0; 4])],
            );
        })
        .order(order::USER + 1);

    engine.tick();
    {
        let frame = engine.render_frame();
        assert_eq!(frame.windows.len(), 1);
        assert!(Arc::ptr_eq(&frame.d2.quads, &frame.windows[0].d2.quads));
        let batches = &frame.d2.quads.batches;
        let keys: Vec<_> = batches.iter().map(|b| (b.style.layer, b.style.rank, b.style.texture.id)).collect();
        assert_eq!(keys, vec![(-2, 5, 3), (-2, 10, 0), (5, 20, 0)]);
        assert_eq!(frame.d2.quads.quads.len(), 3, "non-finite quad must be dropped");
    }

    // Next frame with no pushes replaces the previous frame's quads with an empty list.
    *push_enabled.lock().unwrap() = false;
    engine.tick();
    {
        let frame = engine.render_frame();
        assert!(frame.d2.quads.is_empty());
        assert!(Arc::ptr_eq(&frame.d2.quads, &frame.windows[0].d2.quads));
    }
    let _ = quads_extract;
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn sdl_layers_additive_orientation_and_state_restore() {
    let size = (64, 64);
    let mut d = SdlDraw2D::offscreen(size).expect("offscreen SDL renderer");
    let mut store = Textures::new();
    let tex = store.add(four_color_texture());
    d.sync(&store.drain_changes());

    // Layer order: sprite(0, red) < quad(1, green) < sprite(2, blue).
    let mut frame = Frame2D {
        camera: Some(ortho_camera(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0])),
        sprites: vec![
            solid_sprite(0, [0.0, 0.0], [64.0, 64.0], [1.0, 0.0, 0.0, 1.0]),
            solid_sprite(2, [16.0, 0.0], [32.0, 64.0], [0.0, 0.0, 1.0, 1.0]),
        ],
        quads: quad_list(vec![(
            QuadStyle { layer: 1, rank: 10, texture: TextureHandle::NONE, blend: Blend::Alpha, filter: None },
            1,
            vec![solid_quad([0.0, 0.0], [32.0, 32.0], [0.0, 1.0, 0.0, 1.0])],
        )]),
        ..Default::default()
    };
    let r = SdlSpriteRenderer::new();
    r.render(&mut d, &frame);
    let p = d.read_rgba8().expect("pixels");
    assert_near(px(&p, 64, 4, 32), [255, 0, 0, 255], 1, "sdl layer 0 sprite");
    assert_near(px(&p, 64, 24, 32), [0, 255, 0, 255], 1, "sdl layer 1 quad over layer 0 sprite");
    assert_near(px(&p, 64, 40, 32), [0, 0, 255, 255], 1, "sdl layer 2 sprite over layer 1 quad");

    // Additive blend and restore: layer 1 adds green onto dark red; layer 2 sprite and debug rect
    // stay opaque straight-alpha blue/yellow (not additive).
    frame.sprites = vec![
        solid_sprite(0, [0.0, 0.0], [64.0, 64.0], [0.214, 0.0, 0.0, 1.0]),
        solid_sprite(2, [20.0, 0.0], [20.0, 20.0], [0.0, 0.0, 1.0, 1.0]),
    ];
    frame.quads = quad_list(vec![(
        QuadStyle { layer: 1, rank: 10, texture: TextureHandle::NONE, blend: Blend::Add, filter: Some(Filter::Linear) },
        1,
        vec![solid_quad([0.0, 0.0], [64.0, 64.0], [0.0, 0.214, 0.0, 1.0])],
    )]);
    frame.draw.fill_rect(Rect::new(0.0, 0.0, 12.0, 12.0), [0.0, 0.0, 1.0, 1.0]);
    r.render(&mut d, &frame);
    let p = d.read_rgba8().expect("pixels");
    let add_untex = px(&p, 64, 16, 32);
    let white = store.add(Image::new(1, 1, vec![255, 255, 255, 255]).unwrap());
    d.sync(&store.drain_changes());
    frame.quads = quad_list(vec![(
        QuadStyle { layer: 1, rank: 10, texture: white, blend: Blend::Add, filter: Some(Filter::Nearest) },
        1,
        vec![solid_quad([0.0, 0.0], [64.0, 64.0], [0.0, 0.214, 0.0, 1.0])],
    )]);
    r.render(&mut d, &frame);
    let p_white = d.read_rgba8().expect("pixels");
    let add_tex = px(&p_white, 64, 16, 32);
    for (label, add) in [("untex", add_untex), ("white_tex", add_tex)] {
        assert!(add[0] > 110 && add[0] < 145 && add[1] > 110 && add[1] < 145 && add[2] <= 2, "sdl additive ({label}) got {add:?}");
    }
    assert_near(px(&p, 64, 52, 32), [0, 0, 255, 255], 1, "sdl blend restored for sprite");
    assert_near(px(&p, 64, 4, 4), [0, 0, 255, 255], 1, "sdl blend restored for draw2d");

    // UV orientation and 90-degree CCW rotation:
    // axis_x = [0, 32] (up), axis_y = [-32, 0] (left), so (-axis_x/2 + axis_y/2) is (-16, -16) = bottom-left on screen.
    frame.sprites.clear();
    frame.draw.clear();
    frame.quads = quad_list(vec![(
        QuadStyle { layer: 0, rank: 10, texture: tex, blend: Blend::Alpha, filter: Some(Filter::Nearest) },
        1,
        vec![
            Quad2D {
                center: [-16.0, 0.0],
                axis_x: [24.0, 0.0],
                axis_y: [0.0, 24.0],
                uv_min: [0.0, 0.0],
                uv_max: [1.0, 1.0],
                color: [1.0; 4],
            },
            Quad2D {
                center: [16.0, 0.0],
                axis_x: [0.0, 24.0],
                axis_y: [-24.0, 0.0],
                uv_min: [0.0, 0.0],
                uv_max: [1.0, 1.0],
                color: [1.0; 4],
            },
        ],
    )]);
    r.render(&mut d, &frame);
    let p = d.read_rgba8().expect("pixels");
    // Unrotated left quad: center at screen (16, 32).
    assert_near(px(&p, 64, 10, 26), [255, 0, 0, 255], 1, "sdl uv_min top-left");
    assert_near(px(&p, 64, 22, 26), [0, 255, 0, 255], 1, "sdl top-right");
    assert_near(px(&p, 64, 10, 38), [0, 0, 255, 255], 1, "sdl bottom-left");
    assert_near(px(&p, 64, 22, 38), [255, 255, 255, 255], 1, "sdl uv_max bottom-right");
    // Rotated 90° CCW right quad: center at screen (48, 32); uv_min is at world (-12, -12) -> screen (42, 38).
    assert_near(px(&p, 64, 42, 38), [255, 0, 0, 255], 1, "sdl rotated uv_min");
    assert_near(px(&p, 64, 54, 26), [255, 255, 255, 255], 1, "sdl rotated uv_max");
}

#[cfg(not(target_arch = "wasm32"))]
struct HookState {
    layer: i32,
    pipeline: Option<efeengine_core::wgpu::RenderPipeline>,
    watched_tex: u32,
    observed: Vec<(bool, u64, bool, u64, bool, u64)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl HookState {
    fn new(layer: i32, watched_tex: u32) -> Self {
        Self { layer, pipeline: None, watched_tex, observed: Vec::new() }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl SpriteLayerHook for HookState {
    fn prepare(&mut self, gpu: &Gpu, _frame: &Frame2D, textures: &GpuTextures, layers: &mut Vec<i32>) {
        use efeengine_core::wgpu;
        self.observed.push((
            textures.view(999).is_some(),
            textures.generation(999),
            textures.view(0).is_some(),
            textures.generation(0),
            textures.view(self.watched_tex).is_some(),
            textures.generation(self.watched_tex),
        ));
        if self.pipeline.is_none() {
            let shader = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("test hook"),
                source: wgpu::ShaderSource::Wgsl(
                    r"
@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 6>(
        vec2<f32>(-0.5, -0.5), vec2<f32>(0.5, -0.5), vec2<f32>(-0.5, 0.5),
        vec2<f32>(-0.5, 0.5),  vec2<f32>(0.5, -0.5), vec2<f32>(0.5, 0.5),
    );
    return vec4<f32>(pos[i], 0.0, 1.0);
}
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 1.0, 0.0, 1.0);
}
"
                    .into(),
                ),
            });
            let layout = gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("test hook layout"),
                bind_group_layouts: &[],
                immediate_size: 0,
            });
            self.pipeline = Some(gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("test hook pipeline"),
                layout: Some(&layout),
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
                        format: gpu.surface_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            }));
        }
        layers.push(self.layer);
    }

    fn draw(&mut self, layer: i32, pass: &mut efeengine_core::wgpu::RenderPass<'_>, _textures: &GpuTextures) {
        assert_eq!(layer, self.layer);
        if let Some(p) = &self.pipeline {
            // Set a tight scissor rect to verify SpriteRenderer resets it after hook.draw.
            pass.set_scissor_rect(16, 16, 32, 32);
            pass.set_pipeline(p);
            pass.draw(0..6, 0..1);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read_tex_rgba8(gpu: &Gpu, texture: &efeengine_core::wgpu::Texture) -> Vec<u8> {
    use efeengine_core::wgpu;
    let (w, h) = (texture.width(), texture.height());
    let row = (w * 4) as usize;
    let padded = row.div_ceil(256) * 256;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test readback"),
        size: (padded * h as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    enc.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded as u32), rows_per_image: Some(h) },
        },
        texture.size(),
    );
    gpu.queue.submit(std::iter::once(enc.finish()));
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().expect("map recv").expect("map ok");
    let data = slice.get_mapped_range().expect("mapped range");
    let mut out = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        out.extend_from_slice(&data[y * padded..y * padded + row]);
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wgpu_layers_blends_orientation_hook_and_gpu_textures_generation() {
    let size = (64, 64);
    let Ok(off) = OffscreenGpu::new(size) else {
        eprintln!("skipping wgpu_layers_blends_orientation_hook_and_gpu_textures_generation: no GPU adapter");
        return;
    };
    let info = off.gpu().adapter.get_info();
    eprintln!("running wgpu layer tests on {} ({:?})", info.name, info.backend);

    let mut store = Textures::new();
    let tex = store.add(four_color_texture());
    let changes = store.drain_changes();

    let mut r = SpriteRenderer::new();
    let mut hook = HookState::new(1, tex.id);

    // 1. Layer ordering + hook between sprites + scissor/state restore.
    let frame = Frame2D {
        camera: Some(ortho_camera(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0])),
        sprites: vec![
            solid_sprite(0, [0.0, 0.0], [64.0, 64.0], [1.0, 0.0, 0.0, 1.0]),
            solid_sprite(2, [16.0, 0.0], [32.0, 64.0], [0.0, 0.0, 1.0, 1.0]),
        ],
        quads: quad_list(vec![(
            QuadStyle { layer: 1, rank: 10, texture: TextureHandle::NONE, blend: Blend::Alpha, filter: None },
            1,
            vec![solid_quad([0.0, 0.0], [48.0, 48.0], [0.0, 1.0, 0.0, 1.0])],
        )]),
        ..Default::default()
    };
    r.init(&off.gpu());
    r.render_with(&off.gpu(), &Target { view: off.view(), clear: true }, &frame, &changes, &mut hook);
    let p = off.read_rgba8();
    assert_near(px(&p, 64, 4, 4), [255, 0, 0, 255], 1, "layer 0 sprite");
    assert_near(px(&p, 64, 12, 12), [0, 255, 0, 255], 1, "layer 1 quad over layer 0 sprite");
    assert_near(px(&p, 64, 24, 24), [255, 255, 0, 255], 1, "layer 1 hook over layer 1 quad");
    assert_near(px(&p, 64, 40, 24), [0, 0, 255, 255], 1, "layer 2 sprite over layer 1 hook");
    assert_near(px(&p, 64, 40, 4), [0, 0, 255, 255], 1, "scissor reset after hook");

    // 2. GpuTextures::view and generation across patch, replace, remove.
    let (miss_v, miss_g, white_v, white_g, tex_v, g1) = hook.observed[0];
    assert!(!miss_v && miss_g == 0);
    assert!(white_v && white_g == 1);
    assert!(tex_v && g1 > 1);

    let patch = TextureChanges {
        patches: vec![TexturePatch { handle: tex, x: 0, y: 0, image: Arc::new(Image::new(1, 1, vec![255, 0, 0, 255]).unwrap()) }],
        ..Default::default()
    };
    r.render_with(&off.gpu(), &Target { view: off.view(), clear: true }, &frame, &patch, &mut hook);
    assert_eq!(hook.observed[1].5, g1, "patch must not change generation");

    store.replace(tex, four_color_texture()).unwrap();
    let replace_changes = store.drain_changes();
    r.render_with(&off.gpu(), &Target { view: off.view(), clear: true }, &frame, &replace_changes, &mut hook);
    let g2 = hook.observed[2].5;
    assert!(g2 > g1, "replace must bump generation: {g1} -> {g2}");

    // 3. Additive blend and premultiplied blend.
    let blend_frame = Frame2D {
        camera: Some(ortho_camera(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0])),
        sprites: vec![solid_sprite(0, [0.0, 0.0], [64.0, 64.0], [0.5, 0.0, 0.0, 1.0])],
        quads: quad_list(vec![
            (
                QuadStyle { layer: 1, rank: 10, texture: TextureHandle::NONE, blend: Blend::Add, filter: None },
                1,
                vec![solid_quad([-16.0, 0.0], [32.0, 64.0], [0.0, 0.5, 0.0, 1.0])],
            ),
            (
                QuadStyle { layer: 1, rank: 10, texture: TextureHandle::NONE, blend: Blend::Premultiplied, filter: None },
                2,
                vec![solid_quad([16.0, 0.0], [32.0, 64.0], [0.0, 0.25, 0.0, 0.5])],
            ),
        ]),
        ..Default::default()
    };
    r.render(&off.gpu(), &Target { view: off.view(), clear: true }, &blend_frame, &TextureChanges::default());
    let p = off.read_rgba8();
    // Linear (0.5, 0.5, 0) -> sRGB (~188, ~188, 0).
    assert_near(px(&p, 64, 16, 32), [188, 188, 0, 255], 3, "wgpu additive blend");
    // Premultiplied src (0, 0.25, 0, 0.5) over dst (0.5, 0, 0, 1) -> linear (0.25, 0.25, 0) -> sRGB (~137, ~137, 0).
    assert_near(px(&p, 64, 48, 32), [137, 137, 0, 255], 3, "wgpu premultiplied blend");

    // 4. UV orientation, rotation, and Nearest vs Linear filter.
    let uv_frame = Frame2D {
        camera: Some(ortho_camera(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0])),
        quads: quad_list(vec![
            (
                QuadStyle { layer: 0, rank: 10, texture: tex, blend: Blend::Alpha, filter: Some(Filter::Nearest) },
                1,
                vec![
                    Quad2D {
                        center: [-16.0, 0.0],
                        axis_x: [24.0, 0.0],
                        axis_y: [0.0, 24.0],
                        uv_min: [0.0, 0.0],
                        uv_max: [1.0, 1.0],
                        color: [1.0; 4],
                    },
                    Quad2D {
                        center: [16.0, 0.0],
                        axis_x: [0.0, 24.0],
                        axis_y: [-24.0, 0.0],
                        uv_min: [0.0, 0.0],
                        uv_max: [1.0, 1.0],
                        color: [1.0; 4],
                    },
                ],
            ),
            (
                QuadStyle { layer: 1, rank: 10, texture: tex, blend: Blend::Alpha, filter: Some(Filter::Linear) },
                2,
                vec![Quad2D {
                    center: [0.0, -24.0],
                    axis_x: [16.0, 0.0],
                    axis_y: [0.0, 8.0],
                    uv_min: [0.0, 0.0],
                    uv_max: [1.0, 1.0],
                    color: [1.0; 4],
                }],
            ),
        ]),
        ..Default::default()
    };
    r.render(&off.gpu(), &Target { view: off.view(), clear: true }, &uv_frame, &TextureChanges::default());
    let p = off.read_rgba8();
    assert_near(px(&p, 64, 10, 26), [255, 0, 0, 255], 1, "wgpu uv_min top-left");
    assert_near(px(&p, 64, 22, 26), [0, 255, 0, 255], 1, "wgpu top-right");
    assert_near(px(&p, 64, 10, 38), [0, 0, 255, 255], 1, "wgpu bottom-left");
    assert_near(px(&p, 64, 22, 38), [255, 255, 255, 255], 1, "wgpu uv_max bottom-right");
    assert_near(px(&p, 64, 42, 38), [255, 0, 0, 255], 1, "wgpu rotated uv_min");
    assert_near(px(&p, 64, 54, 26), [255, 255, 255, 255], 1, "wgpu rotated uv_max");
    // Center of linear-sampled 2x2 quad blends all 4 texels instead of picking a crisp quadrant.
    let mid = px(&p, 64, 32, 56);
    assert!(mid[0] > 40 && mid[1] > 40 && mid[2] > 40, "linear filter should blend texels, got {mid:?}");

    // 5. Removal clears view and generation.
    store.remove(tex);
    let remove_changes = store.drain_changes();
    r.render_with(&off.gpu(), &Target { view: off.view(), clear: true }, &Frame2D::default(), &remove_changes, &mut hook);
    assert!(!hook.observed[3].4 && hook.observed[3].5 == 0, "removed texture should have no view and generation 0");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wgpu_two_windows_keep_distinct_camera_and_quad_draws() {
    use efeengine_core::wgpu;
    let size = (64, 64);
    let Ok(off) = OffscreenGpu::new(size) else {
        eprintln!("skipping wgpu_two_windows_keep_distinct_camera_and_quad_draws: no GPU adapter");
        return;
    };
    let make_target = |label| {
        let tex = off.gpu().device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        (tex, view)
    };
    let (tex0, view0) = make_target("win0");
    let (tex1, view1) = make_target("win1");
    let shared_quads = quad_list(vec![(
        QuadStyle { layer: 1, rank: 10, texture: TextureHandle::NONE, blend: Blend::Alpha, filter: None },
        1,
        vec![solid_quad([0.0, 0.0], [16.0, 16.0], [0.0, 1.0, 0.0, 1.0])],
    )]);
    let frame0 = Frame2D {
        camera: Some(ortho_camera(size, Vec2::ZERO, [0.0, 0.0, 0.0, 1.0])),
        quads: Arc::clone(&shared_quads),
        ..Default::default()
    };
    let frame1 = Frame2D {
        camera: Some(ortho_camera(size, Vec2::new(16.0, 0.0), [0.0, 0.0, 0.25, 1.0])),
        quads: shared_quads,
        ..Default::default()
    };

    let mut r = SpriteRenderer::new();
    let g0 = off.gpu();
    r.init(&g0);
    let mut g1 = off.gpu();
    g1.window = 1;
    // Submit both windows back-to-back without polling between them.
    r.render(&g0, &Target { view: &view0, clear: true }, &frame0, &TextureChanges::default());
    r.render(&g1, &Target { view: &view1, clear: true }, &frame1, &TextureChanges::default());

    let p0 = read_tex_rgba8(&g0, &tex0);
    let p1 = read_tex_rgba8(&g0, &tex1);
    assert_near(px(&p0, 64, 32, 32), [0, 255, 0, 255], 1, "win0 quad at center");
    assert_near(px(&p0, 64, 16, 32), [0, 0, 0, 255], 1, "win0 clear outside quad");
    assert_near(px(&p1, 64, 16, 32), [0, 255, 0, 255], 1, "win1 quad shifted left");
    assert_near(px(&p1, 64, 32, 32), [0, 0, 137, 255], 3, "win1 clear color at center");
}
