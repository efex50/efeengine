//! Interconnected Metroidvania tilemap, zones, spawn markers, and AABB tile collision helpers.
//!
//! World coordinate system:
//! - Tile `(tx, ty)` has bottom-left at `(tx * TILE, ty * TILE)` and center at
//!   `((tx + 0.5) * TILE, (ty + 0.5) * TILE)`.
//! - `ty = 0` is the bottom bedrock row; `ty = MAP_H - 1` is the ceiling.

use efeengine_core::prelude::Vec2;

pub const TILE: f32 = 16.0;
pub const MAP_W: usize = 84;
pub const MAP_H: usize = 30;

/// What kind of enemy spawns at a map marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnemyKind {
    /// Ground melee ruin skeleton warrior (patrols ledges, chases player).
    Stalker,
    /// Flying arcane wisp (hovers, fires dark energy orbs).
    Wisp,
}

#[derive(Clone, Copy, Debug)]
pub struct EnemySpawn {
    pub kind: EnemyKind,
    pub pos: Vec2,
}

/// Decoded level data: solid tile grid + entity spawn positions.
#[derive(Clone)]
pub struct LevelMap {
    /// Row-major (`ty * MAP_W + tx`), `true` = solid stone block.
    pub solid: Vec<bool>,
    pub player_spawn: Vec2,
    pub merchant_pos: Vec2,
    pub relic_pos: Vec2,
    pub enemies: Vec<EnemySpawn>,
}

/// ASCII Metroidvania castle layout (top row = `ty = MAP_H - 1`, bottom row = `ty = 0`).
///
/// Legend:
/// - `#` solid dungeon stone block
/// - `P` player starting position (Sanctuary)
/// - `M` merchant shopkeeper (Sanctuary)
/// - `S` Ruin Stalker (melee enemy)
/// - `W` Void Wisp (flying ranged enemy)
/// - `R` Ancient Relic Crown (high secret chamber — requires Wind Boots Double Jump!)
///
/// Zones (interconnected loop):
/// - Bottom-Left (`x 1..20, y 1..12`): Sanctuary Hub (Merchant + safe starting room)
/// - Bottom-Center (`x 20..56, y 1..12`): Mossy Crypt (Stalkers + first Wisp)
/// - Right (`x 56..82, y 1..22`): East Ascent Shaft (vertical platforming + combat)
/// - Upper-Center (`x 22..60, y 15..27`): Moonlit Gallery (bridges + shortcut drop to Sanctuary)
/// - Top-Left (`x 1..21, y 19..28`): Crown Vault (5-tile high entrance -> needs Double Jump!)
#[rustfmt::skip]
const LAYOUT: [&str; MAP_H] = [
    "####################################################################################", // 29 ceiling
    "#..................................................................................#", // 28
    "#..................................................................................#", // 27
    "#...R...............W..............................................................#", // 26
    "#..#####...........................................................................#", // 25
    "#...............S..................W.....................W.........................#", // 24
    "#............#######...............................................................#", // 23
    "#.......####.......................S.......................................S.......#", // 22
    "#...............................########...........#####................#######....#", // 21
    "#######################....####.................W..............#####...............#", // 20  Vault floor; 5-tile gap up from y=16!
    "#........................................................................#####.....#", // 19
    "#..................................................................................#", // 18
    "#............................S................S......................W.............#", // 17
    "#..........................#######.........########...........#####................#", // 16
    "#....................#####...............................................#####.....#", // 15
    "#................###...............................................................#", // 14
    "#####..........###............................................#####................#", // 13  Shortcut drop shaft x=19..24!
    "#........................................................................#####.....#", // 12
    "#..................#########.......................................................#", // 11
    "#...........................................W......................S...............#", // 10
    "#..............................................................##########..........#", // 9
    "#.....................................#####........................................#", // 8
    "#...........................S..............................................#####...#", // 7
    "#.........................######....................#####..........................#", // 6
    "#........................................S.......................W.................#", // 5
    "#.....................#####...........#######......................................#", // 4
    "#....................................................S...................S.........#", // 3
    "#....P.......M.............S........................#####..............#####.......#", // 2
    "######################...#####....#####.......####.........####...####.............#", // 1
    "####################################################################################", // 0 bedrock
];

impl LevelMap {
    pub fn build() -> Self {
        let mut solid = vec![false; MAP_W * MAP_H];
        let mut player_spawn = tile_center(5, 3);
        let mut merchant_pos = tile_center(13, 3);
        let mut relic_pos = tile_center(4, 26);
        let mut enemies = Vec::new();

        for (row_idx, row) in LAYOUT.iter().enumerate() {
            let ty = MAP_H - 1 - row_idx;
            let bytes = row.as_bytes();
            assert_eq!(bytes.len(), MAP_W, "row {row_idx} width mismatch");
            for (tx, &b) in bytes.iter().enumerate() {
                match b {
                    b'#' => solid[ty * MAP_W + tx] = true,
                    b'P' => player_spawn = tile_center(tx, ty),
                    b'M' => merchant_pos = tile_center(tx, ty),
                    b'R' => relic_pos = tile_center(tx, ty),
                    b'S' => enemies.push(EnemySpawn { kind: EnemyKind::Stalker, pos: tile_center(tx, ty) }),
                    b'W' => enemies.push(EnemySpawn { kind: EnemyKind::Wisp, pos: tile_center(tx, ty) }),
                    b'.' => {}
                    other => panic!("unknown map tile '{}' at ({tx}, {ty})", other as char),
                }
            }
        }

        Self { solid, player_spawn, merchant_pos, relic_pos, enemies }
    }

    pub fn world_size(&self) -> Vec2 {
        Vec2::new(MAP_W as f32 * TILE, MAP_H as f32 * TILE)
    }

    pub fn is_solid(&self, tx: i32, ty: i32) -> bool {
        if tx < 0 || ty < 0 || tx >= MAP_W as i32 || ty >= MAP_H as i32 {
            return true;
        }
        self.solid[ty as usize * MAP_W + tx as usize]
    }

    pub fn is_solid_at(&self, pos: Vec2) -> bool {
        let tx = (pos.x / TILE).floor() as i32;
        let ty = (pos.y / TILE).floor() as i32;
        self.is_solid(tx, ty)
    }

    /// Friendly zone name for the HUD based on player world coordinates.
    pub fn zone_name(&self, pos: Vec2) -> &'static str {
        let tx = (pos.x / TILE) as i32;
        let ty = (pos.y / TILE) as i32;
        if tx <= 22 && ty >= 20 {
            "Crown Vault"
        } else if tx <= 21 && ty <= 13 {
            "Sanctuary"
        } else if tx >= 58 {
            "East Ascent"
        } else if ty >= 14 {
            "Moonlit Gallery"
        } else {
            "Mossy Crypt"
        }
    }

    /// Move an axis-aligned box `(pos, half)` by `vel * dt`, resolving tile collisions on X then Y.
    /// Returns `(new_pos, new_vel, on_ground, hit_wall)`.
    pub fn move_and_collide(&self, mut pos: Vec2, mut vel: Vec2, half: Vec2, dt: f32) -> (Vec2, Vec2, bool, bool) {
        let eps = 0.05;
        let mut hit_wall = false;
        let mut on_ground = false;

        // Horizontal sweep
        pos.x += vel.x * dt;
        let min_ty = ((pos.y - half.y + eps) / TILE).floor() as i32;
        let max_ty = ((pos.y + half.y - eps) / TILE).floor() as i32;
        if vel.x > 0.0 {
            let right_tx = ((pos.x + half.x) / TILE).floor() as i32;
            for ty in min_ty..=max_ty {
                if self.is_solid(right_tx, ty) {
                    pos.x = right_tx as f32 * TILE - half.x - eps;
                    vel.x = 0.0;
                    hit_wall = true;
                    break;
                }
            }
        } else if vel.x < 0.0 {
            let left_tx = ((pos.x - half.x) / TILE).floor() as i32;
            for ty in min_ty..=max_ty {
                if self.is_solid(left_tx, ty) {
                    pos.x = (left_tx + 1) as f32 * TILE + half.x + eps;
                    vel.x = 0.0;
                    hit_wall = true;
                    break;
                }
            }
        }

        // Vertical sweep
        pos.y += vel.y * dt;
        let min_tx = ((pos.x - half.x + eps) / TILE).floor() as i32;
        let max_tx = ((pos.x + half.x - eps) / TILE).floor() as i32;
        if vel.y > 0.0 {
            let top_ty = ((pos.y + half.y) / TILE).floor() as i32;
            for tx in min_tx..=max_tx {
                if self.is_solid(tx, top_ty) {
                    pos.y = top_ty as f32 * TILE - half.y - eps;
                    vel.y = 0.0;
                    break;
                }
            }
        } else if vel.y <= 0.0 {
            let bot_ty = ((pos.y - half.y) / TILE).floor() as i32;
            for tx in min_tx..=max_tx {
                if self.is_solid(tx, bot_ty) {
                    pos.y = (bot_ty + 1) as f32 * TILE + half.y + eps;
                    vel.y = 0.0;
                    on_ground = true;
                    break;
                }
            }
        }

        // Also check slight ground contact when vel.y == 0
        if !on_ground && vel.y <= 0.0 {
            let foot_ty = ((pos.y - half.y - 0.5) / TILE).floor() as i32;
            for tx in min_tx..=max_tx {
                if self.is_solid(tx, foot_ty) {
                    on_ground = true;
                    break;
                }
            }
        }

        (pos, vel, on_ground, hit_wall)
    }

    /// Check whether a ground enemy standing at `pos` has solid floor ahead in `dir` (+1/-1).
    pub fn has_floor_ahead(&self, pos: Vec2, half: Vec2, dir: f32) -> bool {
        let probe_x = pos.x + dir * (half.x + 4.0);
        let probe_y = pos.y - half.y - 3.0;
        self.is_solid_at(Vec2::new(probe_x, probe_y))
    }
}

pub fn tile_center(tx: usize, ty: usize) -> Vec2 {
    Vec2::new((tx as f32 + 0.5) * TILE, (ty as f32 + 0.5) * TILE)
}
