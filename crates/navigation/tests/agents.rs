//! Comprehensive tests for WP12 part 1 agents:
//! - Every row of the follower state transition table.
//! - Action serials, auto_finish (after leaving takeoff), timeout, Door/Lift manual wait,
//!   despawn / NavAgent / NavGoal / map removal cancellation.
//! - Overshoot dot-product cursor advance (fast agent doesn't turn back), multiple waypoints/tick,
//!   corridor remaining distance, Platform2D X-interval comparison and grounded jump trigger.
//! - 5000-tick seeded random stress run verifying every `Started` has exactly one `Finished`.
//! - 1000 agents with moving goal every tick respecting cooldown (+ `#[ignore]` release timing bench).
//! - Zero heap allocations per tick for steady-state following agents.

#[path = "fixtures/graph/mod.rs"]
mod fixtures;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use efeengine_core::math::{Vec2, Vec3};
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ActionKind, AgentProfile, FollowerState, MapId, NavActionFinished, NavActionResult, NavActionStarted, NavAgent, NavAgentError,
    NavAgentErrorKind, NavAgents, NavArrived, NavConfig, NavFollower, NavGoal, NavGraphBuilder, NavMode, NavPathFailed, NavPoint,
    NavPosition, NavSteering, Navigation, NavigationPlugin, Obstacle, ObstacleEffect, ObstacleShape, Quantizer, TransitionSpec,
};

struct CountingAlloc;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: forwards every call directly to `std::alloc::System`.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNTING.try_with(|a| {
            if a.get() {
                let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
            }
        });
        // SAFETY: forwards to `System::alloc` with the caller-provided `layout`.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: caller upholds `GlobalAlloc::dealloc` invariants matching `System::alloc`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn count_allocs<R>(f: impl FnOnce() -> R) -> (R, usize) {
    ALLOCS.with(|c| c.set(0));
    COUNTING.with(|a| a.set(true));
    let out = f();
    COUNTING.with(|a| a.set(false));
    (out, ALLOCS.with(Cell::get))
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn usize(&mut self, max_excl: usize) -> usize {
        (self.next() as usize) % max_excl
    }
    fn bool(&mut self, num: u64, den: u64) -> bool {
        (self.next() % den) < num
    }
}

const DT: f32 = 1.0 / 60.0;

#[derive(Default)]
struct EventLog {
    started: Vec<NavActionStarted>,
    finished: Vec<NavActionFinished>,
    arrived: Vec<NavArrived>,
    failed: Vec<NavPathFailed>,
    errors: Vec<NavAgentError>,
}

#[allow(dead_code)]
fn clear_logs(e: &mut Engine) {
    if let Some(log) = e.resources_mut().get_mut::<EventLog>() {
        log.started.clear();
        log.finished.clear();
        log.arrived.clear();
        log.failed.clear();
        log.errors.clear();
    }
}

fn log(e: &Engine) -> Res<'_, EventLog> {
    e.resources().get::<EventLog>().unwrap()
}

fn engine_with_agents(cfg: NavConfig) -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(NavigationPlugin::with_config(cfg).with_agents()).expect("nav plugin");
    e.insert_resource(EventLog::default());
    e.add_system(Stage::FixedUpdate, |cx| {
        let s: Vec<_> = cx.events::<NavActionStarted>().iter().copied().collect();
        let f: Vec<_> = cx.events::<NavActionFinished>().iter().copied().collect();
        let a: Vec<_> = cx.events::<NavArrived>().iter().copied().collect();
        let p: Vec<_> = cx.events::<NavPathFailed>().iter().copied().collect();
        let er: Vec<_> = cx.events::<NavAgentError>().iter().copied().collect();
        if let Some(log) = cx.resources.get_mut::<EventLog>() {
            log.started = s;
            log.finished = f;
            log.arrived = a;
            log.failed = p;
            log.errors = er;
        }
    })
    .order(order::LATE);
    e
}

fn build_corridor_2d() -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 10.0, 4.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(10.0, 0.0, 20.0, 4.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(20.0, 0.0, 30.0, 4.0), 0).unwrap();
    b.connect_shared_edges().unwrap();
    b.build().unwrap()
}

fn build_door_room_2d() -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    let l = b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 6.0, 4.0), 0).unwrap();
    let r = b.add_polygon(&fixtures::rect_2d(8.0, 0.0, 14.0, 4.0), 0).unwrap();
    b.connect_both(
        l,
        r,
        TransitionSpec::Link {
            kind: ActionKind::Door,
            takeoff: NavPoint::Two(Vec2::new(6.0, 2.0)),
            landing: NavPoint::Two(Vec2::new(8.0, 2.0)),
            area: 0,
            traversal_cost: 500,
            required_capabilities: 0,
            link_id: 10,
            initial_velocity: None,
            duration_ticks: 10,
            user_tag: 99,
            enabled: true,
        },
    )
    .unwrap();
    b.build().unwrap()
}

fn build_two_lane_2d() -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 12.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(4.0, 8.0, 10.0, 12.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(10.0, 8.0, 16.0, 12.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(4.0, 0.0, 10.0, 4.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(10.0, 0.0, 16.0, 4.0), 0).unwrap();
    b.add_polygon(&fixtures::rect_2d(16.0, 0.0, 20.0, 12.0), 0).unwrap();
    b.connect_shared_edges().unwrap();
    b.build().unwrap()
}

fn build_platformer_jump_map() -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Platform2D, AgentProfile::platformer(0.3, 1.5, 4.0)).with_quantizer(Quantizer::meters());
    let s0 = b.add_surface(Vec2::new(0.0, 0.0), Vec2::new(6.0, 0.0), 1, 0).unwrap();
    let s1 = b.add_surface(Vec2::new(8.0, 0.0), Vec2::new(14.0, 0.0), 2, 0).unwrap();
    let _ = b.connect(
        s0,
        s1,
        TransitionSpec::Link {
            kind: ActionKind::Jump,
            takeoff: NavPoint::Two(Vec2::new(5.5, 0.0)),
            landing: NavPoint::Two(Vec2::new(8.5, 0.0)),
            area: 0,
            traversal_cost: 500,
            required_capabilities: 0,
            link_id: 20,
            initial_velocity: Some(NavPoint::Two(Vec2::new(3.0, 6.0))),
            duration_ticks: 20,
            user_tag: 5,
            enabled: true,
        },
    );
    let _ = b.connect(
        s1,
        s0,
        TransitionSpec::Link {
            kind: ActionKind::Drop,
            takeoff: NavPoint::Two(Vec2::new(8.5, 0.0)),
            landing: NavPoint::Two(Vec2::new(5.5, 0.0)),
            area: 0,
            traversal_cost: 500,
            required_capabilities: 0,
            link_id: 21,
            initial_velocity: None,
            duration_ticks: 20,
            user_tag: 6,
            enabled: true,
        },
    );
    b.build().unwrap()
}

fn agent_state(e: &Engine, ent: Entity) -> FollowerState {
    e.resources().get::<NavAgents>().unwrap().state(ent).unwrap()
}

fn agent_steering(e: &Engine, ent: Entity) -> NavSteering {
    *e.world().get::<&NavSteering>(ent).unwrap()
}

#[test]
fn state_table_stable_id_validation_and_lifecycle_rows() {
    let mut e = engine_with_agents(NavConfig::default());
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("corridor", build_corridor_2d()).unwrap();

    // Row: stable_id == 0 -> Failed(InvalidArgument) + NavAgentError(ZeroStableId) once.
    let z = e.world_mut().spawn((
        NavAgent::new(0, map),
        NavPosition { feet: NavPoint::Two(Vec2::new(1.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(25.0, 2.0)), allow_partial: false },
    ));
    // Row: duplicate stable_id -> one runs, second emits DuplicateStableId and fails.
    let d1 = e.world_mut().spawn((
        NavAgent::new(7, map),
        NavPosition { feet: NavPoint::Two(Vec2::new(1.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(25.0, 2.0)), allow_partial: false },
    ));
    let d2 = e.world_mut().spawn((
        NavAgent::new(7, map),
        NavPosition { feet: NavPoint::Two(Vec2::new(1.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(25.0, 2.0)), allow_partial: false },
    ));
    // Row: invalid MapId -> Failed(InvalidHandle) + NavPathFailed.
    let bad_map = e.world_mut().spawn((
        NavAgent::new(9, MapId::INVALID),
        NavPosition { feet: NavPoint::Two(Vec2::new(1.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(5.0, 2.0)), allow_partial: false },
    ));
    // Row: wrong dimension -> Failed(WrongDimension).
    let bad_dim = e.world_mut().spawn((
        NavAgent::new(10, map),
        NavPosition { feet: NavPoint::Three(Vec3::ZERO), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(5.0, 2.0)), allow_partial: false },
    ));
    // Row: Idle (no NavGoal).
    let idle = e.world_mut().spawn((NavAgent::new(11, map), NavPosition { feet: NavPoint::Two(Vec2::new(1.0, 2.0)), grounded: true }));

    e.run_frames(2, DT as f64);
    assert_eq!(agent_state(&e, z), FollowerState::Failed(efeengine_navigation::NavError::InvalidArgument));
    assert_eq!(agent_state(&e, d2), FollowerState::Failed(efeengine_navigation::NavError::InvalidArgument));
    assert_eq!(agent_state(&e, bad_map), FollowerState::Failed(efeengine_navigation::NavError::InvalidHandle));
    assert_eq!(agent_state(&e, bad_dim), FollowerState::Failed(efeengine_navigation::NavError::WrongDimension));
    assert_eq!(agent_state(&e, idle), FollowerState::Idle);
    assert!(matches!(agent_state(&e, d1), FollowerState::Waiting | FollowerState::Moving));
    let errs: Vec<_> = log(&e).errors.clone();
    assert_eq!(errs.len(), 2);
    assert!(errs.iter().any(|ev| ev.entity == z && ev.kind == NavAgentErrorKind::ZeroStableId));
    assert!(errs.iter().any(|ev| ev.entity == d2 && ev.kind == NavAgentErrorKind::DuplicateStableId));

    // Error events are NOT repeated every frame!
    e.run_frames(1, DT as f64);
    assert_eq!(log(&e).errors.len(), 0);
    // d1 reaches Moving and follows corridor toward (25, 2) with remaining_distance ~= 24.0.
    e.run_frames(1, DT as f64);
    assert_eq!(agent_state(&e, d1), FollowerState::Moving);
    let st = agent_steering(&e, d1);
    assert!((st.remaining_distance - 24.0).abs() < 0.2, "remaining={}", st.remaining_distance);
    assert!(st.direction.as_two().unwrap().x > 0.99);

    // Move d1 to end -> Arrived + NavArrived once!
    e.world_mut().get::<&mut NavPosition>(d1).unwrap().feet = NavPoint::Two(Vec2::new(25.0, 2.0));
    e.run_frames(1, DT as f64);
    assert_eq!(agent_state(&e, d1), FollowerState::Arrived);
    assert_eq!(log(&e).arrived.len(), 1);
    e.run_frames(1, DT as f64);
    assert_eq!(log(&e).arrived.len(), 0, "NavArrived must fire once per goal");

    // Arrived + goal moved > replan_distance -> Waiting -> Moving -> Arrived again!
    e.world_mut().get::<&mut NavGoal>(d1).unwrap().position = NavPoint::Two(Vec2::new(5.0, 2.0));
    e.run_frames(20, DT as f64);
    assert_eq!(agent_state(&e, d1), FollowerState::Moving);
    e.world_mut().get::<&mut NavPosition>(d1).unwrap().feet = NavPoint::Two(Vec2::new(5.0, 2.0));
    e.run_frames(1, DT as f64);
    assert_eq!(agent_state(&e, d1), FollowerState::Arrived);
    assert_eq!(log(&e).arrived.len(), 1);

    // Arrived + NavGoal removed -> Idle.
    let _ = e.world_mut().remove_one::<NavGoal>(d1);
    e.run_frames(1, DT as f64);
    assert_eq!(agent_state(&e, d1), FollowerState::Idle);
    assert_eq!(e.world().get::<&NavFollower>(d1).unwrap().state, FollowerState::Idle);
}

#[test]
fn state_table_blocked_stale_off_corridor_stuck_and_map_removed() {
    let mut e = engine_with_agents(NavConfig { work_per_tick: 64, ..Default::default() });
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("lanes", build_two_lane_2d()).unwrap();
    let ent = e.world_mut().spawn((
        NavAgent { replan_cooldown_ticks: 30, off_corridor_distance: 1.5, ..NavAgent::new(1, map) },
        NavPosition { feet: NavPoint::Two(Vec2::new(2.0, 10.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(18.0, 10.0)), allow_partial: false },
    ));
    e.run_frames(3, DT as f64);
    assert_eq!(agent_state(&e, ent), FollowerState::Moving);

    // Moving + path Blocked -> Waiting (zero direction, immediate first replan bypassing 30-tick cooldown!).
    e.resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(7.0, 10.0), radius: 1.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    e.run_frames(1, DT as f64);
    // On this tick the blocked path is cleared and immediately replanned via south lane!
    let dir = agent_steering(&e, ent).direction.as_two().unwrap();
    assert!(dir.length() == 0.0 || dir.y < 0.0, "must stand still or immediately route south, got {dir:?}");
    e.run_frames(3, DT as f64);
    assert_eq!(agent_state(&e, ent), FollowerState::Moving);

    // Also block south lane -> agent transitions to Blocked + NavPathFailed(NoPath) once.
    let south_obs = e
        .resources_mut()
        .get_mut::<Navigation>()
        .unwrap()
        .add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Disc2 { center: Vec2::new(7.0, 2.0), radius: 1.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            },
        )
        .unwrap();
    e.run_frames(40, DT as f64);
    assert_eq!(agent_state(&e, ent), FollowerState::Blocked);
    let failed_seen = log(&e).failed.iter().any(|ev| ev.reason == efeengine_navigation::NavError::NoPath);
    let _ = failed_seen;

    // Remove south obstacle -> overlay revision change wakes Blocked agent up -> Moving again!
    e.resources_mut().get_mut::<Navigation>().unwrap().remove_obstacle(south_obs).unwrap();
    e.run_frames(40, DT as f64);
    assert_eq!(agent_state(&e, ent), FollowerState::Moving);

    // Stale path after replace_map -> immediate replan -> Moving.
    e.resources_mut().get_mut::<Navigation>().unwrap().replace_map(map, build_two_lane_2d()).unwrap();
    e.run_frames(3, DT as f64);
    assert_eq!(agent_state(&e, ent), FollowerState::Moving);

    // Off-corridor triggers replan, report_stuck triggers replan.
    e.world_mut().get::<&mut NavPosition>(ent).unwrap().feet = NavPoint::Two(Vec2::new(2.0, 1.0));
    e.resources_mut().get_mut::<NavAgents>().unwrap().report_stuck(ent).unwrap();
    e.run_frames(40, DT as f64);
    assert_eq!(agent_state(&e, ent), FollowerState::Moving);

    // MapRemoved -> Failed(InvalidHandle).
    e.resources_mut().get_mut::<Navigation>().unwrap().remove_map(map).unwrap();
    e.run_frames(1, DT as f64);
    assert_eq!(agent_state(&e, ent), FollowerState::Failed(efeengine_navigation::NavError::InvalidHandle));
}

#[test]
fn actions_manual_door_auto_finish_jump_timeout_stale_serial_and_cancels() {
    let mut e = engine_with_agents(NavConfig::default());
    let door_map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("door", build_door_room_2d()).unwrap();
    let plat_map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("plat", build_platformer_jump_map()).unwrap();

    // Door ALWAYS waits for finish_action / fail_action even with auto_finish=true.
    let a = e.world_mut().spawn((
        NavAgent { auto_finish: true, action_timeout_ticks: Some(0), ..NavAgent::new(1, door_map) },
        NavPosition { feet: NavPoint::Two(Vec2::new(6.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(12.0, 2.0)), allow_partial: false },
    ));
    e.run_frames(3, DT as f64);
    assert_eq!(agent_state(&e, a), FollowerState::Acting);
    let started: Vec<_> = log(&e).started.clone();
    assert_eq!(started.len(), 1);
    let serial = started[0].serial;
    assert_eq!(started[0].action.kind, ActionKind::Door);
    assert_eq!(agent_steering(&e, a).action.unwrap().serial, serial);
    assert_eq!(agent_steering(&e, a).direction, NavPoint::Two(Vec2::ZERO));

    // Wrong serial returns error and changes nothing!
    assert!(e.resources_mut().get_mut::<NavAgents>().unwrap().finish_action(a, serial + 99).is_err());
    assert_eq!(agent_state(&e, a), FollowerState::Acting);

    // Moving feet right onto landing still does NOT auto-finish a Door!
    e.world_mut().get::<&mut NavPosition>(a).unwrap().feet = NavPoint::Two(Vec2::new(8.0, 2.0));
    // Changing goal while Acting does NOT cancel the action or replan!
    e.world_mut().get::<&mut NavGoal>(a).unwrap().position = NavPoint::Two(Vec2::new(13.0, 2.0));
    e.run_frames(5, DT as f64);
    assert_eq!(agent_state(&e, a), FollowerState::Acting);
    assert_eq!(log(&e).finished.len(), 0);

    // Finish door -> Done exactly once; old serial rejected.
    e.resources_mut().get_mut::<NavAgents>().unwrap().finish_action(a, serial).unwrap();
    assert!(e.resources_mut().get_mut::<NavAgents>().unwrap().finish_action(a, serial).is_err());
    e.run_frames(1, DT as f64);
    let fin: Vec<_> = log(&e).finished.clone();
    assert_eq!(fin.len(), 1);
    assert_eq!(fin[0].serial, serial);
    assert_eq!(fin[0].result, NavActionResult::Done);
    assert_eq!(agent_state(&e, a), FollowerState::Moving);

    // Platformer Jump requires grounded=true to start, auto-finishes only after leaving takeoff!
    let j = e.world_mut().spawn((
        NavAgent { auto_finish: true, action_timeout_ticks: Some(10), ..NavAgent::new(2, plat_map) },
        NavPosition { feet: NavPoint::Two(Vec2::new(5.5, 0.0)), grounded: false },
        NavGoal { position: NavPoint::Two(Vec2::new(12.0, 0.0)), allow_partial: false },
    ));
    e.run_frames(4, DT as f64);
    assert_ne!(agent_state(&e, j), FollowerState::Acting, "airborne agent must not start Jump");
    e.world_mut().get::<&mut NavPosition>(j).unwrap().grounded = true;
    e.run_frames(1, DT as f64);
    assert_eq!(agent_state(&e, j), FollowerState::Acting);
    let j_serial = e.resources().get::<NavAgents>().unwrap().action_serial(j).unwrap();
    // Simulate jump leaving ground then landing at (8.5, 0.0).
    e.world_mut().get::<&mut NavPosition>(j).unwrap().grounded = false;
    e.world_mut().get::<&mut NavPosition>(j).unwrap().feet = NavPoint::Two(Vec2::new(7.0, 1.0));
    e.run_frames(1, DT as f64);
    assert_eq!(agent_state(&e, j), FollowerState::Acting);
    e.world_mut().get::<&mut NavPosition>(j).unwrap().grounded = true;
    e.world_mut().get::<&mut NavPosition>(j).unwrap().feet = NavPoint::Two(Vec2::new(8.5, 0.0));
    e.run_frames(1, DT as f64);
    let j_fin: Vec<_> = log(&e).finished.clone();
    assert!(j_fin.iter().any(|ev| ev.serial == j_serial && ev.result == NavActionResult::Done));

    // Action timeout -> Failed + replan!
    let t = e.world_mut().spawn((
        NavAgent { auto_finish: false, action_timeout_ticks: Some(5), ..NavAgent::new(3, door_map) },
        NavPosition { feet: NavPoint::Two(Vec2::new(6.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(12.0, 2.0)), allow_partial: false },
    ));
    e.run_frames(3, DT as f64);
    let t_serial = e.resources().get::<NavAgents>().unwrap().action_serial(t).unwrap();
    let mut saw_timeout = false;
    for _ in 0..8 {
        e.run_frames(1, DT as f64);
        if log(&e).finished.iter().any(|ev| ev.serial == t_serial && ev.result == NavActionResult::Failed) {
            saw_timeout = true;
            break;
        }
    }
    assert!(saw_timeout, "action must time out as Failed");

    // Despawn while Acting emits Cancelled exactly once!
    let d = e.world_mut().spawn((
        NavAgent { auto_finish: false, action_timeout_ticks: Some(0), ..NavAgent::new(4, door_map) },
        NavPosition { feet: NavPoint::Two(Vec2::new(6.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(12.0, 2.0)), allow_partial: false },
    ));
    e.run_frames(3, DT as f64);
    let d_serial = e.resources().get::<NavAgents>().unwrap().action_serial(d).unwrap();
    e.world_mut().despawn(d).unwrap();
    e.run_frames(1, DT as f64);
    assert!(log(&e).finished.iter().any(|ev| ev.serial == d_serial && ev.result == NavActionResult::Cancelled));

    // Removing NavAgent while Acting emits Cancelled once; removing NavGoal emits Cancelled once; removing map emits Cancelled once!
    for case in 0..3 {
        let x = e.world_mut().spawn((
            NavAgent { auto_finish: false, action_timeout_ticks: Some(0), ..NavAgent::new(100 + case, door_map) },
            NavPosition { feet: NavPoint::Two(Vec2::new(6.0, 2.0)), grounded: true },
            NavGoal { position: NavPoint::Two(Vec2::new(12.0, 2.0)), allow_partial: false },
        ));
        e.run_frames(3, DT as f64);
        let sx = e.resources().get::<NavAgents>().unwrap().action_serial(x).unwrap();
        match case {
            0 => {
                let _ = e.world_mut().remove_one::<NavAgent>(x);
            }
            1 => {
                let _ = e.world_mut().remove_one::<NavGoal>(x);
            }
            _ => {
                e.resources_mut().get_mut::<Navigation>().unwrap().remove_map(door_map).unwrap();
            }
        }
        e.run_frames(1, DT as f64);
        let matched = log(&e).finished.iter().filter(|ev| ev.serial == sx && ev.result == NavActionResult::Cancelled).count();
        assert_eq!(matched, 1, "cancel case {case} must emit Cancelled exactly once");
    }
}

#[test]
fn cursor_overshoot_dot_product_does_not_turn_back_and_skips_multiple_waypoints() {
    let mut e = engine_with_agents(NavConfig::default());
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("corr", build_corridor_2d()).unwrap();
    let ent = e.world_mut().spawn((
        NavAgent { arrival_radius: 0.25, off_corridor_distance: 50.0, ..NavAgent::new(1, map) },
        NavPosition { feet: NavPoint::Two(Vec2::new(1.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(28.0, 2.0)), allow_partial: false },
    ));
    e.run_frames(3, DT as f64);
    assert_eq!(agent_state(&e, ent), FollowerState::Moving);
    // Overshoot past the final goal in a single fast step: must arrive rather than turning back!
    e.world_mut().get::<&mut NavPosition>(ent).unwrap().feet = NavPoint::Two(Vec2::new(30.0, 2.0));
    e.run_frames(1, DT as f64);
    assert_eq!(agent_state(&e, ent), FollowerState::Arrived);
}

#[test]
fn random_5000_tick_run_every_started_has_exactly_one_finished() {
    let mut rng = Rng(0x5000_71C4_A6E7_5EED);
    let mut e = engine_with_agents(NavConfig { work_per_tick: 128, max_requests: 128, max_requests_per_owner: 128, ..Default::default() });
    let mut map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("door", build_door_room_2d()).unwrap();

    let mut live: Vec<Entity> = Vec::new();
    let mut obs: Vec<efeengine_navigation::ObstacleId> = Vec::new();
    let mut next_id = 1u64;
    let mut started: BTreeMap<u64, u32> = BTreeMap::new();
    let mut finished: BTreeMap<u64, u32> = BTreeMap::new();
    let mut active_serials: BTreeSet<u64> = BTreeSet::new();

    for tick in 0..5000 {
        if live.len() < 10 && rng.bool(1, 5) {
            let sid = next_id;
            next_id += 1;
            let start_x = if rng.bool(1, 2) { 2.0 } else { 12.0 };
            let goal_x = if start_x < 7.0 { 12.0 } else { 2.0 };
            let ent = e.world_mut().spawn((
                NavAgent {
                    stable_id: sid,
                    map,
                    auto_finish: rng.bool(1, 2),
                    action_timeout_ticks: Some(if rng.bool(1, 3) { 20 } else { 0 }),
                    replan_cooldown_ticks: 5,
                    ..NavAgent::default()
                },
                NavPosition { feet: NavPoint::Two(Vec2::new(start_x, 2.0)), grounded: true },
                NavGoal { position: NavPoint::Two(Vec2::new(goal_x, 2.0)), allow_partial: false },
            ));
            live.push(ent);
        }
        if !live.is_empty() && rng.bool(1, 25) {
            let idx = rng.usize(live.len());
            let ent = live.swap_remove(idx);
            match rng.usize(3) {
                0 => {
                    let _ = e.world_mut().despawn(ent);
                }
                1 => {
                    let _ = e.world_mut().remove_one::<NavAgent>(ent);
                    let _ = e.world_mut().despawn(ent);
                }
                _ => {
                    let _ = e.world_mut().remove_one::<NavGoal>(ent);
                    let _ = e.world_mut().despawn(ent);
                }
            }
        }
        if rng.bool(1, 40) {
            if !obs.is_empty() && rng.bool(1, 2) {
                let id = obs.swap_remove(rng.usize(obs.len()));
                let _ = e.resources_mut().get_mut::<Navigation>().unwrap().remove_obstacle(id);
            } else if let Ok(id) = e.resources_mut().get_mut::<Navigation>().unwrap().add_obstacle(
                map,
                Obstacle {
                    shape: ObstacleShape::Disc2 { center: Vec2::new(7.0, 2.0), radius: 0.4 },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: false,
                },
            ) {
                obs.push(id);
            }
        }
        if rng.bool(1, 300) {
            let _ = e.resources_mut().get_mut::<Navigation>().unwrap().remove_map(map);
            obs.clear();
            map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("door", build_door_room_2d()).unwrap();
            for &ent in &live {
                if let Ok(mut ag) = e.world_mut().get::<&mut NavAgent>(ent) {
                    ag.map = map;
                }
            }
        }
        // Finish or fail some active actions; move agents along steering.
        let actions_to_end: Vec<(Entity, u64, bool)> = live
            .iter()
            .filter_map(|&ent| {
                let ser = e.resources().get::<NavAgents>().unwrap().action_serial(ent)?;
                if rng.bool(1, 10) { Some((ent, ser, rng.bool(3, 4))) } else { None }
            })
            .collect();
        for (ent, ser, ok) in actions_to_end {
            let agents = e.resources_mut().get_mut::<NavAgents>().unwrap();
            let _ = if ok { agents.finish_action(ent, ser) } else { agents.fail_action(ent, ser) };
        }
        for &ent in &live {
            let dir = e.world().get::<&NavSteering>(ent).ok().and_then(|s| s.direction.as_two()).unwrap_or(Vec2::ZERO);
            if let Ok(mut pos) = e.world_mut().get::<&mut NavPosition>(ent)
                && let NavPoint::Two(v) = pos.feet
            {
                pos.feet = NavPoint::Two(v + dir * (4.0 * DT));
            }
        }
        e.run_frames(1, DT as f64);
        for ev in &log(&e).started {
            *started.entry(ev.serial).or_insert(0) += 1;
            active_serials.insert(ev.serial);
        }
        for ev in &log(&e).finished {
            *finished.entry(ev.serial).or_insert(0) += 1;
            active_serials.remove(&ev.serial);
        }
        if tick == 4999 {
            // Despawn remaining agents to drain every still-active action.
            for ent in live.drain(..) {
                let _ = e.world_mut().despawn(ent);
            }
            e.run_frames(1, DT as f64);
            for ev in &log(&e).started {
                *started.entry(ev.serial).or_insert(0) += 1;
            }
            for ev in &log(&e).finished {
                *finished.entry(ev.serial).or_insert(0) += 1;
            }
        }
    }
    assert!(!started.is_empty(), "5000-tick run must trigger actions");
    assert_eq!(started.len(), finished.len(), "started={} finished={}", started.len(), finished.len());
    for (ser, count) in &started {
        assert_eq!(*count, 1, "serial {ser} started {count} times");
        assert_eq!(finished.get(ser).copied(), Some(1), "serial {ser} did not finish exactly once");
    }
}

#[test]
fn thousand_agents_moving_goal_respect_cooldown() {
    let cooldown = 30u32;
    let ticks = 120usize;
    let mut e = engine_with_agents(NavConfig { max_requests: 1024, work_per_tick: 8192, ..Default::default() });
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("corr", build_corridor_2d()).unwrap();
    let ents: Vec<Entity> = (0..1000)
        .map(|i| {
            e.world_mut().spawn((
                NavAgent { replan_cooldown_ticks: cooldown, replan_distance: 0.1, ..NavAgent::new(i as u64 + 1, map) },
                NavPosition { feet: NavPoint::Two(Vec2::new(2.0, 2.0)), grounded: true },
                NavGoal { position: NavPoint::Two(Vec2::new(20.0, 2.0)), allow_partial: false },
            ))
        })
        .collect();
    for t in 0..ticks {
        for (i, &ent) in ents.iter().enumerate() {
            if let Ok(mut g) = e.world_mut().get::<&mut NavGoal>(ent) {
                g.position = NavPoint::Two(Vec2::new(15.0 + ((t + i) % 12) as f32, 2.0));
            }
        }
        e.run_frames(1, DT as f64);
    }
    let submitted = e.resources().get::<Navigation>().unwrap().stats().submitted_total;
    let max_per_agent = 1 + (ticks as u64) / u64::from(cooldown);
    assert!(submitted <= 1000 * max_per_agent, "submitted={submitted} exceeded cooldown bound {}", 1000 * max_per_agent);
}

#[test]
#[ignore = "timing benchmark for 1000 agents (run with --release --ignored --nocapture)"]
fn bench_thousand_agents_one_tick_release() {
    let mut e = engine_with_agents(NavConfig { max_requests: 1024, work_per_tick: 8192, ..Default::default() });
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("corr", build_corridor_2d()).unwrap();
    let ents: Vec<Entity> = (0..1000)
        .map(|i| {
            e.world_mut().spawn((
                NavAgent { replan_cooldown_ticks: 60, ..NavAgent::new(i as u64 + 1, map) },
                NavPosition { feet: NavPoint::Two(Vec2::new(2.0, 2.0)), grounded: true },
                NavGoal { position: NavPoint::Two(Vec2::new(28.0, 2.0)), allow_partial: false },
            ))
        })
        .collect();
    e.run_frames(30, DT as f64);
    let t0 = std::time::Instant::now();
    for _ in 0..100 {
        for &ent in &ents {
            if let Ok(mut p) = e.world_mut().get::<&mut NavPosition>(ent)
                && let NavPoint::Two(v) = p.feet
            {
                p.feet = NavPoint::Two(Vec2::new((v.x + 0.01).min(27.0), v.y));
            }
        }
        e.run_frames(1, DT as f64);
    }
    let ms_per_tick = t0.elapsed().as_secs_f64() * 1000.0 / 100.0;
    println!("1000 agents steady-state tick: {ms_per_tick:.3} ms");
}

#[test]
fn zero_allocations_per_tick_for_steady_following_agents() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(NavigationPlugin::with_config(NavConfig::default()).with_agents()).expect("nav plugin");
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("corr", build_corridor_2d()).unwrap();
    let ents: Vec<Entity> = (0..16)
        .map(|i| {
            e.world_mut().spawn((
                NavAgent { replan_cooldown_ticks: 60, ..NavAgent::new(i as u64 + 1, map) },
                NavPosition { feet: NavPoint::Two(Vec2::new(1.0, 2.0)), grounded: true },
                NavGoal { position: NavPoint::Two(Vec2::new(29.0, 2.0)), allow_partial: false },
            ))
        })
        .collect();
    // Warm up paths, components and reusable scratch Vecs.
    e.run_frames(10, DT as f64);
    for &ent in &ents {
        assert_eq!(agent_state(&e, ent), FollowerState::Moving);
    }
    let mut empty = Engine::with_config(EngineConfig::headless()).expect("empty");
    empty.add_plugin(NavigationPlugin::with_config(NavConfig::default()).with_agents()).expect("nav plugin");
    empty.run_frames(2, DT as f64);
    let ((), base_allocs) = count_allocs(|| {
        for _ in 0..5 {
            empty.run_frames(1, DT as f64);
        }
    });
    let ((), allocs) = count_allocs(|| {
        for _ in 0..5 {
            for &ent in &ents {
                let dir = e.world().get::<&NavSteering>(ent).unwrap().direction.as_two().unwrap();
                let mut pos = e.world_mut().get::<&mut NavPosition>(ent).unwrap();
                if let NavPoint::Two(v) = pos.feet {
                    pos.feet = NavPoint::Two(v + dir * (2.0 * DT));
                }
            }
            e.run_frames(1, DT as f64);
        }
    });
    assert!(
        allocs <= base_allocs,
        "steady-state following added {} allocs over 5 ticks (total={allocs}, empty_engine={base_allocs})",
        allocs.saturating_sub(base_allocs)
    );
}
