//! coin_dash_3d: `examples/coin_dash` as a 3D game.

use efeengine_core::prelude::*;
use efeengine_render3d::Render3DPlugin;

pub mod level;
pub mod look;
pub mod sfx;

pub fn setup(engine: &mut Engine) {
    if let Err(error) = engine.add_plugin(Render3DPlugin::default()) {
        global_error(&format!("[coin_dash_3d] {error}"));
    }
    let look = look::install(engine);
    engine.insert_resource(look);
}

#[main]
fn main() {
    match Engine::new("Coin Dash 3D") {
        Ok(mut engine) => {
            setup(&mut engine);
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}
