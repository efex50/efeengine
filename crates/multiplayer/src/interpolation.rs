//! Remote entities are shown `delay` ticks in the past, between two received states.

use std::collections::{BTreeMap, VecDeque};

use efeengine_core::engine::types::TypeRegistry;
use efeengine_core::hecs::World;

use crate::replication::Replication;
use crate::replication::mirror::Mirror;

const MAX_SAMPLES: usize = 64;

type Sample = BTreeMap<(u64, u32), Vec<u8>>;

#[derive(Default)]
pub(crate) struct Interpolation {
    samples: VecDeque<(u32, Sample)>,
    /// The tick being shown.
    play: f64,
}

impl Interpolation {
    /// Keep the interpolated values of the mirror as they were at server tick `tick`.
    pub fn push(&mut self, tick: u32, mirror: &Mirror, replication: &Replication, avatar: u64) {
        let mut sample = Sample::new();
        for (&id, components) in mirror.entities.iter().filter(|&(&id, _)| id != avatar) {
            for (&schema, wire) in components {
                if replication.entry(schema).is_some_and(|e| e.mode.interpolated) {
                    sample.insert((id, schema), wire.clone());
                }
            }
        }
        if self.samples.is_empty() {
            self.play = f64::from(tick);
        }
        if self.samples.len() == MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back((tick, sample));
    }

    /// Advance one fixed step and write the blended values.
    pub fn step(&mut self, delay: u32, world: &mut World, types: &TypeRegistry, replication: &Replication, mirror: &Mirror) {
        let Some(&(latest, _)) = self.samples.back() else { return };
        let target = f64::from(latest) - f64::from(delay);
        self.play += 1.0;
        let error = target - self.play;
        // drift back to the target; jump when far off
        self.play += if error.abs() > f64::from(delay) * 2.0 + 4.0 { error } else { error * 0.1 };
        self.play = self.play.min(f64::from(latest));
        while self.samples.len() > 1 && f64::from(self.samples[1].0) <= self.play {
            self.samples.pop_front();
        }
        let (at, from) = &self.samples[0];
        let next = self.samples.get(1);
        for (&(id, schema), a) in from {
            let Some(entry) = replication.entry(schema) else { continue };
            let value = match next.and_then(|(to, s)| s.get(&(id, schema)).map(|b| (to, b))) {
                Some((&to, b)) => {
                    let span = f64::from(to) - f64::from(*at);
                    let t = if span > 0.0 { ((self.play - f64::from(*at)) / span).clamp(0.0, 1.0) } else { 1.0 };
                    entry.schema.lerp(a, b, t as f32)
                }
                None => a.clone(),
            };
            // gone from the newest state: nothing to move
            if mirror.entities.get(&id).is_some_and(|c| c.contains_key(&schema)) {
                mirror.write(world, types, replication, id, schema, &value);
            }
        }
    }
}
