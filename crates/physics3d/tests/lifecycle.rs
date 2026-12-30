//! Entity lifecycle, runtime edits and hostile input.

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, Physics3D, Physics3DPlugin, RigidBody3D};

const DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("plugin");
    e.run_frames(1, DT);
    e
}

fn ball(e: &mut Engine, x: f32, y: f32) -> Entity {
    e.world_mut().spawn((Transform3D::from_position(vec3(x, y, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.5)))
}

fn pos(e: &Engine, id: Entity) -> [f32; 3] {
    e.world().get::<&Transform3D>(id).unwrap().position
}

#[test]
fn respawned_entity_ids_do_not_inherit_the_old_body() {
    let mut e = engine();
    for round in 0..50 {
        let id = ball(&mut e, 0.0, 100.0);
        e.run_frames(5, DT);
        let v = e.resources().get::<Physics3D>().unwrap().linear_velocity(id).unwrap();
        assert!(v.y > -1.0, "round {round}: a new body starts with the old velocity {v:?}");
        e.world_mut().despawn(id).unwrap();
        // Half of the rounds reuse the id before physics sees the despawn.
        if round % 2 == 0 {
            e.run_frames(1, DT);
        }
    }
    e.run_frames(2, DT);
    let p = e.resources().get::<Physics3D>().unwrap();
    assert_eq!((p.body_count(), p.collider_count(), p.tracked_body_count(), p.tracked_collider_count()), (0, 0, 0, 0));
}

#[test]
fn game_edits_teleport_and_keep_velocity() {
    let mut e = engine();
    let id = ball(&mut e, 0.0, 100.0);
    e.run_frames(30, DT);
    let before = e.resources().get::<Physics3D>().unwrap().linear_velocity(id).unwrap().y;
    assert!(before < -3.0);
    e.world_mut().get::<&mut Transform3D>(id).unwrap().position = [7.0, 50.0, 0.0];
    e.run_frames(1, DT);
    let p = pos(&e, id);
    assert!((p[0] - 7.0).abs() < 1e-3 && (p[1] - 50.0).abs() < 0.3, "{p:?}");
    let after = e.resources().get::<Physics3D>().unwrap().linear_velocity(id).unwrap().y;
    assert!(after < before, "{before} -> {after}");
}

#[test]
fn collider_change_keeps_the_motion_of_the_body() {
    let mut e = engine();
    let id = ball(&mut e, 0.0, 100.0);
    e.run_frames(30, DT);
    let before = e.resources().get::<Physics3D>().unwrap().linear_velocity(id).unwrap().y;
    *e.world_mut().get::<&mut Collider3D>(id).unwrap() = Collider3D::cuboid(0.2, 0.2, 0.2);
    e.run_frames(1, DT);
    let after = e.resources().get::<Physics3D>().unwrap().linear_velocity(id).unwrap().y;
    assert!(after < before, "{before} -> {after}");
    e.world_mut().get::<&mut RigidBody3D>(id).unwrap().gravity_scale = 0.0;
    e.run_frames(1, DT);
    let kept = e.resources().get::<Physics3D>().unwrap().linear_velocity(id).unwrap().y;
    assert!((kept - after).abs() < 0.2, "an edit of another field reset the velocity: {after} -> {kept}");
}

#[test]
fn hostile_values_do_not_panic_or_spread() {
    let mut e = engine();
    let good = ball(&mut e, 5.0, 10.0);
    let bad = ball(&mut e, 0.0, 10.0);
    e.run_frames(2, DT);
    e.world_mut().get::<&mut Transform3D>(bad).unwrap().position = [f32::NAN, 0.0, f32::INFINITY];
    e.run_frames(3, DT);
    e.world_mut().spawn((Transform3D::default(), RigidBody3D::dynamic(), Collider3D::ball(f32::NAN)));
    e.world_mut().spawn((Transform3D::default(), RigidBody3D::dynamic(), Collider3D::ball(-1.0)));
    let mut p = Transform3D::from_position(vec3(1.0, 1.0, 1.0));
    p.scale = [0.0, 1.0, 1.0];
    e.world_mut().spawn((p, RigidBody3D::dynamic(), Collider3D::ball(0.5)));
    e.run_frames(30, DT);
    let g = pos(&e, good);
    assert!(g.iter().all(|v| v.is_finite()) && g[1] < 10.0, "{g:?}");
    // The bad pose is recoverable.
    e.world_mut().get::<&mut Transform3D>(bad).unwrap().position = [0.0, 20.0, 0.0];
    e.run_frames(10, DT);
    let b = pos(&e, bad);
    assert!(b.iter().all(|v| v.is_finite()) && b[1] < 20.5, "{b:?}");
}

#[test]
#[ignore = "timing; run with --release --nocapture"]
fn idle_cost() {
    let mut e = engine();
    for i in 0..5000 {
        e.world_mut().spawn((
            Transform3D::from_position(vec3((i % 100) as f32 * 2.0, 0.0, (i / 100) as f32 * 2.0)),
            Collider3D::cuboid(0.5, 0.5, 0.5),
        ));
    }
    e.run_frames(10, DT);
    let t = std::time::Instant::now();
    e.run_frames(200, DT);
    println!("5000 static colliders: {:?} per frame", t.elapsed() / 200);
}
