//! Verifies server and client system separation for `physics_net`.
//!
//! Run with each feature set:
//!   cargo test -p physics_net --no-default-features --features server --test sides
//!   cargo test -p physics_net --no-default-features --features client --test sides

use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};

fn all_system_names(engine: &Engine) -> Vec<&str> {
    let mut names = Vec::new();
    for stage in [Stage::PreUpdate, Stage::FixedUpdate, Stage::Update, Stage::PostUpdate] {
        names.extend(engine.system_names(stage));
    }
    names
}

#[test]
fn server_has_no_client_systems() {
    #[cfg(feature = "server")]
    {
        let net = SimNetwork::new(Conditions::default(), 1);
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless server");
        let opts = physics_net::server::Options {
            kind: physics_net::server::Kind::Tcp,
            listen: "127.0.0.1:0".parse().unwrap(),
            max_players: 2,
            seconds: 0.0,
        };
        physics_net::server::setup_with(&mut engine, net.server(), &opts).unwrap();
        let names = all_system_names(&engine);
        for forbidden in ["read_input", "mark_local_avatar", "consume_jump_fx", "attach_visuals", "update_camera", "net_physics3d_present"]
        {
            assert!(!names.iter().any(|n| n.contains(forbidden)), "server registered client system {forbidden:?}: {names:?}");
        }
        assert!(names.iter().any(|n| n.contains("check_teleport_pad")), "missing check_teleport_pad: {names:?}");
        assert!(names.iter().any(|n| n.contains("sync_player_proxies")), "missing sync_player_proxies: {names:?}");
        assert!(names.iter().any(|n| n.contains("tick_clock")), "missing tick_clock: {names:?}");
    }
}

#[test]
fn client_has_no_server_or_physics3d_systems() {
    #[cfg(feature = "client")]
    {
        let net = SimNetwork::new(Conditions::default(), 2);
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless client");
        let opts = physics_net::client::Options {
            transport: "tcp".into(),
            connect: "127.0.0.1:0".into(),
            name: "bot".into(),
            bot: true,
            seconds: 0.0,
        };
        physics_net::client::setup_with(&mut engine, net.connect(), &opts, true).unwrap();
        let names = all_system_names(&engine);
        for forbidden in ["check_teleport_pad", "sync_player_proxies", "stop_at_deadline", "physics3d_step", "net_physics3d_capture"] {
            assert!(!names.iter().any(|n| n.contains(forbidden)), "client registered server/physics3d system {forbidden:?}: {names:?}");
        }
        assert!(names.iter().any(|n| n.contains("read_input")), "missing read_input: {names:?}");
        assert!(names.iter().any(|n| n.contains("consume_jump_fx")), "missing consume_jump_fx: {names:?}");
        assert!(names.iter().any(|n| n.contains("tick_clock")), "missing tick_clock: {names:?}");
    }
}
