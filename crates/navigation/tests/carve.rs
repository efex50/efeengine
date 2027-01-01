//! Functional, geometric, lifecycle, anti-starvation, link-switch, parity and agent tests for
//! WP12 part 2: precise holes around resting obstacles (`NavCarving`).
#[path = "carve/integration.rs"]
mod integration;
#[path = "carve/lifecycle.rs"]
mod lifecycle;
#[path = "carve/support.rs"]
mod support;
use support::*;

use efeengine_core::math::{Quat, Vec2, Vec3};
use efeengine_navigation::{
    AgentProfile, BakeConfig, BakeError, BakeInput, BakeLimits, CarveConfig, FilterId, GroundBakeSettings, GroundInput, NavBounds,
    NavCarving, NavError, NavExtent, NavMode, NavPoint, Navigation, NormalizedGround3D, NormalizedTopDown, Obstacle, ObstacleEffect,
    ObstacleShape, PathOutcome, PathQuery, Polygon2, TopDownBakeConfig, TopDownInput, Triangle3, WorkBudget,
};
use std::sync::Arc;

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
