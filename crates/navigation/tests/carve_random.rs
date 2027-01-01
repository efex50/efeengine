//! Seeded randomized property tests for WP12 part 2 (`NavCarving`):
//! - 100 seeded runs for `TopDown2D`
//! - 100 seeded runs for `Platform2D`
//! - 30 seeded runs for `Ground3D`
//!
//! After every tick, no point of a path returned by a NEW search lies inside a blocking obstacle
//! that was present when the search started. After all obstacles settle, the live map hash equals
//! a fresh bake from source plus the final obstacles.

use efeengine_core::math::{Quat, Vec2, Vec3};
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ALGORITHM_REVISION, AgentProfile, AssetLimits, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress,
    BakeSchedulerConfig, BakedMap, CarveConfig, CarveStatus, FilterId, GroundBakeSettings, GroundInput, NavBuilds, NavCarving, NavConfig,
    NavExtent, NavFilter, NavMesh, NavPath, NavPoint, NavSnapshot, Navigation, NavigationPlugin, Obstacle, ObstacleEffect, ObstacleId,
    ObstacleShape, PathQuery, PlatformBakeConfig, PlatformInput, PlatformProfile, PlatformSolid, PlatformSurfaceInput, Polygon2,
    SearchScratch, TopDownBakeConfig, TopDownInput, Triangle3, WorkBudget, encode_navmesh, find_path_blocking,
};

fn search_once(snap: &NavSnapshot, mut q: PathQuery, cap: usize) -> Option<NavPath> {
    let mut path = NavPath::with_capacity(1024, 1024, 64);
    q.max_states = cap as u32;
    let scratch = SearchScratch::with_capacity(cap, cap).ok()?;
    find_path_blocking(snap.clone(), q, NavFilter::all(), scratch, &mut path).ok()?;
    Some(path)
}

const DT: f64 = 1.0 / 60.0;

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range_f32(&mut self, lo: f32, hi: f32) -> f32 {
        let t = (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32;
        lo + t * (hi - lo)
    }

    fn range_usize(&mut self, n: usize) -> usize {
        (self.next_u64() as usize) % n
    }
}

fn mesh_hash(mesh: &NavMesh) -> [u8; 32] {
    let baked = BakedMap {
        mode: mesh.mode(),
        input_hash: [0; 32],
        input_revision: 1,
        algorithm_revision: ALGORITHM_REVISION,
        mesh: mesh.clone(),
        diagnostics: Vec::new(),
        max_clearance_loss: 0.0,
    };
    let bytes = encode_navmesh(&baked, &AssetLimits::default()).expect("encode");
    *blake3::hash(&bytes).as_bytes()
}

fn bake_blocking(input: BakeInput, cfg: BakeConfig, limits: BakeLimits) -> NavMesh {
    let mut job = BakeJob::new(input, cfg, limits).expect("job");
    loop {
        if let BakeProgress::Complete(m) = job.step(BakeBudget::unlimited()).expect("step") {
            return m.mesh;
        }
    }
}

fn point_inside_grown_2d(p: Vec2, shape: ObstacleShape, clearance: f32) -> bool {
    match shape {
        ObstacleShape::Disc2 { center, radius } => p.distance(center) < radius + clearance - 1.0e-3,
        ObstacleShape::Box2 { center, half, angle } => {
            let (s, c) = libm::sincos(-f64::from(angle));
            let d = p - center;
            let lx = (f64::from(d.x) * c - f64::from(d.y) * s) as f32;
            let ly = (f64::from(d.x) * s + f64::from(d.y) * c) as f32;
            let dx = (lx.abs() - half.x).max(0.0);
            let dy = (ly.abs() - half.y).max(0.0);
            (dx * dx + dy * dy).sqrt() < clearance - 1.0e-3
        }
        _ => false,
    }
}

fn point_inside_grown_3d(p: Vec3, shape: ObstacleShape, clearance: f32, agent_h: f32) -> bool {
    match shape {
        ObstacleShape::Cylinder3 { base, radius, height } => {
            if p.y > base.y + height || p.y + agent_h < base.y {
                return false;
            }
            let d = Vec2::new(p.x - base.x, p.z - base.z).length();
            d < radius + clearance - 1.0e-3
        }
        ObstacleShape::Box3 { center, half, .. } => {
            if p.y > center.y + half.y || p.y + agent_h < center.y - half.y {
                return false;
            }
            let dx = ((p.x - center.x).abs() - half.x).max(0.0);
            let dz = ((p.z - center.z).abs() - half.z).max(0.0);
            (dx * dx + dz * dz).sqrt() < clearance - 1.0e-3
        }
        _ => false,
    }
}

fn fresh_engine(settle_ticks: u32) -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    let build_cfg = BakeSchedulerConfig { use_workers: false, cooperative_budget: BakeBudget::work(100_000), ..Default::default() };
    e.add_plugin(
        NavigationPlugin::with_config(NavConfig::default())
            .with_build_config(build_cfg)
            .with_carving(CarveConfig { settle_ticks, max_obstacles_per_map: 32 }),
    )
    .expect("plugin");
    e
}

fn step_tick(e: &mut Engine) {
    let before = e.resources().get::<Navigation>().unwrap().stats().current_tick;
    for _ in 0..8 {
        e.run_frames(1, DT);
        if e.resources().get::<Navigation>().unwrap().stats().current_tick > before {
            return;
        }
    }
    panic!("Engine did not advance a fixed tick");
}

fn wait_idle(e: &mut Engine, map: efeengine_navigation::MapId) {
    step_tick(e);
    for _ in 0..200 {
        let st = e.resources().get::<NavCarving>().unwrap().status(map);
        if (st == CarveStatus::Idle || matches!(st, CarveStatus::Failed(_))) && e.resources().get::<NavBuilds>().unwrap().is_empty() {
            return;
        }
        e.run_frames(1, DT);
    }
}

#[test]
fn random_100_topdown2d_runs() {
    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 8.0, 8.0, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.25).with_top_down(TopDownBakeConfig::new(0.25).with_cell_sizes(0.5, 8.0));
    let base_mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default());

    for seed in 1u64..=100 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1));
        let mut e = fresh_engine(3);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("td", base_mesh.clone()).unwrap();
        {
            let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
            carving
                .register_source(
                    &e.resources().get::<Navigation>().unwrap(),
                    map,
                    BakeInput::TopDown2D(input.clone()),
                    cfg,
                    BakeLimits::default(),
                )
                .unwrap();
            e.resources_mut().insert(carving);
        }
        let mut live: Vec<(ObstacleId, Obstacle)> = Vec::new();
        for _tick in 0..200 {
            let op = rng.range_usize(10);
            if op < 3 && live.len() < 5 {
                let cx = rng.range_f32(1.0, 7.0);
                let cy = rng.range_f32(1.0, 7.0);
                let shape = if rng.range_usize(2) == 0 {
                    ObstacleShape::Disc2 { center: Vec2::new(cx, cy), radius: rng.range_f32(0.2, 0.6) }
                } else {
                    ObstacleShape::Box2 {
                        center: Vec2::new(cx, cy),
                        half: Vec2::new(rng.range_f32(0.2, 0.5), rng.range_f32(0.2, 0.5)),
                        angle: rng.range_f32(-1.5, 1.5),
                    }
                };
                let obs = Obstacle {
                    shape,
                    clearance: rng.range_f32(0.0, 0.2),
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: rng.range_usize(3) != 0,
                };
                let id = e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(map, obs).unwrap();
                live.push((id, obs));
            } else if op < 6 && !live.is_empty() {
                let idx = rng.range_usize(live.len());
                let (id, ref mut obs) = live[idx];
                let cx = rng.range_f32(1.0, 7.0);
                let cy = rng.range_f32(1.0, 7.0);
                let shape = match obs.shape {
                    ObstacleShape::Disc2 { radius, .. } => ObstacleShape::Disc2 { center: Vec2::new(cx, cy), radius },
                    ObstacleShape::Box2 { half, angle, .. } => ObstacleShape::Box2 { center: Vec2::new(cx, cy), half, angle },
                    _ => unreachable!(),
                };
                obs.shape = shape;
                e.resources_mut().get_mut::<Navigation>().unwrap().move_obstacle(id, shape).unwrap();
            } else if op < 8 && !live.is_empty() {
                let idx = rng.range_usize(live.len());
                let (id, _) = live.swap_remove(idx);
                e.resources_mut().get_mut::<Navigation>().unwrap().remove_obstacle(id).unwrap();
            }
            step_tick(&mut e);
            let nav = e.resources().get::<Navigation>().unwrap();
            let snap = nav.snapshot(map).unwrap();
            let raw_start = NavPoint::Two(Vec2::new(rng.range_f32(0.5, 7.5), rng.range_f32(0.5, 7.5)));
            let raw_goal = NavPoint::Two(Vec2::new(rng.range_f32(0.5, 7.5), rng.range_f32(0.5, 7.5)));
            let mut wb = WorkBudget::new(4096);
            let Some(s_loc) = nav.nearest(map, raw_start, NavExtent::top_down(0.5), FilterId::INVALID, &mut wb).unwrap() else { continue };
            let Some(g_loc) = nav.nearest(map, raw_goal, NavExtent::top_down(0.5), FilterId::INVALID, &mut wb).unwrap() else { continue };
            let (NavPoint::Two(start), NavPoint::Two(goal)) = (s_loc.point, g_loc.point) else { unreachable!() };
            if live
                .iter()
                .any(|&(_, o)| point_inside_grown_2d(start, o.shape, o.clearance) || point_inside_grown_2d(goal, o.shape, o.clearance))
            {
                continue;
            }
            let q = PathQuery::new(map, s_loc.point, g_loc.point, FilterId::INVALID, NavExtent::top_down(0.05));
            if let Some(path) = search_once(&snap, q, 256) {
                let rev = nav.map_revision(map).unwrap();
                for (pi, pt) in path.points().iter().enumerate() {
                    if let NavPoint::Two(p) = pt.position {
                        for &(oid, obs) in &live {
                            assert!(
                                !point_inside_grown_2d(p, obs.shape, obs.clearance),
                                "seed {seed}: pt {pi}/{} {p:?} (start={start:?} goal={goal:?} rev={rev} carved={}) inside {obs:?}",
                                path.points().len(),
                                e.resources().get::<NavCarving>().unwrap().carved(oid),
                            );
                        }
                    }
                }
            }
        }
        wait_idle(&mut e, map);
        let final_status = e.resources().get::<NavCarving>().unwrap().status(map);
        if final_status == CarveStatus::Idle {
            let final_hash = mesh_hash(e.resources().get::<Navigation>().unwrap().snapshot(map).unwrap().mesh());
            // Fresh bake from source plus the final carved obstacles.
            let mut fe = fresh_engine(0);
            let fmap = fe.resources_mut().get_mut::<Navigation>().unwrap().insert_map("f", base_mesh.clone()).unwrap();
            {
                let mut carving = fe.resources_mut().remove::<NavCarving>().unwrap();
                carving
                    .register_source(
                        &fe.resources().get::<Navigation>().unwrap(),
                        fmap,
                        BakeInput::TopDown2D(input.clone()),
                        cfg,
                        BakeLimits::default(),
                    )
                    .unwrap();
                fe.resources_mut().insert(carving);
            }
            let mut any_carve = false;
            for &(_, obs) in &live {
                if obs.carve {
                    any_carve = true;
                    fe.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(fmap, obs).unwrap();
                }
            }
            wait_idle(&mut fe, fmap);
            if any_carve {
                let fresh_hash = mesh_hash(fe.resources().get::<Navigation>().unwrap().snapshot(fmap).unwrap().mesh());
                assert_eq!(final_hash, fresh_hash, "seed {seed}: final carved mesh hash differs from fresh bake");
            }
        }
    }
}

#[test]
fn random_100_platform2d_runs() {
    let profile = PlatformProfile { jump_height: 0.0, ..PlatformProfile::default_meters() };
    let mut input = PlatformInput::default();
    input.surfaces.push(PlatformSurfaceInput::solid(Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), 0, 1));
    input.solids.push(PlatformSolid::rect(0.0, -1.0, 10.0, 0.0, 0, 1));
    let cfg = BakeConfig::platformer(PlatformBakeConfig::new(profile));
    let base_mesh = bake_blocking(BakeInput::Platform2D(input.clone()), cfg, BakeLimits::default());

    for seed in 1u64..=100 {
        let mut rng = Rng(seed.wrapping_mul(0xBF58_476D_1CE4_E5B9).wrapping_add(7));
        let mut e = fresh_engine(3);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("p", base_mesh.clone()).unwrap();
        {
            let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
            carving
                .register_source(
                    &e.resources().get::<Navigation>().unwrap(),
                    map,
                    BakeInput::Platform2D(input.clone()),
                    cfg,
                    BakeLimits::default(),
                )
                .unwrap();
            e.resources_mut().insert(carving);
        }
        let mut live: Vec<(ObstacleId, Obstacle)> = Vec::new();
        for _tick in 0..200 {
            let op = rng.range_usize(10);
            if op < 3 && live.len() < 4 {
                let cx = rng.range_f32(1.5, 8.5);
                let shape = ObstacleShape::Box2 { center: Vec2::new(cx, 0.5), half: Vec2::new(rng.range_f32(0.2, 0.5), 0.5), angle: 0.0 };
                let obs = Obstacle {
                    shape,
                    clearance: rng.range_f32(0.0, 0.15),
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: rng.range_usize(3) != 0,
                };
                let id = e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(map, obs).unwrap();
                live.push((id, obs));
            } else if op < 6 && !live.is_empty() {
                let idx = rng.range_usize(live.len());
                let (id, ref mut obs) = live[idx];
                if let ObstacleShape::Box2 { half, .. } = obs.shape {
                    let shape = ObstacleShape::Box2 { center: Vec2::new(rng.range_f32(1.5, 8.5), 0.5), half, angle: 0.0 };
                    obs.shape = shape;
                    e.resources_mut().get_mut::<Navigation>().unwrap().move_obstacle(id, shape).unwrap();
                }
            } else if op < 8 && !live.is_empty() {
                let idx = rng.range_usize(live.len());
                let (id, _) = live.swap_remove(idx);
                e.resources_mut().get_mut::<Navigation>().unwrap().remove_obstacle(id).unwrap();
            }
            step_tick(&mut e);
            let nav = e.resources().get::<Navigation>().unwrap();
            let snap = nav.snapshot(map).unwrap();
            let raw_start = NavPoint::Two(Vec2::new(rng.range_f32(0.5, 9.5), 0.0));
            let raw_goal = NavPoint::Two(Vec2::new(rng.range_f32(0.5, 9.5), 0.0));
            let mut wb = WorkBudget::new(4096);
            let Some(s_loc) = nav.nearest(map, raw_start, NavExtent::top_down(0.5), FilterId::INVALID, &mut wb).unwrap() else { continue };
            let Some(g_loc) = nav.nearest(map, raw_goal, NavExtent::top_down(0.5), FilterId::INVALID, &mut wb).unwrap() else { continue };
            let (NavPoint::Two(start), NavPoint::Two(goal)) = (s_loc.point, g_loc.point) else { unreachable!() };
            if live
                .iter()
                .any(|&(_, o)| point_inside_grown_2d(start, o.shape, o.clearance) || point_inside_grown_2d(goal, o.shape, o.clearance))
            {
                continue;
            }
            let q = PathQuery::new(map, s_loc.point, g_loc.point, FilterId::INVALID, NavExtent::top_down(0.05));
            if let Some(path) = search_once(&snap, q, 128) {
                for (pi, pt) in path.points().iter().enumerate() {
                    if let NavPoint::Two(p) = pt.position {
                        for &(oid, obs) in &live {
                            assert!(
                                !point_inside_grown_2d(p, obs.shape, obs.clearance),
                                "seed {seed}: platform pt {pi}/{} {p:?} (start={start:?} goal={goal:?} carved={}) inside {obs:?}",
                                path.points().len(),
                                e.resources().get::<NavCarving>().unwrap().carved(oid),
                            );
                        }
                    }
                }
            }
        }
        wait_idle(&mut e, map);
        if e.resources().get::<NavCarving>().unwrap().status(map) == CarveStatus::Idle {
            let final_hash = mesh_hash(e.resources().get::<Navigation>().unwrap().snapshot(map).unwrap().mesh());
            let mut fe = fresh_engine(0);
            let fmap = fe.resources_mut().get_mut::<Navigation>().unwrap().insert_map("f", base_mesh.clone()).unwrap();
            {
                let mut carving = fe.resources_mut().remove::<NavCarving>().unwrap();
                carving
                    .register_source(
                        &fe.resources().get::<Navigation>().unwrap(),
                        fmap,
                        BakeInput::Platform2D(input.clone()),
                        cfg,
                        BakeLimits::default(),
                    )
                    .unwrap();
                fe.resources_mut().insert(carving);
            }
            let mut any_carve = false;
            for &(_, obs) in &live {
                if obs.carve {
                    any_carve = true;
                    fe.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(fmap, obs).unwrap();
                }
            }
            wait_idle(&mut fe, fmap);
            if any_carve {
                let fresh_hash = mesh_hash(fe.resources().get::<Navigation>().unwrap().snapshot(fmap).unwrap().mesh());
                assert_eq!(final_hash, fresh_hash, "seed {seed}: platform final carved mesh hash differs from fresh bake");
            }
        }
    }
}

#[test]
fn random_30_ground3d_runs() {
    let a = Vec3::new(0.0, 0.0, 0.0);
    let b = Vec3::new(0.0, 0.0, 6.0);
    let c = Vec3::new(6.0, 0.0, 6.0);
    let d = Vec3::new(6.0, 0.0, 0.0);
    let settings = GroundBakeSettings::new(AgentProfile::ground_default()).with_cell_sizes(0.5, 0.125).with_tile_cells(32);
    let input = GroundInput::new(vec![Triangle3::new(a, b, c, 0, 1), Triangle3::new(a, c, d, 0, 1)], settings);
    let cfg = BakeConfig::top_down(0.35);
    let base_mesh = bake_blocking(BakeInput::Ground3D(input.clone()), cfg, BakeLimits::default());
    let agent_h = base_mesh.profile().height;

    for seed in 1u64..=30 {
        let mut rng = Rng(seed.wrapping_mul(0x94D0_49BB_1331_11EB).wrapping_add(19));
        let mut e = fresh_engine(3);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("g3", base_mesh.clone()).unwrap();
        {
            let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
            carving
                .register_source(
                    &e.resources().get::<Navigation>().unwrap(),
                    map,
                    BakeInput::Ground3D(input.clone()),
                    cfg,
                    BakeLimits::default(),
                )
                .unwrap();
            e.resources_mut().insert(carving);
        }
        let mut live: Vec<(ObstacleId, Obstacle)> = Vec::new();
        for _tick in 0..200 {
            let op = rng.range_usize(10);
            if op < 3 && live.len() < 3 {
                let cx = rng.range_f32(1.2, 4.8);
                let cz = rng.range_f32(1.2, 4.8);
                let shape = if rng.range_usize(2) == 0 {
                    ObstacleShape::Box3 { center: Vec3::new(cx, 0.5, cz), half: Vec3::new(0.4, 0.5, 0.4), rotation: Quat::IDENTITY }
                } else {
                    ObstacleShape::Cylinder3 { base: Vec3::new(cx, 0.0, cz), radius: 0.4, height: 1.0 }
                };
                let obs = Obstacle {
                    shape,
                    clearance: rng.range_f32(0.0, 0.1),
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: rng.range_usize(3) != 0,
                };
                let id = e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(map, obs).unwrap();
                live.push((id, obs));
            } else if op < 6 && !live.is_empty() {
                let idx = rng.range_usize(live.len());
                let (id, ref mut obs) = live[idx];
                let cx = rng.range_f32(1.2, 4.8);
                let cz = rng.range_f32(1.2, 4.8);
                let shape = match obs.shape {
                    ObstacleShape::Box3 { half, rotation, .. } => ObstacleShape::Box3 { center: Vec3::new(cx, 0.5, cz), half, rotation },
                    ObstacleShape::Cylinder3 { radius, height, .. } => {
                        ObstacleShape::Cylinder3 { base: Vec3::new(cx, 0.0, cz), radius, height }
                    }
                    _ => unreachable!(),
                };
                obs.shape = shape;
                e.resources_mut().get_mut::<Navigation>().unwrap().move_obstacle(id, shape).unwrap();
            } else if op < 8 && !live.is_empty() {
                let idx = rng.range_usize(live.len());
                let (id, _) = live.swap_remove(idx);
                e.resources_mut().get_mut::<Navigation>().unwrap().remove_obstacle(id).unwrap();
            }
            step_tick(&mut e);
            let nav = e.resources().get::<Navigation>().unwrap();
            let snap = nav.snapshot(map).unwrap();
            let raw_start = NavPoint::Three(Vec3::new(rng.range_f32(0.8, 5.2), 0.0, rng.range_f32(0.8, 5.2)));
            let raw_goal = NavPoint::Three(Vec3::new(rng.range_f32(0.8, 5.2), 0.0, rng.range_f32(0.8, 5.2)));
            let mut wb = WorkBudget::new(4096);
            let ext = NavExtent { horizontal: 0.5, up: 1.0, down: 1.0 };
            let Some(s_loc) = nav.nearest(map, raw_start, ext, FilterId::INVALID, &mut wb).unwrap() else { continue };
            let Some(g_loc) = nav.nearest(map, raw_goal, ext, FilterId::INVALID, &mut wb).unwrap() else { continue };
            let (NavPoint::Three(start), NavPoint::Three(goal)) = (s_loc.point, g_loc.point) else { unreachable!() };
            if live.iter().any(|&(_, o)| {
                point_inside_grown_3d(start, o.shape, o.clearance, agent_h) || point_inside_grown_3d(goal, o.shape, o.clearance, agent_h)
            }) {
                continue;
            }
            let q = PathQuery::new(map, s_loc.point, g_loc.point, FilterId::INVALID, NavExtent { horizontal: 0.05, up: 0.1, down: 0.1 });
            if let Some(path) = search_once(&snap, q, 256) {
                for (pi, pt) in path.points().iter().enumerate() {
                    if let NavPoint::Three(p) = pt.position {
                        for &(oid, obs) in &live {
                            assert!(
                                !point_inside_grown_3d(p, obs.shape, obs.clearance, agent_h),
                                "seed {seed}: 3D pt {pi}/{} {p:?} (start={start:?} goal={goal:?} carved={}) inside {obs:?}",
                                path.points().len(),
                                e.resources().get::<NavCarving>().unwrap().carved(oid),
                            );
                        }
                    }
                }
            }
        }
        wait_idle(&mut e, map);
        if e.resources().get::<NavCarving>().unwrap().status(map) == CarveStatus::Idle {
            let final_hash = mesh_hash(e.resources().get::<Navigation>().unwrap().snapshot(map).unwrap().mesh());
            let mut fe = fresh_engine(0);
            let fmap = fe.resources_mut().get_mut::<Navigation>().unwrap().insert_map("f", base_mesh.clone()).unwrap();
            {
                let mut carving = fe.resources_mut().remove::<NavCarving>().unwrap();
                carving
                    .register_source(
                        &fe.resources().get::<Navigation>().unwrap(),
                        fmap,
                        BakeInput::Ground3D(input.clone()),
                        cfg,
                        BakeLimits::default(),
                    )
                    .unwrap();
                fe.resources_mut().insert(carving);
            }
            let mut any_carve = false;
            for &(_, obs) in &live {
                if obs.carve {
                    any_carve = true;
                    fe.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(fmap, obs).unwrap();
                }
            }
            wait_idle(&mut fe, fmap);
            if any_carve {
                let fresh_hash = mesh_hash(fe.resources().get::<Navigation>().unwrap().snapshot(fmap).unwrap().mesh());
                assert_eq!(final_hash, fresh_hash, "seed {seed}: 3D final carved mesh hash differs from fresh bake");
            }
        }
    }
}
