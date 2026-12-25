//! Walking on the ground plane: circles sliding along obstacles and the border.
//! A `Vec2` is (x, z) in metres.

use efeengine_core::prelude::*;

use crate::level::{HALF, OBSTACLES};

/// Move a circle by `delta`, pushed out of every obstacle (so it slides round them) and kept
/// inside the border.
pub fn slide(pos: Vec2, delta: Vec2, radius: f32) -> Vec2 {
    let limit = HALF - Vec2::splat(radius);
    let mut p = (pos + delta).clamp(-limit, limit);
    // A push out of one circle may end in the border or another circle.
    for _ in 0..4 {
        for o in &OBSTACLES {
            let away = p - o.at;
            let reach = o.radius + radius;
            let d = away.length();
            if d < reach {
                p = o.at + if d > 1e-5 { away / d } else { Vec2::X } * reach;
            }
        }
        p = p.clamp(-limit, limit);
    }
    p
}

/// The share of the way to a target covered in `dt` seconds at `rate` per second.
pub fn ease(rate: f32, dt: f32) -> f32 {
    1.0 - (-rate * dt).exp()
}

/// The yaw about +Y that turns a model facing +Z toward `dir`.
pub fn yaw_of(dir: Vec2) -> f32 {
    dir.x.atan2(dir.y)
}

/// Turn `yaw` toward `target` the short way round.
pub fn turn(yaw: f32, target: f32, rate: f32, dt: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let diff = (target - yaw + PI).rem_euclid(TAU) - PI;
    yaw + diff * ease(rate, dt)
}
