//! Deterministic showcase of the new 2D rendering features across native, WebGPU and WebGL2:
//! sprite layers, `NineSlice2D` (stretch + repeat/hollow), sprite shader quads between layers,
//! runtime sprite shader textures (`ShaderRegistry::set_texture`), CPU particles
//! (`efeengine-particles`), world-space text (`efeengine-text2d`, ROADMAP 4A.16), and 9-slice
//! fills in world UI (`efeengine-world-ui`).

use std::sync::Arc;

use efeengine_core::engine::log::global_info;
use efeengine_core::input::{InputEventKind, WindowEvent};
use efeengine_core::prelude::*;
use efeengine_core::render::Image;
use efeengine_particles::{ParticleEmitter2D, Particles2D, Particles2DPlugin};
use efeengine_shaders::{
    ShaderDesc, ShaderId, ShaderKind, ShaderRegistry, ShaderStatus, SpriteBlend, SpriteFilter, SpriteQuad, SpriteTextureDesc, SpriteWrap,
};
use efeengine_sprite_shaders::{SpriteShaderDiagnostics, SpriteShaderPlugin};
use efeengine_text2d::{Text2DPlugin, TextAlign, WorldText, WorldTextCache};
use efeengine_world_ui::{Anchor2D, Bar2D, Container2D, Fill, NineEdges, NineSlice, Order2D, Text2D, WorldUiPlugin};

use crate::controls::{Controls, Mutant};

/// Camera magnification (physical pixels per world unit).
pub const CAMERA_ZOOM: f32 = 1.25;
/// World-space camera centre (always lands at the viewport centre).
pub const CAMERA_OFFSET: [f32; 2] = [12.0, -8.0];
/// Fixed seed for the alpha-blended particle emitter.
pub const PARTICLE_SEED_A: u32 = 424_242;
/// Fixed seed for the additive particle emitter.
pub const PARTICLE_SEED_B: u32 = 987_654;
/// Fixed timestep used to pre-advance both particle emitters before pausing.
pub const PARTICLE_DT: f32 = 1.0 / 60.0;
/// Fixed number of simulation steps run on both particle emitters.
pub const PARTICLE_STEPS: u32 = 24;

/// World-offset box `[dx_min, dy_min, dx_max, dy_max]` enclosing the unrotated `"FLAT2D"` label.
pub const TEXT_ROI_MAIN: [f32; 4] = [-52.0, -58.0, 52.0, -24.0];
/// World-offset box `[dx_min, dy_min, dx_max, dy_max]` enclosing the wrapped/rotated `"4A.16\nTEXT"` label.
pub const TEXT_ROI_WRAP: [f32; 4] = [-52.0, -112.0, 52.0, -64.0];

/// Backdrop card colour behind the `WorldText` labels (linear RGBA).
const TEXT_CARD_LINEAR: [f32; 4] = [0.02, 0.025, 0.04, 1.0];

const INTERLEAVE_SHADER_WGSL: &str = r"
struct Params {
    slots: array<vec4<f32>, 16>,
}
@group(1) @binding(0) var<uniform> params: Params;

@fragment
fn fs_main(@location(0) uv: vec2<f32>, @location(2) color: vec4<f32>) -> @location(0) vec4<f32> {
    let stripe = select(0.0, 1.0, fract((uv.x + uv.y) * 5.0) < 0.5);
    let rgb = mix(params.slots[0].rgb, params.slots[1].rgb, stripe) * color.rgb;
    return vec4<f32>(rgb, color.a);
}
";

// Sample both textures unconditionally in uniform control flow so WebGPU/Tint and Naga accept it.
const TEXTURED_SHADER_WGSL: &str = r"
@group(2) @binding(0) var tex0: texture_2d<f32>;
@group(2) @binding(1) var samp0: sampler;
@group(2) @binding(2) var tex1: texture_2d<f32>;
@group(2) @binding(3) var samp1: sampler;

@fragment
fn fs_main(@location(0) uv: vec2<f32>, @location(2) color: vec4<f32>) -> @location(0) vec4<f32> {
    let a = textureSample(tex0, samp0, vec2<f32>(uv.x * 2.5 - 0.25, uv.y * 1.5 - 0.25));
    let b = textureSample(tex1, samp1, vec2<f32>((uv.x - 0.5) * 4.0, uv.y * 2.0));
    return select(b, a, uv.x < 0.5) * color;
}
";

/// Shader handles kept for per-frame submission and status reporting.
struct Flat2dShaders {
    interleave: ShaderId,
    textured: ShaderId,
    omit_interleave: bool,
}

/// Optional readiness, resize and diagnostic counters logged when `telemetry=1`.
#[derive(Clone, Debug, Default)]
pub struct Flat2dTelemetry {
    pub interleave_status: Option<ShaderStatus>,
    pub textured_status: Option<ShaderStatus>,
    pub drawn_quads: usize,
    pub draw_calls: usize,
    pub failed_count: usize,
    pub shared_error: Option<String>,
    pub particles_live: usize,
    pub text_labels: usize,
    pub text_quads: usize,
    pub main_size: (u32, u32),
    pub scale_factor: f64,
    last_signature: String,
}

fn pos(dx: f32, dy: f32) -> Vec2 {
    [CAMERA_OFFSET[0] + dx, CAMERA_OFFSET[1] + dy].into()
}

fn emblem_image() -> Image {
    let y = [255, 220, 40, 255];
    let r = [245, 70, 50, 255];
    let g = [50, 210, 80, 255];
    let dg = [20, 90, 35, 255];
    let b = [55, 120, 240, 255];
    let db = [30, 60, 130, 255];
    let m = [230, 75, 210, 255];
    let tm = [230, 75, 210, 128];
    let rows = [y, r, g, dg, r, r, g, g, b, b, m, m, db, b, m, tm];
    let mut px = Vec::with_capacity(rows.len() * 4);
    for p in rows {
        px.extend_from_slice(&p);
    }
    Image::new(4, 4, px).expect("4x4 emblem")
}

fn checker_image() -> Image {
    let px = [
        255, 255, 255, 255, 30, 60, 220, 255, // row 0: white, blue
        230, 50, 40, 255, 240, 220, 50, 255, // row 1: red, yellow
    ];
    Image::new(2, 2, px.to_vec()).expect("2x2 checker")
}

fn particle_diamond_image() -> Image {
    let o = [0, 0, 0, 0];
    let e = [255, 255, 255, 160];
    let c = [255, 255, 255, 255];
    let rows = [o, e, e, o, e, c, c, e, e, c, c, e, o, e, e, o];
    let mut px = Vec::with_capacity(rows.len() * 4);
    for p in rows {
        px.extend_from_slice(&p);
    }
    Image::new(4, 4, px).expect("4x4 particle diamond")
}

/// 12x12 RGBA8 9-slice panel (`insets = [4, 4, 4, 4]`) with distinct corners, striped edges and centre.
fn nine_panel_image() -> Image {
    let corner = [245, 200, 40, 255];
    let h_a = [45, 190, 230, 255];
    let h_b = [20, 95, 145, 255];
    let v_a = [235, 75, 60, 255];
    let v_b = [140, 35, 45, 255];
    let center = [30, 40, 85, 255];
    let mut px = Vec::with_capacity(12 * 12 * 4);
    for y in 0..12 {
        for x in 0..12 {
            let x_edge = !(4..8).contains(&x);
            let y_edge = !(4..8).contains(&y);
            let c = match (x_edge, y_edge) {
                (true, true) => corner,
                (false, true) => {
                    if x < 6 {
                        h_a
                    } else {
                        h_b
                    }
                }
                (true, false) => {
                    if y < 6 {
                        v_a
                    } else {
                        v_b
                    }
                }
                (false, false) => center,
            };
            px.extend_from_slice(&c);
        }
    }
    Image::new(12, 12, px).expect("12x12 9-slice panel")
}

/// 12x12 RGBA8 9-slice bar frame (`insets = [3, 3, 3, 3]`) with bright corners and dark or tinted fill.
fn bar_image(corner: [u8; 4], edge: [u8; 4], inner: [u8; 4]) -> Image {
    let mut px = Vec::with_capacity(12 * 12 * 4);
    for y in 0..12 {
        for x in 0..12 {
            let x_edge = !(3..9).contains(&x);
            let y_edge = !(3..9).contains(&y);
            let c = match (x_edge, y_edge) {
                (true, true) => corner,
                (false, true) | (true, false) => edge,
                (false, false) => inner,
            };
            px.extend_from_slice(&c);
        }
    }
    Image::new(12, 12, px).expect("12x12 9-slice bar")
}

fn spawn_sprite(world: &mut World, tex: TextureHandle, p: Vec2, size: [f32; 2], rotation: f32, color: [f32; 4], layer: i32) -> Entity {
    let mut s = Sprite::new(tex).with_size(size.into());
    s.color = color;
    s.layer = layer;
    world.spawn((Transform { position: p, rotation, scale: Vec2::ONE }, s))
}

fn submit_shaders(cx: &mut Ctx<'_>) {
    let (Some(shaders), Some(registry)) = (cx.resources.get::<Flat2dShaders>(), cx.resources.get::<ShaderRegistry>()) else {
        return;
    };
    let subs = registry.sprite_submissions();
    if !shaders.omit_interleave {
        let _ = subs.submit(
            shaders.interleave,
            SpriteQuad {
                center: pos(0.0, 92.0).to_array(),
                size: [76.0, 54.0],
                radians: 0.08,
                layer: 1,
                color: [1.0, 1.0, 1.0, 0.92],
                data0: [0.0; 4],
                data1: [0.0; 4],
            },
        );
    }
    let _ = subs.submit(
        shaders.textured,
        SpriteQuad {
            center: pos(152.0, 92.0).to_array(),
            size: [96.0, 68.0],
            radians: 0.0,
            layer: 1,
            color: [1.0; 4],
            data0: [0.0; 4],
            data1: [0.0; 4],
        },
    );
}

fn record_telemetry(cx: &mut Ctx<'_>) {
    let interleave_status =
        cx.resources.get::<Flat2dShaders>().and_then(|s| cx.resources.get::<ShaderRegistry>().map(|r| r.status(s.interleave)));
    let textured_status =
        cx.resources.get::<Flat2dShaders>().and_then(|s| cx.resources.get::<ShaderRegistry>().map(|r| r.status(s.textured)));
    let diag = cx.resources.get::<SpriteShaderDiagnostics>().map(|d| d.snapshot());
    let particles_live = cx.resources.get::<Particles2D>().as_deref().map_or(0, Particles2D::total_live);
    let text_stats = cx.resources.get::<WorldTextCache>().as_deref().map(WorldTextCache::stats).unwrap_or_default();

    let Some(tel) = cx.resources.get_mut::<Flat2dTelemetry>() else { return };
    for ev in cx.input.events() {
        if let InputEventKind::Window(WindowEvent::Resized { width, height }) = ev.kind {
            tel.main_size = (width, height);
            global_info(&format!(
                "[flat2d] resize window={} size={width}x{height} scale={:.3}",
                ev.window.0,
                cx.windows.main().scale_factor
            ));
        }
    }
    tel.main_size = cx.windows.main().size;
    tel.scale_factor = cx.windows.main().scale_factor;
    tel.interleave_status = interleave_status;
    tel.textured_status = textured_status;
    if let Some(d) = diag {
        let win = d.windows.get(&0).copied().unwrap_or_default();
        tel.drawn_quads = win.drawn_quads;
        tel.draw_calls = win.draw_calls;
        tel.failed_count = d.failed_count;
        tel.shared_error = d.shared_error;
    }
    tel.particles_live = particles_live;
    tel.text_labels = text_stats.visible_labels;
    tel.text_quads = text_stats.visible_quads;

    let frame = cx.time.frame();
    let err = tel.shared_error.as_deref().unwrap_or("none");
    let interleave_name = tel.interleave_status.map_or_else(|| "None".to_owned(), |s| format!("{s:?}"));
    let textured_name = tel.textured_status.map_or_else(|| "None".to_owned(), |s| format!("{s:?}"));
    let sig = format!(
        "interleave={interleave_name} textured={textured_name} drawn_quads={} draw_calls={} failed={} particles={} text_labels={} text_quads={} scale={:.3} err={err}",
        tel.drawn_quads, tel.draw_calls, tel.failed_count, tel.particles_live, tel.text_labels, tel.text_quads, tel.scale_factor
    );
    if frame <= 4 || sig != tel.last_signature || frame.is_multiple_of(30) {
        tel.last_signature = sig.clone();
        global_info(&format!("[flat2d] status frame={frame} {sig}"));
    }
}

/// Builds the deterministic `flat2d` showcase scene according to `controls`.
pub fn setup(engine: &mut Engine, controls: &Controls) -> Result<(), String> {
    let m = controls.mutant;

    engine.add_plugin(SpriteShaderPlugin::default()).map_err(|e| format!("sprite-shaders plugin: {e}"))?;
    engine.add_plugin(Particles2DPlugin).map_err(|e| format!("particles plugin: {e}"))?;
    engine.add_plugin(Text2DPlugin).map_err(|e| format!("text2d plugin: {e}"))?;
    engine.add_plugin(WorldUiPlugin).map_err(|e| format!("world-ui plugin: {e}"))?;

    engine.world_mut().spawn((
        Transform::from_position(CAMERA_OFFSET.into()),
        Camera { zoom: CAMERA_ZOOM, clear_color: [0.06, 0.09, 0.14, 1.0], ..Camera::new_2d() },
    ));

    let white = engine.textures_mut().add(Image::solid(1, 1, [255; 4]));
    let emblem = engine.textures_mut().add(emblem_image());
    let checker = engine.textures_mut().add(checker_image());
    let diamond = engine.textures_mut().add(particle_diamond_image());
    let panel_tex = engine.textures_mut().add(nine_panel_image());
    let bar_back_tex = engine.textures_mut().add(bar_image([210, 225, 255, 255], [110, 140, 190, 255], [20, 24, 38, 255]));
    let bar_fill_tex = engine.textures_mut().add(bar_image([210, 255, 90, 255], [70, 240, 120, 255], [30, 175, 110, 255]));

    // Backdrop card covering all six zones inside both 640x480 (scale 1) and 1280x960 (scale 2).
    spawn_sprite(engine.world_mut(), white, pos(0.0, 0.0), [480.0, 344.0], 0.0, [0.09, 0.11, 0.16, 1.0], -3);

    let occluder_layer = if m == Mutant::Layers { 0 } else { 2 };

    // Zone 1 (top-left): NineSlice2D (stretched + repeat/hollow over a bright backing square).
    // A texel boundary exactly on a pixel centre may round to either side, and drivers differ there.
    // The small offsets keep every boundary of both panels (multiples of 1/8 px) off the centres.
    let stretched = spawn_sprite(engine.world_mut(), panel_tex, pos(-169.95, 92.05), [88.0, 64.0], 0.0, [1.0; 4], 0);
    if m != Mutant::NineSlice {
        let _ = engine.world_mut().insert_one(stretched, NineSlice2D { insets: [4.0, 4.0, 4.0, 4.0], scale: 2.0, repeat: 0, hollow: 0 });
    }
    spawn_sprite(engine.world_mut(), white, pos(-100.0, 92.0), [30.0, 48.0], 0.0, [0.85, 0.18, 0.72, 1.0], -1);
    let hollow = spawn_sprite(engine.world_mut(), panel_tex, pos(-99.95, 92.05), [44.0, 64.0], 0.0, [1.0; 4], 0);
    if m != Mutant::NineSlice {
        let _ = engine.world_mut().insert_one(hollow, NineSlice2D { insets: [4.0, 4.0, 4.0, 4.0], scale: 1.5, repeat: 1, hollow: 1 });
    }

    // Zone 2 (top-centre): plain sprite shader quad on layer 1 between layer-0 base and layer-2 occluder.
    spawn_sprite(engine.world_mut(), white, pos(0.0, 92.0), [96.0, 68.0], 0.0, [0.18, 0.25, 0.78, 1.0], 0);
    spawn_sprite(engine.world_mut(), white, pos(22.0, 104.0), [32.0, 32.0], 0.0, [0.95, 0.62, 0.12, 1.0], occluder_layer);

    // Zone 3 (top-right): textured sprite shader (tex0 Nearest/Clamp, tex1 Linear/Repeat).
    spawn_sprite(engine.world_mut(), white, pos(152.0, 92.0), [104.0, 76.0], 0.0, [0.03, 0.04, 0.07, 1.0], 0);

    let registry = engine.resources().get::<ShaderRegistry>().ok_or("no ShaderRegistry")?.clone();
    let interleave = registry
        .register(
            "flat2d",
            ShaderDesc {
                name: "interleave".into(),
                kind: ShaderKind::Sprite { blend: SpriteBlend::Alpha },
                wgsl: Arc::from(INTERLEAVE_SHADER_WGSL),
                vertex: None,
                fragment: Some("fs_main".into()),
                compute: None,
                params: vec![[0.95, 0.22, 0.35, 1.0], [0.18, 0.90, 0.78, 1.0]],
                textures: Vec::new(),
            },
        )
        .map_err(|e| format!("register interleave shader: {e}"))?;
    let textured = registry
        .register(
            "flat2d",
            ShaderDesc {
                name: "textured".into(),
                kind: ShaderKind::Sprite { blend: SpriteBlend::Alpha },
                wgsl: Arc::from(TEXTURED_SHADER_WGSL),
                vertex: None,
                fragment: Some("fs_main".into()),
                compute: None,
                params: Vec::new(),
                textures: vec![
                    SpriteTextureDesc { path: None, filter: SpriteFilter::Nearest, wrap: SpriteWrap::Clamp },
                    SpriteTextureDesc { path: None, filter: SpriteFilter::Linear, wrap: SpriteWrap::Repeat },
                ],
            },
        )
        .map_err(|e| format!("register textured shader: {e}"))?;
    let _ = registry.enable(interleave);
    let _ = registry.enable(textured);
    if m != Mutant::ShaderTex {
        let _ = registry.set_texture(textured, 0, emblem);
        let _ = registry.set_texture(textured, 1, checker);
    }
    engine.resources_mut().insert(Flat2dShaders { interleave, textured, omit_interleave: m == Mutant::Shader });
    engine.add_system(Stage::Update, submit_shaders).order(order::SCRIPTS).name("flat2d_submit_shaders");

    // Zone 4 (bottom-left): CPU particles (alpha + additive) stepped deterministically then paused.
    spawn_sprite(engine.world_mut(), white, pos(-152.0, -68.0), [112.0, 96.0], 0.0, [0.06, 0.08, 0.12, 1.0], 0);
    spawn_sprite(engine.world_mut(), white, pos(-152.0, -56.0), [16.0, 48.0], 0.0, [0.25, 0.90, 0.55, 1.0], occluder_layer);
    let e_alpha = engine.world_mut().spawn((
        Transform::from_position(pos(-170.0, -86.0)),
        ParticleEmitter2D {
            texture: diamond,
            layer: 1,
            max_particles: 128,
            rate: 60.0,
            lifetime: Vec2::new(0.7, 1.1),
            speed: Vec2::new(55.0, 95.0),
            direction: 1.15,
            spread: 0.55,
            gravity: Vec2::new(0.0, -45.0),
            drag: 0.0,
            size: Vec2::new(12.0, 6.0),
            spin: Vec2::new(-2.0, 2.0),
            color_start: [1.0, 0.45, 0.15, 1.0],
            color_end: [0.95, 0.85, 0.20, 0.45],
            additive: 0,
            local_space: 0,
            paused: 0,
            seed: PARTICLE_SEED_A,
        },
    ));
    let e_add = engine.world_mut().spawn((
        Transform::from_position(pos(-132.0, -82.0)),
        ParticleEmitter2D {
            texture: white,
            layer: 1,
            max_particles: 128,
            rate: 50.0,
            lifetime: Vec2::new(0.8, 1.2),
            speed: Vec2::new(40.0, 75.0),
            direction: 1.75,
            spread: 0.45,
            gravity: Vec2::new(0.0, -25.0),
            drag: 0.0,
            size: Vec2::new(14.0, 8.0),
            spin: Vec2::new(-1.5, 1.5),
            color_start: [0.15, 0.65, 1.0, 0.85],
            color_end: [0.70, 0.25, 1.0, 0.35],
            additive: 1,
            local_space: 0,
            paused: 0,
            seed: PARTICLE_SEED_B,
        },
    ));
    let mut particles = Particles2D::new();
    if m != Mutant::Particles {
        // Initialize pools with each emitter's `seed` before queueing bursts (`burst` alone seeds 0).
        particles.step_all(engine.world(), 0.0);
        particles.burst(e_alpha, 24);
        particles.burst(e_add, 20);
        for _ in 0..PARTICLE_STEPS {
            particles.step_all(engine.world(), PARTICLE_DT);
        }
    }
    for e in [e_alpha, e_add] {
        if let Ok(mut em) = engine.world_mut().get::<&mut ParticleEmitter2D>(e) {
            em.paused = 1;
        }
    }
    engine.resources_mut().insert(particles);

    // Zone 5 (bottom-centre): WorldText labels (unrotated + wrapped/rotated + layer-over-text check).
    spawn_sprite(engine.world_mut(), white, pos(0.0, -68.0), [120.0, 104.0], 0.0, TEXT_CARD_LINEAR, 0);
    spawn_sprite(engine.world_mut(), white, pos(0.0, 16.0), [68.0, 28.0], 0.0, TEXT_CARD_LINEAR, 0);
    spawn_sprite(engine.world_mut(), white, pos(12.0, 16.0), [22.0, 24.0], 0.0, [0.95, 0.32, 0.28, 1.0], occluder_layer);
    if m != Mutant::Text2d {
        let shift_x = if m == Mutant::TextShift { 2.0 / CAMERA_ZOOM } else { 0.0 };
        engine.world_mut().spawn((
            Transform::from_position(pos(shift_x, -40.0)),
            WorldText::new("FLAT2D", 18.0).with_bold(true).with_align(TextAlign::Center).with_color([1.0, 0.95, 0.35, 1.0]).with_layer(1),
        ));
        engine.world_mut().spawn((
            Transform { position: pos(0.0, -88.0), rotation: 0.14, scale: Vec2::ONE },
            WorldText::new("4A.16\nTEXT", 11.0)
                .with_align(TextAlign::Center)
                .with_wrap_width(80.0)
                .with_color([0.40, 0.92, 1.0, 1.0])
                .with_layer(1),
        ));
        engine.world_mut().spawn((
            Transform::from_position(pos(0.0, 16.0)),
            WorldText::new("LYR", 16.0).with_bold(true).with_align(TextAlign::Center).with_color([1.0, 0.92, 0.25, 1.0]).with_layer(1),
        ));
    }

    // Zone 6 (bottom-right): world-UI Container2D and Bar2D with 9-slice fills.
    let (container_bg, bar_fill, bar_back) = if m == Mutant::WorldUi9 {
        (Fill::Color([0.22, 0.24, 0.32, 1.0]), Fill::Color([0.16, 0.65, 0.42, 1.0]), Fill::Color([0.12, 0.14, 0.20, 1.0]))
    } else {
        (
            Fill::Nine {
                texture: panel_tex,
                slice: NineSlice { insets: [4.0, 4.0, 4.0, 4.0], scale: 1.5, edges: NineEdges::Stretch, center: true },
                tint: [1.0; 4],
            },
            Fill::Nine {
                texture: bar_fill_tex,
                slice: NineSlice { insets: [3.0, 3.0, 3.0, 3.0], scale: 1.0, edges: NineEdges::Stretch, center: true },
                tint: [1.0; 4],
            },
            Fill::Nine {
                texture: bar_back_tex,
                slice: NineSlice { insets: [3.0, 3.0, 3.0, 3.0], scale: 1.0, edges: NineEdges::Stretch, center: true },
                tint: [1.0; 4],
            },
        )
    };
    let label = engine.world_mut().spawn((Text2D { text: "UI 9S".into(), size: 12.0, color: [1.0; 4], bold: true },));
    let bar = engine.world_mut().spawn((Bar2D::new(Vec2::new(72.0, 16.0), 0.62, bar_fill, bar_back),));
    engine.world_mut().spawn((
        Anchor2D::point(pos(168.0, -68.0)),
        Order2D(10),
        Container2D { children: vec![label, bar], vertical: true, gap: 6.0, padding: 8.0, background: Some(container_bg) },
    ));

    if controls.telemetry {
        engine.resources_mut().insert(Flat2dTelemetry::default());
        engine.add_system(Stage::PostUpdate, record_telemetry).name("flat2d_telemetry");
    }
    Ok(())
}
