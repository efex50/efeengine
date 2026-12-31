//! own_ui: four ways to build UI without `efeengine-ui` and without the editor.
//!
//! Select a mode with `OWN_UI_MODE` (native) or `?mode=` (web):
//! - `none`: `efeengine-core` only, plus a small `Draw2DOverlay` HUD bar; no UI captures input.
//! - `overlay`: a custom `RenderOverlay` (wgpu shader) paired with an `InputFilter`.
//! - `iced`: `iced_wgpu` directly on the engine's `wgpu::Device` (native, feature `iced`).
//! - `dom`: a plain DOM element next to the canvas with `data-efui-layer` (web).
//!
//! Run natively: `OWN_UI_MODE=overlay cargo xtask run own_ui native`
//! Run on web:   `cargo xtask run own_ui web` (opens in `dom` mode).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use efeengine_core::prelude::*;
use efeengine_core::render::{Draw2DOverlay, Image, Overlay2D, Rect};

#[cfg(target_arch = "wasm32")]
mod dom;
#[cfg(all(feature = "iced", not(target_arch = "wasm32")))]
mod iced_ui;
mod overlay;

/// Button rectangle in logical pixels (`x, y, width, height`), shared by the overlay, iced and DOM modes.
pub const BUTTON_RECT: (f32, f32, f32, f32) = (16.0, 16.0, 160.0, 56.0);

/// Bottom HUD bar drawn by `Draw2DOverlay` in `none` mode (height relative to window height).
pub const HUD_BAR_HEIGHT: f32 = 20.0;
pub const HUD_BAR_MARGIN: f32 = 16.0;
pub const HUD_BAR_WIDTH: f32 = 120.0;

/// Linear clear colour of the 2D game scene (dark slate).
pub const CLEAR_COLOR: [f32; 4] = [0.04, 0.06, 0.10, 1.0];

/// Linear fill colour of the custom wgpu overlay button (coral orange).
pub const OVERLAY_COLOR: [f32; 4] = [0.85, 0.25, 0.12, 1.0];

/// sRGB colour of the `Draw2DOverlay` strip in `none` mode (green).
pub const HUD_COLOR: [f32; 4] = [0.18, 0.78, 0.36, 1.0];

/// Which escape-hatch UI way to install.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// No UI crate and no input capture; only sprites and an optional `Draw2DOverlay` bar.
    None,
    /// Custom wgpu `RenderOverlay` + `InputFilter`.
    Overlay,
    /// `iced_wgpu` directly on the engine's device + `InputFilter` (native, feature `iced`).
    Iced,
    /// Own DOM UI next to `<canvas>` marked with `data-efui-layer` (web).
    Dom,
}

impl Mode {
    /// Parses `"none"`, `"overlay"`, `"iced"` or `"dom"` (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "overlay" => Some(Self::Overlay),
            "iced" => Some(Self::Iced),
            "dom" => Some(Self::Dom),
            _ => None,
        }
    }

    fn from_env_or_url() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::env::var("OWN_UI_MODE").ok().and_then(|s| Self::parse(&s)).unwrap_or(Self::Overlay)
        }
        #[cfg(target_arch = "wasm32")]
        {
            dom::mode_from_url().unwrap_or(Self::Dom)
        }
    }
}

/// Click and key counters observed by the game (`cx.game_input()`) and by the active UI layer.
#[derive(Clone, Default)]
pub struct Counters {
    pub ui_clicks: Arc<AtomicU32>,
    pub game_clicks: Arc<AtomicU32>,
    pub game_space: Arc<AtomicU32>,
}

impl Counters {
    pub fn ui_clicks(&self) -> u32 {
        self.ui_clicks.load(Ordering::Relaxed)
    }

    pub fn game_clicks(&self) -> u32 {
        self.game_clicks.load(Ordering::Relaxed)
    }

    pub fn game_space(&self) -> u32 {
        self.game_space.load(Ordering::Relaxed)
    }
}

/// Minimal `Draw2DOverlay` strip used in `Mode::None` (works in wgpu and SDL modes without `efeengine-ui`).
struct HudStrip;

impl Draw2DOverlay for HudStrip {
    fn render(&mut self, cx: &mut Overlay2D) {
        let s = cx.scale_factor.max(0.01);
        let y = (cx.size.1 as f32 - (HUD_BAR_MARGIN + HUD_BAR_HEIGHT) * s).max(0.0);
        let rect = Rect::new(HUD_BAR_MARGIN * s, y, HUD_BAR_WIDTH * s, HUD_BAR_HEIGHT * s);
        cx.draw.fill_rect(rect, HUD_COLOR);
    }
}

/// Sets up the game scene, counters, input system, and the chosen UI mode.
pub fn setup(engine: &mut Engine, mode: Mode) -> Result<(), String> {
    let counters = Counters::default();
    engine.insert_resource(counters.clone());

    // Game scene: a dark slate camera and a teal square in the bottom-right quadrant.
    engine.world_mut().spawn((Transform::default(), Camera { clear_color: CLEAR_COLOR, ..Camera::new_2d() }));
    let white = engine.textures_mut().add(Image::solid(1, 1, [255, 255, 255, 255]));
    let mut sprite = Sprite::new(white).with_size(Vec2::new(64.0, 64.0));
    sprite.color = [0.08, 0.55, 0.52, 1.0];
    engine.world_mut().spawn((Transform::from_position(Vec2::new(100.0, -40.0)), sprite));

    // Game input reads `cx.game_input()`, so events captured by any UI layer are skipped.
    engine.add_system(Stage::Update, |cx| {
        let input = cx.game_input();
        let clicked = input.mouse_just_pressed(MouseButton::Left);
        let spaced = input.just_pressed(KeyCode::Space);
        if !clicked && !spaced {
            return;
        }
        let Some(c) = cx.resources.get::<Counters>() else { return };
        if clicked {
            c.game_clicks.fetch_add(1, Ordering::Relaxed);
        }
        if spaced {
            c.game_space.fetch_add(1, Ordering::Relaxed);
        }
    });

    match mode {
        Mode::None => {
            engine.add_draw2d_overlay(HudStrip);
        }
        Mode::Overlay => {
            overlay::install(engine, &counters);
        }
        Mode::Iced => {
            #[cfg(all(feature = "iced", not(target_arch = "wasm32")))]
            iced_ui::install(engine, &counters);
            #[cfg(not(all(feature = "iced", not(target_arch = "wasm32"))))]
            return Err("Mode::Iced needs a native build with feature `iced`".into());
        }
        Mode::Dom => {
            #[cfg(target_arch = "wasm32")]
            dom::install(engine, &counters)?;
            #[cfg(not(target_arch = "wasm32"))]
            global_info("[own_ui] Mode::Dom creates DOM elements on wasm32 only; running the bare game scene natively");
        }
    }

    Ok(())
}

#[main]
fn main() {
    let mode = Mode::from_env_or_url();
    match Engine::new("own_ui") {
        Ok(mut engine) => match setup(&mut engine, mode) {
            Ok(()) => {
                global_info(&format!("[own_ui] mode: {mode:?}"));
                engine.game_loop();
            }
            Err(e) => eprintln!("own_ui: {e}"),
        },
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}
