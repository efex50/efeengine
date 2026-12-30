//! Single source of truth for arena layout, dimensions, and collider/mesh specs.

use efeengine_core::math::{Vec3, vec3};

pub const ARENA_HALF: f32 = 14.0;
pub const FLOOR_THICKNESS: f32 = 1.0;
pub const WALL_HEIGHT: f32 = 1.25;
pub const WALL_THICKNESS: f32 = 0.6;

/// Player capsule dimensions (total height 1.8 m, radius 0.35 m).
pub const PLAYER_HEIGHT: f32 = 1.8;
pub const PLAYER_RADIUS: f32 = 0.35;
pub const PLAYER_HALF_HEIGHT: f32 = PLAYER_HEIGHT * 0.5 - PLAYER_RADIUS;
pub const PLAYER_EYE_OFFSET: f32 = 0.7;
pub const PLAYER_START: Vec3 = vec3(0.0, PLAYER_HEIGHT * 0.5 + 0.02, 9.6);
pub const PLAYER_START_YAW: f32 = 0.0;
pub const PLAYER_START_PITCH: f32 = -0.10;

/// Center stacked pyramid of dynamic boxes (5-4-3-2-1 = 15 boxes).
pub const PYRAMID_CENTER: Vec3 = vec3(0.0, 0.0, 0.6);
pub const BOX_HALF: f32 = 0.4;
pub const BOX_GAP: f32 = 0.01;
pub const PYRAMID_ROWS: usize = 5;

/// Dynamic spheres resting in front-right of the pyramid.
pub const BALL_RADIUS: f32 = 0.36;
pub const BALL_POSITIONS: [Vec3; 4] =
    [vec3(2.2, BALL_RADIUS, 3.6), vec3(3.1, BALL_RADIUS, 4.1), vec3(1.5, BALL_RADIUS, 4.4), vec3(2.8, BALL_RADIUS, 2.8)];

/// Climbable stairs + parallel ramp leading up to a shared platform on the left.
pub const STAIR_COUNT: usize = 6;
pub const STAIR_X: f32 = -5.6;
pub const STAIR_WIDTH: f32 = 2.0;
pub const STAIR_STEP_HEIGHT: f32 = 0.22;
pub const STAIR_STEP_DEPTH: f32 = 0.6;
pub const STAIR_START_Z: f32 = 4.2;
pub const PLATFORM_HEIGHT: f32 = STAIR_COUNT as f32 * STAIR_STEP_HEIGHT;
pub const PLATFORM_CENTER: Vec3 = vec3(-6.8, PLATFORM_HEIGHT * 0.5, -0.6);
pub const PLATFORM_HALF: Vec3 = vec3(2.2, PLATFORM_HEIGHT * 0.5, 1.2);

/// Ramp runs parallel to the stairs on their left edge (`x = -8.0`), from `z = 4.2` up to `z = 0.6`.
pub const RAMP_X: f32 = -8.0;
pub const RAMP_WIDTH: f32 = 2.0;
pub const RAMP_Z_START: f32 = 4.2;
pub const RAMP_Z_END: f32 = 0.6;

/// Exact 6 vertices of the ramp triangular prism (local to `(RAMP_X, 0.0, 0.0)`).
pub fn ramp_vertices() -> [Vec3; 6] {
    let hw = RAMP_WIDTH * 0.5;
    let h = PLATFORM_HEIGHT;
    [
        vec3(-hw, 0.0, RAMP_Z_START),
        vec3(hw, 0.0, RAMP_Z_START),
        vec3(-hw, 0.0, RAMP_Z_END),
        vec3(hw, 0.0, RAMP_Z_END),
        vec3(-hw, h, RAMP_Z_END),
        vec3(hw, h, RAMP_Z_END),
    ]
}

/// Right-hand domino row (8 slim dynamic boxes spaced so each knocks over the next).
pub const DOMINO_COUNT: usize = 8;
pub const DOMINO_X: f32 = 4.2;
pub const DOMINO_HALF: Vec3 = vec3(0.4, 0.82, 0.09);
pub const DOMINO_START_Z: f32 = 3.2;
pub const DOMINO_SPACING: f32 = 0.92;

/// Center-back seesaw with a revolute joint along world Z.
pub const SEESAW_CENTER: Vec3 = vec3(0.0, 0.0, -4.8);
pub const SEESAW_FULCRUM_HALF: Vec3 = vec3(0.35, 0.36, 0.55);
pub const SEESAW_PLANK_HALF: Vec3 = vec3(2.4, 0.1, 0.55);
pub const SEESAW_PIVOT_Y: f32 = 0.84;

/// Trigger zone positioned clearly in front-left along the path toward the stairs.
pub const TRIGGER_CENTER: Vec3 = vec3(-2.8, 1.0, 5.2);
pub const TRIGGER_HALF: Vec3 = vec3(1.25, 1.0, 1.25);

/// Back-left fountain spout where the Büke script drops balls.
pub const FOUNTAIN_BASE: Vec3 = vec3(-6.2, 0.0, -5.8);
pub const FOUNTAIN_SPAWN: Vec3 = vec3(-6.2, 2.9, -5.8);
pub const FOUNTAIN_BALL_RADIUS: f32 = 0.28;

/// Cap on player-thrown balls (older ones despawn).
pub const MAX_THROWN_BALLS: usize = 16;
pub const THROW_BALL_RADIUS: f32 = 0.3;

/// Expected pyramid box center positions (used by setup and tests).
pub fn pyramid_positions() -> Vec<Vec3> {
    let step = BOX_HALF * 2.0 + BOX_GAP;
    let mut out = Vec::new();
    for row in 0..PYRAMID_ROWS {
        let count = PYRAMID_ROWS - row;
        let y = BOX_HALF + row as f32 * (BOX_HALF * 2.0);
        let start_x = PYRAMID_CENTER.x - (count as f32 - 1.0) * 0.5 * step;
        for col in 0..count {
            out.push(vec3(start_x + col as f32 * step, y, PYRAMID_CENTER.z));
        }
    }
    out
}

/// Expected domino center positions.
pub fn domino_positions() -> Vec<Vec3> {
    (0..DOMINO_COUNT).map(|i| vec3(DOMINO_X, DOMINO_HALF.y, DOMINO_START_Z - i as f32 * DOMINO_SPACING)).collect()
}

/// Static stair step `(center, half_extents)` pairs.
pub fn stair_steps() -> Vec<(Vec3, Vec3)> {
    (0..STAIR_COUNT)
        .map(|i| {
            let top = (i + 1) as f32 * STAIR_STEP_HEIGHT;
            let hy = top * 0.5;
            let z = STAIR_START_Z - (i as f32 + 0.5) * STAIR_STEP_DEPTH;
            (vec3(STAIR_X, hy, z), vec3(STAIR_WIDTH * 0.5, hy, STAIR_STEP_DEPTH * 0.5))
        })
        .collect()
}

/// Perimeter wall `(center, half_extents)` pairs.
pub fn wall_specs() -> [(Vec3, Vec3); 4] {
    let h = WALL_HEIGHT * 0.5;
    let t = WALL_THICKNESS * 0.5;
    let a = ARENA_HALF;
    [
        (vec3(0.0, h, -a - t), vec3(a + WALL_THICKNESS, h, t)),
        (vec3(0.0, h, a + t), vec3(a + WALL_THICKNESS, h, t)),
        (vec3(-a - t, h, 0.0), vec3(t, h, a)),
        (vec3(a + t, h, 0.0), vec3(t, h, a)),
    ]
}
