//! The same game, as a server engine and as a client engine. Run also with
//! `--no-default-features --features server` (or `client`).

use efeengine_core::engine::Engine;
use efeengine_core::prelude::*;
use efeengine_multiplayer::side::{Side, SideSystems};
use efeengine_multiplayer::{Role, client_system, hybrid_system, register_systems, server_system};

#[derive(Default)]
struct Ran(Vec<&'static str>);

#[cfg(any(feature = "server", feature = "client"))]
fn mark(cx: &mut Ctx<'_>, name: &'static str) {
    cx.resources.get_or_insert_with(Ran::default).0.push(name);
}

mod game {
    use super::*;

    #[server_system(fixed)]
    pub fn spawn_coins(cx: &mut Ctx<'_>) {
        mark(cx, "spawn_coins");
    }

    #[client_system(stage = PostUpdate, order = order::LATE)]
    pub fn draw_hud(cx: &mut Ctx<'_>) {
        mark(cx, "draw_hud");
    }

    #[derive(Default)]
    pub struct Phase(pub u32);

    #[hybrid_system(access = Access::new().res_mut::<Phase>())]
    pub fn animate(cx: &ParCtx<'_>) {
        cx.res_mut::<Phase>().0 += 1;
    }
}

fn run(role: Option<Role>) -> (Vec<(&'static str, Side)>, Vec<&'static str>, u32) {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    if let Some(role) = role {
        e.insert_resource(role);
    }
    e.insert_resource(game::Phase::default());
    e.insert_resource(Ran::default());
    register_systems!(&mut e, [game::spawn_coins, game::draw_hud, game::animate]);
    e.run_frames(3, 1.0 / 60.0);
    let listed = e.resources().get::<SideSystems>().map(|s| s.0.clone()).unwrap_or_default();
    let mut ran = e.resources().get::<Ran>().map(|r| r.0.clone()).unwrap_or_default();
    ran.sort_unstable();
    ran.dedup();
    let phase = e.resources().get::<game::Phase>().map_or(0, |p| p.0);
    (listed, ran, phase)
}

/// The systems of `role` that this build compiled.
fn expect(role: Option<Role>) {
    let server = cfg!(feature = "server") && role != Some(Role::Client);
    let client = cfg!(feature = "client") && role != Some(Role::Server);
    let mut listed = Vec::new();
    let mut ran = Vec::new();
    if client {
        listed.push(("draw_hud", Side::Client));
        ran.push("draw_hud");
    }
    if server {
        listed.push(("spawn_coins", Side::Server));
        ran.push("spawn_coins");
    }
    // hybrid systems are compiled with either side; a build with neither has none
    let hybrid = cfg!(any(feature = "server", feature = "client"));
    if hybrid {
        listed.push(("animate", Side::Hybrid));
    }
    listed.sort_by_key(|&(n, _)| n);
    let (mut got, got_ran, phase) = run(role);
    got.sort_by_key(|&(n, _)| n);
    assert_eq!(got, listed, "{role:?}");
    assert_eq!(got_ran, ran, "{role:?}");
    assert_eq!(phase, if hybrid { 2 } else { 0 }, "the hybrid system runs every fixed step");
}

#[test]
fn a_server_engine_has_no_client_systems() {
    expect(Some(Role::Server));
}

#[test]
fn a_client_engine_has_no_server_systems() {
    expect(Some(Role::Client));
}

#[test]
fn without_a_role_every_compiled_system_runs() {
    expect(None);
}

#[test]
fn role_and_side_share_type_identity_with_efemod() {
    use std::any::TypeId;
    assert_eq!(TypeId::of::<Role>(), TypeId::of::<efeengine_core::efemod::systems::Role>());
    assert_eq!(TypeId::of::<Side>(), TypeId::of::<efeengine_core::efemod::systems::Side>());
    assert_eq!(TypeId::of::<Role>(), TypeId::of::<efeengine_core::efemod::Role>());
    assert_eq!(TypeId::of::<Side>(), TypeId::of::<efeengine_core::efemod::Side>());

    // Inserting efemod::Role into the engine is visible to multiplayer's Role lookup.
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.insert_resource(efeengine_core::efemod::Role::Server);
    assert_eq!(e.resources().get::<Role>().map(|r| *r), Some(Role::Server));
}

#[test]
fn compile_failures() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/unlisted_system.rs");
    t.compile_fail("tests/ui/hybrid_without_access.rs");
    #[cfg(all(feature = "server", not(feature = "client")))]
    t.compile_fail("tests/ui/server_build/*.rs");
}
