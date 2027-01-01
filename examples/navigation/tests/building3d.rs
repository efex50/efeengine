//! The "3D building" scene: the source solids are closed, and the baked map keeps the floors,
//! the door and the blocked places.

use std::time::{Duration, Instant};

use efeengine_core::math::Vec3;
use efeengine_core::prelude::*;
use efeengine_navigation::{
    AssetLimits, BakedMap, MapId, NavFilter, NavMode, NavPath, NavPoint, PathOutcome, PathQuery, Quantizer, RequestStatus, SearchScratch,
    encode_navmesh, find_path_blocking,
};
use navigation_demo::building3d::{self, CELL_SIZE, DOOR_X, INNER_WALL_Z, Part, SLIT_X, Solid, UPPER_Y, cuboid};
use navigation_demo::{Controls, DemoScene, DemoState, setup_headless};

/// Allowed height difference between a path and the source floor under it.
const HEIGHT_ERROR: f32 = 0.1 + CELL_SIZE;

fn bake(solids: &[Solid]) -> BakedMap {
    building3d::bake(solids).expect("bake building")
}

fn three(point: NavPoint) -> Vec3 {
    point.as_three().expect("3D point")
}

/// Complete path on `map`, or `None` when the goal cannot be reached.
fn path(map: &BakedMap, start: Vec3, goal: Vec3) -> Option<NavPath> {
    let mut query = PathQuery::new(
        MapId::INVALID,
        NavPoint::Three(start),
        NavPoint::Three(goal),
        efeengine_navigation::FilterId::INVALID,
        DemoScene::Ground3DBuilding.extent(),
    );
    query.allow_partial = true;
    let mut path = NavPath::with_capacity(512, 512, 64);
    let scratch = SearchScratch::with_capacity(query.max_states as usize, efeengine_navigation::DEFAULT_MAX_PATH_POINTS).expect("scratch");
    find_path_blocking(map.mesh.clone().snapshot(), query, NavFilter::all(), scratch, &mut path).expect("query");
    (path.outcome == PathOutcome::Complete).then_some(path)
}

/// Points every 5 cm along the path.
fn samples(path: &NavPath) -> Vec<Vec3> {
    let mut out = Vec::new();
    for pair in path.points().windows(2) {
        let (a, b) = (three(pair[0].position), three(pair[1].position));
        let n = (a.distance(b) / 0.05).ceil().max(1.0) as usize;
        out.extend((0..=n).map(|i| a.lerp(b, i as f32 / n as f32)));
    }
    assert!(!out.is_empty(), "path without segments");
    out
}

/// Every sample must have a source floor within `HEIGHT_ERROR`, at most one cell to the side.
fn assert_on_floors(path: &NavPath, solids: &[Solid]) {
    for p in samples(path) {
        let offsets = [-CELL_SIZE, 0.0, CELL_SIZE];
        let nearest = offsets
            .iter()
            .flat_map(|dx| offsets.iter().map(move |dz| (p.x + dx, p.z + dz)))
            .flat_map(|(x, z)| solids.iter().filter(|s| s.part.is_floor()).filter_map(move |s| s.top_at(x, z)))
            .map(|y| (y - p.y).abs())
            .fold(f32::INFINITY, f32::min);
        assert!(nearest <= HEIGHT_ERROR, "path at {p} is {nearest} m from the source floors");
    }
}

/// Heights of the polygons covering `(x, z)`.
fn floors_at(map: &BakedMap, x: f32, z: f32) -> Vec<f32> {
    let mesh = &map.mesh;
    let mut heights = Vec::new();
    for region in mesh.regions() {
        let corners: Vec<Vec3> =
            mesh.region_vertices(region).iter().map(|&q| three(Quantizer::meters().dequantize_point(NavMode::Ground3D, q))).collect();
        let sides: Vec<f32> = (0..corners.len())
            .map(|i| {
                let (a, b) = (corners[i], corners[(i + 1) % corners.len()]);
                (b.x - a.x) * (z - a.z) - (b.z - a.z) * (x - a.x)
            })
            .collect();
        if sides.iter().all(|&s| s <= 0.0) || sides.iter().all(|&s| s >= 0.0) {
            heights.push(corners.iter().map(|c| c.y).sum::<f32>() / corners.len() as f32);
        }
    }
    heights
}

/// The over-the-stairs and over-the-ramp test points.
const LOWER: Vec3 = Vec3::new(0.0, 0.0, 2.5);
const UPPER: Vec3 = Vec3::new(-4.0, UPPER_Y, -4.75);

#[test]
fn every_source_solid_is_closed_and_faces_outward() {
    for solid in building3d::solids() {
        let triangles = solid.triangles();
        let mut volume = 0.0;
        for &[a, b, c] in &triangles {
            let normal = (b - a).cross(c - a);
            assert!(normal.length() > 1e-4, "degenerate triangle in {solid:?}");
            volume += a.dot(b.cross(c)) / 6.0;
            // A closed surface uses every edge once in each direction.
            for edge in [(a, b), (b, c), (c, a)] {
                let opposite =
                    triangles.iter().flat_map(|&[a, b, c]| [(a, b), (b, c), (c, a)]).filter(|&other| other == (edge.1, edge.0)).count();
                assert_eq!(opposite, 1, "open edge in {solid:?}");
            }
        }
        let size = solid.max - solid.min;
        let expected = size.x * size.y * size.z * if solid.shape == building3d::Shape::Wedge { 0.5 } else { 1.0 };
        assert!((volume - expected).abs() < 1e-2, "volume {volume} instead of {expected} for {solid:?}");
    }
}

#[test]
fn upper_floor_is_reached_over_the_stairs_and_without_them_over_the_ramp() {
    let solids = building3d::solids();
    let on = |path: &NavPath, part: Part| {
        samples(path)
            .iter()
            .any(|p| (0.5..UPPER_Y - 0.5).contains(&p.y) && solids.iter().any(|s| s.part == part && s.top_at(p.x, p.z).is_some()))
    };

    let map = bake(&solids);
    let up = path(&map, LOWER, UPPER).expect("path over the stairs");
    let down = path(&map, UPPER, LOWER).expect("path back down");
    assert!(on(&up, Part::Stairs) && !on(&up, Part::Ramp));
    assert!(on(&down, Part::Stairs));
    assert_on_floors(&up, &solids);
    assert_on_floors(&down, &solids);

    let no_stairs: Vec<Solid> = solids.iter().copied().filter(|s| s.part != Part::Stairs).collect();
    let map = bake(&no_stairs);
    let up = path(&map, LOWER, UPPER).expect("path over the ramp");
    assert!(on(&up, Part::Ramp));
    assert_on_floors(&up, &no_stairs);

    let no_way_up: Vec<Solid> = no_stairs.into_iter().filter(|s| s.part != Part::Ramp).collect();
    assert!(path(&bake(&no_way_up), LOWER, UPPER).is_none(), "the upper floor must need the stairs or the ramp");
}

#[test]
fn every_preset_leg_is_complete_and_follows_the_source_floors() {
    let solids = building3d::solids();
    let map = bake(&solids);
    for (start, goal) in DemoScene::Ground3DBuilding.presets() {
        for (from, to) in [(start, goal), (goal, start)] {
            let path = path(&map, three(from), three(to)).expect("preset path");
            assert!(three(path.reached_goal).distance(three(to)) < 0.5);
            assert_on_floors(&path, &solids);
        }
    }
}

#[test]
fn inner_wall_is_passed_through_the_door_and_never_through_the_slit() {
    let solids = building3d::solids();
    // Both ends are right in front of the slit.
    let x = (SLIT_X[0] + SLIT_X[1]) / 2.0;
    let (main, room) = (Vec3::new(x, 0.0, 2.8), Vec3::new(x, 0.0, 5.0));
    let map = bake(&solids);
    for (from, to) in [(main, room), (room, main)] {
        let path = path(&map, from, to).expect("path through the door");
        let in_wall: Vec<Vec3> = samples(&path).into_iter().filter(|p| (INNER_WALL_Z[0]..=INNER_WALL_Z[1]).contains(&p.z)).collect();
        assert!(!in_wall.is_empty());
        for p in in_wall {
            assert!(p.x > DOOR_X[0] && p.x < DOOR_X[1], "path crosses the inner wall at {p}");
        }
    }
    let mut closed = solids.clone();
    closed.push(cuboid(Part::InnerWall, DOOR_X, [0.0, 1.2], INNER_WALL_Z));
    assert!(path(&bake(&closed), main, room).is_none(), "with the door closed the slit must not let the agent through");
}

#[test]
fn nothing_is_walkable_under_the_beam() {
    let solids = building3d::solids();
    let beam = *solids.iter().find(|s| s.part == Part::Beam).expect("beam");
    let points: Vec<(f32, f32)> = (1..40)
        .flat_map(|i| (1..10).map(move |j| (i, j)))
        .map(|(i, j)| (beam.min.x + (beam.max.x - beam.min.x) * i as f32 / 40.0, beam.min.z + (beam.max.z - beam.min.z) * j as f32 / 10.0))
        .collect();
    let map = bake(&solids);
    for &(x, z) in &points {
        let floors = floors_at(&map, x, z);
        assert!(floors.iter().all(|&y| y > beam.max.y), "polygon under the beam at ({x}, {z}): {floors:?}");
    }
    // Without the beam the same places are floor.
    let open: Vec<Solid> = solids.into_iter().filter(|s| s.part != Part::Beam).collect();
    let map = bake(&open);
    for (x, z) in points {
        assert!(floors_at(&map, x, z).iter().any(|y| y.abs() < 0.1), "no floor at ({x}, {z}) without the beam");
    }
}

#[test]
fn nothing_is_walkable_inside_the_stairs_and_the_ramp() {
    let map = bake(&building3d::solids());
    // Under the upper half of the ramp and under the upper steps.
    for (x, z) in [(6.0, -3.0), (6.0, -2.0), (-6.0, -3.3), (-6.0, -2.4)] {
        let floors = floors_at(&map, x, z);
        assert!(!floors.is_empty() && floors.iter().all(|&y| y > 1.5), "hidden floor at ({x}, {z}): {floors:?}");
    }
}

#[test]
fn below_and_on_the_bridge_are_two_floors_far_apart() {
    let map = bake(&building3d::solids());
    let (x, z) = (0.75, -4.5);
    let mut floors = floors_at(&map, x, z);
    floors.sort_by(f32::total_cmp);
    floors.dedup_by(|a, b| (*a - *b).abs() < 0.2);
    assert_eq!(floors.len(), 2, "{floors:?}");
    assert!(floors[0].abs() < 0.2 && (floors[1] - UPPER_Y).abs() < 0.2, "{floors:?}");
    let up = path(&map, Vec3::new(x, 0.0, z), Vec3::new(x, UPPER_Y, z)).expect("path from under the bridge onto it");
    assert!(up.length > 5.0, "length {}", up.length);
}

#[test]
fn baking_twice_gives_the_same_bytes_and_is_fast_enough() {
    let solids = building3d::solids();
    let started = Instant::now();
    let first = bake(&solids);
    let took = started.elapsed();
    println!("building bake: {took:?}, {} triangles, {} polygons", building3d::input(&solids).triangles.len(), first.mesh.region_count());
    assert!(took < Duration::from_secs(10), "bake took {took:?}");
    let bytes = |map: &BakedMap| encode_navmesh(map, &AssetLimits::default()).expect("encode");
    assert_eq!(bytes(&first), bytes(&bake(&solids)));
}

#[test]
fn demo_presets_walk_up_and_back_down_headless() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    let controls = Controls::parse(|name| (name == "mode").then(|| "building3d".into()));
    assert_eq!(controls.scene, DemoScene::Ground3DBuilding);
    setup_headless(&mut engine, &Controls { work_per_tick: 64, ..controls });
    for preset in 0..3 {
        if preset > 0 {
            let mut state = engine.resources_mut().remove::<DemoState>().unwrap();
            let nav = engine.resources_mut().get_mut::<efeengine_navigation::Navigation>().unwrap();
            state.next_preset(nav);
            engine.resources_mut().insert(state);
        }
        engine.run_frames(90, 1.0 / 60.0);
        let state = engine.resources().get::<DemoState>().unwrap();
        assert_eq!(state.last_status, RequestStatus::Complete, "preset {preset}");
        assert!(state.last_points >= 2);
    }
}

#[test]
fn the_agent_walks_its_round_trip_over_both_floors() {
    use navigation_demo::building_agent::{BuildingAgent, TOUR};
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    let controls = Controls::parse(|name| (name == "mode").then(|| "building3d".into()));
    setup_headless(&mut engine, &controls);
    let solids = building3d::solids();
    let (mut previous, mut on_stairs, mut on_ramp) = (TOUR[3], false, false);
    for frame in 0..60 * 60 {
        engine.run_frames(1, 1.0 / 60.0);
        let agent = engine.resources().get::<BuildingAgent>().unwrap();
        let feet = agent.feet;
        // No teleports, no falls: a step at most, also down the stairs.
        assert!((feet.y - previous.y).abs() <= 0.26 && feet.distance(previous) < 0.35, "frame {frame}: {previous} -> {feet}");
        for s in solids.iter().filter(|s| (0.5..2.5).contains(&feet.y) && s.top_at(feet.x, feet.z) == Some(feet.y)) {
            on_stairs |= s.part == Part::Stairs;
            on_ramp |= s.part == Part::Ramp;
        }
        // The body never stands in a wall or under the beam.
        for s in solids.iter().filter(|s| matches!(s.part, Part::Wall | Part::InnerWall | Part::Beam)) {
            let inside = feet.x > s.min.x && feet.x < s.max.x && feet.z > s.min.z && feet.z < s.max.z;
            assert!(!inside || feet.y >= s.max.y || feet.y + 1.8 <= s.min.y, "frame {frame}: {feet} in {s:?}");
        }
        previous = feet;
        if agent.arrivals == 4 {
            assert!(on_stairs && on_ramp, "stairs {on_stairs}, ramp {on_ramp}");
            return;
        }
    }
    let agent = engine.resources().get::<BuildingAgent>().unwrap();
    panic!("only {} goals reached in a minute, feet at {}", agent.arrivals, agent.feet);
}
