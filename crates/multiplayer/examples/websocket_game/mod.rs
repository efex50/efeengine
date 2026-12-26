//! The game of the browser test, shared by both sides. The server places two entities next to
//! the avatar: a mirror at `y = -100` whose x is the avatar's x as the server has it, and a
//! spinner at `y = 100` that keeps moving.

use efeengine_core::engine::Engine;
use efeengine_core::prelude::*;
use efeengine_multiplayer::*;

pub const DT: f64 = 1.0 / 60.0;
pub const SPEED: f32 = 120.0;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Move(pub Vec2);

impl NetInput for Move {
    fn encode(&self, w: &mut Writer) {
        w.f32(self.0.x);
        w.f32(self.0.y);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self(vec2(r.f32()?, r.f32()?)))
    }
}

fn movement(step: &mut SimStep<'_, Move>) {
    if let Ok(mut t) = step.world.get::<&mut Transform>(step.entity) {
        t.position += step.input.0.clamp_length_max(1.0) * SPEED * step.dt;
    }
}

pub fn engine() -> Engine {
    Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).expect("headless engine")
}

/// Register what both sides share, after `add_plugin`.
pub fn register(engine: &mut Engine) {
    engine.replicate::<Transform>(Replicate::PREDICTED.interpolated()).expect("replicate");
    engine.set_simulation::<Move>(movement).expect("simulation");
}
