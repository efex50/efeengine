//! Long runs of characters: standing still for minutes, and random walks among obstacles.
//! The character must never enter the ground or leave the closed arena.

use efeengine_core::math::Quat;
use efeengine_core::prelude::*;
use efeengine_physics3d::{CharacterController3D, Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D};

const DT: f32 = 1.0 / 60.0;
const HALF: f32 = 10.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(Physics3DPlugin::new()).expect("physics3d");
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

/// A closed room with boxes, ramps and low steps.
fn arena(rng: &mut Rng) -> Engine {
    let mut e = engine();
    let mut fixed = |at: Vec3, half: Vec3, turn: Quat| {
        let mut t = Transform3D::from_position(at);
        t.set_rotation(turn);
        e.world_mut().spawn((t, RigidBody3D::fixed(), Collider3D::cuboid(half.x, half.y, half.z)));
    };
    fixed(vec3(0.0, -0.5, 0.0), vec3(HALF + 1.0, 0.5, HALF + 1.0), Quat::IDENTITY);
    for s in [-1.0, 1.0] {
        fixed(vec3(s * (HALF + 0.5), 5.0, 0.0), vec3(0.5, 6.0, HALF + 1.0), Quat::IDENTITY);
        fixed(vec3(0.0, 5.0, s * (HALF + 0.5)), vec3(HALF + 1.0, 6.0, 0.5), Quat::IDENTITY);
    }
    for i in 0..14 {
        let at = vec3(rng.range(-8.0, 8.0), 0.0, rng.range(-8.0, 8.0));
        if at.x.hypot(at.z) < 2.5 {
            continue; // the start is free
        }
        let yaw = Quat::from_rotation_y(rng.range(0.0, 3.1));
        match i % 3 {
            0 => fixed(at + Vec3::Y * 0.1, vec3(rng.range(0.4, 1.2), rng.range(0.05, 0.2), rng.range(0.4, 1.2)), yaw),
            1 => fixed(at + Vec3::Y * 1.0, vec3(rng.range(0.3, 1.0), 1.2, rng.range(0.3, 1.0)), yaw),
            _ => fixed(at, vec3(1.5, 0.1, 1.0), yaw * Quat::from_rotation_z(rng.range(0.1, 0.6))),
        }
    }
    e
}

/// Two minutes of standing with a gravity that is applied all the time, from Büke.
#[test]
fn buke_character_stands_for_two_minutes() {
    let mut e = engine();
    e.load_buke(
        "main",
        "
from engine import world, Transform3D
import physics3d

func at(x: float, y: float, z: float) -> Transform3D:
    return Transform3D(position = Vec3(x, y, z), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0))

func init():
    var floor := world.spawn()
    world.insert(floor, at(0.0, -0.5, 0.0))
    physics3d.add_body(floor, \"fixed\")
    physics3d.add_box(floor, Vec3(20.0, 0.5, 20.0))
    var i := 0
    while i < 3:
        var p := world.spawn()
        world.insert(p, at(float(i) * 3.0, 0.95, 0.0))
        physics3d.add_character(p, 1.8, 0.35)
        i += 1
",
    )
    .expect("script");
    e.run_frames(60, f64::from(DT));
    let read = |e: &Engine| -> Vec<f32> {
        let mut v: Vec<(f32, f32)> = e
            .world()
            .query::<(&Transform3D, &RigidBody3D)>()
            .iter()
            .filter(|(_, b)| **b == RigidBody3D::kinematic_position())
            .map(|(t, _)| (t.position[0], t.position[1]))
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v.into_iter().map(|p| p.1).collect()
    };
    let start = read(&e);
    assert_eq!(start.len(), 3);
    for _ in 0..12 {
        e.run_frames(600, f64::from(DT));
        for (a, b) in start.iter().zip(read(&e)) {
            assert!((a - b).abs() < 2e-3 && (0.898..0.915).contains(&b), "moved while standing: {a} -> {b}");
        }
    }
}

/// Random walks with gravity, jumps and changing direction.
#[test]
fn random_walks_stay_in_the_arena() {
    let seeds: u64 = std::env::var("CHARACTER_SOAK_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(12);
    let offset: u64 = std::env::var("CHARACTER_SOAK_OFFSET").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut bad = Vec::new();
    for seed in offset..offset + seeds {
        let mut rng = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut e = arena(&mut rng);
        e.run_frames(1, f64::from(DT));
        let physics = e.resources().get::<Physics3D>().expect("plugin");
        let controller = CharacterController3D::default();
        let half = controller.total_height() * 0.5;
        let filter = QueryFilter3D::new();
        let (mut at, mut fall, mut run) = (vec3(0.0, half + 0.02, 0.0), 0.0f32, Vec3::ZERO);
        for step in 0..1200 {
            if step % 40 == 0 {
                let a = rng.range(0.0, std::f32::consts::TAU);
                run = vec3(a.cos(), 0.0, a.sin()) * rng.range(0.0, 7.0);
            }
            fall -= 9.81 * DT;
            let moved = controller.move_pure(&physics, at, (run + Vec3::Y * fall) * DT, DT, &filter).expect("valid");
            let jumped = moved.position - at;
            at = moved.position;
            if moved.grounded && fall <= 0.0 {
                fall = if rng.unit() < 0.02 { 5.0 } else { 0.0 };
            }
            let out = at.y - half < -0.01 || at.x.abs() > HALF - 0.33 || at.z.abs() > HALF - 0.33;
            if out || jumped.length() > 0.7 || !at.is_finite() {
                bad.push(format!("seed {seed} step {step}: at {at}, moved {jumped}"));
                break;
            }
        }
    }
    assert!(bad.is_empty(), "{} of {seeds} failed: {:#?}", bad.len(), &bad[..bad.len().min(8)]);
}
