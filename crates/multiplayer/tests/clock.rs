//! The input clock on a link with latency spikes and latency that changes for good.

mod common;

use std::time::Duration;

use common::*;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::Conditions;
use efeengine_multiplayer::*;

#[derive(Debug, Clone, Copy)]
struct Counts {
    missed: u64,
    rejected: u64,
    corrections: u64,
    adjustments: u64,
}

struct Run {
    h: Harness,
    steps: usize,
}

impl Run {
    fn new(conditions: Conditions) -> Self {
        let mut h = Harness::new(conditions, 1, Config::default(), Replicate::PREDICTED);
        h.net.set_in_order(true);
        h.run_until_playing();
        let mut run = Self { h, steps: 0 };
        run.play(600);
        run
    }

    fn counts(&self) -> Counts {
        let peer = self.h.session().clients().next().expect("client");
        let server = self.h.session().peer_stats(peer).expect("stats");
        let client = self.h.client(0).stats();
        Counts {
            missed: server.missed_inputs,
            rejected: server.rejected_inputs,
            corrections: client.corrections,
            adjustments: client.tick_adjustments,
        }
    }

    /// How far ahead of the server the client simulates.
    fn lead(&self) -> i64 {
        i64::from(self.h.client(0).tick()) - i64::from(self.h.session().tick())
    }

    /// Run `steps` with an input that turns around twice a second. Returns what was counted and
    /// the last step at which anything was.
    fn play(&mut self, steps: usize) -> (Counts, usize) {
        let start = self.counts();
        let (mut last, mut at) = (start, 0);
        for i in 0..steps {
            if self.steps.is_multiple_of(30) {
                let dir = if (self.steps / 30).is_multiple_of(2) { 1.0 } else { -1.0 };
                self.h.input(0, Move { dir: vec2(dir, 0.0), fire: false });
            }
            self.steps += 1;
            self.h.step();
            let now = self.counts();
            if (now.missed, now.rejected, now.corrections, now.adjustments)
                != (last.missed, last.rejected, last.corrections, last.adjustments)
            {
                (last, at) = (now, i);
            }
        }
        let counted = Counts {
            missed: last.missed - start.missed,
            rejected: last.rejected - start.rejected,
            corrections: last.corrections - start.corrections,
            adjustments: last.adjustments - start.adjustments,
        };
        (counted, at)
    }
}

#[test]
fn a_spike_costs_the_inputs_that_were_late_and_no_more() {
    for (latency, jitter) in [(15, 0), (15, 30), (100, 0)] {
        for (stall, late) in [(250, 15), (500, 30)] {
            let mut run = Run::new(conditions(latency, jitter, 0.0));
            let lead = run.lead();
            run.h.net.stall(Duration::from_millis(stall));
            let (cost, last) = run.play(600);
            let case = format!("{latency}+{jitter} ms, {stall} ms spike: {cost:?}, last at {last}, lead {lead} -> {}", run.lead());
            assert!(cost.missed <= late, "{case}");
            // at most one for every tick the server had to simulate without its input
            assert!(cost.corrections <= cost.missed, "{case}");
            assert_eq!(cost.adjustments, 0, "the clock stays: {case}");
            // ten seconds of play later nothing else has happened
            let (quiet, _) = run.play(600);
            assert_eq!((quiet.missed, quiet.corrections), (0, 0), "{quiet:?}");
            assert!((run.lead() - lead).abs() <= 1, "{case}");
        }
    }
}

#[test]
fn a_link_that_stays_slower_or_faster_is_followed_quickly() {
    for extra in [50, 150, 400] {
        let mut run = Run::new(conditions(15, 0, 0.0));
        let lead = run.lead();
        // one way, there and back
        let ticks = (2 * extra * 60 / 1000) as i64;
        for (latency, expected) in [(15 + extra, lead + ticks / 2), (15, lead)] {
            run.h.net.set_conditions(conditions(latency, 0, 0.0));
            let (cost, last) = run.play(900);
            let case = format!("to {latency} ms: {cost:?}, last at {last}, lead {} of {expected}", run.lead());
            assert!(last < 180, "settled within 3 s: {case}");
            assert!((run.lead() - expected).abs() <= 2, "{case}");
            assert!(cost.missed <= ticks as u64 + 60, "{case}");
        }
    }
}
