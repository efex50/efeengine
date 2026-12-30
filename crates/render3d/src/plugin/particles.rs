//! `PostUpdate` system that advances [`ParticleEmitter`] pools.

use efeengine_core::glam::Mat4;
use efeengine_core::prelude::*;

use crate::contract::ParticleEmitter;
use crate::extract::{Pose, world};

/// Step every [`ParticleEmitter`] by `Time::delta` using its authoritative world transform (with
/// the same 3D-then-2D transform fallback as [`scene_extract`](crate::extract::scene_extract)).
///
/// Runs in `PostUpdate` at `order::TRANSFORM + 10`, after `propagate_transforms` so moved and
/// bone-socketed emitters spawn at their current-frame position with zero frame lag.
pub fn advance_particles(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta();
    for (emitter, pose) in &mut cx.world.query::<(&mut ParticleEmitter, Pose<'_>)>() {
        emitter.step(dt, Mat4::from(world(pose)));
    }
}
