//! The playfield, shared by the rules (what blocks a walker) and the look (what is drawn there).
//! Metres, +Y up, the ground at y = 0; "up the screen" is -Z.

use efeengine_core::prelude::*;

/// Half the playfield, along X and Z.
pub const HALF: Vec2 = Vec2::new(13.0, 9.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Crate,
    Rock,
    Tree,
}

/// Something that blocks walkers: a circle on the ground, `at` is (x, z).
#[derive(Clone, Copy, Debug)]
pub struct Obstacle {
    pub kind: Kind,
    pub at: Vec2,
    pub radius: f32,
}

const fn obstacle(kind: Kind, x: f32, z: f32, radius: f32) -> Obstacle {
    Obstacle { kind, at: Vec2::new(x, z), radius }
}

pub const OBSTACLES: [Obstacle; 9] = [
    obstacle(Kind::Crate, -4.0, -1.8, 0.6),
    obstacle(Kind::Crate, 9.5, 5.5, 0.6),
    obstacle(Kind::Crate, 3.2, 2.4, 0.6),
    obstacle(Kind::Rock, -9.5, 1.5, 0.9),
    obstacle(Kind::Rock, 4.5, -7.0, 0.8),
    obstacle(Kind::Rock, 10.5, -3.0, 0.7),
    obstacle(Kind::Tree, -10.5, -6.5, 0.45),
    obstacle(Kind::Tree, -5.5, 7.2, 0.45),
    obstacle(Kind::Tree, 0.8, -4.0, 0.45),
];
