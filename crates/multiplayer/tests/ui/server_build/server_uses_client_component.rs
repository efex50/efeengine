use efeengine_multiplayer::efeengine_core::engine::Engine;
use efeengine_multiplayer::efeengine_core::prelude::*;
use efeengine_multiplayer::{register_systems, server_system};

#[server_system]
fn hide_dead(cx: &mut Ctx<'_>) {
    for sprite in cx.world.query::<&mut Sprite>().iter() {
        sprite.color.a = 0.0;
    }
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    register_systems!(&mut engine, [hide_dead]);
}
