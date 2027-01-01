//! Lifecycle, no-gap publish, move/remove, superseding, failure and link tests for carving.
use super::support::*;

use efeengine_core::math::{Quat, Vec2, Vec3};
use efeengine_navigation::{
    ActionKind, BakeConfig, BakeInput, BakeLimits, CarveConfig, CarveStatus, FilterId, LinkDirection, LinkSpec, NavBuilds, NavCarving,
    NavError, NavExtent, NavPoint, Navigation, Obstacle, ObstacleEffect, ObstacleShape, PathQuery, Polygon2, TopDownBakeConfig,
    TopDownInput, WorkBudget,
};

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
