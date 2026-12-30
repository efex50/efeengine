//! Tests for core `Velocity` interaction (no double movement) and `PreviousTransform` interpolation.

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics2d::{Collider2D, Physics2DConfig, Physics2DPlugin, PreviousTransform, RigidBody2D, interpolate_transform_2d};

const DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::top_down())).expect("physics2d");
    e
}

#[test]
fn kinematic_position_driven_by_velocity_moves_once_and_pushes_dynamic() {
    let mut e = engine();
    let plat = e.world_mut().spawn((
        Transform::from_position(vec2(0.0, 0.0)),
        Velocity { linear: vec2(120.0, 0.0), angular: 0.0 },
        RigidBody2D::kinematic_position(),
        Collider2D::cuboid(16.0, 16.0),
    ));
    let box_e = e.world_mut().spawn((Transform::from_position(vec2(60.0, 0.0)), RigidBody2D::dynamic(), Collider2D::cuboid(12.0, 12.0)));
    e.run_frames(60, DT);
    let px = e.world().get::<&Transform>(plat).unwrap().position.x;
    assert!((px - 120.0).abs() < 2.5, "expected ~120 (not 240), got {px}");
    let bx = e.world().get::<&Transform>(box_e).unwrap().position.x;
    assert!(bx > 130.0, "kinematic body should push dynamic box: bx={bx}");
}

#[test]
fn kinematic_velocity_driven_by_velocity_moves_once_and_pushes_dynamic() {
    let mut e = engine();
    let plat = e.world_mut().spawn((
        Transform::from_position(vec2(0.0, 0.0)),
        Velocity { linear: vec2(120.0, 0.0), angular: 0.0 },
        RigidBody2D::kinematic_velocity(),
        Collider2D::cuboid(16.0, 16.0),
    ));
    let box_e = e.world_mut().spawn((Transform::from_position(vec2(60.0, 0.0)), RigidBody2D::dynamic(), Collider2D::cuboid(12.0, 12.0)));
    e.run_frames(60, DT);
    let px = e.world().get::<&Transform>(plat).unwrap().position.x;
    assert!((px - 120.0).abs() < 2.5, "expected ~120 (not 240), got {px}");
    let bx = e.world().get::<&Transform>(box_e).unwrap().position.x;
    assert!(bx > 130.0, "velocity-kinematic body should push dynamic box: bx={bx}");
}

#[test]
fn dynamic_and_fixed_bodies_ignore_core_velocity_without_double_move() {
    let mut e = engine();
    let dyn_b = e.world_mut().spawn((
        Transform::from_position(Vec2::ZERO),
        Velocity { linear: vec2(100.0, 0.0), angular: 1.0 },
        RigidBody2D::dynamic().with_linear_velocity(vec2(100.0, 0.0)),
        Collider2D::ball(10.0),
    ));
    let fix_b = e.world_mut().spawn((
        Transform::from_position(vec2(0.0, 100.0)),
        Velocity { linear: vec2(100.0, 0.0), angular: 1.0 },
        RigidBody2D::fixed(),
        Collider2D::ball(10.0),
    ));
    e.run_frames(60, DT);
    let dx = e.world().get::<&Transform>(dyn_b).unwrap().position.x;
    let fx = e.world().get::<&Transform>(fix_b).unwrap().position.x;
    assert!((dx - 100.0).abs() < 3.0, "dynamic body was double-moved: dx={dx}");
    assert!(fx.abs() < 1e-4, "fixed body moved by Velocity: fx={fx}");
}

#[test]
fn previous_transform_interpolates_rotates_shortest_arc_and_snaps() {
    // Shortest-arc rotation interpolation across +-PI boundary.
    let a = Transform { position: Vec2::ZERO, rotation: std::f32::consts::PI - 0.1, scale: Vec2::ONE };
    let b = Transform { position: vec2(10.0, 0.0), rotation: -std::f32::consts::PI + 0.1, scale: Vec2::ONE };
    let mid = interpolate_transform_2d(a, b, 0.5);
    assert!((mid.position.x - 5.0).abs() < 1e-4);
    assert!(mid.rotation.abs() > 3.0, "expected shortest arc near +-PI, got {}", mid.rotation);

    // Live engine interpolation at alpha = 0.5 (half fixed step).
    let mut e = engine();
    let parent = e.world_mut().spawn((
        Transform::from_position(Vec2::ZERO),
        PreviousTransform::default(),
        RigidBody2D::kinematic_velocity(),
        Collider2D::ball(5.0),
    ));
    let child = e.world_mut().spawn((Parent::new(parent), Transform::from_position(vec2(0.0, 10.0))));
    e.run_frames(1, DT);
    e.resources_mut().get_mut::<efeengine_physics2d::Physics2D>().unwrap().set_linear_velocity(parent, vec2(60.0, 0.0)).unwrap();
    // First `run_frames(1, DT)` runs frame(0) with dt=0 and leaves clock=DT.
    // Next `run_frames(1, DT)` runs frame(DT) -> 1 fixed step (0 -> 1.0), leaves clock=2*DT.
    // `run_frames(1, DT * 0.5)` runs frame(2*DT) -> 1 fixed step (1.0 -> 2.0), leaves clock=2.5*DT.
    // Next `run_frames(1, DT * 0.5)` runs frame(2.5*DT) -> 0 fixed steps, alpha=0.5!
    e.run_frames(1, DT);
    e.run_frames(1, DT * 0.5);
    e.run_frames(1, DT * 0.5);
    let gx = e.world().get::<&GlobalTransform>(parent).unwrap().position().x;
    let cx = e.world().get::<&GlobalTransform>(child).unwrap().position().x;
    let raw_x = e.world().get::<&Transform>(parent).unwrap().position.x;
    assert!((raw_x - 2.0).abs() < 1e-3, "authoritative Transform must stay at 2.0, got {raw_x}");
    assert!((gx - 1.5).abs() < 0.05, "expected interpolated GlobalTransform x~1.5, got {gx}");
    assert!((cx - 1.5).abs() < 0.05, "expected child to follow interpolated parent x~1.5, got {cx}");

    // snap_distance snaps when teleport exceeds threshold.
    e.world_mut().get::<&mut PreviousTransform>(parent).unwrap().snap_distance = Some(5.0);
    e.world_mut().get::<&mut Transform>(parent).unwrap().position = vec2(100.0, 0.0);
    e.run_frames(1, DT);
    e.run_frames(1, DT * 0.5);
    let gx2 = e.world().get::<&GlobalTransform>(parent).unwrap().position().x;
    assert!((gx2 - 101.0).abs() < 0.2, "snap_distance did not snap: gx2={gx2}");
}
