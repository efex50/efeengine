//! Long runs of 2D characters: standing still for two minutes from Büke, and random walks among
//! boxes, ramps, steps, and one-way platforms.

use efeengine_core::prelude::*;
use efeengine_physics2d::{CharacterController2D, Collider2D, Physics2D, Physics2DConfig, Physics2DPlugin, QueryFilter2D, RigidBody2D};

const DT: f32 = 1.0 / 60.0;
const HALF: f32 = 10.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("physics2d");
    e
}

struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.unit()
    }
}

#[test]
fn buke_character_stands_for_two_minutes() {
    let mut e = engine();
    e.load_buke(
        "main",
        "
from engine import world, Transform
import physics2d

func init():
    var floor := world.spawn()
    world.insert(floor, Transform(position = Vec2(0.0, -0.5), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(floor, \"fixed\")
    physics2d.add_box(floor, Vec2(20.0, 0.5))
    var i := 0
    while i < 3:
        var p := world.spawn()
        world.insert(p, Transform(position = Vec2(float(i) * 3.0, 0.95), rotation = 0.0, scale = Vec2(1.0, 1.0)))
        physics2d.add_character(p, 1.8, 0.35)
        i += 1
",
    )
    .expect("script");
    e.run_frames(60, f64::from(DT));
    let ys: Vec<f32> = e
        .world()
        .query::<(&Transform, &RigidBody2D)>()
        .iter()
        .filter(|(_, rb)| rb.body_type == efeengine_physics2d::RigidBodyType2D::KinematicPositionBased)
        .map(|(t, _)| t.position.y)
        .collect();
    assert_eq!(ys.len(), 3);
    e.run_frames(7200, f64::from(DT));
    for (t, rb) in &mut e.world().query::<(&Transform, &RigidBody2D)>() {
        if rb.body_type == efeengine_physics2d::RigidBodyType2D::KinematicPositionBased {
            assert!(t.position.y >= 0.89 && t.position.y <= 0.95, "character drifted/sank: {:?}", t.position);
        }
    }
}

#[test]
fn random_walks_stay_in_the_arena() {
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut e = engine();
    e.world_mut().spawn((Transform::from_position(vec2(0.0, -0.5)), RigidBody2D::fixed(), Collider2D::cuboid(HALF + 1.0, 0.5)));
    for s in [-1.0, 1.0] {
        e.world_mut().spawn((Transform::from_position(vec2(s * (HALF + 0.5), 5.0)), RigidBody2D::fixed(), Collider2D::cuboid(0.5, 6.0)));
    }
    e.world_mut().spawn((
        Transform { position: vec2(4.0, 0.6), rotation: 0.4, scale: Vec2::ONE },
        RigidBody2D::fixed(),
        Collider2D::cuboid(2.0, 0.1),
    ));
    e.world_mut().spawn((
        Transform { position: vec2(-4.0, 0.6), rotation: -0.4, scale: Vec2::ONE },
        RigidBody2D::fixed(),
        Collider2D::cuboid(2.0, 0.1),
    ));
    e.world_mut().spawn((Transform::from_position(vec2(0.0, 1.8)), RigidBody2D::fixed(), Collider2D::cuboid(2.5, 0.1).with_one_way(true)));
    e.world_mut().spawn((Transform::from_position(vec2(7.0, 0.15)), RigidBody2D::fixed(), Collider2D::cuboid(0.8, 0.15)));
    e.run_frames(1, f64::from(DT));

    let p = e.resources().get::<Physics2D>().unwrap();
    let ctrl = CharacterController2D::new(0.55, 0.35);
    let half_h = ctrl.total_height() * 0.5;
    let filter = QueryFilter2D::new();
    let mut pos = vec2(0.0, half_h + ctrl.offset);
    let mut vx = 0.0_f32;
    let mut vy = 0.0_f32;
    let mut grounded = true;

    for step in 0..4000 {
        if step % 25 == 0 {
            vx = rng.range(-6.0, 6.0);
        }
        if grounded && rng.unit() < 0.03 {
            vy = 7.0;
        }
        vy = (vy - 9.81 * DT).max(-20.0);
        let res = ctrl.move_pure(&p, pos, vec2(vx * DT, vy * DT), DT, &filter).unwrap();
        pos = res.position;
        grounded = res.grounded;
        if grounded && vy < 0.0 {
            vy = 0.0;
        }
        assert!(pos.is_finite(), "non-finite position at step {step}");
        assert!(pos.x.abs() <= HALF + 0.1, "escaped arena horizontally at step {step}: {pos:?}");
        assert!(pos.y >= half_h - 0.05 && pos.y <= 15.0, "fell through floor or flew away at step {step}: {pos:?}");
    }
}
