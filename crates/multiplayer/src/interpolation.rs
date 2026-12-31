//! Remote entities are shown in the past, between two received states. How far follows how
//! unevenly the snapshots arrive ([`Clock`]).

use std::collections::{BTreeMap, VecDeque};
use std::ops::RangeInclusive;

use efeengine_core::engine::types::TypeRegistry;
use efeengine_core::hecs::World;

use crate::replication::Replication;
use crate::replication::mirror::Mirror;

const MAX_SAMPLES: usize = 64;
/// The longest delay: the samples must still reach that far back.
const MAX_DELAY: u32 = MAX_SAMPLES as u32 - 4;
/// Fixed steps the arrival statistics look back over, and so how long lateness is remembered.
const WINDOW: usize = 300;
/// Fixed steps around the worst lateness that belong to the same spike.
const SPIKE: usize = 30;
/// Lateness in ticks that is a spike and not jitter.
const SPIKY: i64 = 7;
/// After a spike the delay is at least this for [`WARY_STEPS`] steps.
const WARY_DELAY: u32 = 6;
const WARY_STEPS: i64 = 1800;
/// The slowest playback gets while it waits for an unusually late snapshot.
const CRAWL: f64 = 0.25;
/// Added to the lateness that is covered, for a lost snapshot and uneven frames.
const SLACK: i64 = 1;
/// Ticks per step by which an unneeded delay is given back.
const SHRINK: f64 = 0.05;
/// The most playback runs fast or slow to reach its place, as a fraction of real time.
const MAX_WARP: f64 = 0.15;
/// Playback this many ticks behind its place jumps to it.
const JUMP: f64 = 30.0;

/// Where playback belongs. Each step it notes how old the newest snapshot is, on a clock that
/// counts fixed steps: the smallest age in the window is what the link takes at best, and what
/// is above that is lateness, which the delay has to cover. The delay covers the second worst
/// spike of the window, not the worst: a lone spike is over before a longer delay could help,
/// so playback waits through it and then catches up.
#[derive(Debug, Default)]
struct Clock {
    step: i64,
    /// `step - newest tick` of the last [`WINDOW`] steps.
    ages: VecDeque<i64>,
    /// `step - playback target`: the best age plus the delay.
    lag: f64,
    delay: f64,
    /// The step until which a spike is remembered.
    wary_until: i64,
    /// The link spikes, and the newest snapshot is later than jitter has made any.
    overdue: bool,
}

impl Clock {
    /// Advance one step with `latest` as the newest tick here; returns the tick to show.
    fn step(&mut self, latest: u32, range: &RangeInclusive<u32>) -> f64 {
        let max = (*range.end()).min(MAX_DELAY);
        let min = (*range.start()).min(max);
        self.step += 1;
        let age = self.step - i64::from(latest);
        // An age far below the others is not a faster link: this side ran no steps for a while.
        self.ages.retain(|&a| a <= age + i64::from(max.max(1)));
        let restart = self.ages.is_empty();
        if self.ages.len() == WINDOW {
            self.ages.pop_front();
        }
        self.ages.push_back(age);
        let best = self.ages.iter().copied().min().unwrap_or(age);
        if age - best > SPIKY {
            self.wary_until = self.step + WARY_STEPS;
        }
        let wary = self.step < self.wary_until;
        let floor = if wary { min.max(WARY_DELAY).min(max) } else { min };
        let worst_at = self.ages.iter().enumerate().max_by_key(|&(_, &a)| a).map_or(0, |(i, _)| i);
        let others = self.ages.iter().enumerate().filter(|&(i, _)| i.abs_diff(worst_at) > SPIKE);
        let covered = others.map(|(_, &a)| a).max().unwrap_or(best);
        let wanted = best as f64 + ((covered - best + SLACK) as f64).clamp(f64::from(floor), f64::from(max));
        // later snapshots count at once, the delay is given back slowly
        self.lag = if restart { wanted } else { wanted.max(self.lag - SHRINK) };
        self.lag = self.lag.clamp(best as f64 + f64::from(min), best as f64 + f64::from(max));
        self.delay = self.lag - best as f64;
        self.overdue = wary && age > covered;
        self.step as f64 - self.lag
    }
}

type Sample = BTreeMap<(u64, u32), Vec<u8>>;

#[derive(Default)]
pub(crate) struct Interpolation {
    samples: VecDeque<(u32, Sample)>,
    /// The tick being shown.
    play: Option<f64>,
    clock: Clock,
}

impl Interpolation {
    /// Keep the interpolated values of the mirror as they were at server tick `tick`.
    /// Components on the client's own `avatar` are included when interpolated and not predicted.
    pub fn push(&mut self, tick: u32, mirror: &Mirror, replication: &Replication, avatar: u64) {
        let mut sample = Sample::new();
        for (&id, components) in &mirror.entities {
            for (&schema, wire) in components {
                if replication.entry(schema).is_some_and(|e| e.mode.interpolated && !(id == avatar && e.mode.predicted)) {
                    sample.insert((id, schema), wire.clone());
                }
            }
        }
        if self.samples.len() == MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back((tick, sample));
    }

    /// The ticks playback is now behind the best the link does.
    pub fn delay(&self) -> f32 {
        self.clock.delay as f32
    }

    /// Advance one fixed step and write the blended values.
    pub fn step(
        &mut self,
        range: &RangeInclusive<u32>,
        world: &mut World,
        types: &TypeRegistry,
        replication: &Replication,
        mirror: &Mirror,
    ) {
        let Some(&(latest, _)) = self.samples.back() else { return };
        let target = self.clock.step(latest, range);
        let mut next = self.advance(target);
        if let Some(play) = self.play
            && self.clock.overdue
        {
            // what is left lasts longer at a crawl, which is seen less than a stop
            let left = f64::from(latest) - play;
            next = next.min(play + (left / self.clock.delay.max(1.0)).clamp(CRAWL, 1.0));
        }
        let play = next.min(f64::from(latest));
        self.play = Some(play);
        while self.samples.len() > 1 && f64::from(self.samples[1].0) <= play {
            self.samples.pop_front();
        }
        let (at, from) = &self.samples[0];
        let next = self.samples.get(1);
        for (&(id, schema), a) in from {
            let Some(entry) = replication.entry(schema) else { continue };
            let value = match next.and_then(|(to, s)| s.get(&(id, schema)).map(|b| (to, b))) {
                Some((&to, b)) => {
                    let span = f64::from(to) - f64::from(*at);
                    let t = if span > 0.0 { ((play - f64::from(*at)) / span).clamp(0.0, 1.0) } else { 1.0 };
                    let t = if t.is_finite() { t as f32 } else { 1.0 };
                    entry.interpolate(a, b, t)
                }
                None => a.clone(),
            };
            // gone from the newest state: nothing to move
            if mirror.entities.get(&id).is_some_and(|c| c.contains_key(&schema)) {
                mirror.write(world, types, replication, id, schema, &value);
            }
        }
    }

    /// One step of playback toward `target`: a little fast or slow, never backwards.
    fn advance(&self, target: f64) -> f64 {
        let Some(play) = self.play else { return target };
        let next = play + 1.0;
        let error = target - next;
        if error > JUMP { target } else { next + (error * 0.1).clamp(-MAX_WARP, MAX_WARP) }
    }
}
