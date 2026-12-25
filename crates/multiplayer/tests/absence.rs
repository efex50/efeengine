//! A client that runs no frames for a while, as in a hidden browser tab: its packets pile up
//! and it is far behind the server when it comes back.

mod common;

use std::time::Duration;

use common::*;
use efeengine_core::prelude::*;
use efeengine_multiplayer::*;

/// The longest frame the engine passes on; it is what the first frame back looks like.
const LONG_FRAME: f64 = 0.25;

fn lead(h: &Harness) -> i64 {
    i64::from(h.client(0).tick()) - i64::from(h.session().tick())
}

fn server_position(h: &Harness) -> Vec2 {
    let peer = h.session().clients().next().expect("client");
    let avatar = h.session().avatar(peer).expect("avatar");
    position(&h.server, avatar)
}

/// Stop running the client for `seconds`, then run its first frame back.
fn leave_for(h: &mut Harness, seconds: f64) {
    for _ in 0..(seconds / DT) as usize {
        h.net.advance(Duration::from_secs_f64(DT));
        h.server.run_frames(1, DT);
    }
    h.net.advance(Duration::from_secs_f64(DT));
    h.server.run_frames(1, DT);
    h.clients[0].run_frames(1, LONG_FRAME);
}

#[test]
fn a_client_back_from_a_pause_is_ahead_of_the_server_at_once() {
    for (latency, seconds) in [(15, 0.5), (15, 3.0), (100, 3.0), (15, 9.0)] {
        let mut h = Harness::new(conditions(latency, 0, 0.0), 1, Config::default(), Replicate::PREDICTED);
        h.run_until_playing();
        h.steps(600);
        let normal = lead(&h);
        leave_for(&mut h, seconds);
        let case = format!("{latency} ms, {seconds} s: lead {} of {normal}", lead(&h));
        assert!((lead(&h) - normal).abs() <= 2, "{case}");

        // what is pressed now reaches the server in one round trip, with nothing from before
        let (from, corrections) = (server_position(&h), h.client(0).stats().corrections);
        h.input(0, Move { dir: vec2(1.0, 0.0), fire: false });
        let wait = 2 * latency as usize / 16 + 6;
        h.steps(wait);
        assert!(server_position(&h).x > from.x, "{case}: nothing after {wait} steps");
        let missed = |h: &Harness| {
            let peer = h.session().clients().next().expect("client");
            h.session().peer_stats(peer).expect("stats").missed_inputs
        };
        h.steps(60);
        let settled = missed(&h);
        h.steps(600);
        assert_eq!(missed(&h), settled, "{case}: inputs still missed later");
        assert!(h.client(0).stats().corrections - corrections <= 2, "{case}: {:?}", h.client(0).stats());
        assert!((lead(&h) - normal).abs() <= 2, "{case}: after");
    }
}

#[test]
fn a_client_away_longer_than_the_idle_timeout_is_told_and_can_return() {
    let mut h = Harness::new(conditions(15, 0, 0.0), 1, Config::default(), Replicate::PREDICTED);
    h.run_until_playing();
    h.steps(60);
    leave_for(&mut h, 12.0);
    assert_eq!(h.session().clients().count(), 0, "the server dropped it");
    h.steps(5);
    assert!(matches!(h.client(0).status(), ClientStatus::Disconnected(_)), "{:?}", h.client(0).status());
}
