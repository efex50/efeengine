//! Cases found in the review of the carving work: map revisions of the game, obstacles that come
//! back to their hole, sources registered again, and solid obstacles that sink into the floor.

use efeengine_core::math::{Quat, Vec2, Vec3};
use efeengine_core::prelude::*;
use efeengine_navigation::{
    AgentProfile, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakeRequest, BakeSchedulerConfig, BakeTarget,
    BuildStatus, CarveConfig, CarveStatus, FilterId, GroundBakeSettings, GroundInput, MapId, NavBuilds, NavCarving, NavConfig, NavExtent,
    NavMesh, NavPoint, Navigation, NavigationPlugin, Obstacle, ObstacleEffect, ObstacleId, ObstacleShape, Polygon2, TopDownBakeConfig,
    TopDownInput, Triangle3, WorkBudget,
};

const DT: f64 = 1.0 / 60.0;

fn bake(input: &BakeInput, cfg: BakeConfig) -> NavMesh {
    let mut job = BakeJob::new(input.clone(), cfg, BakeLimits::default()).expect("job");
    loop {
        if let BakeProgress::Complete(m) = job.step(BakeBudget::unlimited()).expect("step") {
            return m.mesh;
        }
    }
}

fn floor2(size: f32) -> (BakeInput, BakeConfig) {
    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, size, size, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.35).with_top_down(TopDownBakeConfig::new(0.35).with_cell_sizes(0.25, 16.0));
    (BakeInput::TopDown2D(input), cfg)
}

fn floor3(size: f32) -> (BakeInput, BakeConfig) {
    let (a, b) = (Vec3::ZERO, Vec3::new(0.0, 0.0, size));
    let (c, d) = (Vec3::new(size, 0.0, size), Vec3::new(size, 0.0, 0.0));
    let settings = GroundBakeSettings::new(AgentProfile::ground_default()).with_cell_sizes(0.125, 0.0625);
    let tris = vec![Triangle3::new(a, b, c, 0, 1), Triangle3::new(a, c, d, 0, 1)];
    (BakeInput::Ground3D(GroundInput::new(tris, settings)), BakeConfig::top_down(0.35))
}

struct Game {
    e: Engine,
    map: MapId,
    input: BakeInput,
    cfg: BakeConfig,
}

impl Game {
    fn new(source: (BakeInput, BakeConfig), settle_ticks: u32) -> Self {
        Self::with_budget(source, settle_ticks, 1_000_000)
    }

    fn with_budget((input, cfg): (BakeInput, BakeConfig), settle_ticks: u32, work: u64) -> Self {
        let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
        let builds = BakeSchedulerConfig { use_workers: false, cooperative_budget: BakeBudget::work(work), ..Default::default() };
        e.add_plugin(
            NavigationPlugin::with_config(NavConfig::default())
                .with_build_config(builds)
                .with_carving(CarveConfig { settle_ticks, max_obstacles_per_map: 16 }),
        )
        .expect("plugin");
        let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("m", bake(&input, cfg)).unwrap();
        let mut game = Self { e, map, input, cfg };
        game.register();
        game
    }

    fn register(&mut self) {
        let mut carving = self.e.resources_mut().remove::<NavCarving>().unwrap();
        carving
            .register_source(
                &self.e.resources().get::<Navigation>().unwrap(),
                self.map,
                self.input.clone(),
                self.cfg,
                BakeLimits::default(),
            )
            .unwrap();
        self.e.resources_mut().insert(carving);
    }

    fn nav(&mut self) -> &mut Navigation {
        self.e.resources_mut().get_mut::<Navigation>().unwrap()
    }

    fn add(&mut self, shape: ObstacleShape) -> ObstacleId {
        let map = self.map;
        self.nav().add_obstacle(map, Obstacle { shape, clearance: 0.0, effect: ObstacleEffect::Block, owner: 1, carve: true }).unwrap()
    }

    fn tick(&mut self) {
        let before = self.nav().stats().current_tick;
        while self.nav().stats().current_tick == before {
            self.e.run_frames(1, DT);
        }
    }

    fn settle(&mut self) {
        for _ in 0..200 {
            self.tick();
            if self.status() == CarveStatus::Idle {
                return;
            }
        }
        panic!("never idle: {:?}", self.status());
    }

    fn status(&self) -> CarveStatus {
        self.e.resources().get::<NavCarving>().unwrap().status(self.map)
    }

    fn carved(&self, id: ObstacleId) -> bool {
        self.e.resources().get::<NavCarving>().unwrap().carved(id)
    }

    fn rev(&mut self) -> u64 {
        let map = self.map;
        self.nav().map_revision(map).unwrap()
    }

    fn walkable(&mut self, p: NavPoint, extent: NavExtent) -> bool {
        let map = self.map;
        self.nav().nearest(map, p, extent, FilterId::INVALID, &mut WorkBudget::new(100_000)).unwrap().is_some()
    }

    fn open2(&mut self, x: f32, y: f32) -> bool {
        self.walkable(NavPoint::Two(Vec2::new(x, y)), NavExtent::top_down(0.05))
    }
}

fn disc(x: f32, y: f32) -> ObstacleShape {
    ObstacleShape::Disc2 { center: Vec2::new(x, y), radius: 0.5 }
}

#[test]
fn carving_does_not_use_up_the_revisions_of_the_game() {
    let mut g = Game::new(floor2(12.0), 0);
    for i in 0..3 {
        g.add(disc(3.0 + 3.0 * i as f32, 6.0));
        g.settle();
    }
    let job = BakeJob::new(g.input.clone(), g.cfg, BakeLimits::default()).unwrap();
    let map = g.map;
    let req = BakeRequest { target: BakeTarget::Replace { map, expected_scene_id: None }, source_key: None, input_revision: 1, job };
    let id = g.e.resources_mut().get_mut::<NavBuilds>().unwrap().request_bake(req).unwrap();
    for _ in 0..20 {
        g.tick();
    }
    let status = g.e.resources().get::<NavBuilds>().unwrap().status(id).unwrap();
    assert!(matches!(status, BuildStatus::Published { .. }), "the first map of the game itself was refused: {status:?}");
}

#[test]
fn obstacle_back_in_its_hole_needs_no_bake() {
    let mut g = Game::new(floor2(12.0), 5);
    let id = g.add(disc(6.0, 6.0));
    g.settle();
    let rev = g.rev();
    assert!(g.carved(id));

    g.nav().move_obstacle(id, disc(9.0, 6.0)).unwrap();
    g.tick();
    assert!(!g.carved(id));
    assert!(!g.open2(9.0, 7.2), "at its new place it closes the region at once");
    g.nav().move_obstacle(id, disc(6.0, 6.0)).unwrap();
    g.tick();
    assert!(g.carved(id));
    assert!(g.open2(9.0, 7.2));

    g.nav().set_obstacle_carve(id, false).unwrap();
    g.tick();
    g.nav().set_obstacle_carve(id, true).unwrap();
    for _ in 0..30 {
        g.tick();
    }
    assert!(g.carved(id));
    assert_eq!(g.rev(), rev, "no new map was needed");
    assert_eq!(g.status(), CarveStatus::Idle);
}

#[test]
fn obstacle_moved_during_the_last_bake_is_not_reported_as_carved() {
    // Bakes take several ticks. The second one is not cancelled any more, so it publishes the hole
    // at a place that the obstacle has left.
    let mut g = Game::with_budget(floor2(12.0), 0, 300);
    let id = g.add(disc(3.0, 6.0));
    let (mut x, mut published) = (3.0, 0);
    for _ in 0..400 {
        let rev = g.rev();
        x = if x > 9.0 { 3.0 } else { x + 0.05 };
        g.nav().move_obstacle(id, disc(x, 6.0)).unwrap();
        g.tick();
        published += usize::from(g.rev() != rev);
        assert!(!g.carved(id), "moved in this tick, so it cannot be in a hole");
        assert!(!g.open2(x, 6.0));
    }
    assert!(published >= 2, "{published} maps");
}

#[test]
fn source_registered_again_knows_the_holes_of_the_live_map() {
    let mut g = Game::new(floor2(12.0), 2);
    let gone = g.add(disc(3.0, 6.0));
    let stays = g.add(disc(9.0, 6.0));
    g.settle();
    let rev = g.rev();
    g.register();
    for _ in 0..20 {
        g.tick();
    }
    assert_eq!(g.rev(), rev, "the live map already has these holes");
    assert!(g.carved(stays));

    let map = g.map;
    g.e.resources_mut().get_mut::<NavCarving>().unwrap().unregister_source(map);
    g.nav().remove_obstacle(gone).unwrap();
    g.tick();
    g.register();
    g.settle();
    for _ in 0..20 {
        g.tick();
    }
    assert!(g.open2(3.0, 6.0), "the hole of the removed obstacle has to close");
    assert!(!g.open2(9.0, 6.0));
}

#[test]
fn nothing_is_walkable_inside_a_solid_obstacle_that_sinks_into_the_floor() {
    for (bottom, top) in [(0.0, 3.0), (-0.01, 3.0), (-0.5, 4.0), (-3.0, 30.0), (-0.01, 0.9)] {
        let (half, height) = (0.5 * (top - bottom), top - bottom);
        for shape in [
            ObstacleShape::Box3 { center: Vec3::new(5.0, bottom + half, 5.0), half: Vec3::new(1.5, half, 1.5), rotation: Quat::IDENTITY },
            ObstacleShape::Cylinder3 { base: Vec3::new(5.0, bottom, 5.0), radius: 1.5, height },
        ] {
            let mut g = Game::new(floor3(10.0), 0);
            let id = g.add(shape);
            g.settle();
            assert!(g.carved(id));
            assert!(g.walkable(NavPoint::Three(Vec3::new(2.0, 0.0, 5.0)), NavExtent { horizontal: 0.1, up: 0.3, down: 0.3 }));
            for (dx, dz) in [(0.0, 0.0), (0.9, 0.0), (0.0, -0.9), (0.6, 0.6)] {
                let p = NavPoint::Three(Vec3::new(5.0 + dx, 0.0, 5.0 + dz));
                assert!(!g.walkable(p, NavExtent { horizontal: 0.05, up: 0.5, down: 0.5 }), "{shape:?} is walkable inside at {p:?}");
            }
        }
    }
}
