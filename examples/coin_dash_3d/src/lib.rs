//! coin_dash_3d: `examples/coin_dash` as a 3D game.
//!
//! The rules are plain data ([`rules::Sim`]) stepped once a frame; the other modules show it,
//! play it and let a player (or a bot) steer it.

use efeengine_audio::{AudioPlugin, Clips};
use efeengine_core::prelude::*;
use efeengine_render3d::Render3DPlugin;
use efeengine_ui::UiPlugin;
use efeengine_world_ui::WorldUiPlugin;

pub mod bot;
pub mod camera;
pub mod controls;
mod effects;
mod game;
pub mod hud;
pub mod level;
pub mod look;
pub mod menu;
pub mod mods;
pub mod rules;
pub mod session;
pub mod settings;
pub mod sfx;
pub mod text;
pub mod touch;
pub mod view;
pub mod walk;

pub use controls::Controls;
pub use session::{Screen, Session};

/// The plugins, the scene and the systems; audio and storage are [`install`]'s.
pub fn setup(engine: &mut Engine, controls: &Controls) {
    mods::setup(engine);
    if let Err(error) = engine.add_plugin(Render3DPlugin::default()) {
        global_error(&format!("[coin_dash_3d] {error}"));
    }
    let ui = if controls.fallback_ui { UiPlugin::fallback() } else { UiPlugin::new() };
    if !engine.has_plugin("efeengine-ui")
        && let Err(error) = engine.add_plugin(ui)
    {
        global_error(&format!("[coin_dash_3d] {error}"));
    }
    if let Err(error) = engine.add_plugin(WorldUiPlugin) {
        global_error(&format!("[coin_dash_3d] {error}"));
    }
    let start = if controls.autoplay { Screen::Playing } else { Screen::Main };
    let session = Session {
        sim: rules::Sim::new(session::SEED),
        screen: start,
        lang: controls.lang.unwrap_or_else(text::Lang::from_host),
        autoplay: controls.autoplay,
        mute: controls.mute,
        shake: 0.0,
        banner: None,
    };
    let look = look::install(engine);
    engine.insert_resource(look);
    view::setup(engine, look, &session.sim);
    engine.insert_resource(session);
    if engine.resources().get::<settings::Settings>().is_none() {
        settings::setup(engine);
    }
    menu::setup(engine, start);
    hud::setup(engine, start);
    touch::setup(engine);
    engine.add_system(Stage::Update, game::play_frame).name("coin_dash_3d_play");
    engine.add_system(Stage::Update, effects::update).name("coin_dash_3d_effects");
    engine.add_system(Stage::Update, view::sync).name("coin_dash_3d_view");
    if controls.trace {
        engine.add_system(Stage::Update, game::trace).name("coin_dash_3d_trace");
    }
}

/// The whole game: sound and saved settings, where the host has them, and [`setup`].
pub fn install(engine: &mut Engine, controls: &Controls) {
    // Without a device or without stores the game still plays.
    match engine.add_plugin(AudioPlugin::new()) {
        Ok(_) => {
            if let Some(clips) = engine.resources_mut().get_mut::<Clips>() {
                let sfx = sfx::Sfx::register(clips);
                engine.insert_resource(sfx);
            }
        }
        Err(error) => global_warn(&format!("[coin_dash_3d] no sound: {error}")),
    }
    match efeengine_storage::plugin!() {
        Ok(plugin) => {
            if let Err(error) = engine.add_plugin(plugin) {
                global_warn(&format!("[coin_dash_3d] settings will not be saved: {error}"));
            }
        }
        Err(error) => global_warn(&format!("[coin_dash_3d] settings will not be saved: {error}")),
    }
    setup(engine, controls);
    mods::load_bundled(engine, controls);
}

#[main]
fn main() {
    match Engine::new("Coin Dash 3D") {
        Ok(mut engine) => {
            install(&mut engine, &Controls::from_host());
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}
