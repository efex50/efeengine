//! Deterministic 2D cross-platform scene (ROADMAP 4A.18).
//!
//! Exercises sprites (rotation, non-uniform scale, flip X/Y/XY, multiplicative linear tints,
//! straight-alpha overlapping transparency, scrambled spawn order across layers -2..=3, interleaved
//! texture batches), `Camera` zoom and offset, fixed-time animation, and `Draw2D` nearest vs
//! linear texture filtering plus additive blending and thick diagonal lines.

use efeengine_core::engine::log::global_info;
use efeengine_core::input::{InputEventKind, WindowEvent};
use efeengine_core::prelude::*;
use efeengine_core::render::{Blend, Draw2DOverlay, Filter as TexFilter, Image, Overlay2D, Rect};

use crate::controls::{Controls, Mutant};

/// Camera magnification (pixels per world unit).
pub const CAMERA_ZOOM: f32 = 1.25;
/// World-space camera centre (always lands at the viewport centre).
pub const CAMERA_OFFSET: [f32; 2] = [18.0, -12.0];

const ROTATED_BASE_ANGLE: f32 = 0.52;
const MARKER_BASE: [f32; 2] = [-102.0, 14.0];

struct RotatedEmblem;
struct TimeMarker;

struct XplatConfig {
    fixed_time: Option<f64>,
}

/// Optional frame timing and resize telemetry recorded when `telemetry=1`.
#[derive(Debug, Default)]
pub struct XplatTelemetry {
    pub steps_this_frame: u32,
    pub last_frame: Option<u64>,
    pub last_delta: f64,
    pub last_elapsed: f64,
    pub last_steps: u32,
    pub max_delta: f64,
    pub max_steps: u32,
    pub follow_up_logs: u8,
    pub resizes: Vec<(u32, u32, u32)>,
    pub main_size: (u32, u32),
    pub scale_factor: f64,
}

struct XplatOverlay {
    checker: TextureHandle,
}

impl Draw2DOverlay for XplatOverlay {
    fn render(&mut self, cx: &mut Overlay2D) {
        let mid_x = cx.size.0 as f32 / 2.0;
        let top_y = cx.size.1 as f32 / 2.0 + 50.0;
        let frame_col = [0.78, 0.82, 0.90, 1.0];

        // Nearest-filtered 2x2 checker (four crisp quadrants).
        let nearest = Rect::new(mid_x - 104.0, top_y, 56.0, 56.0);
        cx.draw.set_blend(Blend::Alpha);
        cx.draw.set_filter(TexFilter::Nearest);
        cx.draw.quad(Some(self.checker), nearest, [0.0, 0.0, 1.0, 1.0], [1.0; 4]);
        cx.draw.rect_outline(nearest, 2.0, frame_col);

        // Linear-filtered 2x2 checker (smooth bilinear gradient across the centre).
        let linear = Rect::new(mid_x - 32.0, top_y, 56.0, 56.0);
        cx.draw.set_filter(TexFilter::Linear);
        cx.draw.quad(Some(self.checker), linear, [0.0, 0.0, 1.0, 1.0], [1.0; 4]);
        cx.draw.rect_outline(linear, 2.0, frame_col);

        // Blend::Add overlapping rects and a diagonal Blend::Alpha line.
        let panel = Rect::new(mid_x + 40.0, top_y, 64.0, 56.0);
        cx.draw.set_filter(TexFilter::Nearest);
        cx.draw.fill_rect(panel, [0.08, 0.10, 0.16, 1.0]);
        cx.draw.set_blend(Blend::Add);
        cx.draw.fill_rect(Rect::new(panel.x + 8.0, panel.y + 8.0, 30.0, 26.0), [0.70, 0.15, 0.10, 0.80]);
        cx.draw.fill_rect(Rect::new(panel.x + 24.0, panel.y + 20.0, 30.0, 26.0), [0.10, 0.25, 0.80, 0.80]);
        cx.draw.set_blend(Blend::Alpha);
        cx.draw.line([panel.x + 4.0, panel.y + panel.h - 4.0], [panel.x + panel.w - 4.0, panel.y + 4.0], 2.0, [0.95, 0.95, 0.40, 1.0]);
        cx.draw.rect_outline(panel, 2.0, frame_col);
    }
}

fn emblem_image() -> Image {
    // Asymmetric 4x4 RGBA8 pattern with a bright top-left beacon and a half-transparent corner.
    let y = [255, 220, 40, 255];
    let r = [245, 70, 50, 255];
    let g = [50, 210, 80, 255];
    let dg = [20, 90, 35, 255];
    let b = [55, 120, 240, 255];
    let db = [30, 60, 130, 255];
    let m = [230, 75, 210, 255];
    let tm = [230, 75, 210, 128];
    let rows = [
        y, r, g, dg, // row 0
        r, r, g, g, // row 1
        b, b, m, m, // row 2
        db, b, m, tm, // row 3
    ];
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

fn pos(dx: f32, dy: f32) -> Vec2 {
    [CAMERA_OFFSET[0] + dx, CAMERA_OFFSET[1] + dy].into()
}

fn rotated_angle(t: f64) -> f32 {
    ROTATED_BASE_ANGLE + (t * 0.5).sin() as f32 * 0.15
}

fn marker_pos(t: f64) -> Vec2 {
    pos(MARKER_BASE[0] + (t * 0.8).cos() as f32 * 6.0, MARKER_BASE[1] + (t * 1.1).sin() as f32 * 4.0)
}

fn animate_xplat(cx: &mut Ctx<'_>) {
    let fixed = cx.resources.get::<XplatConfig>().and_then(|c| c.fixed_time);
    let t = fixed.unwrap_or_else(|| cx.time.elapsed());
    for (_, tr) in &mut cx.world.query::<(&RotatedEmblem, &mut Transform)>() {
        tr.rotation = rotated_angle(t);
    }
    for (_, tr) in &mut cx.world.query::<(&TimeMarker, &mut Transform)>() {
        tr.position = marker_pos(t);
    }
}

fn count_fixed_step(cx: &mut Ctx<'_>) {
    if let Some(tel) = cx.resources.get_mut::<XplatTelemetry>() {
        tel.steps_this_frame += 1;
    }
}

fn record_telemetry(cx: &mut Ctx<'_>) {
    let Some(tel) = cx.resources.get_mut::<XplatTelemetry>() else { return };
    for ev in cx.input.events() {
        if let InputEventKind::Window(WindowEvent::Resized { width, height }) = ev.kind {
            tel.resizes.push((ev.window.0, width, height));
            global_info(&format!(
                "[xplat] resize window={} size={width}x{height} scale={:.3}",
                ev.window.0,
                cx.windows.main().scale_factor
            ));
        }
    }
    tel.main_size = cx.windows.main().size;
    tel.scale_factor = cx.windows.main().scale_factor;
    let frame = cx.time.frame();
    let delta = cx.time.delta_f64();
    let elapsed = cx.time.elapsed();
    let steps = tel.steps_this_frame;
    tel.steps_this_frame = 0;

    let same_frame = tel.last_frame == Some(frame) && frame > 0;
    tel.last_frame = Some(frame);
    tel.last_delta = delta;
    let prev_elapsed = std::mem::replace(&mut tel.last_elapsed, elapsed);
    tel.last_steps = steps;
    tel.max_delta = tel.max_delta.max(delta);
    tel.max_steps = tel.max_steps.max(steps);

    let interesting = frame <= 4 || same_frame || delta > 0.05 || steps > 2 || frame.is_multiple_of(30);
    if interesting || tel.follow_up_logs > 0 {
        if same_frame || delta > 0.05 {
            tel.follow_up_logs = 2;
        } else {
            tel.follow_up_logs = tel.follow_up_logs.saturating_sub(1);
        }
        global_info(&format!(
            "[xplat] frame={frame} delta={delta:.4} elapsed={elapsed:.4} prev={prev_elapsed:.4} fixed_steps={steps} max_delta={:.4} max_steps={} same_frame={same_frame}",
            tel.max_delta, tel.max_steps
        ));
    }
}

/// Builds the deterministic 2D cross-platform scene according to `controls`.
pub fn setup(engine: &mut Engine, controls: &Controls) -> Result<(), String> {
    let t0 = controls.time.unwrap_or(0.0);
    engine.world_mut().spawn((
        Transform::from_position(CAMERA_OFFSET.into()),
        Camera { zoom: CAMERA_ZOOM, clear_color: [0.06, 0.09, 0.14, 1.0], ..Camera::new_2d() },
    ));

    let emblem = engine.textures_mut().add(emblem_image());
    let checker = engine.textures_mut().add(checker_image());
    let white = engine.textures_mut().add(Image::solid(1, 1, [255; 4]));

    let spawn_sprite =
        |world: &mut World, tex, p: Vec2, size: [f32; 2], scale: [f32; 2], rotation: f32, color: [f32; 4], layer: i32, flip: u32| {
            let mut s = Sprite::new(tex).with_size(size.into());
            s.color = color;
            s.layer = layer;
            s.flip = flip;
            world.spawn((Transform { position: p, rotation, scale: scale.into() }, s))
        };

    // Spawned in deliberately scrambled layer order to exercise layer sorting and batch switching.
    // Layer 3 (top): translucent emblem over the coral/teal stack + time-driven marker.
    spawn_sprite(engine.world_mut(), emblem, pos(58.0, 42.0), [28.0, 28.0], [1.0, 1.0], 0.0, [1.0, 0.95, 0.55, 0.65], 3, 0);
    let marker = spawn_sprite(engine.world_mut(), white, marker_pos(t0), [14.0, 14.0], [1.0, 1.0], 0.0, [0.95, 0.85, 0.25, 1.0], 3, 0);
    let _ = engine.world_mut().insert_one(marker, TimeMarker);

    // Layer -2 (backdrop card).
    spawn_sprite(engine.world_mut(), white, pos(0.0, 0.0), [240.0, 210.0], [1.0, 1.0], 0.0, [0.11, 0.14, 0.20, 1.0], -2, 0);

    // Layer 1: rotated/scaled emblem + opaque coral base square.
    let rot_entity = spawn_sprite(
        engine.world_mut(),
        emblem,
        pos(-72.0, 52.0),
        [40.0, 40.0],
        [1.2, 0.85],
        rotated_angle(t0),
        [1.0, 1.0, 1.0, 1.0],
        1,
        0,
    );
    let _ = engine.world_mut().insert_one(rot_entity, RotatedEmblem);
    spawn_sprite(engine.world_mut(), white, pos(52.0, 52.0), [44.0, 44.0], [1.0, 1.0], 0.0, [0.85, 0.18, 0.14, 1.0], 1, 0);

    // Layer 0: flip row with interleaved checker sprite on the same layer.
    let shift_x = if controls.mutant == Mutant::Shift { 2.0 / CAMERA_ZOOM } else { 0.0 };
    let target_tint = if controls.mutant == Mutant::Colour { [1.0, 0.78, 1.0, 1.0] } else { [1.0; 4] };
    spawn_sprite(engine.world_mut(), emblem, pos(-78.0 + shift_x, -12.0), [36.0, 36.0], [1.0, 1.0], 0.0, target_tint, 0, 0);
    spawn_sprite(engine.world_mut(), emblem, pos(-26.0, -12.0), [36.0, 36.0], [1.0, 1.0], 0.0, [1.0; 4], 0, Sprite::FLIP_X);
    spawn_sprite(engine.world_mut(), checker, pos(0.0, 14.0), [16.0, 16.0], [1.0, 1.0], 0.0, [1.0; 4], 0, 0);
    spawn_sprite(engine.world_mut(), emblem, pos(26.0, -12.0), [36.0, 36.0], [1.0, 1.0], 0.0, [1.0; 4], 0, Sprite::FLIP_Y);
    spawn_sprite(engine.world_mut(), emblem, pos(78.0, -12.0), [36.0, 36.0], [1.0, 1.0], 0.0, [1.0; 4], 0, Sprite::FLIP_X | Sprite::FLIP_Y);

    // Layer 2: translucent rotated teal quad.
    spawn_sprite(engine.world_mut(), white, pos(70.0, 58.0), [48.0, 30.0], [1.0, 1.0], -0.42, [0.10, 0.78, 0.82, 0.55], 2, 0);

    // Layer -1: non-uniformly scaled tinted checker tile behind the upper row.
    spawn_sprite(engine.world_mut(), checker, pos(-6.0, 52.0), [32.0, 32.0], [1.3, 0.75], 0.0, [0.95, 0.90, 0.80, 1.0], -1, 0);

    engine.add_draw2d_overlay(XplatOverlay { checker });
    engine.resources_mut().insert(XplatConfig { fixed_time: controls.time });
    engine.add_system(Stage::Update, animate_xplat).name("xplat_animate");

    if controls.telemetry {
        engine.resources_mut().insert(XplatTelemetry::default());
        engine.add_system(Stage::FixedUpdate, count_fixed_step).name("xplat_fixed_count");
        engine.add_system(Stage::PostUpdate, record_telemetry).name("xplat_telemetry");
    }
    Ok(())
}
