//! Headless integration tests for `examples/navigation`: runs all six scenes (all 3 modes)
//! for simulated seconds, switches layers, updates start/goal, fires request bursts and verifies
//! debug extraction counts and zero mutation of `Navigation` stats.

use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_navigation::{NavDebugBuffer, NavDebugLayers, NavDebugOptions, NavPoint, Navigation};
use navigation_demo::{Controls, DemoScene, DemoState, setup_headless};

fn headless_engine(scene: DemoScene, work_per_tick: u64) -> Engine {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    let controls = Controls { scene, work_per_tick, ..Controls::default() };
    setup_headless(&mut engine, &controls);
    engine
}

#[test]
fn all_scenes_and_modes_find_paths_over_several_seconds_headless() {
    let mut engine = headless_engine(DemoScene::Ground3DRoom, 32);
    for scene in DemoScene::ALL {
        {
            let mut state = engine.resources_mut().remove::<DemoState>().unwrap();
            let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
            if state.scene != scene {
                state.switch_scene(nav, scene);
            }
            engine.resources_mut().insert(state);
        }
        // Run 2 simulated seconds at 60 Hz for each scene.
        engine.run_frames(120, 1.0 / 60.0);

        let state = engine.resources().get::<DemoState>().unwrap();
        assert!(state.paths_found_per_scene[scene.index()] >= 1, "scene {:?} found no path in 2s (status={:?})", scene, state.last_status);
        assert!(state.last_points >= 2, "scene {:?} expected at least 2 path points", scene);
        assert!(state.last_cost > 0, "scene {:?} expected positive cost", scene);

        // Headless debug draw extracts non-empty lines without mutating stats.
        let nav = engine.resources().get::<Navigation>().unwrap();
        let before = *nav.stats();
        let mut buf = NavDebugBuffer::new();
        let opts = NavDebugOptions { request: state.active_request, ..Default::default() };
        let ds = nav.debug_draw(state.active_map(), &opts, &mut buf).unwrap();
        assert_eq!(*nav.stats(), before);
        assert!(ds.emitted > 0 && !buf.is_empty());
    }
}

#[test]
fn burst_populates_waiting_and_running_then_drains() {
    let mut engine = headless_engine(DemoScene::TopDown2DRoom, 4);
    {
        let mut state = engine.resources_mut().remove::<DemoState>().unwrap();
        let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
        state.submit_burst(nav, 8);
        engine.resources_mut().insert(state);
    }
    let mut saw_queue_and_running = false;
    let mut saw_live_search_states = false;
    for _ in 0..30 {
        engine.run_frames(1, 1.0 / 60.0);
        let nav = engine.resources().get::<Navigation>().unwrap();
        let s = nav.stats();
        if s.active_searches > 0 && s.queued_requests > 0 {
            saw_queue_and_running = true;
        }
        let state = engine.resources().get::<DemoState>().unwrap();
        let mut buf = NavDebugBuffer::new();
        let mut opts = NavDebugOptions::default().with_layers(NavDebugLayers::SEARCH);
        opts.request = state.active_request;
        let ds = nav.debug_draw(state.active_map(), &opts, &mut buf).unwrap();
        if ds.frontier_states + ds.closed_states > 0 {
            saw_live_search_states = true;
        }
        if saw_queue_and_running && saw_live_search_states {
            break;
        }
    }
    assert!(saw_queue_and_running, "expected simultaneous queued waiting and active running searches");
    assert!(saw_live_search_states, "expected live frontier/closed states during slow budget ticks");
    // Run 6 simulated seconds so every queued request drains cleanly.
    engine.run_frames(360, 1.0 / 60.0);
    let nav = engine.resources().get::<Navigation>().unwrap();
    assert_eq!(nav.stats().queued_requests, 0);
    assert_eq!(nav.stats().active_searches, 0);
    assert!(nav.stats().completed_total >= 8);
}

#[test]
fn layer_toggles_and_endpoint_updates_work_headless() {
    let mut engine = headless_engine(DemoScene::Platform2DArena, 64);
    let initial_layers = engine.resources().get::<DemoState>().unwrap().layers;
    assert_eq!(initial_layers, NavDebugLayers::ALL);

    {
        let state = engine.resources_mut().get_mut::<DemoState>().unwrap();
        state.toggle_layer_group(0); // Outlines off
        assert!(!state.layers.contains(NavDebugLayers::OUTLINES));
        state.reset_layers();
        assert_eq!(state.layers, NavDebugLayers::ALL);
    }
    {
        let mut state = engine.resources_mut().remove::<DemoState>().unwrap();
        let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
        state.set_endpoint(nav, false, NavPoint::Two(Vec2::new(2.0, 4.0)));
        engine.resources_mut().insert(state);
    }
    engine.run_frames(60, 1.0 / 60.0);
    let state = engine.resources().get::<DemoState>().unwrap();
    assert!(state.last_points >= 2);
    assert!(state.last_actions >= 1, "platformer route to top bridge must emit at least one action link");
}

#[test]
fn topdown_outline_generated_variant_switches_and_keeps_clearance() {
    let mut engine = headless_engine(DemoScene::TopDown2DRoom, 64);
    let outline = navigation_demo::maps::topdown_room_outline();
    let norm = efeengine_navigation::NormalizedTopDown::new(
        &outline,
        efeengine_navigation::Quantizer::meters(),
        efeengine_navigation::TopDownBakeConfig::new(0.45).with_cell_sizes(0.25, 4.0),
        efeengine_navigation::BakeLimits::default(),
    )
    .unwrap();

    // Run a few frames so the async `topdown-room.efnav` asset finishes streaming and publishes.
    engine.run_frames(15, 1.0 / 60.0);
    {
        let state = engine.resources().get::<DemoState>().unwrap();
        assert!(state.topdown_baked_error.is_none(), "unexpected .efnav load error: {:?}", state.topdown_baked_error);
        assert!(state.topdown_baked_map.is_valid(), "topdown-room.efnav did not publish in time");
        assert_eq!(state.topdown_baked_hash, Some(norm.input_hash()));
    }

    // Authored first, then switch to the `.efnav` map via `toggle_topdown_source`.
    let authored_map = engine.resources().get::<DemoState>().unwrap().active_map();
    {
        let mut state = engine.resources_mut().remove::<DemoState>().unwrap();
        let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
        state.toggle_topdown_source(nav);
        engine.resources_mut().insert(state);
    }
    let baked_map = engine.resources().get::<DemoState>().unwrap().active_map();
    assert_ne!(authored_map, baked_map);

    // Run all 3 presets on the outline-generated map (including door link to annex).
    for preset in 0..3 {
        if preset > 0 {
            let mut state = engine.resources_mut().remove::<DemoState>().unwrap();
            let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
            state.next_preset(nav);
            engine.resources_mut().insert(state);
        }
        engine.run_frames(90, 1.0 / 60.0);
        let state = engine.resources().get::<DemoState>().unwrap();
        assert_eq!(state.last_status, efeengine_navigation::RequestStatus::Complete, "preset {preset} failed on baked top-down map");
        let nav = engine.resources().get::<Navigation>().unwrap();
        let path = nav.path(state.active_request.unwrap()).unwrap();
        assert!(path.points().len() >= 2);
        if preset == 1 {
            assert!(!path.actions().is_empty(), "preset 1 must traverse the door link into the annex");
        }
        let r_sq = (norm.settings().clearance_q as u128) * (norm.settings().clearance_q as u128);
        for pp in path.points() {
            let qp = norm.quantizer().quantize_point(efeengine_navigation::NavMode::TopDown2D, pp.position).unwrap();
            for poly in norm.walkable() {
                for i in 0..poly.outer.vertices.len() {
                    let a = poly.outer.vertices[i];
                    let b = poly.outer.vertices[(i + 1) % poly.outer.vertices.len()];
                    assert!(efeengine_navigation::bake::topdown::clearance::point_to_segment_at_least_r((qp.x, qp.y), a, b, r_sq));
                }
                for h in &poly.holes {
                    for i in 0..h.vertices.len() {
                        let a = h.vertices[i];
                        let b = h.vertices[(i + 1) % h.vertices.len()];
                        assert!(efeengine_navigation::bake::topdown::clearance::point_to_segment_at_least_r((qp.x, qp.y), a, b, r_sq));
                    }
                }
            }
        }
    }
}

#[test]
fn ecs_platformer_agent_reports_actions_and_door_and_obstacle_toggles_work() {
    let mut engine = headless_engine(DemoScene::Platform2DAgent, 64);
    let mut saw_action_label = false;
    for _ in 0..360 {
        engine.run_frames(1, 1.0 / 60.0);
        if engine.resources().get::<navigation_demo::agent_demo::EcsPlatformerDemo>().is_some_and(|d| d.action_label.is_some()) {
            saw_action_label = true;
            break;
        }
    }
    assert!(saw_action_label, "expected Platform2DAgent to emit NavActionStarted and set action_label");

    // Test dropping a box obstacle on the agent scene (via NavAgents / Navigation API).
    {
        let mut demo = engine.resources_mut().remove::<navigation_demo::agent_demo::EcsPlatformerDemo>().unwrap();
        let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
        let obs = efeengine_navigation::Obstacle {
            shape: efeengine_navigation::ObstacleShape::Box2 {
                center: navigation_demo::agent_demo::PLATFORMER_OBSTACLE_CENTER,
                half: navigation_demo::agent_demo::PLATFORMER_OBSTACLE_HALF,
                angle: 0.0,
            },
            clearance: 0.0,
            effect: efeengine_navigation::ObstacleEffect::Block,
            owner: 1,
            carve: false,
        };
        demo.obstacle = Some(nav.add_obstacle(demo.map, obs).unwrap());
        engine.resources_mut().insert(demo);
    }
    engine.run_frames(10, 1.0 / 60.0);
    assert_eq!(engine.resources().get::<Navigation>().unwrap().obstacle_count(), 1);

    // Switch to TopDown2DRoom preset 1 (routes into annex through door link 10) and close the door!
    {
        let mut state = engine.resources_mut().remove::<DemoState>().unwrap();
        let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
        state.switch_scene(nav, DemoScene::TopDown2DRoom);
        state.next_preset(nav);
        engine.resources_mut().insert(state);
    }
    engine.run_frames(20, 1.0 / 60.0);
    assert_eq!(engine.resources().get::<DemoState>().unwrap().last_status, efeengine_navigation::RequestStatus::Complete);
    assert!(engine.resources().get::<DemoState>().unwrap().last_actions >= 1);

    {
        let state = engine.resources_mut().remove::<DemoState>().unwrap();
        let map = state.maps[DemoScene::TopDown2DRoom.index()];
        let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
        assert_eq!(nav.set_link_enabled(map, navigation_demo::agent_demo::TOPDOWN_DOOR_LINK_ID, false), Ok(2));
        engine.resources_mut().insert(state);
    }
    engine.run_frames(2, 1.0 / 60.0);
    {
        let mut state = engine.resources_mut().remove::<DemoState>().unwrap();
        let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
        state.submit_primary(nav);
        engine.resources_mut().insert(state);
    }
    engine.run_frames(20, 1.0 / 60.0);
    assert_eq!(
        engine.resources().get::<DemoState>().unwrap().last_status,
        efeengine_navigation::RequestStatus::Partial(efeengine_navigation::PartialReason::Unreachable)
    );
}

/// The character must reach the goal of every preset by itself, one after the other.
#[test]
fn ecs_platformer_agent_reaches_every_preset_goal() {
    use navigation_demo::agent_demo::EcsPlatformerDemo;
    let mut engine = headless_engine(DemoScene::Platform2DAgent, 64);
    let count = DemoScene::Platform2DAgent.presets().len();
    for expected in 0..=count {
        let mut trace = Vec::new();
        let mut reached = false;
        for tick in 0..1200 {
            engine.run_frames(1, 1.0 / 60.0);
            let demo = engine.resources().get::<EcsPlatformerDemo>().unwrap();
            if tick % 60 == 0 {
                let state = engine.resources().get::<efeengine_navigation::NavAgents>().unwrap().state(demo.entity);
                trace.push(format!("{tick}: {state:?} {:?} {:?}", demo.pos, demo.action_label));
            }
            if demo.preset == (expected + 1) % count {
                reached = true;
                break;
            }
        }
        assert!(reached, "preset {} never finished:\n{}", expected % count, trace.join("\n"));
    }
}

#[test]
fn colliders2d_carves_dropped_crate_and_reroutes_around_it() {
    use efeengine_navigation::{CarveStatus, NavCarving, NavPoint, RequestStatus};

    let mut engine = headless_engine(DemoScene::TopDown2DColliders, 64);
    engine.run_frames(20, 1.0 / 60.0);
    let map = engine.resources().get::<DemoState>().unwrap().active_map();
    let rev_before = engine.resources().get::<Navigation>().unwrap().map_revision(map).unwrap();

    // Drop the carve crate on colliders2d (same obstacle as pressing O).
    {
        let mut state = engine.resources_mut().remove::<DemoState>().unwrap();
        let nav = engine.resources_mut().get_mut::<Navigation>().unwrap();
        let obs = efeengine_navigation::Obstacle {
            shape: efeengine_navigation::ObstacleShape::Box2 {
                center: navigation_demo::agent_demo::COLLIDERS_OBSTACLE_CENTER,
                half: navigation_demo::agent_demo::COLLIDERS_OBSTACLE_HALF,
                angle: 0.0,
            },
            clearance: 0.0,
            effect: efeengine_navigation::ObstacleEffect::Block,
            owner: 1,
            carve: true,
        };
        state.demo_obstacle = Some(nav.add_obstacle(map, obs).unwrap());
        engine.resources_mut().insert(state);
    }

    let mut saw_settling_or_baking = false;
    let mut carved_rev = rev_before;
    let mut last_st = CarveStatus::Idle;
    for _ in 0..600 {
        engine.run_frames(1, 1.0 / 60.0);
        let st = engine.resources().get::<NavCarving>().unwrap().status(map);
        if matches!(st, CarveStatus::Settling | CarveStatus::Baking) {
            saw_settling_or_baking = true;
        }
        last_st = st.clone();
        carved_rev = engine.resources().get::<Navigation>().unwrap().map_revision(map).unwrap();
        if carved_rev > rev_before && st == CarveStatus::Idle {
            break;
        }
    }
    assert!(saw_settling_or_baking, "HUD carve status should transition through settling/baking");
    assert!(carved_rev > rev_before, "expected colliders2d carve bake to publish (last_status={last_st:?})");

    // Wait for automatic replan after carve publish and verify the path goes around the crate.
    for _ in 0..180 {
        engine.run_frames(1, 1.0 / 60.0);
        if engine.resources().get::<DemoState>().unwrap().last_status == RequestStatus::Complete {
            break;
        }
    }
    let state = engine.resources().get::<DemoState>().unwrap();
    assert_eq!(state.last_status, RequestStatus::Complete);
    let req = state.active_request.expect("active request");
    let nav = engine.resources().get::<Navigation>().unwrap();
    let path = nav.path(req).expect("rerouted path");
    let c = navigation_demo::agent_demo::COLLIDERS_OBSTACLE_CENTER;
    let h = navigation_demo::agent_demo::COLLIDERS_OBSTACLE_HALF;
    for pt in path.points() {
        if let NavPoint::Two(p) = pt.position {
            let inside = (p.x - c.x).abs() < h.x - 1.0e-3 && (p.y - c.y).abs() < h.y - 1.0e-3;
            assert!(!inside, "rerouted path entered carved crate at {p:?}");
        }
    }
}
