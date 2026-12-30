//! One-way platform tests for both rigid bodies and `CharacterController2D`.

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics2d::{CharacterController2D, Collider2D, Physics2D, Physics2DConfig, Physics2DPlugin, QueryFilter2D, RigidBody2D};

const DT: f32 = 1.0 / 60.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("physics2d");
    e
}

#[test]
fn dynamic_ball_passes_from_below_and_lands_from_above() {
    let mut e = engine();
    e.world_mut().spawn((Transform::from_position(vec2(0.0, 0.0)), RigidBody2D::fixed(), Collider2D::cuboid(5.0, 0.1).with_one_way(true)));
    let ball = e.world_mut().spawn((
        Transform::from_position(vec2(0.0, -2.0)),
        RigidBody2D::dynamic().with_linear_velocity(vec2(0.0, 12.0)),
        Collider2D::ball(0.4),
    ));
    // First 60 frames: ball shoots upward through platform, peaks above it, then falls back and lands.
    let mut max_y = -10.0_f32;
    for _ in 0..180 {
        e.run_frames(1, f64::from(DT));
        max_y = max_y.max(e.world().get::<&Transform>(ball).unwrap().position.y);
    }
    assert!(max_y > 2.0, "ball failed to pass upward through one-way platform: max_y={max_y}");
    let rest_y = e.world().get::<&Transform>(ball).unwrap().position.y;
    assert!((rest_y - 0.5).abs() < 0.08, "ball did not land and rest on top of one-way platform: rest_y={rest_y}");
}

#[test]
fn dynamic_ball_passes_through_side_of_one_way_platform() {
    let mut e = engine();
    e.world_mut().spawn((Transform::from_position(vec2(0.0, 0.0)), RigidBody2D::fixed(), Collider2D::cuboid(2.0, 0.5).with_one_way(true)));
    let ball = e.world_mut().spawn((
        Transform::from_position(vec2(-4.0, 0.0)),
        RigidBody2D::dynamic().with_gravity_scale(0.0).with_linear_velocity(vec2(10.0, 0.0)),
        Collider2D::ball(0.3),
    ));
    e.run_frames(60, f64::from(DT));
    let x = e.world().get::<&Transform>(ball).unwrap().position.x;
    assert!(x > 3.0, "ball was blocked by the side of a one-way platform: x={x}");
}

#[test]
fn character_jumps_through_lands_on_and_drops_through_one_way_platform() {
    let mut e = engine();
    let plat = e.world_mut().spawn((
        Transform::from_position(vec2(0.0, 1.5)),
        RigidBody2D::fixed(),
        Collider2D::cuboid(5.0, 0.1).with_one_way(true),
    ));
    e.world_mut().spawn((Transform::from_position(vec2(0.0, -0.5)), RigidBody2D::fixed(), Collider2D::cuboid(10.0, 0.5)));
    e.run_frames(1, f64::from(DT));
    let p = e.resources().get::<Physics2D>().unwrap();
    let ctrl = CharacterController2D::new(0.55, 0.35);
    let half_h = ctrl.total_height() * 0.5;
    let filter = QueryFilter2D::new();

    // Jump straight up through the one-way platform.
    let mut pos = vec2(0.0, half_h + ctrl.offset);
    let mut vy = 8.0_f32;
    let mut max_feet = 0.0_f32;
    let mut landed_on_plat = false;
    for _ in 0..150 {
        vy -= 9.81 * DT;
        let res = ctrl.move_pure(&p, pos, vec2(0.0, vy * DT), DT, &filter).unwrap();
        pos = res.position;
        let feet = pos.y - half_h;
        max_feet = max_feet.max(feet);
        if res.grounded && feet > 1.4 {
            landed_on_plat = true;
            vy = 0.0;
        }
    }
    assert!(max_feet > 2.2, "character could not jump through one-way platform: max_feet={max_feet}");
    assert!(landed_on_plat, "character did not land on top of one-way platform: final_feet={}", pos.y - half_h);

    // Drop through by excluding the platform entity.
    let drop_filter = QueryFilter2D::new().exclude(plat);
    for _ in 0..60 {
        vy -= 9.81 * DT;
        let res = ctrl.move_pure(&p, pos, vec2(0.0, vy * DT), DT, &drop_filter).unwrap();
        pos = res.position;
        if res.grounded {
            vy = 0.0;
        }
    }
    assert!((pos.y - half_h).abs() < 0.05, "character did not drop through excluded one-way platform: feet={}", pos.y - half_h);
}
