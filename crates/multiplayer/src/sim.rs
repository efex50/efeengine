//! The shared per-player simulation step. The server runs it for every client's avatar with
//! that client's input; the client runs the same function to predict and to replay.

use std::sync::Arc;

use efeengine_core::engine::resources::Resources;
use efeengine_core::hecs::{Entity, World};

pub struct SimStep<'a, I> {
    pub world: &'a mut World,
    pub resources: &'a mut Resources,
    /// The avatar this input belongs to.
    pub entity: Entity,
    pub input: &'a I,
    /// The fixed step in seconds.
    pub dt: f32,
    /// The simulation tick (the same number on server and client).
    pub tick: u32,
    /// `true` when the client re-runs a tick it already simulated after a correction.
    pub replay: bool,
}

impl<I> SimStep<'_, I> {
    /// Run a side effect (sound, particles, an event, a network send) only the first time this
    /// tick is simulated.
    pub fn effect(&mut self, f: impl FnOnce(&mut Resources)) {
        if !self.replay {
            f(self.resources);
        }
    }
}

pub(crate) type SimFn<I> = Arc<dyn Fn(&mut SimStep<'_, I>) + Send + Sync>;
