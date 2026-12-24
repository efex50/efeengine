//! Corrections are presented as a decaying offset; the simulation state jumps.

mod common;

use common::*;
use efeengine_core::engine::components::{Children, GlobalTransform};
use efeengine_core::prelude::*;
use efeengine_multiplayer::*;

fn playing(mode: Replicate) -> Harness {
    let mut h = Harness::new(conditions(40, 0, 0.0), 1, Config::default(), mode);
    h.run_until_playing();
    h.steps(60);
    h
}

fn server_moves_the_avatar(h: &mut Harness, by: Vec2) {
    let peer = h.session().clients().next().unwrap();
    let avatar = h.session().avatar(peer).unwrap();
    h.server.world_mut().get::<&mut Transform>(avatar).unwrap().position += by;
}

/// Step until the client has applied the correction.
fn until_corrected(h: &mut Harness) {
    let before = h.client(0).stats().corrections;
    for _ in 0..60 {
        h.step();
        if h.client(0).stats().corrections > before {
            return;
        }
    }
    panic!("no correction");
}

/// Simulated and drawn x of the client's avatar.
fn xs(h: &Harness) -> (f32, f32) {
    let avatar = h.client(0).avatar().unwrap();
    let world = h.clients[0].world();
    (world.get::<&Transform>(avatar).unwrap().position.x, world.get::<&GlobalTransform>(avatar).unwrap().position().x)
}

#[test]
fn a_correction_is_drawn_as_a_decaying_offset() {
    let mut h = playing(Replicate::PREDICTED.smoothed());
    let child = {
        let avatar = h.client(0).avatar().unwrap();
        let child = h.clients[0].world_mut().spawn((Transform::from_position(vec2(0.0, 5.0)),));
        h.clients[0].world_mut().insert_one(child, Parent::new(avatar)).unwrap();
        child
    };
    h.steps(2);
    server_moves_the_avatar(&mut h, vec2(10.0, 0.0));
    until_corrected(&mut h);
    let (sim, drawn) = xs(&h);
    assert!((sim - 10.0).abs() < 1e-3, "the simulation state is corrected at once: {sim}");
    assert!(drawn > 0.0 && drawn < 4.0, "drawn {drawn}");
    let presented = h.client(0).presented::<Transform>(&h.clients[0]).unwrap();
    assert!((presented.position.x - drawn).abs() < 1e-3);
    let child_x = h.clients[0].world().get::<&GlobalTransform>(child).unwrap().position().x;
    assert!((child_x - drawn).abs() < 1e-3, "children are drawn with it: {child_x}");
    assert!(h.clients[0].world().get::<&Children>(h.client(0).avatar().unwrap()).is_ok());

    let mut last = drawn;
    for _ in 0..60 {
        h.step();
        let (_, drawn) = xs(&h);
        assert!(drawn >= last - 1e-3 && drawn <= sim + 1e-3, "{last} -> {drawn}");
        last = drawn;
    }
    assert!((last - sim).abs() < 0.01, "{last}");
    // the offset never reached the simulation or the server
    assert!((xs(&h).0 - sim).abs() < 1e-3);
}

#[test]
fn a_large_error_snaps() {
    let mut h = playing(Replicate::PREDICTED.smoothed());
    server_moves_the_avatar(&mut h, vec2(500.0, 0.0));
    until_corrected(&mut h);
    let (sim, drawn) = xs(&h);
    assert!((sim - 500.0).abs() < 1e-3 && (drawn - sim).abs() < 1e-3, "{sim} {drawn}");
}

#[test]
fn without_opting_in_nothing_is_smoothed() {
    let mut h = playing(Replicate::PREDICTED);
    server_moves_the_avatar(&mut h, vec2(10.0, 0.0));
    until_corrected(&mut h);
    let (sim, drawn) = xs(&h);
    assert!((sim - 10.0).abs() < 1e-3 && (drawn - sim).abs() < 1e-3, "{sim} {drawn}");
}
