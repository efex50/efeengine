//! `PostUpdate` system that advances [`ParticleEmitter`] pools.

use efeengine_core::glam::Mat4;
use efeengine_core::prelude::*;

use crate::contract::ParticleEmitter;

/// Step every [`ParticleEmitter`] by `Time::delta` using its authoritative world transform.
///
/// Runs in `PostUpdate` at `order::TRANSFORM + 10`, after `propagate_transforms` so moved and
/// bone-socketed emitters spawn at their current-frame position with zero frame lag.
pub fn advance_particles(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta();
    for (emitter, global, local) in &mut cx.world.query::<(&mut ParticleEmitter, Option<&GlobalTransform3D>, Option<&Transform3D>)>() {
        let world = global.map(|g| Mat4::from(g.affine())).or_else(|| local.map(|t| Mat4::from(t.affine()))).unwrap_or(Mat4::IDENTITY);
        emitter.step(dt, world);
    }
}
