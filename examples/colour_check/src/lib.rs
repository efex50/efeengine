//! Grey cells with known on-screen values, drawn by the sprite pass, `Draw2D` and the fallback UI
//! (the same canvas content natively and on the web). `tests/pixels.rs` reads them on Vulkan and
//! GL, `tests/web/run.mjs` in Chromium and Firefox.
//!
//! With `?scene=xplat` (web) or `COLOUR_CHECK_SCENE=xplat` (native), sets up the deterministic 2D
//! cross-platform scene (`xplat.rs`), tested by `tests/xplat.rs` and `tests/web/xplat.mjs`.
//!
//! With `?scene=flat2d` (web) or `COLOUR_CHECK_SCENE=flat2d` (native), sets up the deterministic
//! scene for layered sprites, `NineSlice2D`, sprite shader quads, shader textures, 2D particles,
//! `WorldText` (4A.16), and world-UI 9-slice (`flat2d.rs`), tested by `tests/flat2d.rs` and
//! `tests/web/flat2d.mjs`.
//!
//! The default grid is 4x3 cells of 40 px, centred: sprites, `Draw2D`, UI. Half-transparent cells
//! have black behind them; the last sprite cell shows the clear colour.

pub mod controls;
pub mod flat2d;
pub mod xplat;

use efeengine_core::prelude::*;
use efeengine_core::render::{Draw2DOverlay, Image, Overlay2D, Rect};
use efeengine_ui::fallback::FallbackBackend;
use efeengine_ui::*;

use controls::{Controls, Scene};

const CELL: f32 = 40.0;

struct Shapes;

impl Draw2DOverlay for Shapes {
    fn render(&mut self, cx: &mut Overlay2D) {
        // Sprite colours are linear; these are sRGB-encoded.
        let (x, y) = (cx.size.0 as f32 / 2.0 - 2.0 * CELL, cx.size.1 as f32 / 2.0 - 0.5 * CELL);
        cx.draw.fill_rect(Rect::new(x, y, CELL, CELL), [0.5, 0.5, 0.5, 1.0]);
        cx.draw.fill_rect(Rect::new(x + CELL, y, CELL, CELL), [1.0, 1.0, 1.0, 0.5]);
    }
}

/// Sets up the scene selected by host switches (`COLOUR_CHECK_*` env vars or URL query params).
pub fn setup(engine: &mut Engine) -> Result<(), String> {
    setup_with(engine, &Controls::from_host())
}

/// Sets up either the default grey-cell scene, `xplat`, or `flat2d`.
pub fn setup_with(engine: &mut Engine, controls: &Controls) -> Result<(), String> {
    match controls.scene {
        Scene::Colours => setup_colours(engine),
        Scene::Xplat => xplat::setup(engine, controls),
        Scene::Flat2d => flat2d::setup(engine, controls),
    }
}

fn setup_colours(engine: &mut Engine) -> Result<(), String> {
    engine.world_mut().spawn((Transform::default(), Camera { clear_color: [0.18, 0.18, 0.18, 1.0], ..Camera::new_2d() }));
    let mut solid = |p: [u8; 4]| engine.textures_mut().add(Image::new(1, 1, p.to_vec()).expect("1x1 image"));
    let (white, grey, black) = (solid([255; 4]), solid([128, 128, 128, 255]), solid([0, 0, 0, 255]));
    // World units are pixels, origin at the centre, y up.
    let mut cell = |texture, column: f32, row: f32, color: [f32; 4], layer: i32| {
        let mut s = Sprite::new(texture).with_size([CELL, CELL].into());
        s.color = color;
        s.layer = layer;
        engine.world_mut().spawn((Transform::from_position([(column - 1.5) * CELL, (1.0 - row) * CELL].into()), s));
    };
    cell(white, 0.0, 0.0, [0.18, 0.18, 0.18, 1.0], 0);
    cell(grey, 1.0, 0.0, [1.0; 4], 0);
    cell(black, 2.0, 0.0, [1.0; 4], 0);
    cell(white, 2.0, 0.0, [1.0, 1.0, 1.0, 0.5], 1);
    cell(black, 1.0, 1.0, [1.0; 4], 0);
    cell(black, 1.0, 2.0, [1.0; 4], 0);
    engine.add_draw2d_overlay(Shapes);

    engine.add_plugin(UiPlugin::with_backend(FallbackBackend::new())).map_err(|e| format!("ui plugin: {e}"))?;
    let ui = engine.resources_mut().get_mut::<UiTree>().ok_or("no UiTree")?;
    let root = ui.layer("colours", Layer::centered(0));
    let column = ui.column(root).style(Style::new().width(Size::Px(4.0 * CELL)).height(Size::Px(3.0 * CELL))).id();
    ui.container(column).style(Style::new().height(Size::Px(2.0 * CELL)));
    let row = ui.row(column).id();
    for (grey, alpha) in [(0.5, 1.0), (1.0, 0.5)] {
        let cell = ui
            .container(row)
            .style(Style::new().width(Size::Px(CELL)).height(Size::Px(CELL)).background(Color::rgba(grey, grey, grey, alpha)))
            .id();
        ui.text(cell, ".").style(Style::new().text_color(Color::WHITE).font_size(8.0));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn capture_with_scale(engine: &mut Engine, cfg: &efeengine_core::capture::CaptureConfig, scale: f64) -> Result<(), String> {
    use efeengine_core::input::{InputEvent, InputEventKind, WindowEvent, WindowId};
    if !engine.config().offscreen {
        return Err("COLOUR_CHECK_SCALE capture needs EFE_CAPTURE=<dir>".into());
    }
    pollster::block_on(engine.init_graphics());
    // Consume the headless backend's initial Resized + ScaleFactorChanged(1.0) before overriding.
    engine.frame(0.0);
    engine.inject(InputEvent::with_time(InputEventKind::Window(WindowEvent::ScaleFactorChanged { scale }), 0, WindowId::MAIN));
    let _ = efeengine_core::capture::run(engine, cfg)?;
    Ok(())
}

#[main]
fn main() {
    let controls = Controls::from_host();
    match Engine::new("Colour check") {
        Ok(mut engine) => match setup_with(&mut engine, &controls) {
            Ok(()) => {
                if controls.scene != Scene::Flat2d {
                    engine.set_renderer_2d(SpriteRenderer::new());
                }
                #[cfg(not(target_arch = "wasm32"))]
                if controls.scale != 1.0
                    && let Ok(Some(cfg)) = efeengine_core::capture::CaptureConfig::from_env()
                {
                    if let Err(e) = capture_with_scale(&mut engine, &cfg, controls.scale) {
                        eprintln!("colour_check capture: {e}");
                        std::process::exit(1);
                    }
                    return;
                }
                engine.game_loop();
            }
            Err(e) => eprintln!("colour_check: {e}"),
        },
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}
