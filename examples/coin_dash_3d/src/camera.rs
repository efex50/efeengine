//! The camera: up and behind the player, eased, and farther off in a narrow window.

use efeengine_core::glam::Quat;
use efeengine_core::prelude::*;

use crate::level::HALF;
use crate::walk::ease;

pub const HEIGHT: f32 = 11.0;
pub const BACK: f32 = 9.0;
pub const FOV: f32 = std::f32::consts::FRAC_PI_4;
/// Metres of ground that must fit across the window.
pub const MIN_WIDTH: f32 = 9.0;
const FOLLOW: f32 = 6.0;
/// How far past the border the view may show.
const MARGIN: f32 = 2.5;

/// The distance to the looked-at point, as a multiple of the landscape one.
pub fn zoom_out(aspect: f32) -> f32 {
    let across = 2.0 * HEIGHT.hypot(BACK) * (FOV / 2.0).tan() * aspect.max(0.05);
    (MIN_WIDTH / across).max(1.0)
}

/// The ground point to look at with the player at `player`: the player, held back near borders.
pub fn target_for(player: Vec2, aspect: f32) -> Vec2 {
    let half_width = zoom_out(aspect) * HEIGHT.hypot(BACK) * (FOV / 2.0).tan() * aspect;
    let limit = Vec2::new((HALF.x + MARGIN - half_width).max(0.0), HALF.y - 3.0);
    player.clamp(-limit, limit)
}

pub fn follow(current: Vec2, wanted: Vec2, dt: f32) -> Vec2 {
    current + (wanted - current) * ease(FOLLOW, dt)
}

/// Where the camera is for a target, and how it is turned.
pub fn pose(target: Vec2, aspect: f32) -> (Vec3, Quat) {
    let back = vec3(0.0, HEIGHT, BACK) * zoom_out(aspect);
    (vec3(target.x, 0.0, target.y) + back, Quat::from_rotation_x(-(HEIGHT / BACK).atan()))
}

/// Where `point` shows in a window of `size`, in pixels from the top left; `None` behind the camera.
pub fn project(point: Vec3, eye: Vec3, rotation: Quat, size: Vec2) -> Option<Vec2> {
    let v = rotation.inverse() * (point - eye);
    let depth = -v.z;
    if depth <= 0.01 || size.y <= 0.0 {
        return None;
    }
    let scale = size.y / 2.0 / (FOV / 2.0).tan() / depth;
    Some(size / 2.0 + Vec2::new(v.x, -v.y) * scale)
}
