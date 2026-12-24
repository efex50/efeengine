use efeengine_multiplayer::efeengine_core::engine::Engine;
use efeengine_multiplayer::efeengine_core::prelude::*;
use efeengine_multiplayer::{client_system, hybrid_system, register_systems};

#[client_system(access = Access::new())]
fn play_sound(_: &ParCtx<'_>) {}

#[hybrid_system(access = Access::new())]
fn movement(cx: &ParCtx<'_>) {
    play_sound(cx);
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    register_systems!(&mut engine, [play_sound, movement]);
}
