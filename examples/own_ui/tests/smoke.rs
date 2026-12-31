//! Headless native smoke tests for `examples/own_ui`:
//! - `none`: renders the scene and `Draw2DOverlay` bar; clicks reach the game (no UI capture).
//! - `overlay`: draws the custom wgpu button, captures clicks on it, passes clicks beside it.
//! - `iced`: draws the direct `iced_wgpu` button, captures clicks on it, passes clicks beside it.
//! - `dom`: on native there is no DOM (tested in `tests/web/run.mjs`); verifies the scene still runs.
#![cfg(not(target_arch = "wasm32"))]

use efeengine_core::capture::{self, CaptureConfig, Script};
use efeengine_core::prelude::*;
use efeengine_core::render::OffscreenGpu;
use own_ui::{BUTTON_RECT, Counters, HUD_BAR_HEIGHT, HUD_BAR_MARGIN, Mode, setup};

const SIZE: (u32, u32) = (320, 240);
/// Center of the button rect `(16, 16, 160, 56)`.
const ON_BUTTON: (f32, f32) = (BUTTON_RECT.0 + BUTTON_RECT.2 * 0.5, BUTTON_RECT.1 + BUTTON_RECT.3 * 0.5);
/// Empty background well outside the button and the bottom-right sprite.
const BESIDE_BUTTON: (f32, f32) = (260.0, 90.0);

fn pixel(w: u32, rgba: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * w + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

fn color_diff(a: [u8; 3], b: [u8; 3]) -> u32 {
    a.into_iter().zip(b).map(|(x, y)| u32::from(x.abs_diff(y))).sum()
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "efe-own-ui-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ))
}

fn run_mode(mode: Mode, script_text: &str) -> Option<(Counters, u32, Vec<u8>)> {
    if let Err(e) = OffscreenGpu::new((4, 4)) {
        eprintln!("no graphics adapter here, skipped {mode:?}: {e}");
        return None;
    }
    let mut engine = Engine::with_config(EngineConfig { offscreen: true, size: SIZE, ..EngineConfig::new("own_ui smoke") }).unwrap();
    setup(&mut engine, mode).unwrap();
    let dir = temp_dir(&format!("{mode:?}"));
    let script = Script::parse(script_text).unwrap();
    let cfg = CaptureConfig { seconds: 0.6, fps: 30, script, ..CaptureConfig::new(&dir) };
    capture::run(&mut engine, &cfg).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let (w, h, rgba) = capture::screenshot(&engine).unwrap();
    assert_eq!((w, h), SIZE);
    let counters = engine.resources().get::<Counters>().unwrap().clone();
    Some((counters, w, rgba))
}

#[test]
fn mode_none_draws_and_sees_every_click() {
    let script = format!("0.1 click {} {}; 0.35 click {} {}", ON_BUTTON.0, ON_BUTTON.1, BESIDE_BUTTON.0, BESIDE_BUTTON.1);
    let Some((counters, w, rgba)) = run_mode(Mode::None, &script) else { return };
    assert_eq!(counters.ui_clicks(), 0);
    assert_eq!(counters.game_clicks(), 2, "with no UI layer, both clicks must reach the game");

    let bg = pixel(w, &rgba, BESIDE_BUTTON.0 as u32, BESIDE_BUTTON.1 as u32);
    let top_left = pixel(w, &rgba, ON_BUTTON.0 as u32, ON_BUTTON.1 as u32);
    let hud_y = SIZE.1 - (HUD_BAR_MARGIN + HUD_BAR_HEIGHT * 0.5) as u32;
    let hud = pixel(w, &rgba, (HUD_BAR_MARGIN + 20.0) as u32, hud_y);
    assert!(color_diff(bg, top_left) <= 3, "no UI button should cover top-left: bg={bg:?}, top_left={top_left:?}");
    assert!(hud[1] > bg[1].saturating_add(80), "Draw2DOverlay bar should be green: bg={bg:?}, hud={hud:?}");
}

#[test]
fn mode_overlay_draws_captures_button_and_passes_outside() {
    let script = format!("0.1 click {} {}; 0.35 click {} {}", ON_BUTTON.0, ON_BUTTON.1, BESIDE_BUTTON.0, BESIDE_BUTTON.1);
    let Some((counters, w, rgba)) = run_mode(Mode::Overlay, &script) else { return };
    assert_eq!(counters.ui_clicks(), 1, "click inside overlay button must hit the overlay");
    assert_eq!(counters.game_clicks(), 1, "captured click must be hidden, outside click must reach the game");

    let bg = pixel(w, &rgba, BESIDE_BUTTON.0 as u32, BESIDE_BUTTON.1 as u32);
    let btn = pixel(w, &rgba, ON_BUTTON.0 as u32, ON_BUTTON.1 as u32);
    let sprite = pixel(w, &rgba, 260, 160);
    assert!(btn[0] > bg[0].saturating_add(100), "overlay button should be coral-orange over dark slate: bg={bg:?}, btn={btn:?}");
    assert!(color_diff(sprite, bg) > 60, "game scene sprite must remain visible behind overlay: bg={bg:?}, sprite={sprite:?}");
}

#[cfg(feature = "iced")]
#[test]
fn mode_iced_draws_captures_button_and_passes_outside() {
    let script = format!("0.1 click {} {}; 0.35 click {} {}", ON_BUTTON.0, ON_BUTTON.1, BESIDE_BUTTON.0, BESIDE_BUTTON.1);
    let Some((counters, w, rgba)) = run_mode(Mode::Iced, &script) else { return };
    assert_eq!(counters.ui_clicks(), 1, "click inside iced button must trigger iced handler");
    assert_eq!(counters.game_clicks(), 1, "captured click must be hidden, outside click must reach the game");

    let bg = pixel(w, &rgba, BESIDE_BUTTON.0 as u32, BESIDE_BUTTON.1 as u32);
    // Corner inside the button padding area avoids white glyph pixels from the label text.
    let btn = pixel(w, &rgba, (BUTTON_RECT.0 + 8.0) as u32, (BUTTON_RECT.1 + 8.0) as u32);
    let sprite = pixel(w, &rgba, 260, 160);
    assert!(btn[2] > bg[2].saturating_add(80), "iced button should be blue over dark slate: bg={bg:?}, btn={btn:?}");
    assert!(color_diff(sprite, bg) > 60, "game scene sprite must remain visible behind iced: bg={bg:?}, sprite={sprite:?}");
}

#[test]
fn mode_dom_runs_bare_scene_natively() {
    let script = format!("0.1 click {} {}", BESIDE_BUTTON.0, BESIDE_BUTTON.1);
    let Some((counters, w, rgba)) = run_mode(Mode::Dom, &script) else { return };
    assert_eq!(counters.ui_clicks(), 0);
    assert_eq!(counters.game_clicks(), 1);
    let bg = pixel(w, &rgba, BESIDE_BUTTON.0 as u32, BESIDE_BUTTON.1 as u32);
    let sprite = pixel(w, &rgba, 260, 160);
    assert!(color_diff(sprite, bg) > 60, "game scene sprite must draw: bg={bg:?}, sprite={sprite:?}");
}
