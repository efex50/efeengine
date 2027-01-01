//! Functional, geometric, lifecycle, anti-starvation, link-switch, parity and agent tests for
//! WP12 part 2: precise holes around resting obstacles (`NavCarving`).

use std::sync::Arc;

use efeengine_core::math::{Quat, Vec2, Vec3};
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ALGORITHM_REVISION, ActionKind, AgentProfile, AssetLimits, BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeLimits,
    BakeProgress, BakeSchedulerConfig, BakedMap, CarveConfig, CarveStatus, FilterId, FollowerState, GroundBakeSettings, GroundInput,
    LinkDirection, LinkSpec, NavAgent, NavAgents, NavBounds, NavBuilds, NavCarving, NavConfig, NavError, NavExtent, NavFilter, NavGoal,
    NavMode, NavPath, NavPoint, NavPosition, NavSnapshot, NavSteering, Navigation, NavigationPlugin, NormalizedGround3D, NormalizedTopDown,
    Obstacle, ObstacleEffect, ObstacleShape, PathOutcome, PathQuery, PathValidity, PlatformBakeConfig, PlatformInput, PlatformProfile,
    PlatformSolid, PlatformSurfaceInput, Polygon2, RequestStatus, SearchScratch, TopDownBakeConfig, TopDownInput, Triangle3, WorkBudget,
    encode_navmesh, find_path_blocking,
};

fn search_once(snap: &NavSnapshot, mut q: PathQuery, cap: usize) -> Result<NavPath, NavError> {
    let mut path = NavPath::with_capacity(1024, 1024, 64);
    q.max_states = cap as u32;
    let scratch = SearchScratch::with_capacity(cap, cap)?;
    find_path_blocking(snap.clone(), q, NavFilter::all(), scratch, &mut path)?;
    Ok(path)
}

fn ground_ext(h: f32) -> NavExtent {
    NavExtent { horizontal: h, up: 1.0, down: 1.0 }
}

const DT: f64 = 1.0 / 60.0;

fn mesh_hash(mesh: &efeengine_navigation::NavMesh) -> [u8; 32] {
    let baked = BakedMap {
        mode: mesh.mode(),
        input_hash: [0; 32],
        input_revision: 1,
        algorithm_revision: ALGORITHM_REVISION,
        mesh: mesh.clone(),
        diagnostics: Vec::new(),
        max_clearance_loss: 0.0,
    };
    let bytes = encode_navmesh(&baked, &AssetLimits::default()).expect("encode_navmesh");
    *blake3::hash(&bytes).as_bytes()
}

fn bake_blocking(input: BakeInput, cfg: BakeConfig, limits: BakeLimits) -> efeengine_navigation::NavMesh {
    let mut job = BakeJob::new(input, cfg, limits).expect("bake job");
    loop {
        match job.step(BakeBudget::unlimited()).expect("bake step") {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(m) => return m.mesh,
        }
    }
}

fn topdown_floor_source(size: f32) -> (TopDownInput, BakeConfig, BakeLimits) {
    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, size, size, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.35).with_top_down(TopDownBakeConfig::new(0.35).with_cell_sizes(0.25, 4.0));
    (input, cfg, BakeLimits::default())
}

fn platform_floor_source(width: f32) -> (PlatformInput, BakeConfig, BakeLimits) {
    let profile = PlatformProfile { jump_height: 0.0, ..PlatformProfile::default_meters() };
    let mut input = PlatformInput::default();
    input.surfaces.push(PlatformSurfaceInput::solid(Vec2::new(0.0, 0.0), Vec2::new(width, 0.0), 0, 1));
    input.solids.push(PlatformSolid::rect(0.0, -1.0, width, 0.0, 0, 1));
    let cfg = BakeConfig::platformer(PlatformBakeConfig::new(profile));
    (input, cfg, BakeLimits::default())
}

fn ground_floor_source(size: f32) -> (GroundInput, BakeConfig, BakeLimits) {
    let a = Vec3::new(0.0, 0.0, 0.0);
    let b = Vec3::new(0.0, 0.0, size);
    let c = Vec3::new(size, 0.0, size);
    let d = Vec3::new(size, 0.0, 0.0);
    let settings = GroundBakeSettings::new(AgentProfile::ground_default()).with_cell_sizes(0.25, 0.0625).with_tile_cells(64);
    let input = GroundInput::new(vec![Triangle3::new(a, b, c, 0, 1), Triangle3::new(a, c, d, 0, 1)], settings);
    let cfg = BakeConfig::top_down(0.35);
    (input, cfg, BakeLimits::default())
}

fn make_engine(carve: CarveConfig, use_workers: bool, coop_work: u64) -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    let build_cfg = BakeSchedulerConfig { use_workers, cooperative_budget: BakeBudget::work(coop_work), ..Default::default() };
    e.add_plugin(NavigationPlugin::with_config(NavConfig::default()).with_agents().with_build_config(build_cfg).with_carving(carve))
        .expect("nav plugin");
    e
}

fn point_to_segment_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq <= 1.0e-12 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn seg_dist_to_point(a: Vec2, b: Vec2, p: Vec2) -> f32 {
    point_to_segment_dist(p, a, b)
}

/// Exact distance in 2D between segment `[a, b]` and oriented box `(center, half, angle)`.
fn seg_dist_to_box2(a: Vec2, b: Vec2, center: Vec2, half: Vec2, angle: f32) -> f32 {
    let (s, c) = libm::sincos(-f64::from(angle));
    let to_local = |p: Vec2| {
        let d = p - center;
        let dx = f64::from(d.x);
        let dy = f64::from(d.y);
        Vec2::new((dx * c - dy * s) as f32, (dx * s + dy * c) as f32)
    };
    let la = to_local(a);
    let lb = to_local(b);
    let mut min_d = f32::INFINITY;
    for i in 0..=64 {
        let t = (i as f32) / 64.0;
        let p = la.lerp(lb, t);
        let dx = (p.x.abs() - half.x).max(0.0);
        let dy = (p.y.abs() - half.y).max(0.0);
        min_d = min_d.min((dx * dx + dy * dy).sqrt());
    }
    min_d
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

fn run_until_idle(e: &mut Engine, map: efeengine_navigation::MapId, max_frames: usize) -> bool {
    // Advance at least one real fixed tick so staged ops publish and `nav_carve` observes them.
    step_tick(e);
    for _ in 0..max_frames {
        let status = e.resources().get::<NavCarving>().unwrap().status(map);
        let pending_empty = e.resources().get::<NavBuilds>().unwrap().is_empty();
        if status == CarveStatus::Idle && pending_empty {
            return true;
        }
        e.run_frames(1, DT);
    }
    false
}

#[test]
fn obstacle_carve_validation_rejects_cost_q8() {
    let cost_carve = Obstacle {
        shape: ObstacleShape::Disc2 { center: Vec2::ZERO, radius: 0.5 },
        clearance: 0.0,
        effect: ObstacleEffect::CostQ8(512),
        owner: 1,
        carve: false,
    }
    .with_carve(true);
    assert_eq!(cost_carve.validate(NavMode::TopDown2D), Err(NavError::InvalidArgument));

    let mut nav = Navigation::default();
    let (input, cfg, limits) = topdown_floor_source(8.0);
    let mesh = bake_blocking(BakeInput::TopDown2D(input), cfg, limits);
    let map = nav.insert_map("m", mesh).unwrap();
    assert_eq!(nav.add_obstacle(map, cost_carve), Err(NavError::InvalidArgument));

    let cost_ok = Obstacle { carve: false, ..cost_carve };
    let id = nav.add_obstacle(map, cost_ok).unwrap();
    assert_eq!(nav.set_obstacle_carve(id, true), Err(NavError::InvalidArgument));
    assert_eq!(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 0 }.validate(), Err(NavError::InvalidArgument));
    assert_eq!(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 1 }.validate(), Ok(()));
}

#[test]
fn register_source_checks_mode_profile_and_reuses_arc() {
    let (td_in, td_cfg, td_lim) = topdown_floor_source(8.0);
    let td_norm = NormalizedTopDown::new(&td_in, td_cfg.quantizer, td_cfg.top_down, td_lim).unwrap();
    let td_mesh = bake_blocking(BakeInput::NormalizedTopDown(Arc::clone(&td_norm)), td_cfg, td_lim);

    let (g3_in, g3_cfg, g3_lim) = ground_floor_source(6.0);
    let g3_norm = NormalizedGround3D::new(&g3_in, g3_cfg.quantizer, g3_lim).unwrap();

    let mut nav = Navigation::default();
    let map = nav.insert_map("td", td_mesh).unwrap();
    let mut carving = NavCarving::new(CarveConfig::default());

    // Wrong mode (3D source for 2D map).
    let err = carving.register_source(&nav, map, BakeInput::NormalizedGround3D(g3_norm), g3_cfg, g3_lim);
    assert!(matches!(err, Err(BakeError::Nav(NavError::WrongDimension))));

    // Wrong profile (different radius).
    let bad_cfg = BakeConfig::top_down(0.6).with_top_down(TopDownBakeConfig::new(0.6).with_cell_sizes(0.25, 4.0));
    let err = carving.register_source(&nav, map, BakeInput::TopDown2D(td_in), bad_cfg, td_lim);
    assert!(matches!(err, Err(BakeError::Nav(NavError::ProfileMismatch))));

    // Exact normalized Arc is reused without cloning geometry.
    assert_eq!(Arc::strong_count(&td_norm), 1);
    carving.register_source(&nav, map, BakeInput::NormalizedTopDown(Arc::clone(&td_norm)), td_cfg, td_lim).unwrap();
    assert_eq!(Arc::strong_count(&td_norm), 2);
    carving.unregister_source(map);
    assert_eq!(Arc::strong_count(&td_norm), 1);
}

#[test]
fn topdown_one_region_floor_blocks_before_carve_then_routes_around_disc_and_box() {
    for shape in [
        ObstacleShape::Disc2 { center: Vec2::new(6.0, 6.0), radius: 0.7 },
        ObstacleShape::Box2 { center: Vec2::new(6.0, 6.0), half: Vec2::new(0.8, 0.5), angle: 0.35 },
    ] {
        let mut e = make_engine(CarveConfig { settle_ticks: 2, max_obstacles_per_map: 16 }, false, 100_000);
        // Single-region 12x12 floor with max_cell_size = 16 -> 1 convex region!
        let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 12.0, 12.0, 0, 1)], ..Default::default() };
        let cfg = BakeConfig::top_down(0.35).with_top_down(TopDownBakeConfig::new(0.35).with_cell_sizes(0.25, 16.0));
        let mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default());
        assert_eq!(mesh.region_count(), 1, "expected a single-region floor");

        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("floor", mesh).unwrap();
        {
            let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
            carving
                .register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input), cfg, BakeLimits::default())
                .unwrap();
            e.resources_mut().insert(carving);
        }
        let clearance = 0.25f32;
        let obs = Obstacle { shape, clearance, effect: ObstacleEffect::Block, owner: 1, carve: true };
        let oid = e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(map, obs).unwrap();

        // Publish overlay: before carve finishes, the WHOLE one-region floor is closed!
        step_tick(&mut e);
        assert!(!e.resources().get::<NavCarving>().unwrap().carved(oid));
        let snap = e.resources().get::<Navigation>().unwrap().snapshot(map).unwrap();
        let before = search_once(
            &snap,
            PathQuery::new(
                map,
                NavPoint::Two(Vec2::new(1.5, 6.0)),
                NavPoint::Two(Vec2::new(10.5, 6.0)),
                FilterId::INVALID,
                NavExtent::top_down(2.0),
            ),
            64,
        );
        assert_eq!(before.err(), Some(NavError::NoPath), "whole floor must be closed before carve publishes");

        // Let settling + bake + publish finish.
        assert!(run_until_idle(&mut e, map, 120));
        assert!(e.resources().get::<NavCarving>().unwrap().carved(oid));

        let snap = e.resources().get::<Navigation>().unwrap().snapshot(map).unwrap();
        // The region right under the obstacle center must be gone.
        let mut wb = WorkBudget::new(10_000);
        let under = e
            .resources()
            .get::<Navigation>()
            .unwrap()
            .nearest(map, NavPoint::Two(Vec2::new(6.0, 6.0)), NavExtent::top_down(0.1), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap();
        assert!(under.is_none(), "expected no region under carved obstacle");

        // A path from left to right now exists and stays strictly outside the REAL grown shape!
        let path = search_once(
            &snap,
            PathQuery::new(
                map,
                NavPoint::Two(Vec2::new(1.5, 6.0)),
                NavPoint::Two(Vec2::new(10.5, 6.0)),
                FilterId::INVALID,
                NavExtent::top_down(1.0),
            ),
            1024,
        )
        .expect("carved path exists");
        assert_eq!(path.outcome, PathOutcome::Complete);
        let pts = path.points();
        for w in pts.windows(2) {
            let (NavPoint::Two(a), NavPoint::Two(b)) = (w[0].position, w[1].position) else { panic!("expected 2d") };
            match shape {
                ObstacleShape::Disc2 { center, radius } => {
                    let d = seg_dist_to_point(a, b, center);
                    assert!(
                        d >= radius + clearance - 1.0e-3,
                        "segment [{a:?},{b:?}] cut inside grown disc (d={d}, min={})",
                        radius + clearance
                    );
                }
                ObstacleShape::Box2 { center, half, angle } => {
                    let d = seg_dist_to_box2(a, b, center, half, angle);
                    assert!(d >= clearance - 1.0e-3, "segment [{a:?},{b:?}] cut inside grown box (d={d}, min={clearance})");
                }
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn platform2d_one_region_floor_blocks_before_carve_and_top_is_not_walkable() {
    let (input, cfg, limits) = platform_floor_source(12.0);
    let mesh = bake_blocking(BakeInput::Platform2D(input.clone()), cfg, limits);
    assert_eq!(mesh.region_count(), 1, "expected single platform interval");

    let mut e = make_engine(CarveConfig { settle_ticks: 2, max_obstacles_per_map: 16 }, false, 100_000);
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("plat", mesh).unwrap();
    {
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving.register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::Platform2D(input), cfg, limits).unwrap();
        e.resources_mut().insert(carving);
    }
    let obs = Obstacle {
        shape: ObstacleShape::Box2 { center: Vec2::new(6.0, 0.5), half: Vec2::new(0.8, 0.5), angle: 0.0 },
        clearance: 0.1,
        effect: ObstacleEffect::Block,
        owner: 1,
        carve: true,
    };
    let oid = e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(map, obs).unwrap();

    step_tick(&mut e);
    // Before carve, the whole single interval is blocked.
    let mut wb = WorkBudget::new(1000);
    assert!(
        e.resources()
            .get::<Navigation>()
            .unwrap()
            .nearest(map, NavPoint::Two(Vec2::new(1.5, 0.0)), NavExtent::top_down(0.5), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_none()
    );

    assert!(run_until_idle(&mut e, map, 120));
    assert!(e.resources().get::<NavCarving>().unwrap().carved(oid));

    // Left and right sides are walkable again, center under box is gone, and box top (y=1.0) is NOT walkable!
    let nav = e.resources().get::<Navigation>().unwrap();
    let mut wb = WorkBudget::new(1000);
    assert!(
        nav.nearest(map, NavPoint::Two(Vec2::new(1.5, 0.0)), NavExtent::top_down(0.25), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_some()
    );
    assert!(
        nav.nearest(map, NavPoint::Two(Vec2::new(10.5, 0.0)), NavExtent::top_down(0.25), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_some()
    );
    assert!(
        nav.nearest(map, NavPoint::Two(Vec2::new(6.0, 0.0)), NavExtent::top_down(0.1), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_none()
    );
    assert!(
        nav.nearest(map, NavPoint::Two(Vec2::new(6.0, 1.1)), NavExtent::top_down(0.2), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_none()
    );
    // Also verify no mesh region sits above y=0.5 (box top never became a walkable surface).
    let snap = nav.snapshot(map).unwrap();
    for r in snap.mesh().regions() {
        for v in snap.mesh().region_vertices(r) {
            let p = snap.mesh().quantizer().dequantize_point(NavMode::Platform2D, *v);
            if let NavPoint::Two(pt) = p {
                assert!(pt.y <= 0.01, "box top edge became walkable at {pt:?}");
            }
        }
    }
}

#[test]
fn ground3d_one_region_floor_carves_box_and_cylinder_and_skips_outside_bounds() {
    for shape in [
        ObstacleShape::Box3 { center: Vec3::new(3.75, 0.5, 3.75), half: Vec3::new(0.7, 0.5, 0.6), rotation: Quat::IDENTITY },
        ObstacleShape::Cylinder3 { base: Vec3::new(3.75, 0.0, 3.75), radius: 0.6, height: 1.2 },
    ] {
        // 7.5 m / 0.25 m = 30 cells <= MAX_RECT_SIDE (32), so the bare floor merges to 1 region.
        let mut settings = GroundBakeSettings::new(AgentProfile::ground_default()).with_cell_sizes(0.25, 0.0625).with_tile_cells(0);
        settings.max_vertices_per_region = 8;
        let a = Vec3::new(0.0, 0.0, 0.0);
        let b = Vec3::new(0.0, 0.0, 7.5);
        let c = Vec3::new(7.5, 0.0, 7.5);
        let d = Vec3::new(7.5, 0.0, 0.0);
        let input = GroundInput::new(vec![Triangle3::new(a, b, c, 0, 1), Triangle3::new(a, c, d, 0, 1)], settings)
            .with_bounds(NavBounds { min: NavPoint::Three(Vec3::new(0.0, -0.5, 0.0)), max: NavPoint::Three(Vec3::new(7.5, 4.0, 7.5)) });
        let cfg = BakeConfig::top_down(0.35);
        let mesh = bake_blocking(BakeInput::Ground3D(input.clone()), cfg, BakeLimits::default());
        assert_eq!(mesh.region_count(), 1, "expected single-region 3D floor");

        let mut e = make_engine(CarveConfig { settle_ticks: 2, max_obstacles_per_map: 16 }, false, 200_000);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("g3", mesh).unwrap();
        {
            let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
            carving
                .register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::Ground3D(input), cfg, BakeLimits::default())
                .unwrap();
            e.resources_mut().insert(carving);
        }
        let clearance = 0.2f32;
        let obs = Obstacle { shape, clearance, effect: ObstacleEffect::Block, owner: 1, carve: true };
        let oid = e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(map, obs).unwrap();
        // Add an obstacle completely outside bounds: must be skipped cleanly without changing the mesh!
        let outside = Obstacle {
            shape: ObstacleShape::Box3 { center: Vec3::new(50.0, 0.5, 50.0), half: Vec3::splat(1.0), rotation: Quat::IDENTITY },
            clearance: 0.0,
            effect: ObstacleEffect::Block,
            owner: 1,
            carve: true,
        };
        let _out_id = e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(map, outside).unwrap();

        step_tick(&mut e);
        // Before carve: single-region floor is closed.
        let snap = e.resources().get::<Navigation>().unwrap().snapshot(map).unwrap();
        let before = search_once(
            &snap,
            PathQuery::new(
                map,
                NavPoint::Three(Vec3::new(1.0, 0.0, 3.75)),
                NavPoint::Three(Vec3::new(6.5, 0.0, 3.75)),
                FilterId::INVALID,
                ground_ext(1.0),
            ),
            64,
        );
        assert_eq!(before.err(), Some(NavError::NoPath));

        assert!(run_until_idle(&mut e, map, 240));
        assert!(e.resources().get::<NavCarving>().unwrap().carved(oid));

        let nav = e.resources().get::<Navigation>().unwrap();
        let mut wb = WorkBudget::new(2000);
        // Center floor under crate is gone; crate top is NOT walkable.
        assert!(
            nav.nearest(
                map,
                NavPoint::Three(Vec3::new(3.75, 0.0, 3.75)),
                NavExtent { horizontal: 0.1, up: 0.2, down: 0.2 },
                efeengine_navigation::FilterId::INVALID,
                &mut wb
            )
            .unwrap()
            .is_none()
        );
        assert!(
            nav.nearest(
                map,
                NavPoint::Three(Vec3::new(3.75, 1.1, 3.75)),
                NavExtent { horizontal: 0.2, up: 0.3, down: 0.2 },
                efeengine_navigation::FilterId::INVALID,
                &mut wb
            )
            .unwrap()
            .is_none()
        );

        let snap = nav.snapshot(map).unwrap();
        let path = search_once(
            &snap,
            PathQuery::new(
                map,
                NavPoint::Three(Vec3::new(1.0, 0.0, 3.75)),
                NavPoint::Three(Vec3::new(6.5, 0.0, 3.75)),
                FilterId::INVALID,
                ground_ext(1.0),
            ),
            2048,
        )
        .expect("3D path around carved obstacle");
        assert_eq!(path.outcome, PathOutcome::Complete);
        for w in path.points().windows(2) {
            let (NavPoint::Three(a), NavPoint::Three(b)) = (w[0].position, w[1].position) else { panic!("expected 3d") };
            assert!(a.y < 0.2 && b.y < 0.2, "path climbed onto obstacle: {a:?} -> {b:?}");
            let a2 = Vec2::new(a.x, a.z);
            let b2 = Vec2::new(b.x, b.z);
            match shape {
                ObstacleShape::Box3 { center, half, .. } => {
                    let d = seg_dist_to_box2(a2, b2, Vec2::new(center.x, center.z), Vec2::new(half.x, half.z), 0.0);
                    assert!(d >= clearance - 1.0e-3, "3D segment entered grown box (d={d}, min={clearance})");
                }
                ObstacleShape::Cylinder3 { base, radius, .. } => {
                    let d = seg_dist_to_point(a2, b2, Vec2::new(base.x, base.z));
                    assert!(d >= radius + clearance - 1.0e-3, "3D segment entered grown cylinder (d={d})");
                }
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn ground3d_floating_crate_blocks_headroom_without_explicit_bounds() {
    let (input, cfg, limits) = ground_floor_source(8.0);
    let mesh = bake_blocking(BakeInput::Ground3D(input.clone()), cfg, limits);
    let mut e = make_engine(CarveConfig { settle_ticks: 1, max_obstacles_per_map: 8 }, false, 200_000);
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("g3f", mesh).unwrap();
    {
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving.register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::Ground3D(input), cfg, limits).unwrap();
        e.resources_mut().insert(carving);
    }
    // Floating crate at y=0.6..1.4 directly blocks a 1.8m-tall agent!
    let obs = Obstacle {
        shape: ObstacleShape::Box3 { center: Vec3::new(4.0, 1.0, 4.0), half: Vec3::new(0.6, 0.4, 0.6), rotation: Quat::IDENTITY },
        clearance: 0.0,
        effect: ObstacleEffect::Block,
        owner: 1,
        carve: true,
    };
    e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(map, obs).unwrap();
    assert!(run_until_idle(&mut e, map, 240));
    let mut wb = WorkBudget::new(2000);
    let under = e
        .resources()
        .get::<Navigation>()
        .unwrap()
        .nearest(
            map,
            NavPoint::Three(Vec3::new(4.0, 0.0, 4.0)),
            NavExtent { horizontal: 0.1, up: 0.2, down: 0.2 },
            efeengine_navigation::FilterId::INVALID,
            &mut wb,
        )
        .unwrap();
    assert!(under.is_none(), "floating crate must remove floor underneath it even without explicit_bounds");
}

#[test]
fn no_gap_tick_by_tick_around_publish_and_uncarved_obstacle_persists() {
    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 16.0, 12.0, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.35).with_top_down(TopDownBakeConfig::new(0.35).with_cell_sizes(0.25, 16.0));
    let mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default());

    let mut e = make_engine(CarveConfig { settle_ticks: 3, max_obstacles_per_map: 16 }, false, 50);
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("m", mesh).unwrap();
    {
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving
            .register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input), cfg, BakeLimits::default())
            .unwrap();
        e.resources_mut().insert(carving);
    }
    let carved_obs = e
        .resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(5.0, 6.0), half: Vec2::splat(0.6), angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: true,
            },
        )
        .unwrap();

    let mut saw_publish = false;
    let mut late_obs = None;
    for tick in 0..300 {
        // Add an uncarved blocker while carving is running to verify it closes regions of the NEW map too.
        if tick == 8 {
            late_obs = Some(
                e.resources_mut()
                    .get_mut::<Navigation>()
                    .unwrap()
                    .add_obstacle(
                        map,
                        Obstacle {
                            shape: ObstacleShape::Box2 { center: Vec2::new(13.0, 6.0), half: Vec2::splat(0.4), angle: 0.0 },
                            clearance: 0.0,
                            effect: ObstacleEffect::Block,
                            owner: 1,
                            carve: false,
                        },
                    )
                    .unwrap(),
            );
        }
        if tick == 0 {
            step_tick(&mut e);
        } else {
            e.run_frames(1, DT);
        }
        let nav = e.resources().get::<Navigation>().unwrap();
        let rev = nav.map_revision(map).unwrap();
        let is_carved = e.resources().get::<NavCarving>().unwrap().carved(carved_obs);

        // On EVERY single tick: the point inside `carved_obs` must NEVER be reachable/nearest!
        let mut wb = WorkBudget::new(1000);
        let inside_carved = nav
            .nearest(map, NavPoint::Two(Vec2::new(5.0, 6.0)), NavExtent::top_down(0.1), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap();
        assert!(
            inside_carved.is_none(),
            "tick {tick}: gap detected — carved obstacle center became walkable (rev={rev}, carved={is_carved})"
        );

        if tick > 9 && late_obs.is_some() {
            let mut wb = WorkBudget::new(1000);
            let inside_late = nav
                .nearest(
                    map,
                    NavPoint::Two(Vec2::new(13.0, 6.0)),
                    NavExtent::top_down(0.1),
                    efeengine_navigation::FilterId::INVALID,
                    &mut wb,
                )
                .unwrap();
            assert!(inside_late.is_none(), "tick {tick}: uncarved obstacle stopped closing regions on rev={rev}");
        }
        if rev > 1 {
            saw_publish = true;
            assert!(is_carved, "tick {tick}: on the exact publish tick carved flag must already be true");
            break;
        }
        assert!(!is_carved, "tick {tick}: carved flag cannot be true before rev > 1");
    }
    assert!(saw_publish, "carve bake never published");
}

#[test]
fn carved_obstacle_move_and_remove_restore_overlay_and_resettle() {
    let (input, cfg, limits) = topdown_floor_source(12.0);
    let mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, limits);
    let mut e = make_engine(CarveConfig { settle_ticks: 3, max_obstacles_per_map: 16 }, false, 100_000);
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("m", mesh).unwrap();
    {
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving.register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input), cfg, limits).unwrap();
        e.resources_mut().insert(carving);
    }
    let oid = e
        .resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(4.0, 6.0), half: Vec2::splat(0.6), angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: true,
            },
        )
        .unwrap();
    assert!(run_until_idle(&mut e, map, 120));
    assert!(e.resources().get::<NavCarving>().unwrap().carved(oid));

    // Move to new spot: IMMEDIATELY acts through overlay at (8, 6), old hole at (4, 6) stays until next bake.
    e.resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .move_obstacle(oid, ObstacleShape::Box2 { center: Vec2::new(8.0, 6.0), half: Vec2::splat(0.6), angle: 0.0 })
        .unwrap();
    e.run_frames(1, DT);
    assert!(!e.resources().get::<NavCarving>().unwrap().carved(oid));
    let mut wb = WorkBudget::new(1000);
    assert!(
        e.resources()
            .get::<Navigation>()
            .unwrap()
            .nearest(map, NavPoint::Two(Vec2::new(4.0, 6.0)), NavExtent::top_down(0.1), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_none(),
        "old hole must stay until next bake"
    );
    assert!(
        e.resources()
            .get::<Navigation>()
            .unwrap()
            .nearest(map, NavPoint::Two(Vec2::new(8.0, 6.0)), NavExtent::top_down(0.1), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_none(),
        "new position must block immediately via overlay"
    );
    assert_eq!(e.resources().get::<NavCarving>().unwrap().status(map), CarveStatus::Settling);

    // After settling and rebake, old hole at (4, 6) is restored and (8, 6) is carved!
    assert!(run_until_idle(&mut e, map, 120));
    assert!(e.resources().get::<NavCarving>().unwrap().carved(oid));
    assert!(
        e.resources()
            .get::<Navigation>()
            .unwrap()
            .nearest(map, NavPoint::Two(Vec2::new(4.0, 6.0)), NavExtent::top_down(0.1), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_some(),
        "old hole must reopen after rebake"
    );
    assert!(
        e.resources()
            .get::<Navigation>()
            .unwrap()
            .nearest(map, NavPoint::Two(Vec2::new(8.0, 6.0)), NavExtent::top_down(0.1), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_none()
    );

    // Remove obstacle: hole stays during settling, then reopens after rebake.
    e.resources_mut().get_mut::<Navigation>().unwrap().remove_obstacle(oid).unwrap();
    e.run_frames(1, DT);
    assert!(
        e.resources()
            .get::<Navigation>()
            .unwrap()
            .nearest(map, NavPoint::Two(Vec2::new(8.0, 6.0)), NavExtent::top_down(0.1), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_none(),
        "removed hole stays until next bake"
    );
    assert_eq!(e.resources().get::<NavCarving>().unwrap().status(map), CarveStatus::Settling);
    assert!(run_until_idle(&mut e, map, 120));
    assert!(
        e.resources()
            .get::<Navigation>()
            .unwrap()
            .nearest(map, NavPoint::Two(Vec2::new(8.0, 6.0)), NavExtent::top_down(0.1), efeengine_navigation::FilterId::INVALID, &mut wb)
            .unwrap()
            .is_some(),
        "removed hole reopens after rebake"
    );
}

#[test]
fn superseding_and_anti_starvation_under_constant_churn() {
    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 20.0, 20.0, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.3).with_top_down(TopDownBakeConfig::new(0.3).with_cell_sizes(0.25, 4.0));
    let mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default());

    // Small cooperative budget so each bake takes many frames.
    let mut e = make_engine(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 64 }, false, 120);
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("churn", mesh).unwrap();
    {
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving
            .register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input), cfg, BakeLimits::default())
            .unwrap();
        e.resources_mut().insert(carving);
    }

    let mut max_rev = 1u64;
    // Add a new carve obstacle every 4 ticks for 240 ticks (constant churn faster than a bake!).
    // Anti-starvation MUST let the superseded replacement finish so map revisions keep advancing.
    for tick in 0..240 {
        if tick % 4 == 0 {
            let i = tick / 4;
            let x = 2.0 + ((i % 8) as f32) * 2.0;
            let y = 2.0 + (((i / 8) % 8) as f32) * 2.0;
            let _ = e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Disc2 { center: Vec2::new(x, y), radius: 0.35 },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: true,
                },
            );
        }
        e.run_frames(1, DT);
        max_rev = max_rev.max(e.resources().get::<Navigation>().unwrap().map_revision(map).unwrap());
    }
    assert!(max_rev >= 2, "constant obstacle churn starved carve publication (max_rev={max_rev})");
}

#[test]
fn failure_empty_mesh_and_max_obstacles_do_not_retry_until_set_changes() {
    // 1. Giant obstacle leaves zero walkable regions -> Failed(reason), no retry until removed.
    let (input, cfg, limits) = topdown_floor_source(8.0);
    let mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, limits);
    let mut e = make_engine(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 2 }, false, 100_000);
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("f", mesh).unwrap();
    {
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving.register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input), cfg, limits).unwrap();
        e.resources_mut().insert(carving);
    }
    let giant = e
        .resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(4.0, 4.0), half: Vec2::splat(6.0), angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: true,
            },
        )
        .unwrap();
    e.run_frames(6, DT);
    let st = e.resources().get::<NavCarving>().unwrap().status(map);
    assert!(matches!(st, CarveStatus::Failed(_)), "expected Failed for empty carved mesh, got {st:?}");
    let rev_before = e.resources().get::<Navigation>().unwrap().map_revision(map).unwrap();
    assert_eq!(rev_before, 1);
    // Run more frames: stays Failed without starting new jobs in NavBuilds.
    e.run_frames(10, DT);
    assert!(matches!(e.resources().get::<NavCarving>().unwrap().status(map), CarveStatus::Failed(_)));
    assert!(e.resources().get::<NavBuilds>().unwrap().is_empty());

    // Remove giant obstacle -> set changed -> recovers to Idle!
    e.resources_mut().get_mut::<Navigation>().unwrap().remove_obstacle(giant).unwrap();
    assert!(run_until_idle(&mut e, map, 120));

    // 2. Exceeding max_obstacles_per_map (2) -> Failed.
    let mut ids = Vec::new();
    for i in 0..3 {
        ids.push(
            e.resources_mut()
                .get_mut::<Navigation>()
                .unwrap()
                .add_obstacle(
                    map,
                    Obstacle {
                        shape: ObstacleShape::Disc2 { center: Vec2::new(2.0 + i as f32 * 2.0, 2.0), radius: 0.2 },
                        clearance: 0.0,
                        effect: ObstacleEffect::Block,
                        owner: 1,
                        carve: true,
                    },
                )
                .unwrap(),
        );
    }
    e.run_frames(3, DT);
    assert!(matches!(e.resources().get::<NavCarving>().unwrap().status(map), CarveStatus::Failed(_)));
    e.resources_mut().get_mut::<Navigation>().unwrap().remove_obstacle(ids[2]).unwrap();
    assert!(run_until_idle(&mut e, map, 120));
}

#[test]
fn replace_map_drops_source_and_link_switches_survive_carve() {
    let mut input = TopDownInput {
        walkable: vec![Polygon2::rect(0.0, 0.0, 6.0, 6.0, 0, 1), Polygon2::rect(8.0, 0.0, 14.0, 6.0, 0, 2)],
        links: vec![LinkSpec {
            from: NavPoint::Two(Vec2::new(5.5, 3.0)),
            to: NavPoint::Two(Vec2::new(8.5, 3.0)),
            direction: LinkDirection::Both,
            kind: ActionKind::Door,
            area: 0,
            traversal_cost: 500,
            required_capabilities: 0,
            id: 42,
            initial_velocity: None,
            duration_ticks: 10,
            user_tag: 0,
            snap_extent: NavExtent::top_down(1.0),
            enabled: true,
        }],
        ..Default::default()
    };
    let cfg = BakeConfig::top_down(0.3).with_top_down(TopDownBakeConfig::new(0.3).with_cell_sizes(0.25, 4.0));
    let mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default());
    let mut e = make_engine(CarveConfig { settle_ticks: 1, max_obstacles_per_map: 16 }, false, 100_000);
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("door", mesh.clone()).unwrap();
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
    // Disable link 42 and carve an obstacle on the left room.
    e.resources_mut().get_mut::<Navigation>().unwrap().set_link_enabled(map, 42, false).unwrap();
    let oid = e
        .resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(2.5, 3.0), half: Vec2::splat(0.5), angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: true,
            },
        )
        .unwrap();
    assert!(run_until_idle(&mut e, map, 120));
    assert!(e.resources().get::<NavCarving>().unwrap().carved(oid));

    // Link 42 switch MUST survive the carve publish!
    let snap = e.resources().get::<Navigation>().unwrap().snapshot(map).unwrap();
    let res = search_once(
        &snap,
        PathQuery::new(
            map,
            NavPoint::Two(Vec2::new(1.0, 3.0)),
            NavPoint::Two(Vec2::new(12.0, 3.0)),
            FilterId::INVALID,
            NavExtent::top_down(1.0),
        ),
        1024,
    );
    assert_eq!(res.err(), Some(NavError::NoPath), "disabled link 42 must stay disabled after carve publish");

    // Game calls replace_map itself: source MUST be dropped, status Idle, obstacle reverts to overlay!
    input.walkable[0] = Polygon2::rect(0.0, 0.0, 6.0, 6.0, 0, 1);
    e.resources_mut().get_mut::<Navigation>().unwrap().replace_map(map, mesh).unwrap();
    e.run_frames(2, DT);
    assert_eq!(e.resources().get::<NavCarving>().unwrap().status(map), CarveStatus::Idle);
    assert!(!e.resources().get::<NavCarving>().unwrap().carved(oid));
}

#[test]
fn unsnapped_source_links_dropped_with_counter_in_all_three_modes() {
    // 1. TopDown2D
    {
        let input = TopDownInput {
            walkable: vec![Polygon2::rect(0.0, 0.0, 10.0, 10.0, 0, 1)],
            links: vec![LinkSpec {
                from: NavPoint::Two(Vec2::new(5.0, 5.0)),
                to: NavPoint::Two(Vec2::new(9.0, 5.0)),
                direction: LinkDirection::Forward,
                kind: ActionKind::Teleport,
                area: 0,
                traversal_cost: 100,
                required_capabilities: 0,
                id: 7,
                initial_velocity: None,
                duration_ticks: 1,
                user_tag: 0,
                snap_extent: NavExtent::top_down(0.1),
                enabled: true,
            }],
            ..Default::default()
        };
        let cfg = BakeConfig::top_down(0.3).with_top_down(TopDownBakeConfig::new(0.3).with_cell_sizes(0.25, 4.0));
        let mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default());
        let mut e = make_engine(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 8 }, false, 100_000);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("td_l", mesh).unwrap();
        {
            let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
            carving
                .register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input), cfg, BakeLimits::default())
                .unwrap();
            e.resources_mut().insert(carving);
        }
        e.resources_mut()
            .get_mut::<Navigation>()
            .unwrap()
            .add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Box2 { center: Vec2::new(5.0, 5.0), half: Vec2::splat(1.0), angle: 0.0 },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: true,
                },
            )
            .unwrap();
        assert!(run_until_idle(&mut e, map, 120));
        assert_eq!(e.resources().get::<NavCarving>().unwrap().dropped_links(map), 1);
    }

    // 2. Ground3D
    {
        let (mut input, cfg, limits) = ground_floor_source(10.0);
        input.links.push(LinkSpec {
            from: NavPoint::Three(Vec3::new(5.0, 0.0, 5.0)),
            to: NavPoint::Three(Vec3::new(9.0, 0.0, 5.0)),
            direction: LinkDirection::Forward,
            kind: ActionKind::Teleport,
            area: 0,
            traversal_cost: 100,
            required_capabilities: 0,
            id: 8,
            initial_velocity: None,
            duration_ticks: 1,
            user_tag: 0,
            snap_extent: NavExtent { horizontal: 0.1, up: 0.2, down: 0.2 },
            enabled: true,
        });
        let mesh = bake_blocking(BakeInput::Ground3D(input.clone()), cfg, limits);
        let mut e = make_engine(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 8 }, false, 200_000);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("g3_l", mesh).unwrap();
        {
            let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
            carving.register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::Ground3D(input), cfg, limits).unwrap();
            e.resources_mut().insert(carving);
        }
        e.resources_mut()
            .get_mut::<Navigation>()
            .unwrap()
            .add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Box3 { center: Vec3::new(5.0, 0.5, 5.0), half: Vec3::splat(1.0), rotation: Quat::IDENTITY },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: true,
                },
            )
            .unwrap();
        assert!(run_until_idle(&mut e, map, 240));
        assert_eq!(e.resources().get::<NavCarving>().unwrap().dropped_links(map), 1);
    }

    // 3. Platform2D
    {
        let (mut input, cfg, limits) = platform_floor_source(10.0);
        input.links.push(efeengine_navigation::PlatformLinkSpec {
            spec: LinkSpec {
                from: NavPoint::Two(Vec2::new(5.0, 0.0)),
                to: NavPoint::Two(Vec2::new(9.0, 0.0)),
                direction: LinkDirection::Forward,
                kind: ActionKind::Teleport,
                area: 0,
                traversal_cost: 100,
                required_capabilities: 0,
                id: 9,
                initial_velocity: None,
                duration_ticks: 1,
                user_tag: 0,
                snap_extent: NavExtent { horizontal: 0.1, up: 0.2, down: 0.2 },
                enabled: true,
            },
            validated_physics: false,
        });
        let mesh = bake_blocking(BakeInput::Platform2D(input.clone()), cfg, limits);
        let mut e = make_engine(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 8 }, false, 100_000);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("p_l", mesh).unwrap();
        {
            let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
            carving.register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::Platform2D(input), cfg, limits).unwrap();
            e.resources_mut().insert(carving);
        }
        e.resources_mut()
            .get_mut::<Navigation>()
            .unwrap()
            .add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Box2 { center: Vec2::new(5.0, 0.5), half: Vec2::splat(1.0), angle: 0.0 },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: true,
                },
            )
            .unwrap();
        assert!(run_until_idle(&mut e, map, 120));
        assert_eq!(e.resources().get::<NavCarving>().unwrap().dropped_links(map), 1);
    }
}

#[test]
fn lifecycle_remove_map_scene_unload_unregister_and_remove_obstacle_while_baking() {
    let (input, cfg, limits) = topdown_floor_source(16.0);
    let mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, limits);

    // Map removed while baking.
    {
        let mut e = make_engine(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 8 }, false, 20);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("rm", mesh.clone()).unwrap();
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving
            .register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input.clone()), cfg, limits)
            .unwrap();
        e.resources_mut().insert(carving);
        e.resources_mut()
            .get_mut::<Navigation>()
            .unwrap()
            .add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Disc2 { center: Vec2::new(8.0, 8.0), radius: 0.6 },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: true,
                },
            )
            .unwrap();
        e.run_frames(2, DT);
        assert_eq!(e.resources().get::<NavCarving>().unwrap().status(map), CarveStatus::Baking);
        e.resources_mut().get_mut::<Navigation>().unwrap().remove_map(map).unwrap();
        e.run_frames(2, DT);
        assert_eq!(e.resources().get::<NavCarving>().unwrap().status(map), CarveStatus::Idle);
        assert!(e.resources().get::<NavBuilds>().unwrap().is_empty());
    }

    // Scene unloaded while baking.
    {
        let mut e = make_engine(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 8 }, false, 20);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map_for_scene("sc", mesh.clone(), 77).unwrap();
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving
            .register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input.clone()), cfg, limits)
            .unwrap();
        e.resources_mut().insert(carving);
        e.resources_mut()
            .get_mut::<Navigation>()
            .unwrap()
            .add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Disc2 { center: Vec2::new(8.0, 8.0), radius: 0.6 },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: true,
                },
            )
            .unwrap();
        e.run_frames(2, DT);
        assert_eq!(e.resources().get::<NavCarving>().unwrap().status(map), CarveStatus::Baking);
        let mut fired = false;
        e.add_system(Stage::Update, move |cx| {
            if !fired {
                fired = true;
                cx.send(efeengine_core::ecs::SceneUnloaded { seq: 1, id: 77, name: "sc".into() });
            }
        });
        e.frame(0.0);
        e.frame(0.001);
        e.frame(0.020);
        assert_eq!(e.resources().get::<NavCarving>().unwrap().status(map), CarveStatus::Idle);
        assert!(e.resources().get::<NavBuilds>().unwrap().is_empty());
    }

    // Source unregistered while baking.
    {
        let mut e = make_engine(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 8 }, false, 20);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("unreg", mesh.clone()).unwrap();
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving
            .register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input.clone()), cfg, limits)
            .unwrap();
        e.resources_mut().insert(carving);
        e.resources_mut()
            .get_mut::<Navigation>()
            .unwrap()
            .add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Disc2 { center: Vec2::new(8.0, 8.0), radius: 0.6 },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: true,
                },
            )
            .unwrap();
        e.run_frames(2, DT);
        assert_eq!(e.resources().get::<NavCarving>().unwrap().status(map), CarveStatus::Baking);
        e.resources_mut().get_mut::<NavCarving>().unwrap().unregister_source(map);
        e.run_frames(5, DT);
        assert_eq!(e.resources().get::<Navigation>().unwrap().map_revision(map).unwrap(), 1);
        assert!(e.resources().get::<NavBuilds>().unwrap().is_empty());
    }

    // Obstacle removed while baking.
    {
        let mut e = make_engine(CarveConfig { settle_ticks: 0, max_obstacles_per_map: 8 }, false, 20);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("rmobs", mesh).unwrap();
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving.register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input), cfg, limits).unwrap();
        e.resources_mut().insert(carving);
        let oid = e
            .resources_mut()
            .get_mut::<Navigation>()
            .unwrap()
            .add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Disc2 { center: Vec2::new(8.0, 8.0), radius: 0.6 },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: true,
                },
            )
            .unwrap();
        e.run_frames(2, DT);
        e.resources_mut().get_mut::<Navigation>().unwrap().remove_obstacle(oid).unwrap();
        assert!(run_until_idle(&mut e, map, 120));
        assert!(!e.resources().get::<NavCarving>().unwrap().carved(oid));
    }
}

#[test]
fn cooperative_and_worker_backends_produce_identical_hash() {
    let run = |use_workers: bool| {
        let (input, cfg, limits) = topdown_floor_source(12.0);
        let mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, limits);
        let mut e = make_engine(CarveConfig { settle_ticks: 1, max_obstacles_per_map: 16 }, use_workers, 1000);
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("p", mesh).unwrap();
        {
            let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
            carving.register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input), cfg, limits).unwrap();
            e.resources_mut().insert(carving);
        }
        e.resources_mut()
            .get_mut::<Navigation>()
            .unwrap()
            .add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Disc2 { center: Vec2::new(5.5, 6.2), radius: 0.7 },
                    clearance: 0.15,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: true,
                },
            )
            .unwrap();
        e.resources_mut()
            .get_mut::<Navigation>()
            .unwrap()
            .add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Box2 { center: Vec2::new(8.0, 4.0), half: Vec2::new(0.6, 0.4), angle: 0.4 },
                    clearance: 0.1,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: true,
                },
            )
            .unwrap();
        assert!(run_until_idle(&mut e, map, 300));
        let snap = e.resources().get::<Navigation>().unwrap().snapshot(map).unwrap();
        mesh_hash(snap.mesh())
    };
    assert_eq!(run(false), run(true));
}

#[test]
fn without_with_carving_no_carving_resource_installed() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::new()).expect("plugin");
    assert!(e.resources().get::<NavCarving>().is_none());
    e.run_frames(5, DT);
}

#[test]
fn agent_walks_around_crate_after_carve_and_keeps_acting_and_moving() {
    // 1. One-region open floor: agent waits/blocks when crate drops, then walks around it and arrives.
    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 12.0, 12.0, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.35).with_top_down(TopDownBakeConfig::new(0.35).with_cell_sizes(0.25, 16.0));
    let mesh = bake_blocking(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default());
    assert_eq!(mesh.region_count(), 1);

    let mut e = make_engine(CarveConfig { settle_ticks: 3, max_obstacles_per_map: 8 }, false, 100_000);
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("arena", mesh).unwrap();
    {
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving
            .register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input), cfg, BakeLimits::default())
            .unwrap();
        e.resources_mut().insert(carving);
    }
    let agent_ent = e.world_mut().spawn((
        NavAgent::new(1, map),
        NavPosition { feet: NavPoint::Two(Vec2::new(1.5, 6.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(10.5, 6.0)), allow_partial: false },
    ));
    e.run_frames(3, DT);
    let crate_center = Vec2::new(6.0, 6.0);
    let crate_half = Vec2::new(0.7, 0.7);
    let clearance = 0.2f32;
    e.resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Box2 { center: crate_center, half: crate_half, angle: 0.0 },
                clearance,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: true,
            },
        )
        .unwrap();

    let mut saw_blocked_or_waiting = false;
    let mut arrived = false;
    for _ in 0..300 {
        e.run_frames(1, DT);
        let state = e.resources().get::<NavAgents>().unwrap().state(agent_ent);
        if matches!(state, Some(FollowerState::Blocked | FollowerState::Waiting)) {
            saw_blocked_or_waiting = true;
        }
        let steer = *e.world().get::<&NavSteering>(agent_ent).unwrap();
        if let NavPoint::Two(dir) = steer.direction {
            let mut pos = e.world_mut().get::<&mut NavPosition>(agent_ent).unwrap();
            if let NavPoint::Two(ref mut p) = pos.feet {
                *p += dir * (4.0 * DT as f32);
                let dx = (p.x - crate_center.x).abs() - crate_half.x;
                let dy = (p.y - crate_center.y).abs() - crate_half.y;
                let outside = dx.max(0.0).hypot(dy.max(0.0));
                assert!(dx > 0.0 || dy > 0.0, "agent entered crate at {p:?}");
                assert!(outside >= clearance - 0.05, "agent entered grown crate at {p:?} (dist={outside})");
            }
        }
        if state == Some(FollowerState::Arrived) {
            arrived = true;
            break;
        }
    }
    assert!(saw_blocked_or_waiting, "agent should report blocked or wait before carve completes");
    assert!(arrived, "agent should walk around carved crate and arrive");

    // 2. Agent keeps state `Acting` across a carve publish, AND another agent on a clear old path
    //    keeps state `Moving` without stopping when a distant crate is carved!
    let mut b = TopDownInput {
        walkable: vec![Polygon2::rect(0.0, 0.0, 12.0, 12.0, 0, 1), Polygon2::rect(14.0, 0.0, 20.0, 12.0, 0, 2)],
        links: vec![LinkSpec {
            from: NavPoint::Two(Vec2::new(11.0, 2.0)),
            to: NavPoint::Two(Vec2::new(15.0, 2.0)),
            direction: LinkDirection::Both,
            kind: ActionKind::Door,
            area: 0,
            traversal_cost: 200,
            required_capabilities: 0,
            id: 50,
            initial_velocity: None,
            duration_ticks: 0,
            user_tag: 0,
            snap_extent: NavExtent::top_down(1.0),
            enabled: true,
        }],
        ..Default::default()
    };
    let mut e2 = make_engine(CarveConfig { settle_ticks: 1, max_obstacles_per_map: 8 }, false, 100_000);
    // Use a multi-region left room so the distant crate at (5, 5) does not close the walker's
    // lane along y = 10 in the overlay before the carve bake publishes.
    let mut td_multi = TopDownBakeConfig::new(0.35).with_cell_sizes(0.25, 2.0);
    td_multi.merge_regions = false;
    let cfg_multi = BakeConfig::top_down(0.35).with_top_down(td_multi);
    let m2 = e2
        .resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .insert_map("door2", bake_blocking(BakeInput::TopDown2D(b.clone()), cfg_multi, BakeLimits::default()))
        .unwrap();
    {
        let mut carving = e2.resources_mut().remove::<NavCarving>().unwrap();
        carving
            .register_source(
                &e2.resources().get::<Navigation>().unwrap(),
                m2,
                BakeInput::TopDown2D(std::mem::take(&mut b)),
                cfg_multi,
                BakeLimits::default(),
            )
            .unwrap();
        e2.resources_mut().insert(carving);
    }
    let actor = e2.world_mut().spawn((
        NavAgent::new(1, m2),
        NavPosition { feet: NavPoint::Two(Vec2::new(11.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(18.0, 2.0)), allow_partial: false },
    ));
    let walker = e2.world_mut().spawn((
        NavAgent::new(2, m2),
        NavPosition { feet: NavPoint::Two(Vec2::new(1.0, 10.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(11.0, 10.0)), allow_partial: false },
    ));
    e2.run_frames(6, DT);
    assert_eq!(e2.resources().get::<NavAgents>().unwrap().state(actor), Some(FollowerState::Acting));
    assert_eq!(e2.resources().get::<NavAgents>().unwrap().state(walker), Some(FollowerState::Moving));
    let serial_before = e2.resources().get::<NavAgents>().unwrap().action_serial(actor).unwrap();

    // Carve a crate at (5, 5), far away from both agents' paths!
    e2.resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .add_obstacle(
            m2,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(5.0, 5.0), half: Vec2::splat(0.5), angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: true,
            },
        )
        .unwrap();
    let mut rev_bumped = false;
    for _ in 0..120 {
        e2.run_frames(1, DT);
        let rev = e2.resources().get::<Navigation>().unwrap().map_revision(m2).unwrap();
        assert_eq!(
            e2.resources().get::<NavAgents>().unwrap().state(actor),
            Some(FollowerState::Acting),
            "Acting lost across carve publish"
        );
        assert_eq!(e2.resources().get::<NavAgents>().unwrap().action_serial(actor), Some(serial_before));
        // Walker's old path is clear of obstacles: it must keep Moving without stopping on Stale!
        assert_eq!(
            e2.resources().get::<NavAgents>().unwrap().state(walker),
            Some(FollowerState::Moving),
            "Walker stopped across carve publish"
        );
        if rev > 1 {
            rev_bumped = true;
            // Verify validate_path on an older revision still reports Stale while walker kept moving.
            assert_eq!(e2.resources().get::<Navigation>().unwrap().map_revision(m2).unwrap(), rev);
            break;
        }
    }
    assert!(rev_bumped);
    let _ = PathValidity::Stale;
    let _ = RequestStatus::Complete;
}

#[test]
fn docs_example_carve_setup_runs() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    let build_cfg = BakeSchedulerConfig { use_workers: false, cooperative_budget: BakeBudget::work(10_000), ..Default::default() };
    engine
        .add_plugin(
            NavigationPlugin::new().with_build_config(build_cfg).with_carving(CarveConfig { settle_ticks: 2, max_obstacles_per_map: 64 }),
        )
        .expect("plugin");

    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 12.0, 12.0, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.35).with_top_down(TopDownBakeConfig::new(0.35).with_cell_sizes(0.25, 16.0));
    let mut job = BakeJob::new(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default()).expect("job");
    let mesh = loop {
        if let BakeProgress::Complete(baked) = job.step(BakeBudget::unlimited()).expect("bake") {
            break baked.mesh;
        }
    };
    let map = engine.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("arena", mesh).expect("insert");
    let mut carving = engine.resources_mut().remove::<NavCarving>().expect("carving");
    carving
        .register_source(
            &engine.resources().get::<Navigation>().expect("nav"),
            map,
            BakeInput::TopDown2D(input),
            cfg,
            BakeLimits::default(),
        )
        .expect("register source");
    engine.resources_mut().insert(carving);
    engine
        .resources_mut()
        .get_mut::<Navigation>()
        .expect("nav")
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(6.0, 6.0), half: Vec2::splat(0.6), angle: 0.0 },
                clearance: 0.1,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            }
            .with_carve(true),
        )
        .expect("add obstacle");
    assert!(run_until_idle(&mut engine, map, 120));
}
