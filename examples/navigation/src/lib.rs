//! navigation_demo: interactive native and web demo for `efeengine-navigation` (WP13).
//!
//! Demonstrates all three modes (`Ground3D`, `TopDown2D`, `Platform2D`) using authored convex
//! polygon rooms with holes, copied Dust2 and Assault waypoint graphs, live A* search frontier
//! and closed-state visualization, layer toggling, and request scheduler budget telemetry.
//! One scene bakes a two-floor building from 3D triangles ([`building3d`]).

pub mod agent_demo;
pub mod building3d;
pub mod building_agent;
mod collider_room;
pub mod controls;
mod ground3d_hash;
pub mod hud;
pub mod maps;
mod perf_browser;
pub mod platformer_gen;
pub mod state;
pub mod view;

use efeengine_core::prelude::*;
use efeengine_render3d::Render3DPlugin;
use efeengine_ui::UiPlugin;

pub use controls::Controls;
pub use maps::DemoScene;
pub use state::{DemoState, setup_headless};

/// Install rendering, fallback UI, navigation runtime, demo scenes, input and HUD.
pub fn install(engine: &mut Engine, controls: &Controls) {
    if let Err(error) = engine.add_plugin(Render3DPlugin::default()) {
        global_error(&format!("[navigation_demo] render3d: {error}"));
    }
    engine.set_renderer_2d(SpriteRenderer::new());
    if !engine.has_plugin("efeengine-ui")
        && let Err(error) = engine.add_plugin(UiPlugin::fallback())
    {
        global_error(&format!("[navigation_demo] ui: {error}"));
    }
    state::setup_headless(engine, controls);
    view::install(engine);
    hud::install(engine);
}

#[main]
fn main() {
    match Engine::new("Navigation Demo") {
        Ok(mut engine) => {
            install(&mut engine, &Controls::from_host());
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}
