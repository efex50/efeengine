//! Internal invariant tests, regression tests, and randomized differential fuzzing comparing a
//! long-lived `Physics3D` against a fresh `Physics3D` synced once from the same `World`.

mod fuzz;
mod joints_fuzz;
mod regressions;

use efeengine_core::prelude::*;

use crate::world::Physics3D;

pub(super) const DT: f64 = 1.0 / 60.0;

pub(super) fn body_world_pos(e: &Engine, entity: Entity) -> Vec3 {
    let p = e.resources().get::<Physics3D>().unwrap();
    let r = p.bodies().get(p.body_handle(entity).unwrap()).unwrap().translation();
    vec3(r.x, r.y, r.z)
}
