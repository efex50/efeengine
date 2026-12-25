//! The autoplay bot: a breadth-first search over a coarse grid to the nearest coin, going round
//! the obstacles and, where it can, the enemies.

use std::collections::VecDeque;

use efeengine_core::prelude::*;

use crate::level::{HALF, OBSTACLES};
use crate::rules::{PLAYER_RADIUS, Sim};

const CELL: f32 = 0.5;
const WIDTH: i32 = (2.0 * HALF.x / CELL) as i32;
const HEIGHT: i32 = (2.0 * HALF.y / CELL) as i32;
/// The bot keeps this far from an enemy.
const CLEARANCE: f32 = 1.7;

fn centre(x: i32, y: i32) -> Vec2 {
    Vec2::new((x as f32 + 0.5) * CELL, (y as f32 + 0.5) * CELL) - HALF
}

fn cell(p: Vec2) -> (i32, i32) {
    let q = (p + HALF) / CELL;
    ((q.x as i32).clamp(0, WIDTH - 1), (q.y as i32).clamp(0, HEIGHT - 1))
}

fn blocked(p: Vec2, sim: &Sim, avoid: bool) -> bool {
    if OBSTACLES.iter().any(|o| p.distance(o.at) < o.radius + PLAYER_RADIUS + 0.05) {
        return true;
    }
    // also where the enemy is about to be
    avoid
        && sim.immune <= 0.2
        && sim.enemies.iter().any(|e| {
            let ahead = e.pos() + e.lane.axis * e.speed * 0.4;
            p.distance(e.pos()) < CLEARANCE || p.distance(ahead) < CLEARANCE
        })
}

/// The next point to walk to on the way to the nearest reachable coin.
fn waypoint(sim: &Sim, avoid: bool) -> Option<Vec2> {
    let index = |(x, y): (i32, i32)| (y * WIDTH + x) as usize;
    let start = cell(sim.player.pos);
    let mut from = vec![usize::MAX; (WIDTH * HEIGHT) as usize];
    from[index(start)] = index(start);
    let mut queue = VecDeque::from([start]);
    while let Some(c) = queue.pop_front() {
        let here = centre(c.0, c.1);
        if let Some(coin) = sim.coins.iter().find(|k| k.pos.distance(here) < 0.55) {
            // back to the second step from the start
            let mut path = vec![index(c)];
            while from[*path.last()?] != *path.last()? {
                path.push(from[*path.last()?]);
            }
            if path.len() <= 3 {
                return Some(coin.pos);
            }
            let next = path[path.len() - 3] as i32;
            return Some(centre(next % WIDTH, next / WIDTH));
        }
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
            let n = (c.0 + dx, c.1 + dy);
            if n.0 < 0 || n.1 < 0 || n.0 >= WIDTH || n.1 >= HEIGHT || from[index(n)] != usize::MAX {
                continue;
            }
            if blocked(centre(n.0, n.1), sim, avoid) {
                continue;
            }
            from[index(n)] = index(c);
            queue.push_back(n);
        }
    }
    None
}

/// The bot's wish for [`Sim::step`].
pub fn steer(sim: &Sim) -> Vec2 {
    let p = sim.player.pos;
    if let Some(to) = waypoint(sim, true) {
        return (to - p).normalize_or_zero();
    }
    // cut off by an enemy: back away from the nearest one, or wait
    let near = sim.enemies.iter().map(|e| e.pos()).min_by(|a, b| a.distance(p).total_cmp(&b.distance(p)));
    match near {
        Some(e) if e.distance(p) < CLEARANCE => (p - e).normalize_or_zero(),
        _ => Vec2::ZERO,
    }
}
