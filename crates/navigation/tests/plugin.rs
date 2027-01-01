//! Tests for `NavigationPlugin`: empty plugin does no work, scene unload lifetime cleans up
//! scene-bound maps and requests (even on 0-step frames), and fixed-tick completion is identical
//! across 30, 60 and 144 Hz render frame rates.

use efeengine_core::ecs::SceneUnloaded;
use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_navigation::{
    AgentProfile, FilterId, NavConfig, NavExtent, NavGraphBuilder, NavMode, NavPoint, Navigation, NavigationPlugin, PathQuery,
    RequestPriority, RequestStatus, TransitionSpec,
};

fn build_chain_2d(len: usize) -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
    let mut ids = Vec::new();
    for i in 0..len {
        ids.push(b.add_waypoint(NavPoint::Two(Vec2::new(i as f32 * 2.0, 0.0)), 0).unwrap());
    }
    for pair in ids.windows(2) {
        b.connect_both(pair[0], pair[1], TransitionSpec::waypoint_edge()).unwrap();
    }
    b.build().unwrap()
}

fn test_cfg() -> NavConfig {
    NavConfig {
        max_requests: 64,
        max_requests_per_owner: 64,
        concurrent_searches: 4,
        urgent_reserved_searches: 1,
        work_per_tick: 8,
        max_work_per_frame: 64,
        work_per_request_turn: 4,
        max_states_per_request: 128,
        max_path_points: 64,
        max_corridor_transitions: 64,
        result_ttl_ticks: None,
        max_obstacles: 1024,
    }
}

#[test]
fn empty_plugin_performs_no_search_work() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(NavigationPlugin::with_config(test_cfg())).expect("nav plugin");
    engine.run_frames(20, 1.0 / 60.0);

    let nav = engine.resources().get::<Navigation>().expect("Navigation resource");
    assert_eq!(nav.stats().maps, 0);
    assert_eq!(nav.stats().total_work, 0);
    assert_eq!(nav.stats().scratch_allocated, 0);
    assert_eq!(nav.stats().current_tick, 19);
}

#[test]
fn scene_unload_removes_only_unloaded_scene_maps_and_stales_requests() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(NavigationPlugin::with_config(test_cfg())).expect("nav plugin");

    let (scene_a_map, scene_b_map, req_a, req_b) = {
        let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
        let a = nav.insert_map_for_scene("scene_a", build_chain_2d(10), 1).unwrap();
        let b = nav.insert_map_for_scene("scene_b", build_chain_2d(10), 2).unwrap();
        let qa =
            PathQuery::new(a, NavPoint::Two(Vec2::ZERO), NavPoint::Two(Vec2::new(18.0, 0.0)), FilterId::INVALID, NavExtent::top_down(0.5));
        let qb =
            PathQuery::new(b, NavPoint::Two(Vec2::ZERO), NavPoint::Two(Vec2::new(18.0, 0.0)), FilterId::INVALID, NavExtent::top_down(0.5));
        let ra = nav.request_path(qa).unwrap();
        let rb = nav.request_path(qb).unwrap();
        (a, b, ra, rb)
    };

    // Simulate a SceneUnloaded event queued during Update (becomes readable on the next frame's PreUpdate).
    let mut fired = false;
    engine.add_system(Stage::Update, move |cx| {
        if !fired {
            fired = true;
            cx.send(SceneUnloaded { seq: 1, id: 1, name: "a".into() });
        }
    });
    engine.frame(0.0);
    // Tiny 0-step frame captures SceneUnloaded into Navigation's pending queue before it expires.
    engine.frame(0.001);
    assert!(engine.resources().get::<Navigation>().unwrap().map("scene_a").is_some(), "staged until FixedUpdate publish");
    // Next fixed step publishes the staged unload transaction.
    engine.frame(0.020);

    let nav = engine.resources().get::<Navigation>().unwrap();
    assert!(nav.map("scene_a").is_none(), "scene_a map must be unloaded");
    assert_eq!(nav.map("scene_b"), Some(scene_b_map), "scene_b map must remain live");
    assert_eq!(nav.status(req_a).unwrap(), RequestStatus::Stale);
    assert!(nav.status(req_b).unwrap().is_pending() || nav.status(req_b).unwrap() == RequestStatus::Complete);
    assert_eq!(nav.snapshot(scene_a_map).err(), Some(efeengine_navigation::NavError::InvalidHandle));
}

#[test]
fn fixed_tick_completion_is_identical_across_30_60_and_144_hz() {
    let run_at_fps = |fps: f64| {
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
        engine.add_plugin(NavigationPlugin::with_config(test_cfg())).expect("nav plugin");
        let reqs: Vec<_> = {
            let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
            let map = nav.insert_map("arena", build_chain_2d(10)).unwrap();
            (0..6u64)
                .map(|owner| {
                    let mut q = PathQuery::new(
                        map,
                        NavPoint::Two(Vec2::ZERO),
                        NavPoint::Two(Vec2::new(18.0, 0.0)),
                        FilterId::INVALID,
                        NavExtent::top_down(0.5),
                    );
                    q.priority = if owner == 5 { RequestPriority::Urgent } else { RequestPriority::Normal };
                    q.owner = owner;
                    nav.request_path(q).unwrap()
                })
                .collect()
        };

        let ticks_shared = std::sync::Arc::new(std::sync::Mutex::new(vec![0u64; reqs.len()]));
        let reqs_obs = reqs.clone();
        let ticks_obs = ticks_shared.clone();
        engine
            .add_system(Stage::FixedUpdate, move |cx| {
                if let Some(nav) = cx.resources.get::<Navigation>() {
                    let mut ticks = ticks_obs.lock().unwrap();
                    for (i, &id) in reqs_obs.iter().enumerate() {
                        if ticks[i] == 0 && nav.status(id).unwrap().is_terminal() {
                            ticks[i] = nav.stats().current_tick;
                        }
                    }
                }
            })
            .order(order::EARLY + 31);

        let dt = 1.0 / fps;
        let frames = (fps * 2.0).ceil() as usize;
        for f in 0..frames {
            engine.frame((f as f64) * dt);
            if ticks_shared.lock().unwrap().iter().all(|&t| t > 0) {
                break;
            }
        }
        let finish_ticks = ticks_shared.lock().unwrap().clone();
        let nav = engine.resources().get::<Navigation>().unwrap();
        let results: Vec<_> = reqs
            .iter()
            .enumerate()
            .map(|(i, &id)| {
                let p = nav.path(id).unwrap();
                (finish_ticks[i], p.graph_cost, p.points().len())
            })
            .collect();
        assert!(finish_ticks.iter().all(|&t| t > 0), "fps={fps} did not complete: {finish_ticks:?}");
        results
    };

    let r30 = run_at_fps(30.0);
    let r60 = run_at_fps(60.0);
    let r144 = run_at_fps(144.0);
    assert_eq!(r30, r60, "30 Hz vs 60 Hz diverged");
    assert_eq!(r60, r144, "60 Hz vs 144 Hz diverged");
}
