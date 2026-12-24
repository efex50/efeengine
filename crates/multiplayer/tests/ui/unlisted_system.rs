use efeengine_multiplayer::efeengine_core::engine::Engine;
use efeengine_multiplayer::efeengine_core::prelude::*;
use efeengine_multiplayer::{register_systems, server_system};

#[server_system]
fn listed(_: &mut Ctx<'_>) {}

#[server_system]
fn forgotten(_: &mut Ctx<'_>) {}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    register_systems!(&mut engine, [listed]);
}
