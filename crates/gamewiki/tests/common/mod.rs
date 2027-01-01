use std::path::{Path, PathBuf};

use efeengine_core::efevm::ApiIndex;
use efeengine_core::prelude::*;

pub fn wiki() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/gamewiki")
}

/// Everything a script can call when the game installs every plugin that adds functions.
#[allow(dead_code)]
pub fn engine_api() -> ApiIndex {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(efeengine_audio::AudioPlugin::headless()).expect("audio");
    e.add_plugin(efeengine_particles::Particles2DPlugin).expect("particles2d");
    e.add_plugin(efeengine_text2d::Text2DPlugin).expect("text2d");
    e.add_plugin(efeengine_physics2d::Physics2DPlugin::new()).expect("physics2d");
    e.add_plugin(efeengine_physics3d::Physics3DPlugin::new()).expect("physics3d");
    e.add_plugin(efeengine_navigation::NavigationPlugin::new().with_agents().with_scripts()).expect("navigation");
    e.add_plugin(efeengine_ui::UiPlugin::headless()).expect("ui");
    e.add_plugin(efeengine_video::VideoPlugin::headless()).expect("video");
    efeengine_shaders::ensure_mod_bridge(&mut e).expect("shader API");
    e.api_index()
}
