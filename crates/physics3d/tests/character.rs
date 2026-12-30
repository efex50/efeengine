//! Regression tests for CharacterController3D stair fallback, slopes, jumping, walls/ceilings, dt == 0, and edge cases.

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::math::Quat;
use efeengine_core::prelude::*;
use efeengine_physics3d::{CharacterController3D, Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D};

const DT: f64 = 1.0 / 60.0;

fn headless_engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("plugin");
    e
}

fn spawn_floor(engine: &mut Engine) {
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(30.0, 0.5, 30.0)));
}

// Finding 4.1: character must never climb a vertical ledge taller than step_height.
#[test]
fn character_does_not_climb_ledge_taller_than_step_height() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    // 0.45m tall ledge > default step_height (0.35m), front face at x = 1.5.
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(2.5, 0.225, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(1.0, 0.225, 2.0),
    ));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let ctrl = CharacterController3D { step_height: Some(0.35), ..CharacterController3D::default() };
    let filter = QueryFilter3D::new();
    let mut pos = vec3(1.14, ctrl.total_height() * 0.5, 0.0);
    let mut max_feet_y = 0.0_f32;
    for _ in 0..80 {
        let res = ctrl.move_pure(&physics, pos, vec3(0.25, -0.05, 0.0), DT as f32, &filter).unwrap();
        pos = res.position;
        max_feet_y = max_feet_y.max(pos.y - ctrl.total_height() * 0.5);
    }
    assert!(max_feet_y < 0.36, "character climbed 0.45m ledge with step_height=0.35 (max_feet_y={max_feet_y})");
}

// Finding 4.2a: thin curb narrower than step_min_width.
#[test]
fn character_rejects_narrow_curb_below_step_min_width() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(1.5, 0.125, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.025, 0.125, 2.0),
    ));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let ctrl = CharacterController3D { step_height: Some(0.35), step_min_width: 0.15, ..CharacterController3D::default() };
    let mut pos = vec3(0.7, ctrl.total_height() * 0.5, 0.0);
    let mut max_feet_y = 0.0_f32;
    for _ in 0..40 {
        let res = ctrl.move_pure(&physics, pos, vec3(0.05, -0.05, 0.0), DT as f32, &QueryFilter3D::new()).unwrap();
        pos = res.position;
        max_feet_y = max_feet_y.max(pos.y - ctrl.total_height() * 0.5);
    }
    assert!(max_feet_y < 0.1, "thin curb: character stepped onto disallowed obstacle (max_feet_y={max_feet_y})");
}

// Finding 4.2b: narrow 65-degree steep ridge.
#[test]
fn character_rejects_narrow_steep_ridge() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    let mut ridge_t = Transform3D::from_position(vec3(1.5, 0.1, 0.0));
    ridge_t.set_rotation(Quat::from_rotation_z(65.0_f32.to_radians()));
    engine.world_mut().spawn((ridge_t, RigidBody3D::fixed(), Collider3D::cuboid(0.25, 0.03, 2.0)));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let ctrl = CharacterController3D { step_height: Some(0.35), step_min_width: 0.15, ..CharacterController3D::default() };
    let mut pos = vec3(0.7, ctrl.total_height() * 0.5, 0.0);
    let mut max_feet_y = 0.0_f32;
    for _ in 0..40 {
        let res = ctrl.move_pure(&physics, pos, vec3(0.05, -0.05, 0.0), DT as f32, &QueryFilter3D::new()).unwrap();
        pos = res.position;
        max_feet_y = max_feet_y.max(pos.y - ctrl.total_height() * 0.5);
    }
    assert!(max_feet_y < 0.1, "steep ridge: character stepped onto disallowed obstacle (max_feet_y={max_feet_y})");
}

// Finding 4.2c: low dynamic crate with step_include_dynamic = false.
#[test]
fn character_rejects_dynamic_crate_when_step_include_dynamic_false() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(1.54, 0.125, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::cuboid(0.04, 0.125, 1.0),
    ));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let ctrl = CharacterController3D {
        step_height: Some(0.35),
        step_min_width: 0.15,
        step_include_dynamic: false,
        ..CharacterController3D::default()
    };
    let mut pos = vec3(0.7, ctrl.total_height() * 0.5, 0.0);
    let mut max_feet_y = 0.0_f32;
    for _ in 0..40 {
        let res = ctrl.move_pure(&physics, pos, vec3(0.05, -0.05, 0.0), DT as f32, &QueryFilter3D::new()).unwrap();
        pos = res.position;
        max_feet_y = max_feet_y.max(pos.y - ctrl.total_height() * 0.5);
    }
    assert!(max_feet_y < 0.1, "dynamic crate: character stepped onto disallowed obstacle (max_feet_y={max_feet_y})");
}

// Finding 5.1: fallback must not alter walkable 25-degree slopes.
#[test]
fn character_does_not_trigger_step_fallback_on_walkable_slope() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    let mut slope_t = Transform3D::from_position(vec3(3.0, 0.5, 0.0));
    slope_t.set_rotation(Quat::from_rotation_z(25.0_f32.to_radians()));
    engine.world_mut().spawn((slope_t, RigidBody3D::fixed(), Collider3D::cuboid(4.0, 0.2, 2.0)));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let ctrl = CharacterController3D { step_height: Some(0.35), ..CharacterController3D::default() };
    let no_step = CharacterController3D { step_height: None, ..ctrl };
    let filter = QueryFilter3D::new();
    let settled = no_step.move_pure(&physics, vec3(1.5, 0.9, 0.0), vec3(0.0, -2.0, 0.0), DT as f32, &filter).unwrap().position;
    let with_step = ctrl.move_pure(&physics, settled, vec3(0.05, 0.0, 0.0), DT as f32, &filter).unwrap();
    let without_step = no_step.move_pure(&physics, settled, vec3(0.05, 0.0, 0.0), DT as f32, &filter).unwrap();
    assert!(
        with_step.position.distance(without_step.position) < 1e-3,
        "step-up fallback altered walkable 25 deg slope move: with={with_step:?} without={without_step:?}"
    );
}

// Finding 5.2: jumping upward next to a curb and falling mid-air past a ledge must not trigger step-up fallback.
#[test]
fn character_does_not_cancel_jump_or_step_up_midair() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(2.5, 0.125, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(1.0, 0.125, 2.0),
    ));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let ctrl = CharacterController3D { step_height: Some(0.35), ..CharacterController3D::default() };
    let filter = QueryFilter3D::new();

    let jump_pos = vec3(1.14, ctrl.total_height() * 0.5, 0.0);
    let res = ctrl.move_pure(&physics, jump_pos, vec3(0.08, 0.05, 0.0), DT as f32, &filter).unwrap();
    assert!(res.translation.y > 0.04, "jump next to curb was cancelled: {res:?}");
    assert!(!res.grounded, "jumping character must not report grounded=true");

    let air_pos = vec3(1.14, ctrl.total_height() * 0.5 + 0.15, 0.0);
    let air_res = ctrl.move_pure(&physics, air_pos, vec3(0.05, -0.05, 0.0), DT as f32, &filter).unwrap();
    assert!(air_res.translation.y < 0.01, "airborne character stepped up onto ledge: {air_res:?}");
}

// Finding 5.3: up_move inside step-up fallback must not slide sideways on a sloped ceiling.
#[test]
fn character_step_up_does_not_slide_on_sloped_ceiling() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    // 0.20m step ahead at x >= 1.5.
    engine.world_mut().spawn((Transform3D::from_position(vec3(2.5, 0.10, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(1.0, 0.10, 2.0)));
    // Sloped ceiling tilted around X (normal has +Z component) sitting 0.25m above the character's head.
    let mut ceil_t = Transform3D::from_position(vec3(1.14, 2.05 + 0.25, 0.0));
    ceil_t.set_rotation(Quat::from_rotation_x(35.0_f32.to_radians()));
    engine.world_mut().spawn((ceil_t, RigidBody3D::fixed(), Collider3D::cuboid(2.0, 0.15, 2.0)));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let ctrl = CharacterController3D { step_height: Some(0.35), ..CharacterController3D::default() };
    let res = ctrl
        .move_pure(&physics, vec3(1.14, ctrl.total_height() * 0.5, 0.0), vec3(0.08, -0.05, 0.0), DT as f32, &QueryFilter3D::new())
        .unwrap();
    assert!(res.translation.z.abs() < 1e-3, "sloped ceiling caused unintended lateral slide during step-up: {res:?}");
}

// Finding 5.4: stepping up a 0.20m stair must not punch an unreached dynamic body hanging 0.30m overhead.
#[test]
fn character_step_up_does_not_punch_unreached_overhead_body() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    engine.world_mut().spawn((Transform3D::from_position(vec3(2.5, 0.10, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(1.0, 0.10, 2.0)));
    let ctrl = CharacterController3D { push_dynamic_bodies: true, step_height: Some(0.35), ..CharacterController3D::default() };
    let overhead = engine.world_mut().spawn((
        Transform3D::from_position(vec3(1.14, ctrl.total_height() + 0.30 + 0.2, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::cuboid(0.4, 0.2, 0.4),
    ));
    engine.run_frames(1, DT);
    let physics = engine.resources_mut().get_mut::<Physics3D>().unwrap();
    let _ = physics
        .move_character(&ctrl, vec3(1.14, ctrl.total_height() * 0.5, 0.0), vec3(0.08, -0.05, 0.0), DT as f32, &QueryFilter3D::new())
        .unwrap();
    let v = physics.linear_velocity(overhead).unwrap();
    assert!(v.length() < 1e-4, "overhead unreached dynamic body received phantom impulse: v={v:?}");
}

// Finding 6: stepping up stairs must still work while touching a side wall or under a low ceiling.
#[test]
fn character_climbs_stairs_touching_side_wall_and_under_low_ceiling() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    // 0.30m step at x = 1.5, z = 0, with side wall touching the capsule at z = -0.35 (capsule center z = 0.005).
    engine.world_mut().spawn((Transform3D::from_position(vec3(2.5, 0.15, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(1.0, 0.15, 2.0)));
    engine.world_mut().spawn((Transform3D::from_position(vec3(2.0, 1.5, -0.85)), RigidBody3D::fixed(), Collider3D::cuboid(4.0, 1.5, 0.5)));
    // 0.20m step at z = 8 with ceiling at y = 2.05 (leaving 0.25m headroom < 0.35m step_height so up_move hits ceiling at offset).
    engine.world_mut().spawn((Transform3D::from_position(vec3(2.5, 0.10, 8.0)), RigidBody3D::fixed(), Collider3D::cuboid(1.0, 0.10, 2.0)));
    engine.world_mut().spawn((Transform3D::from_position(vec3(2.5, 2.30, 8.0)), RigidBody3D::fixed(), Collider3D::cuboid(3.0, 0.25, 2.0)));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let ctrl = CharacterController3D { step_height: Some(0.35), ..CharacterController3D::default() };
    let filter = QueryFilter3D::new();

    // Right against side wall (z = 0.005 -> surface distance 0.005 < offset 0.01).
    let mut pos_wall = vec3(1.14, ctrl.total_height() * 0.5, 0.005);
    for _ in 0..40 {
        pos_wall = ctrl.move_pure(&physics, pos_wall, vec3(0.05, -0.05, -0.01), DT as f32, &filter).unwrap().position;
    }
    let feet_wall = pos_wall.y - ctrl.total_height() * 0.5;
    assert!(feet_wall > 0.25, "character stuck on step touching side wall (feet_y={feet_wall}, pos={pos_wall:?})");

    // Under low ceiling.
    let mut pos_ceil = vec3(1.14, ctrl.total_height() * 0.5, 8.0);
    for _ in 0..40 {
        pos_ceil = ctrl.move_pure(&physics, pos_ceil, vec3(0.05, -0.05, 0.0), DT as f32, &filter).unwrap().position;
    }
    let feet_ceil = pos_ceil.y - ctrl.total_height() * 0.5;
    assert!(feet_ceil > 0.15, "character stuck on step under low ceiling (feet_y={feet_ceil}, pos={pos_ceil:?})");
}

// Finding 7 (verify claim against Rapier 0.36.1): dt == 0.0 with push_dynamic_bodies == true uses utils::inv(0.0) == 0.0, so no NaN/Inf impulses.
#[test]
fn move_character_with_zero_dt_and_pushing_does_not_inject_nan_or_inf() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    let crate_e = engine.world_mut().spawn((
        Transform3D::from_position(vec3(1.2, 0.5, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::cuboid(0.5, 0.5, 0.5).with_mass(10.0),
    ));
    engine.run_frames(1, DT);
    let ctrl = CharacterController3D { push_dynamic_bodies: true, mass: 80.0, ..CharacterController3D::default() };
    let filter = QueryFilter3D::new();
    let pos = vec3(0.0, ctrl.total_height() * 0.5, 0.0);
    let physics = engine.resources_mut().get_mut::<Physics3D>().unwrap();
    let _ = physics.move_character(&ctrl, pos, vec3(0.8, 0.0, 0.0), 0.0, &filter).unwrap();
    let lin = physics.linear_velocity(crate_e).unwrap();
    let ang = physics.angular_velocity(crate_e).unwrap();
    assert!(lin.is_finite() && ang.is_finite(), "expected finite velocities at dt=0, got lin={lin:?} ang={ang:?}");
}

// Finding 13.1: non-+Y `up` computes correct feet offset in step-up fallback.
#[test]
fn character_with_x_up_climbs_step() {
    let mut engine = headless_engine();
    // Floor along x = 0 for up = Vec3::X.
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(-0.5, 10.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.5, 10.0, 10.0),
    ));
    // 0.25m step rising in +X starting at y = 10.0, with ceiling at x = 2.15 (0.35m clearance).
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.125, 12.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.125, 2.0, 2.0),
    ));
    engine.world_mut().spawn((Transform3D::from_position(vec3(2.4, 11.0, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(0.25, 3.0, 2.0)));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let x_up = CharacterController3D { up: Vec3::X, step_height: Some(0.35), ..CharacterController3D::default() };
    let mut pos_x = vec3(x_up.total_height() * 0.5, 9.64, 0.0);
    for _ in 0..40 {
        pos_x = x_up.move_pure(&physics, pos_x, vec3(-0.05, 0.05, 0.0), DT as f32, &QueryFilter3D::new()).unwrap().position;
    }
    let feet_x = pos_x.x - x_up.total_height() * 0.5;
    assert!(feet_x > 0.20, "up=Vec3::X character failed to step onto 0.30m step (feet_x={feet_x}, pos={pos_x:?})");
}

// Finding 13.2: can_stand at standing_total_height == 2 * radius while flush on a floor returns true in open air and false under low ceiling.
#[test]
fn character_can_stand_at_minimum_height_on_floor() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    // Low ceiling at y = 0.60 at z = 6 (lower than 2 * radius = 0.70).
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.85, 6.0)), RigidBody3D::fixed(), Collider3D::cuboid(2.0, 0.25, 2.0)));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let sphere_ctrl = CharacterController3D::from_total_height(0.7, 0.35).unwrap();
    assert!(
        sphere_ctrl.can_stand(&physics, vec3(0.0, 0.35, 0.0), 0.7, &QueryFilter3D::new()).unwrap(),
        "can_stand at 2*radius returned false in open air flush on floor"
    );
    assert!(
        !sphere_ctrl.can_stand(&physics, vec3(0.0, 0.35, 6.0), 0.7, &QueryFilter3D::new()).unwrap(),
        "can_stand at 2*radius returned true under 0.60m ceiling"
    );
}

// Finding 13.3: sensors must never block movement or headroom checks even when filter.include_sensors == true.
#[test]
fn character_ignores_sensors_even_when_filter_includes_sensors() {
    let mut engine = headless_engine();
    spawn_floor(&mut engine);
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(2.0, 1.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.5, 1.5, 2.0).with_sensor(true),
    ));
    engine.run_frames(1, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let y_ctrl = CharacterController3D::default();
    let sensor_filter = QueryFilter3D::new().with_sensors(true);
    let mut s_pos = vec3(1.0, y_ctrl.total_height() * 0.5, 0.0);
    for _ in 0..30 {
        s_pos = y_ctrl.move_pure(&physics, s_pos, vec3(0.1, 0.0, 0.0), DT as f32, &sensor_filter).unwrap().position;
    }
    assert!(s_pos.x > 3.0, "character was blocked by a sensor volume (x={})", s_pos.x);
    assert!(
        y_ctrl.can_stand(&physics, vec3(2.0, y_ctrl.total_height() * 0.5, 0.0), 1.8, &sensor_filter).unwrap(),
        "sensor volume blocked can_stand"
    );
}
