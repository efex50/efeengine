//! `ClientSession::round_trip` against links of known latency.

mod common;

use std::time::Duration;

use common::*;
use efeengine_multiplayer::transport::simulated::Conditions;
use efeengine_multiplayer::*;

const TICK: Duration = Duration::from_nanos(16_666_667);

fn playing(conditions: Conditions, in_order: bool) -> Harness {
    let mut h = Harness::new(conditions, 1, Config::default(), Replicate::PREDICTED);
    h.net.set_in_order(in_order);
    h.run_until_playing();
    h.steps(600);
    h
}

fn round_trip(h: &Harness) -> Duration {
    h.client(0).round_trip().expect("measured")
}

/// Smallest and largest value over `steps`.
fn range(h: &mut Harness, steps: usize) -> (Duration, Duration) {
    let (mut low, mut high) = (Duration::MAX, Duration::ZERO);
    for _ in 0..steps {
        h.step();
        let now = round_trip(h);
        (low, high) = (low.min(now), high.max(now));
    }
    (low, high)
}

#[test]
fn it_is_the_link_and_the_wait_for_the_next_frame_on_each_side() {
    for latency in [0, 15, 50, 150] {
        let mut h = playing(conditions(latency, 0, 0.0), false);
        let (low, high) = range(&mut h, 120);
        let link = Duration::from_millis(2 * latency);
        let case = format!("{latency} ms one way: {low:?}..{high:?}");
        assert!(low >= link && high <= link + 2 * TICK, "{case}");
    }
}

#[test]
fn there_is_none_before_an_input_has_come_back() {
    let mut h = Harness::new(conditions(100, 0, 0.0), 1, Config::default(), Replicate::PREDICTED);
    h.run_until_playing();
    assert_eq!(h.client(0).round_trip(), None);
}

#[test]
fn jitter_and_loss_stay_within_the_link() {
    for in_order in [false, true] {
        let mut h = playing(conditions(30, 60, 0.02), in_order);
        let (low, high) = range(&mut h, 1200);
        // one way is 30..90 ms; an ordered link holds a packet for the one before it
        let case = format!("in order {in_order}: {low:?}..{high:?}");
        assert!(low >= Duration::from_millis(60) && high <= Duration::from_millis(180) + 2 * TICK, "{case}");
    }
}

#[test]
fn a_spike_raises_it_a_little_and_only_for_a_while() {
    let mut h = playing(conditions(30, 0, 0.0), true);
    let before = round_trip(&h);
    h.net.stall(Duration::from_millis(500));
    let (_, high) = range(&mut h, 90);
    assert!(high > before + Duration::from_millis(20), "seen: {before:?} {high:?}");
    assert!(high < before + Duration::from_millis(150), "smoothed: {before:?} {high:?}");
    h.steps(60);
    let after = round_trip(&h);
    assert!(after.abs_diff(before) < Duration::from_millis(5), "{before:?} {after:?}");
}
