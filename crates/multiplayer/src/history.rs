//! The client's prediction history: for each simulated tick the input, the predicted
//! components of the avatar (wire form) and the predicted resources.

use std::any::Any;
use std::collections::VecDeque;

use efe_net_protocol::{seq_diff, seq_newer};
use efeengine_core::engine::resources::Resources;
use efeengine_core::engine::types::{TypeRegistry, entity_from_bits};
use efeengine_core::hecs::{Entity, World};

use crate::replication::Replication;

pub(crate) const HISTORY_TICKS: usize = 128;

/// Predicted components of one entity: schema id and value, `None` if it lacks the component.
pub(crate) type State = Vec<(u32, Option<Vec<u8>>)>;

pub(crate) struct Frame<I> {
    pub tick: u32,
    pub input: I,
    pub state: State,
    pub resources: Vec<Option<Box<dyn Any + Send + Sync>>>,
}

pub(crate) struct History<I> {
    pub frames: VecDeque<Frame<I>>,
    /// The tick of the newest frame evicted because `frames` was full, or the frame immediately
    /// before the retained window after a hard reset due to missing history.
    evicted: Option<u32>,
}

impl<I> History<I> {
    pub fn new() -> Self {
        Self { frames: VecDeque::with_capacity(HISTORY_TICKS), evicted: None }
    }

    pub fn push(&mut self, tick: u32, input: I) {
        if self.frames.len() == HISTORY_TICKS
            && let Some(old) = self.frames.pop_front()
        {
            self.evicted = Some(old.tick);
        }
        self.frames.push_back(Frame { tick, input, state: Vec::new(), resources: Vec::new() });
    }

    /// Drop all frames and forget any earlier eviction marker (used after a clock reset).
    pub fn clear(&mut self) {
        self.frames.clear();
        self.evicted = None;
    }

    pub fn position(&self, tick: u32) -> Option<usize> {
        self.frames.iter().position(|f| f.tick == tick)
    }

    /// Whether `tick` was already evicted from retained history (or precedes a previous history
    /// gap reset), meaning replaying retained frames on top of `tick` would skip missing ticks.
    /// Startup ticks that the client never simulated are not treated as gaps.
    pub fn has_gap_before(&self, tick: u32) -> bool {
        self.evicted.is_some_and(|e| !seq_newer(tick, e))
    }

    /// Drop all frames after a missing-history hard reset while remembering that ticks before
    /// the discarded window are still missing until a clock reset calls [`clear`](Self::clear).
    pub fn reset_for_gap(&mut self) {
        if let Some(front) = self.frames.front() {
            let before = front.tick.wrapping_sub(1);
            self.evicted = Some(match self.evicted {
                Some(e) if seq_newer(e, before) => e,
                _ => before,
            });
        }
        self.frames.clear();
    }

    /// Drop frames at and after the first missing tick after `index`, using wrap-safe tick order.
    /// Returns `true` when a gap was found and trailing frames were dropped.
    pub fn truncate_at_gap(&mut self, index: usize) -> bool {
        let Some(mut prev) = self.frames.get(index).map(|f| f.tick) else { return false };
        for (offset, f) in self.frames.iter().skip(index + 1).enumerate() {
            if seq_diff(f.tick, prev) != 1 {
                self.frames.truncate(index + 1 + offset);
                return true;
            }
            prev = f.tick;
        }
        false
    }

    /// Drop frames strictly older than `tick`, using wrap-safe tick order.
    pub fn settle_before(&mut self, tick: u32) {
        while self.frames.front().is_some_and(|f| seq_newer(tick, f.tick)) {
            self.frames.pop_front();
        }
    }
}

/// The predicted components of `e`, encoded with `net_id` for entity references.
pub(crate) fn read_state(
    world: &World,
    types: &TypeRegistry,
    replication: &Replication,
    e: Entity,
    net_id: impl Fn(Entity) -> Option<u64>,
) -> State {
    replication
        .entries
        .iter()
        .filter(|entry| entry.mode.predicted)
        .map(|entry| {
            let value = types.get(entry.id).and_then(|ty| {
                let mut value = vec![0; entry.schema.size];
                ty.read(world, e, &mut value).ok()?;
                entry.schema.encode(&value, |bits| entity_from_bits(bits).and_then(&net_id).unwrap_or(0)).ok()
            });
            (entry.id, value)
        })
        .collect()
}

pub(crate) fn save_resources(replication: &Replication, resources: &Resources) -> Vec<Option<Box<dyn Any + Send + Sync>>> {
    replication.resources.iter().map(|(save, _)| save(resources)).collect()
}

pub(crate) fn restore_resources(replication: &Replication, resources: &mut Resources, saved: &[Option<Box<dyn Any + Send + Sync>>]) {
    for ((_, restore), value) in replication.resources.iter().zip(saved) {
        restore(resources, value.as_deref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NetInput;
    use crate::plugin::{Config, MultiplayerPlugin, NetAppExt};
    use crate::transport::simulated::{Conditions, SimNetwork};
    use efe_net_protocol::{Reader, WireError, Writer};
    use efeengine_core::engine::Engine;
    use efeengine_core::prelude::EngineConfig;

    #[derive(Clone, Default, PartialEq)]
    struct DummyInput;
    impl NetInput for DummyInput {
        fn encode(&self, _: &mut Writer) {}
        fn decode(_: &mut Reader<'_>) -> Result<Self, WireError> {
            Ok(Self)
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Buff(u32);

    fn history_with(ticks: &[u32], recorded: bool) -> History<u8> {
        let mut h = History::new();
        for &t in ticks {
            h.push(t, 0);
            if recorded && let Some(f) = h.frames.back_mut() {
                f.state.push((1, None));
            }
        }
        h
    }

    #[test]
    fn missing_and_evicted_history_uses_wrap_safe_order() {
        let mut h = history_with(&[], true);
        assert!(!h.has_gap_before(10));

        // Startup ticks before the client started predicting are not a history gap, even after
        // later ticks have recorded state.
        h = history_with(&[5, 6, 7], true);
        assert!(!h.has_gap_before(1));

        // Evicted history reports a gap for evicted ticks and clears on clock reset.
        h = History::new();
        let start = u32::MAX - 20;
        for i in 0..=(HISTORY_TICKS as u32 + 10) {
            let tick = start.wrapping_add(i);
            h.push(tick, 0);
            h.frames.back_mut().expect("pushed").state.push((1, None));
        }
        assert_eq!(h.frames.len(), HISTORY_TICKS);
        let oldest = h.frames.front().expect("oldest").tick;
        assert!(h.has_gap_before(oldest.wrapping_sub(1)));
        assert!(!h.has_gap_before(oldest));
        assert!(h.position(start).is_none());

        h.reset_for_gap();
        assert!(h.frames.is_empty());
        assert!(h.has_gap_before(oldest.wrapping_sub(1)));
        h.clear();
        assert!(!h.has_gap_before(oldest.wrapping_sub(1)));

        // Settle wraps cleanly across u32::MAX -> 0.
        let mut wrap = history_with(&[u32::MAX - 1, u32::MAX, 0, 1], true);
        wrap.settle_before(0);
        let remaining: Vec<u32> = wrap.frames.iter().map(|f| f.tick).collect();
        assert_eq!(remaining, vec![0, 1]);
    }

    #[test]
    fn truncate_at_gap_drops_disconnected_tail_across_wrap() {
        let mut contiguous = history_with(&[u32::MAX - 1, u32::MAX, 0, 1], true);
        assert!(!contiguous.truncate_at_gap(0));
        assert_eq!(contiguous.frames.len(), 4);

        let mut gapped = history_with(&[u32::MAX - 1, u32::MAX, 1, 2], true);
        assert!(gapped.truncate_at_gap(0));
        let kept: Vec<u32> = gapped.frames.iter().map(|f| f.tick).collect();
        assert_eq!(kept, vec![u32::MAX - 1, u32::MAX]);
    }

    #[test]
    fn restore_resources_removes_absent_resource_and_restores_present_one() {
        let net = SimNetwork::new(Conditions::default(), 1);
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
        engine.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), Config::default())).expect("plugin");
        engine.predict_resource::<Buff>().expect("predict_resource");

        let replication = engine.resources_mut().remove::<Replication>().expect("replication");
        let saved_absent = save_resources(&replication, engine.resources());
        assert_eq!(saved_absent.len(), 1);
        assert!(saved_absent[0].is_none());

        engine.insert_resource(Buff(7));
        let saved_present = save_resources(&replication, engine.resources());
        assert!(saved_present[0].is_some());

        // Restoring an absent snapshot removes the resource inserted afterward.
        restore_resources(&replication, engine.resources_mut(), &saved_absent);
        assert!(engine.resources().get::<Buff>().is_none());

        // Restoring a present snapshot brings the resource back.
        restore_resources(&replication, engine.resources_mut(), &saved_present);
        assert_eq!(engine.resources().get::<Buff>().as_deref(), Some(&Buff(7)));

        // An unrecorded empty save list leaves existing resources untouched.
        restore_resources(&replication, engine.resources_mut(), &[]);
        assert_eq!(engine.resources().get::<Buff>().as_deref(), Some(&Buff(7)));
    }
}
