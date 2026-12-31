//! What each binary's engine has registered, through the binary's own setup. Run also with
//! `--no-default-features --features server` and `client`: there the other side's systems do not
//! exist at all, with both features they are compiled and left out by the role.

#![allow(clippy::disallowed_methods, clippy::disallowed_types)] // a test opens a socket
#![cfg(not(target_family = "wasm"))]

use efeengine_core::engine::Engine;
use efeengine_core::engine::schedule::Stage;
use efeengine_core::prelude::*;
use efeengine_multiplayer::side::{Side, SideSystems};

const STAGES: [Stage; 7] =
    [Stage::Startup, Stage::PreUpdate, Stage::FixedUpdate, Stage::Update, Stage::PostUpdate, Stage::RenderExtract, Stage::Shutdown];

fn headless() -> Engine {
    Engine::with_config(EngineConfig { headless: true, ..EngineConfig::default() }).expect("engine")
}

/// The tagged systems of `engine`, by name.
fn tagged(engine: &Engine) -> Vec<(&'static str, Side)> {
    let mut list = engine.resources().get::<SideSystems>().expect("tagged systems").0.clone();
    list.sort_unstable_by_key(|&(name, _)| name);
    list
}

/// Every system of `engine`, tagged or not.
fn all(engine: &Engine) -> Vec<&str> {
    STAGES.iter().flat_map(|&stage| engine.system_names(stage)).collect()
}

#[cfg(feature = "server")]
#[test]
fn the_server_has_no_client_systems() {
    use net_game::server::{self, Options, endpoints};

    let mut engine = headless();
    let listen = endpoints("ws", "127.0.0.1:0".parse().unwrap()).unwrap();
    let options = Options { listen, max_players: 2, coins: 0, seed: 1, seconds: 0.0 };
    server::setup(&mut engine, &options).unwrap();

    assert_eq!(
        tagged(&engine),
        [("collect_coins", Side::Server), ("spawn_coins", Side::Server), ("stop_at_deadline", Side::Server), ("tick_clock", Side::Hybrid),]
    );
    let names = all(&engine);
    for name in ["net_receive", "net_simulate", "net_capture", "spawn_coins", "collect_coins", "tick_clock"] {
        assert!(names.contains(&name), "{name} is missing from {names:?}");
    }
    let client =
        ["read_input", "report", "quit_on_escape", "dress", "update_hud", "fit_camera", "read_stick", "draw_stick", "retry", "net_present"];
    for name in client {
        assert!(!names.contains(&name), "the server runs {name}");
    }
}

#[cfg(feature = "client")]
#[test]
fn the_client_has_no_server_systems() {
    use net_game::client::{self, Options};

    // accepts the connection and says nothing: the client has a server to wait for
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut engine = headless();
    let options = Options {
        // `ws` and not headless: the browser's and the window's full set, `retry` included
        transport: "ws".into(),
        connect: server.local_addr().unwrap().to_string(),
        name: "a".into(),
        bot: false,
        until_coins: 0,
        seconds: 0.0,
        issuer: None,
        room_id: 1,
    };
    client::setup(&mut engine, &options, false).unwrap();

    let expected = ["draw_stick", "dress", "fit_camera", "quit_on_escape", "read_input", "read_stick", "report", "retry"];
    let mut expected: Vec<(&str, Side)> = expected.into_iter().map(|name| (name, Side::Client)).collect();
    expected.extend([("tick_clock", Side::Hybrid), ("update_hud", Side::Client)]);
    assert_eq!(tagged(&engine), expected);
    let names = all(&engine);
    for name in ["spawn_coins", "collect_coins", "stop_at_deadline"] {
        assert!(!names.contains(&name), "the client runs {name}");
    }
}
