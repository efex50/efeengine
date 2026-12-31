//! Generated rooms of square cells with random walls, checked against the cells themselves:
//! reachability against a flood fill, and every smoothed segment against the walls.

use efeengine_core::math::Vec2;
use efeengine_navigation::{
    AgentProfile, FilterId, MapId, NavError, NavExtent, NavFilter, NavGraphBuilder, NavMode, NavPath, NavPoint, PathOutcome, PathQuery,
    SearchScratch, find_path_blocking,
};

const SIDE: usize = 12;
const CELL: f32 = 4.0;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n) as usize
    }
}

fn flood(free: &[bool], from: usize) -> Vec<bool> {
    let mut seen = vec![false; free.len()];
    let mut open = vec![from];
    seen[from] = true;
    while let Some(c) = open.pop() {
        let (x, y) = (c % SIDE, c / SIDE);
        let mut visit = |n: usize| {
            if free[n] && !seen[n] {
                seen[n] = true;
                open.push(n);
            }
        };
        if x > 0 {
            visit(c - 1);
        }
        if x + 1 < SIDE {
            visit(c + 1);
        }
        if y > 0 {
            visit(c - SIDE);
        }
        if y + 1 < SIDE {
            visit(c + SIDE);
        }
    }
    seen
}

/// Whether `p` is inside a wall by more than the rounding of a coordinate.
fn in_wall(free: &[bool], p: Vec2) -> bool {
    let eps = 0.05;
    let (cx, cy) = ((p.x / CELL).floor(), (p.y / CELL).floor());
    let (fx, fy) = (p.x - cx * CELL, p.y - cy * CELL);
    if fx < eps || fy < eps || fx > CELL - eps || fy > CELL - eps {
        return false;
    }
    let inside = cx >= 0.0 && cy >= 0.0 && cx < SIDE as f32 && cy < SIDE as f32;
    !inside || !free[cy as usize * SIDE + cx as usize]
}

#[test]
fn paths_in_random_rooms_reach_the_goal_and_never_cross_a_wall() {
    let mut rng = Rng(7);
    let (mut found, mut blocked) = (0, 0);
    let mut path = NavPath::with_capacity(512, 512, 8);
    for room in 0..300 {
        let walls = 15 + rng.below(30) as u64;
        let free: Vec<bool> = (0..SIDE * SIDE).map(|_| rng.below(100) as u64 >= walls).collect();
        let cells: Vec<usize> = (0..free.len()).filter(|&c| free[c]).collect();
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
        for &c in &cells {
            let (x, y) = ((c % SIDE) as f32 * CELL, (c / SIDE) as f32 * CELL);
            let corners = [(x, y), (x + CELL, y), (x + CELL, y + CELL), (x, y + CELL)].map(|(x, y)| NavPoint::Two(Vec2::new(x, y)));
            b.add_polygon(&corners, 0).unwrap();
        }
        b.connect_shared_edges().unwrap();
        let mesh = b.build().unwrap().snapshot();
        for _ in 0..8 {
            let mut place = || {
                let c = cells[rng.below(cells.len() as u64)];
                let mut at = |i: usize| i as f32 * CELL + 0.25 + rng.below(15) as f32 * 0.25;
                (c, Vec2::new(at(c % SIDE), at(c / SIDE)))
            };
            let ((from, start), (to, goal)) = (place(), place());
            let q = PathQuery::new(MapId::INVALID, NavPoint::Two(start), NavPoint::Two(goal), FilterId::INVALID, NavExtent::top_down(0.1));
            let scratch = SearchScratch::with_capacity(2048, 512).unwrap();
            let result = find_path_blocking(mesh.clone(), q, NavFilter::all(), scratch, &mut path);
            let case = format!("room {room}: {start:?} -> {goal:?}");
            if !flood(&free, from)[to] {
                assert!(matches!(result, Err(NavError::NoPath)), "{case}: a path where there is none");
                blocked += 1;
                continue;
            }
            assert!(result.is_ok(), "{case}: {:?}", result.err());
            assert_eq!(path.outcome, PathOutcome::Complete, "{case}");
            found += 1;
            let points: Vec<Vec2> = path.points().iter().map(|p| p.position.as_two().unwrap()).collect();
            assert!(points[0].distance(start) < 0.05 && points[points.len() - 1].distance(goal) < 0.05, "{case}: {points:?}");
            let mut length = 0.0;
            for w in points.windows(2) {
                let d = w[0].distance(w[1]);
                length += d;
                let steps = (d / 0.05).ceil() as usize;
                for i in 0..=steps {
                    let p = w[0].lerp(w[1], i as f32 / steps.max(1) as f32);
                    assert!(!in_wall(&free, p), "{case}: {p:?} is in a wall, path {points:?}");
                }
            }
            // smoothing may only shorten the path through the middles of the crossed edges
            let through_middles = path.graph_cost as f32 / (64.0 * 256.0);
            assert!(length <= through_middles + 0.1, "{case}: {length} is longer than {through_middles}");
        }
    }
    assert!(found > 500 && blocked > 100, "{found} found, {blocked} blocked");
}
