//! Deterministic ~20 second autopilot script for captures and headless verification.
//!
//! Timeline:
//! - `0.0..2.0s`: pan slightly at spawn showing the whole arena.
//! - `2.0..4.5s`: shoot the first domino, then the box pyramid 3 times, and throw 3 balls at it.
//! - `4.5..7.5s`: walk forward into the trigger zone, lighting it up and incrementing entries.
//! - `7.5..11.2s`: walk to and climb the stairs up to the left platform.
//! - `11.2..13.5s`: shoot 3 times at what is left of the pyramid.
//! - `13.5..17.2s`: toggle collider wireframes ON while looking across the arena.
//! - `17.2..20.0s`: toggle wireframes OFF and look back across the changed playground.

use efeengine_core::math::{Vec2, Vec3, vec2, vec3};

use crate::level::{DOMINO_HALF, DOMINO_START_Z, DOMINO_X, PYRAMID_CENTER, STAIR_X, TRIGGER_CENTER};

/// Total autopilot loop length in seconds.
pub const DURATION: f32 = 20.0;

/// One frame's desired inputs produced by the autopilot.
#[derive(Clone, Copy, Debug, Default)]
pub struct BotInput {
    pub yaw: f32,
    pub pitch: f32,
    pub wish: Vec2,
    pub jump: bool,
    pub shoot: bool,
    pub throw_ball: bool,
    pub wireframe: bool,
}

/// Deterministic timeline controller driven solely by accumulated game time.
#[derive(Clone, Debug, Default)]
pub struct Autopilot {
    pub elapsed: f32,
    pub visited_trigger: bool,
    pub climbed_stairs: bool,
    pub enabled_wireframe: bool,
    pub shots_fired: u32,
    pub balls_thrown: u32,
    shot_stage: u32,
    throw_stage: u32,
}

impl Autopilot {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Compute `(yaw, pitch)` looking from `eye` toward `target`.
    fn aim_at(eye: Vec3, target: Vec3) -> (f32, f32) {
        let d = target - eye;
        let horiz = (d.x * d.x + d.z * d.z).sqrt().max(1e-4);
        let yaw = (-d.x).atan2(-d.z);
        let pitch = (d.y / horiz).atan().clamp(-1.3, 1.3);
        (yaw, pitch)
    }

    /// Advance the autopilot by `dt` seconds given the player's current capsule center.
    pub fn step(&mut self, dt: f32, player_pos: Vec3) -> BotInput {
        self.elapsed += dt;
        let t = self.elapsed;
        let eye = player_pos + vec3(0.0, 0.7, 0.0);
        let mut out = BotInput::default();

        if player_pos.distance(vec3(TRIGGER_CENTER.x, player_pos.y, TRIGGER_CENTER.z)) < 1.35 {
            self.visited_trigger = true;
        }
        if player_pos.y > 1.55 {
            self.climbed_stairs = true;
        }

        if t < 2.0 {
            let s = (t / 2.0 * std::f32::consts::PI).sin();
            out.yaw = s * 0.22;
            out.pitch = -0.14;
        } else if t < 4.5 {
            // The first domino (hit from the front, so the row falls), then three spots on the pyramid.
            let targets = [
                (2.4, vec3(DOMINO_X, DOMINO_HALF.y * 1.6, DOMINO_START_Z)),
                (3.1, PYRAMID_CENTER + vec3(0.0, 0.45, 0.0)),
                (3.4, PYRAMID_CENTER + vec3(-0.45, 1.2, 0.0)),
                (3.7, PYRAMID_CENTER + vec3(0.45, 1.2, 0.0)),
            ];
            let stage = self.shot_stage as usize;
            let (yaw, pitch) = Self::aim_at(eye, targets[stage.min(targets.len() - 1)].1);
            out.yaw = yaw;
            out.pitch = pitch;
            if targets.get(stage).is_some_and(|(at, _)| t >= *at) {
                self.shot_stage += 1;
                self.shots_fired += 1;
                out.shoot = true;
            }
            if self.throw_stage < 3 && t >= 3.8 + self.throw_stage as f32 * 0.2 {
                self.throw_stage += 1;
                self.balls_thrown += 1;
                out.throw_ball = true;
            }
        } else if t < 7.5 {
            // Walk straight into the trigger zone.
            let target = vec3(TRIGGER_CENTER.x, player_pos.y, TRIGGER_CENTER.z);
            let (yaw, _) = Self::aim_at(eye, target);
            out.yaw = yaw;
            out.pitch = -0.16;
            if player_pos.distance(target) > 0.35 {
                out.wish = vec2(0.0, 1.0);
            }
        } else if t < 11.2 {
            // Walk to the foot of the stairs (`x = STAIR_X, z = 5.2`) then straight up (`z = -0.6`).
            let waypoint = if player_pos.z > 4.6 && (player_pos.x - STAIR_X).abs() > 0.9 {
                vec3(STAIR_X, player_pos.y, 5.2)
            } else {
                vec3(STAIR_X, 1.8, -0.4)
            };
            if player_pos.z > 0.2 {
                let (yaw, _) = Self::aim_at(eye, waypoint);
                out.yaw = yaw;
                out.pitch = -0.18;
                out.wish = vec2(0.0, 1.0);
            } else {
                let (yaw, pitch) = Self::aim_at(eye, vec3(1.0, 0.7, 0.6));
                out.yaw = yaw;
                out.pitch = pitch;
            }
        } else if t < 13.5 {
            // From the elevated platform, shoot at what is left of the pyramid.
            let (yaw, pitch) = Self::aim_at(eye, PYRAMID_CENTER + vec3(0.0, 2.4, 0.0));
            out.yaw = yaw;
            out.pitch = pitch;
            if self.shot_stage < 7 && t >= 11.8 + self.shot_stage.saturating_sub(4) as f32 * 0.4 {
                self.shot_stage += 1;
                self.shots_fired += 1;
                out.shoot = true;
            }
        } else if t < 17.2 {
            // Turn collider wireframes ON while sweeping view over pyramid, seesaw, fountain, patrol bot & dominoes.
            out.wireframe = true;
            self.enabled_wireframe = true;
            let p = ((t - 13.5) / 3.7).clamp(0.0, 1.0);
            let look = vec3(-1.5 + p * 5.5, 0.6, 0.2 - p * 2.5);
            let (yaw, pitch) = Self::aim_at(eye, look);
            out.yaw = yaw;
            out.pitch = pitch;
        } else {
            // Turn wireframes OFF and frame the whole playground.
            let p = ((t - 17.2) / 2.8).clamp(0.0, 1.0);
            let look = vec3(1.5 - p * 3.0, 0.8, -1.0);
            let (yaw, pitch) = Self::aim_at(eye, look);
            out.yaw = yaw;
            out.pitch = pitch;
        }

        out
    }
}
