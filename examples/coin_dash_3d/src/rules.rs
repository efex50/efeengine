//! The game itself, without the engine: walking, coins, patrols, hits and rounds.

use efeengine_core::prelude::*;

use crate::level::{HALF, OBSTACLES};
use crate::walk::{ease, slide, turn, yaw_of};

pub const START: Vec2 = Vec2::ZERO;
pub const PLAYER_SPEED: f32 = 4.6;
pub const PLAYER_RADIUS: f32 = 0.4;
pub const ENEMY_RADIUS: f32 = 0.45;
pub const COIN_RADIUS: f32 = 0.35;
/// Seconds without harm after a hit, and at the start.
pub const IMMUNITY: f32 = 1.0;
/// Per second: how quickly the velocity and the facing follow the wish.
const ACCELERATION: f32 = 14.0;
const TURNING: f32 = 14.0;
const PATROL_ACCELERATION: f32 = 8.0;
const PATROL_TURNING: f32 = 7.0;
/// Longer frames are cut into steps of at most this, so that the frame rate changes nothing.
const STEP: f32 = 1.0 / 120.0;
/// A longer hitch than this is game time lost.
const MAX_FRAME: f32 = 0.1;

#[derive(Clone, Copy, Debug)]
pub struct Walker {
    pub pos: Vec2,
    pub vel: Vec2,
    pub yaw: f32,
}

/// Walks to and fro on a straight lane: `origin + axis * along`, `along` in `-range..=range`.
#[derive(Clone, Copy, Debug)]
pub struct Lane {
    pub origin: Vec2,
    pub axis: Vec2,
    pub range: f32,
    pub speed: f32,
}

pub const LANES: [Lane; 3] = [
    Lane { origin: Vec2::new(-1.0, 4.8), axis: Vec2::X, range: 7.0, speed: 2.2 },
    Lane { origin: Vec2::new(-2.5, -5.6), axis: Vec2::X, range: 5.0, speed: 3.0 },
    Lane { origin: Vec2::new(7.0, 0.0), axis: Vec2::Y, range: 5.0, speed: 2.6 },
];

#[derive(Clone, Copy, Debug)]
pub struct Enemy {
    pub lane: Lane,
    pub along: f32,
    /// Signed speed along the axis.
    pub speed: f32,
    dir: f32,
    pub yaw: f32,
}

impl Enemy {
    fn new(lane: Lane) -> Self {
        Self { lane, along: 0.0, speed: lane.speed, dir: 1.0, yaw: yaw_of(lane.axis) }
    }

    pub fn pos(&self) -> Vec2 {
        self.lane.origin + self.lane.axis * self.along
    }

    fn step(&mut self, dt: f32) {
        // brake early enough to stay on the lane
        if self.along * self.dir >= self.lane.range - self.lane.speed / PATROL_ACCELERATION {
            self.dir = -self.dir;
        }
        self.speed += (self.dir * self.lane.speed - self.speed) * ease(PATROL_ACCELERATION, dt);
        self.along = (self.along + self.speed * dt).clamp(-self.lane.range, self.lane.range);
        self.yaw = turn(self.yaw, yaw_of(self.lane.axis * self.dir), PATROL_TURNING, dt);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Coin {
    /// Unique for the whole game, so that a view can follow it.
    pub id: u32,
    pub pos: Vec2,
    /// `0..1`, desynchronises spinning and bobbing.
    pub phase: f32,
}

/// What happened in a step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Coin { at: Vec2, score: u32 },
    Hit { at: Vec2 },
    Round(u32),
}

/// Coins in a round: 5, then 3 more each round, at most 30.
pub fn coins_in_round(round: u32) -> u32 {
    (5 + 3 * (round - 1)).min(30)
}

#[derive(Clone, Debug)]
pub struct Sim {
    pub player: Walker,
    pub enemies: [Enemy; 3],
    pub coins: Vec<Coin>,
    pub score: u32,
    pub round: u32,
    /// Seconds of immunity left.
    pub immune: f32,
    next_coin: u32,
    rng: u32,
}

impl Sim {
    pub fn new(seed: u32) -> Self {
        let mut sim = Self {
            player: Walker { pos: START, vel: Vec2::ZERO, yaw: 0.0 },
            enemies: LANES.map(Enemy::new),
            coins: Vec::new(),
            score: 0,
            round: 1,
            immune: IMMUNITY,
            next_coin: 0,
            rng: seed.max(1),
        };
        sim.spawn_coins();
        sim
    }

    /// A pseudo-random number in `0.0..1.0` (xorshift).
    fn random(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng >> 8) as f32 / (1u32 << 24) as f32
    }

    fn coin_spot(&mut self) -> Vec2 {
        let span = HALF - Vec2::splat(0.9);
        let mut last = START;
        for attempt in 0..2000 {
            let p = Vec2::new(self.random() * 2.0 - 1.0, self.random() * 2.0 - 1.0) * span;
            if OBSTACLES.iter().any(|o| p.distance(o.at) < o.radius + COIN_RADIUS + 0.4) {
                continue;
            }
            last = p;
            // the spacing gives way when the field is crowded
            let spacing = if attempt < 1000 { 1.3 } else { 0.75 };
            if p.distance(self.player.pos) > 2.5 && self.coins.iter().all(|c| c.pos.distance(p) > spacing) {
                break;
            }
        }
        last
    }

    fn spawn_coins(&mut self) {
        for _ in 0..coins_in_round(self.round) {
            let pos = self.coin_spot();
            let phase = self.random();
            self.coins.push(Coin { id: self.next_coin, pos, phase });
            self.next_coin += 1;
        }
    }

    /// Advance by `dt` seconds; `wish` is where the player wants to go, its length (at most 1)
    /// the share of full speed.
    pub fn step(&mut self, dt: f32, wish: Vec2, events: &mut Vec<Event>) {
        if dt.is_nan() || dt <= 0.0 {
            return;
        }
        let dt = dt.min(MAX_FRAME);
        let steps = (dt / STEP - 1e-3).ceil().max(1.0);
        let h = dt / steps;
        let wish = if wish.is_finite() { wish.clamp_length_max(1.0) } else { Vec2::ZERO };
        for _ in 0..steps as u32 {
            self.substep(h, wish, events);
        }
    }

    fn substep(&mut self, dt: f32, wish: Vec2, events: &mut Vec<Event>) {
        let p = &mut self.player;
        p.vel += (wish * PLAYER_SPEED - p.vel) * ease(ACCELERATION, dt);
        if wish.length_squared() > 1e-4 {
            p.yaw = turn(p.yaw, yaw_of(wish), TURNING, dt);
        }
        let to = slide(p.pos, p.vel * dt, PLAYER_RADIUS);
        // what was blocked does not build up
        p.vel = (to - p.pos) / dt;
        p.pos = to;
        for enemy in &mut self.enemies {
            enemy.step(dt);
        }
        self.immune = (self.immune - dt).max(0.0);
        self.take_coins(events);
        self.check_hit(events);
    }

    fn take_coins(&mut self, events: &mut Vec<Event>) {
        let at = self.player.pos;
        let mut i = 0;
        while i < self.coins.len() {
            if self.coins[i].pos.distance(at) < PLAYER_RADIUS + COIN_RADIUS {
                let coin = self.coins.remove(i);
                self.score += 1;
                events.push(Event::Coin { at: coin.pos, score: self.score });
            } else {
                i += 1;
            }
        }
        if self.coins.is_empty() {
            self.round += 1;
            events.push(Event::Round(self.round));
            self.spawn_coins();
        }
    }

    fn check_hit(&mut self, events: &mut Vec<Event>) {
        let at = self.player.pos;
        if self.immune > 0.0 || !self.enemies.iter().any(|e| e.pos().distance(at) < PLAYER_RADIUS + ENEMY_RADIUS) {
            return;
        }
        self.score = 0;
        self.immune = IMMUNITY;
        self.player.pos = START;
        self.player.vel = Vec2::ZERO;
        events.push(Event::Hit { at });
    }
}
