//! physics_playground: interactive 3D physics sandbox (native and web) showcasing `efeengine-physics3d`,
//! `DebugLines3D` collider wireframes, raycast shooting, trigger sensors, joints, and Büke scripting.

pub mod bot;
pub mod controls;
pub mod hud;
pub mod level;
pub mod look;
pub mod sim;

use efeengine_core::prelude::*;
use efeengine_render3d::Render3DPlugin;
use efeengine_ui::UiPlugin;

pub use controls::Controls;

/// Install rendering, UI, physics, arena meshes, HUD, and the embedded Büke script.
pub fn install(engine: &mut Engine, controls: &Controls) {
    if let Err(error) = engine.add_plugin(Render3DPlugin::default()) {
        global_error(&format!("[physics_playground] render3d: {error}"));
    }
    let ui = if controls.fallback_ui { UiPlugin::fallback() } else { UiPlugin::new() };
    if !engine.has_plugin("efeengine-ui")
        && let Err(error) = engine.add_plugin(ui)
    {
        global_error(&format!("[physics_playground] ui: {error}"));
    }
    sim::setup_headless(engine, controls);
    look::install(engine);
    hud::install(engine);
}

#[main]
fn main() {
    match Engine::new("Physics Playground") {
        Ok(mut engine) => {
            install(&mut engine, &Controls::from_host());
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}
