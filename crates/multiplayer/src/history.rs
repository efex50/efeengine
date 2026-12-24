//! The client's prediction history: for each simulated tick the input, the predicted
//! components of the avatar (wire form) and the predicted resources.

use std::any::Any;
use std::collections::VecDeque;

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
}

impl<I> History<I> {
    pub fn new() -> Self {
        Self { frames: VecDeque::with_capacity(HISTORY_TICKS) }
    }

    pub fn push(&mut self, tick: u32, input: I) {
        if self.frames.len() == HISTORY_TICKS {
            self.frames.pop_front();
        }
        self.frames.push_back(Frame { tick, input, state: Vec::new(), resources: Vec::new() });
    }

    pub fn position(&self, tick: u32) -> Option<usize> {
        self.frames.iter().position(|f| f.tick == tick)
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
        if let Some(value) = value {
            restore(resources, value.as_ref());
        }
    }
}
