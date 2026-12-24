//! The interpolation delay: how far behind remote entities are shown on even, jittery and
//! spiking links, and that they keep moving evenly there.
//!
//! The server moves one entity at a constant speed by itself, so that everything seen on the
//! client comes from the snapshots and not from inputs.

mod common;

use std::ops::RangeInclusive;
use std::time::Duration;

use common::*;
use efeengine_core::prelude::*;
use efeengine_multiplayer::*;

/// Units the server's entity moves each tick.
const PACE: f32 = 2.0;
/// Fixed steps between latency spikes that are each on their own.
const RARE: usize = 600;

struct Run {
    h: Harness,
    mover: u64,
    last: f32,
}

/// What the client showed over a stretch of steps.
#[derive(Debug)]
struct Seen {
    /// Movement per step, as a share of the server's.
    slowest: f32,
    fastest: f32,
    frozen: usize,
    delay_min: f32,
    delay_max: f32,
    /// Ticks behind the server's position, on average.
    behind: f32,
}

impl Run {
    fn new(conditions: efeengine_multiplayer::transport::simulated::Conditions, delay: RangeInclusive<u32>, in_order: bool) -> Self {
        let config = Config { interpolation_delay: delay, ..Config::default() };
        let mut h = Harness::new(conditions, 1, config, Replicate::PREDICTED.interpolated());
        h.net.set_in_order(in_order);
        let e = h.server.world_mut().spawn((Transform::default(), Health::default(), Replicated));
        h.server.add_system(Stage::FixedUpdate, move |cx: &mut efeengine_core::engine::schedule::Ctx<'_>| {
            if let Ok(mut t) = cx.world.get::<&mut Transform>(e) {
                t.position.y += PACE;
            }
        });
        h.run_until_playing();
        h.steps(2);
        let mover = h.server.world().get::<&NetId>(e).expect("net id").0;
        let mut run = Self { h, mover, last: 0.0 };
        run.last = run.shown();
        run
    }

    fn shown(&self) -> f32 {
        let e = self.h.client(0).entity(self.mover).expect("mover on the client");
        position(&self.h.clients[0], e).y
    }

    fn delay(&self) -> f32 {
        self.h.client(0).interpolation_delay()
    }

    /// Run `steps`, calling `before` with the step number first.
    fn watch(&mut self, steps: usize, mut before: impl FnMut(usize, &Harness)) -> Seen {
        let mut seen = Seen { slowest: f32::MAX, fastest: f32::MIN, frozen: 0, delay_min: f32::MAX, delay_max: f32::MIN, behind: 0.0 };
        for i in 0..steps {
            before(i, &self.h);
            self.h.step();
            let now = self.shown();
            let moved = (now - self.last) / PACE;
            self.last = now;
            seen.slowest = seen.slowest.min(moved);
            seen.fastest = seen.fastest.max(moved);
            seen.frozen += usize::from(moved < 0.01);
            seen.delay_min = seen.delay_min.min(self.delay());
            seen.delay_max = seen.delay_max.max(self.delay());
            let server = self.h.session().tick() as f32 * PACE;
            seen.behind += (server - now) / PACE / steps as f32;
        }
        seen
    }

    fn settle(&mut self) {
        self.watch(600, |_, _| {});
    }
}

/// Playback never runs backwards, and only a little fast or slow.
fn assert_smooth(seen: &Seen) {
    assert_eq!(seen.frozen, 0, "{seen:?}");
    assert!(seen.slowest > 0.84 && seen.fastest < 1.16, "{seen:?}");
}

#[test]
fn a_steady_link_keeps_the_smallest_delay() {
    for latency in [0, 30] {
        let mut run = Run::new(conditions(latency, 0, 0.0), 2..=30, false);
        run.settle();
        let seen = run.watch(600, |_, _| {});
        assert_eq!((seen.delay_min, seen.delay_max), (2.0, 2.0), "{seen:?}");
        assert!(seen.slowest > 0.99 && seen.fastest < 1.01, "{seen:?}");
    }
}

#[test]
fn a_jittery_link_gets_a_longer_delay_and_no_stutter() {
    for in_order in [false, true] {
        let mut run = Run::new(conditions(15, 100, 0.0), 2..=30, in_order);
        run.settle();
        let seen = run.watch(1800, |_, _| {});
        assert_smooth(&seen);
        assert!(seen.delay_min >= 4.0 && seen.delay_max <= 9.0, "{seen:?}");
    }
}

#[test]
fn a_fixed_delay_does_not_adapt() {
    let mut run = Run::new(conditions(15, 54, 0.0), 6..=6, false);
    run.settle();
    let seen = run.watch(900, |_, _| {});
    assert_smooth(&seen);
    assert_eq!((seen.delay_min, seen.delay_max), (6.0, 6.0), "{seen:?}");
}

fn spike(h: &Harness) {
    h.net.stall(Duration::from_millis(250));
}

#[test]
fn a_spike_is_waited_out_and_leaves_a_modest_delay_for_a_while() {
    let mut run = Run::new(conditions(15, 30, 0.0), 2..=30, true);
    run.settle();
    let before = run.watch(600, |_, _| {});
    assert!(before.delay_max < 6.0, "{before:?}");

    // the first one finds the small delay: it stops, then catches up
    let first = run.watch(RARE, |i, h| {
        if i == 0 {
            spike(h);
        }
    });
    assert!(first.slowest >= 0.0, "backwards: {first:?}");
    assert!(first.frozen > 0 && first.frozen <= 12, "{first:?}");
    assert!(first.fastest < 1.16, "catching up gently: {first:?}");
    assert_eq!(first.delay_max, 6.0, "not the length of the spike: {first:?}");

    // the next one is met with a longer delay and slow playback instead of a stop
    let second = run.watch(RARE, |i, h| {
        if i == 0 {
            spike(h);
        }
    });
    assert!(second.slowest >= 0.0 && second.fastest < 1.16, "{second:?}");
    assert!(second.frozen <= 4, "{second:?}");

    // 30 s without one, and the delay is small again
    run.watch(1800, |_, _| {});
    let after = run.watch(600, |_, _| {});
    assert_smooth(&after);
    assert!((after.behind - before.behind).abs() < 0.5, "{after:?} {before:?}");
}

#[test]
fn repeated_spikes_are_covered_and_the_delay_comes_back_afterwards() {
    let mut run = Run::new(conditions(15, 0, 0.0), 2..=30, true);
    run.settle();
    let often = |i: usize, h: &Harness| {
        if i.is_multiple_of(120) {
            spike(h);
        }
    };
    let first = run.watch(360, often);
    assert!(first.delay_max >= 14.0, "{first:?}");
    let then = run.watch(1200, often);
    assert!(then.slowest >= 0.0 && then.fastest < 1.16, "{then:?}");
    assert!(then.frozen <= 20, "ten spikes, hardly any freeze once covered: {then:?}");

    // 5 s of memory, then 3 ticks a second, down to what a spiky link keeps
    let recovery = run.watch(900, |_, _| {});
    assert!(recovery.slowest >= 0.0 && recovery.fastest < 1.16, "{recovery:?}");
    assert_eq!(recovery.delay_min, 6.0, "{recovery:?}");
    run.watch(1200, |_, _| {});
    let steady = run.watch(300, |_, _| {});
    assert_smooth(&steady);
    assert_eq!(steady.delay_max, 2.0, "{steady:?}");
}

#[test]
fn a_client_that_stopped_running_does_not_take_it_for_lateness() {
    let mut run = Run::new(conditions(15, 0, 0.0), 2..=30, false);
    run.settle();
    // a hidden browser tab: the server runs on, the client runs no frames
    for _ in 0..600 {
        run.h.net.advance(Duration::from_secs_f64(DT));
        run.h.server.run_frames(1, DT);
    }
    run.watch(1, |_, _| {});
    let seen = run.watch(300, |_, _| {});
    assert_smooth(&seen);
    assert_eq!(seen.delay_max, 2.0, "{seen:?}");
}
