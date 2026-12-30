//! Internal invariant tests, regression tests, and randomized differential fuzzing comparing a
//! long-lived `Physics2D` against a fresh `Physics2D` synced once from the same `World`.

mod fuzz;
mod regressions;

use efeengine_core::prelude::*;

use crate::world::Physics2D;

pub(super) const DT: f64 = 1.0 / 60.0;

pub(super) fn body_world_pos(e: &Engine, entity: Entity) -> Vec2 {
    let p = e.resources().get::<Physics2D>().unwrap();
    let r = p.bodies().get(p.body_handle(entity).unwrap()).unwrap().translation();
    vec2(r.x, r.y)
}
