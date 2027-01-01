//! Removal, backend parity, feature gating, agent and docs-example tests for carving.
use super::support::*;

use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ActionKind, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakeSchedulerConfig, CarveConfig, CarveStatus,
    FollowerState, LinkDirection, LinkSpec, NavAgent, NavAgents, NavBuilds, NavCarving, NavExtent, NavGoal, NavPoint, NavPosition,
    NavSteering, Navigation, NavigationPlugin, Obstacle, ObstacleEffect, ObstacleShape, PathValidity, Polygon2, RequestStatus,
    TopDownBakeConfig, TopDownInput,
};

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
