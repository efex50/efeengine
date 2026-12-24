use efeengine_multiplayer::efeengine_core::engine::Engine;
use efeengine_multiplayer::efeengine_core::prelude::*;
use efeengine_multiplayer::{client_system, register_systems, server_system};

#[client_system]
fn play_sound(_: &mut Ctx<'_>) {}

#[server_system]
fn damage(cx: &mut Ctx<'_>) {
    play_sound(cx);
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    register_systems!(&mut engine, [play_sound, damage]);
}
