//! Agents under load and in awkward places: goals that never rest, full queues, obstacles on top of
//! the agent, searches that overlap an action, and obstacles around platformer jumps.

#[path = "fixtures/graph/mod.rs"]
mod fixtures;

use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ActionKind, AgentProfile, FollowerState, MapId, NavActionStarted, NavAgent, NavAgents, NavArrived, NavConfig, NavGoal, NavGraphBuilder,
    NavMesh, NavMode, NavPathFailed, NavPoint, NavPosition, NavSteering, Navigation, NavigationPlugin, Obstacle, ObstacleEffect,
    ObstacleShape, Quantizer, TransitionSpec,
};

const DT: f64 = 1.0 / 60.0;

#[derive(Default)]
struct Log {
    started: Vec<NavActionStarted>,
    arrived: Vec<NavArrived>,
    failed: Vec<NavPathFailed>,
}

struct Game {
    engine: Engine,
    map: MapId,
}

fn p(x: f32, y: f32) -> NavPoint {
    NavPoint::Two(Vec2::new(x, y))
}

impl Game {
    fn new(mesh: NavMesh, config: NavConfig) -> Self {
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        engine.add_plugin(NavigationPlugin::with_config(config).with_agents()).expect("plugin");
        engine.insert_resource(Log::default());
        engine
            .add_system(Stage::FixedUpdate, |cx| {
                let started: Vec<_> = cx.events::<NavActionStarted>().iter().copied().collect();
                let arrived: Vec<_> = cx.events::<NavArrived>().iter().copied().collect();
                let failed: Vec<_> = cx.events::<NavPathFailed>().iter().copied().collect();
                if let Some(log) = cx.resources.get_mut::<Log>() {
                    log.started.extend(started);
                    log.arrived.extend(arrived);
                    log.failed.extend(failed);
                }
            })
            .order(order::LATE);
        let map = engine.resources_mut().get_mut::<Navigation>().unwrap().insert_map("m", mesh).unwrap();
        Self { engine, map }
    }

    fn spawn(&mut self, id: u64, at: NavPoint, goal: NavGoal) -> Entity {
        let agent = NavAgent::new(id, self.map);
        self.engine.world_mut().spawn((agent, NavPosition { feet: at, grounded: true }, goal))
    }

    fn nav(&mut self) -> &mut Navigation {
        self.engine.resources_mut().get_mut::<Navigation>().unwrap()
    }

    fn block(&mut self, center: Vec2, half: Vec2) -> efeengine_navigation::ObstacleId {
        let map = self.map;
        let shape = ObstacleShape::Box2 { center, half, angle: 0.0 };
        self.nav().add_obstacle(map, Obstacle { shape, clearance: 0.0, effect: ObstacleEffect::Block, owner: 1, carve: false }).unwrap()
    }

    fn state(&self, e: Entity) -> FollowerState {
        self.engine.resources().get::<NavAgents>().unwrap().state(e).unwrap_or_default()
    }

    fn feet(&self, e: Entity) -> Vec2 {
        self.engine.world().get::<&NavPosition>(e).unwrap().feet.as_two().unwrap()
    }

    fn set_feet(&mut self, e: Entity, feet: Vec2) {
        self.engine.world_mut().get::<&mut NavPosition>(e).unwrap().feet = NavPoint::Two(feet);
    }

    fn set_goal(&mut self, e: Entity, goal: NavPoint) {
        self.engine.world_mut().get::<&mut NavGoal>(e).unwrap().position = goal;
    }

    fn tick(&mut self) {
        self.engine.run_frames(1, DT);
    }

    /// One tick, then walk `speed` units along the steering.
    fn walk(&mut self, e: Entity, speed: f32) {
        self.tick();
        // The first frame may pass without a fixed tick.
        let steering = self.engine.world().get::<&NavSteering>(e).map(|s| *s).unwrap_or_default();
        let to = self.feet(e) + steering.direction.as_two().unwrap() * speed;
        self.set_feet(e, to);
    }

    fn log(&self) -> Res<'_, Log> {
        self.engine.resources().get::<Log>().unwrap()
    }
}

fn goal(at: NavPoint) -> NavGoal {
    NavGoal { position: at, allow_partial: false }
}

fn corridor(cells: usize) -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    for i in 0..cells {
        let x = i as f32 * 4.0;
        b.add_polygon(&fixtures::rect_2d(x, 0.0, x + 4.0, 4.0), 0).unwrap();
    }
    b.connect_shared_edges().unwrap();
    b.build().unwrap()
}

fn link(kind: ActionKind, from: NavPoint, to: NavPoint, velocity: Option<NavPoint>, duration_ticks: u32) -> TransitionSpec {
    TransitionSpec::Link {
        kind,
        takeoff: from,
        landing: to,
        area: 0,
        traversal_cost: 500,
        required_capabilities: 0,
        link_id: 7,
        initial_velocity: velocity,
        duration_ticks,
        user_tag: 0,
        enabled: true,
    }
}

/// Two rooms with a link of `kind` between x = 4 and x = 6.
fn two_rooms(kind: ActionKind) -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    let l = b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 4.0), 0).unwrap();
    let r = b.add_polygon(&fixtures::rect_2d(6.0, 0.0, 10.0, 4.0), 0).unwrap();
    b.connect(l, r, link(kind, p(4.0, 2.0), p(6.0, 2.0), None, 0)).unwrap();
    b.build().unwrap()
}

/// Two platforms at height 0 with a jump from x = 5.5 to x = 8.5 that rises about 1.5 units.
fn jump_gap() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Platform2D, AgentProfile::platformer(0.3, 1.5, 4.0)).with_quantizer(Quantizer::meters());
    let l = b.add_surface(Vec2::new(0.0, 0.0), Vec2::new(6.0, 0.0), 1, 0).unwrap();
    let r = b.add_surface(Vec2::new(8.0, 0.0), Vec2::new(14.0, 0.0), 2, 0).unwrap();
    b.connect(l, r, link(ActionKind::Jump, p(5.5, 0.0), p(8.5, 0.0), Some(p(3.0, 6.0)), 60)).unwrap();
    b.build().unwrap()
}

#[test]
fn a_goal_that_never_rests_still_gets_a_path_from_slow_searches() {
    // One search needs far more ticks than the cooldown.
    let config = NavConfig { work_per_tick: 2, work_per_request_turn: 2, ..NavConfig::default() };
    let mut game = Game::new(corridor(40), config);
    let e = game.spawn(1, p(1.0, 2.0), goal(p(150.0, 2.0)));
    let mut moved = false;
    for i in 0..1500 {
        game.set_goal(e, p(if i % 2 == 0 { 150.0 } else { 155.0 }, 2.0));
        game.walk(e, 0.05);
        moved |= game.feet(e).x > 2.0;
    }
    assert!(moved, "the searches were replaced again and again: {:?}", game.state(e));
}

#[test]
fn a_new_path_does_not_send_a_walking_agent_back() {
    let config = NavConfig { work_per_tick: 6, work_per_request_turn: 6, ..NavConfig::default() };
    let mut game = Game::new(corridor(12), config);
    let e = game.spawn(1, p(1.0, 2.0), goal(p(40.0, 2.0)));
    let mut last = 1.0;
    for i in 0..400 {
        if i % 60 == 59 {
            game.set_goal(e, p(40.0 + (i / 60) as f32, 2.0));
        }
        game.walk(e, 0.1);
        let x = game.feet(e).x;
        assert!(x >= last - 1.0e-4, "tick {i}: went back from {last} to {x}");
        last = x;
    }
    assert!(last > 20.0, "only reached {last}");
}

#[test]
fn a_full_request_queue_is_not_a_failed_path() {
    let config =
        NavConfig { max_requests: 1, max_requests_per_owner: 1, work_per_tick: 4, work_per_request_turn: 4, ..NavConfig::default() };
    let mut game = Game::new(corridor(6), config);
    let agents: Vec<_> = (1..=4).map(|id| game.spawn(id, p(1.0, 2.0), goal(p(22.0, 2.0)))).collect();
    for _ in 0..600 {
        game.tick();
    }
    for &e in &agents {
        assert_eq!(game.state(e), FollowerState::Moving);
    }
    assert!(game.log().failed.is_empty(), "{:?}", game.log().failed);
}

#[test]
fn an_agent_under_an_obstacle_walks_out_once() {
    let mut game = Game::new(corridor(4), NavConfig::default());
    let e = game.spawn(1, p(1.0, 2.0), goal(p(14.0, 2.0)));
    game.block(Vec2::new(2.0, 2.0), Vec2::new(0.5, 0.5));
    for _ in 0..5 {
        game.tick();
    }
    assert_eq!(game.state(e), FollowerState::Moving);
    let searches = game.nav().stats().submitted_total;
    for _ in 0..60 {
        game.tick();
        assert_eq!(game.state(e), FollowerState::Moving);
    }
    assert_eq!(game.nav().stats().submitted_total, searches, "the agent searched again although nothing changed");
}

#[test]
fn a_goal_changed_before_the_action_is_planned_after_it() {
    let config = NavConfig { work_per_tick: 3, work_per_request_turn: 3, ..NavConfig::default() };
    let mut game = Game::new(two_rooms(ActionKind::Door), config);
    let e = game.spawn(1, p(3.0, 2.0), goal(p(9.0, 2.0)));
    while game.state(e) != FollowerState::Moving {
        game.tick();
    }
    // Wait out the cooldown, then start a second search in the tick before the door is reached.
    for _ in 0..20 {
        game.tick();
    }
    game.set_goal(e, p(7.0, 3.5));
    game.tick();
    game.set_feet(e, Vec2::new(3.95, 2.0));
    for _ in 0..3 {
        game.tick();
    }
    assert_eq!(game.state(e), FollowerState::Acting);
    for _ in 0..30 {
        game.tick();
    }
    game.set_feet(e, Vec2::new(6.0, 2.0));
    let serial = game.engine.resources().get::<NavAgents>().unwrap().action_serial(e).unwrap();
    game.engine.resources_mut().get_mut::<NavAgents>().unwrap().finish_action(e, serial).unwrap();
    for _ in 0..200 {
        game.walk(e, 0.05);
        assert!(game.feet(e).x > 5.5, "went back to the door");
    }
    assert_eq!(game.state(e), FollowerState::Arrived);
    assert!(game.feet(e).distance(Vec2::new(7.0, 3.5)) < 0.5, "arrived at {:?}", game.feet(e));
    assert_eq!((game.log().started.len(), game.log().arrived.len()), (1, 1));
}

#[test]
fn a_door_waits_for_the_game_without_a_time_limit() {
    let mut game = Game::new(two_rooms(ActionKind::Lift), NavConfig::default());
    let e = game.spawn(1, p(3.95, 2.0), goal(p(9.0, 2.0)));
    for _ in 0..2000 {
        game.tick();
    }
    assert_eq!(game.state(e), FollowerState::Acting);
    assert_eq!(game.log().started.len(), 1);
}

#[test]
fn an_agent_that_stopped_short_goes_on_when_the_door_opens() {
    let mut game = Game::new(two_rooms(ActionKind::Step), NavConfig::default());
    let map = game.map;
    game.nav().set_link_enabled(map, 7, false).unwrap();
    let e = game.spawn(1, p(1.0, 2.0), NavGoal { position: p(9.0, 2.0), allow_partial: true });
    for _ in 0..120 {
        game.walk(e, 0.1);
    }
    assert_eq!(game.state(e), FollowerState::Arrived);
    assert!(game.log().arrived.iter().map(|a| a.partial).eq([true]), "{:?}", game.log().arrived);
    game.nav().set_link_enabled(map, 7, true).unwrap();
    for _ in 0..300 {
        game.walk(e, 0.1);
        if game.state(e) == FollowerState::Acting {
            game.set_feet(e, Vec2::new(6.0, 2.0));
        }
    }
    assert!(game.log().arrived.iter().map(|a| a.partial).eq([true, false]), "{:?}", game.log().arrived);
}

#[test]
fn an_agent_carried_out_of_a_dead_end_searches_again() {
    let mut game = Game::new(two_rooms(ActionKind::Step), NavConfig::default());
    // The link leads only from left to right.
    let e = game.spawn(1, p(9.0, 2.0), goal(p(1.0, 2.0)));
    for _ in 0..40 {
        game.tick();
    }
    assert_eq!(game.state(e), FollowerState::Blocked);
    game.set_feet(e, Vec2::new(3.0, 2.0));
    for _ in 0..40 {
        game.tick();
    }
    assert_eq!(game.state(e), FollowerState::Moving);
}

#[test]
fn obstacles_at_head_height_and_in_the_jump_close_a_platform_path() {
    let blocked = |center: Vec2, half: Vec2| {
        let mut game = Game::new(jump_gap(), NavConfig::default());
        game.block(center, half);
        game.nav().publish_pending();
        let map = game.map;
        let snapshot = game.nav().snapshot(map).unwrap();
        let overlay = snapshot.overlay().cloned();
        let region = |r| overlay.as_ref().is_some_and(|o| o.is_region_blocked(r));
        let jump = snapshot.mesh().transitions().iter().find(|t| t.link_id == 7).unwrap();
        (region(0), region(1), overlay.as_ref().is_some_and(|o| !o.is_transition_enabled(jump)))
    };
    let small = Vec2::splat(0.1);
    assert_eq!(blocked(Vec2::new(2.0, 1.0), small), (true, false, false), "hangs at the height of the head");
    assert_eq!(blocked(Vec2::new(2.0, 1.8), small), (false, false, false), "hangs above the head");
    assert_eq!(blocked(Vec2::new(2.0, -0.5), small), (false, false, false), "is below the floor");
    // The feet rise to 1.5 at x = 7, the head to 3.
    assert_eq!(blocked(Vec2::new(7.0, 2.8), small), (false, false, true), "is in the flight");
    assert_eq!(blocked(Vec2::new(7.0, 3.3), small), (false, false, false), "is above the flight");
}

#[test]
fn a_moving_obstacle_that_touches_the_same_regions_changes_nothing() {
    let mut game = Game::new(corridor(4), NavConfig::default());
    let map = game.map;
    let id = game.block(Vec2::new(6.0, 2.0), Vec2::splat(0.3));
    game.nav().publish_pending();
    let revision = game.nav().overlay_revision(map);
    let shape = |x| ObstacleShape::Box2 { center: Vec2::new(x, 2.0), half: Vec2::splat(0.3), angle: 0.0 };
    game.nav().move_obstacle(id, shape(6.5)).unwrap();
    game.nav().publish_pending();
    assert_eq!(game.nav().overlay_revision(map), revision);
    game.nav().move_obstacle(id, shape(10.0)).unwrap();
    game.nav().publish_pending();
    assert_eq!(game.nav().overlay_revision(map), revision + 1);
    let snapshot = game.nav().snapshot(map).unwrap();
    let blocked: Vec<_> = (0..4).filter(|&r| snapshot.overlay().unwrap().is_region_blocked(r)).collect();
    assert_eq!(blocked, [2]);
}

#[test]
fn an_agent_that_fell_to_a_lower_platform_finds_a_new_way() {
    let mut b = NavGraphBuilder::new(NavMode::Platform2D, AgentProfile::platformer(0.3, 1.5, 4.0)).with_quantizer(Quantizer::meters());
    let top = b.add_surface(Vec2::new(0.0, 1.2), Vec2::new(10.0, 1.2), 1, 0).unwrap();
    let low = b.add_surface(Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), 2, 0).unwrap();
    b.connect(low, top, link(ActionKind::Ladder, p(1.0, 0.0), p(1.0, 1.2), None, 30)).unwrap();
    let mut game = Game::new(b.build().unwrap(), NavConfig::default());
    let e = game.spawn(1, p(3.0, 1.2), goal(p(9.0, 1.2)));
    for _ in 0..30 {
        game.walk(e, 0.05);
    }
    assert!(game.feet(e).x > 4.0);
    // The fall is shorter than `off_corridor_distance`.
    let x = game.feet(e).x;
    game.set_feet(e, Vec2::new(x, 0.0));
    for _ in 0..200 {
        game.walk(e, 0.05);
        if game.state(e) == FollowerState::Acting {
            game.set_feet(e, Vec2::new(1.0, 1.2));
        }
    }
    assert_eq!(game.log().started.len(), 1, "the agent never went to the ladder");
    for _ in 0..200 {
        game.walk(e, 0.05);
    }
    assert_eq!(game.state(e), FollowerState::Arrived);
}
