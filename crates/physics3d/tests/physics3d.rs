//! Integration tests for `efeengine-physics3d`.

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::math::Quat;
use efeengine_core::prelude::*;
use efeengine_physics3d::{
    CharacterController3D, Collider3D, ColliderShape3D, CollisionEvent3D, CollisionGroups3D, LockedAxes3D, Physics3D, Physics3DPlugin,
    QueryFilter3D, RigidBody3D, SensorEvent3D,
};

const FIXED_DT: f64 = 1.0 / 60.0;

fn headless_engine() -> Engine {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d plugin");
    engine
}

fn step_seconds(engine: &mut Engine, seconds: f64) {
    let frames = (seconds / FIXED_DT).round() as usize;
    // First frame in efeengine has delta 0, so run one warm-up frame plus `frames` steps.
    engine.run_frames(frames + 1, FIXED_DT);
}

#[test]
fn stack_of_boxes_comes_to_rest() {
    let mut engine = headless_engine();
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)));

    let mut boxes = Vec::new();
    for i in 0..5 {
        let y = 0.5 + i as f32 * 1.01;
        let e = engine.world_mut().spawn((
            Transform3D::from_position(vec3(0.0, y, 0.0)),
            RigidBody3D::dynamic(),
            Collider3D::cuboid(0.5, 0.5, 0.5).with_friction(0.8),
        ));
        boxes.push(e);
    }

    step_seconds(&mut engine, 5.0);

    let physics = engine.resources().get::<Physics3D>().unwrap();
    for (i, &e) in boxes.iter().enumerate() {
        let t = engine.world().get::<&Transform3D>(e).unwrap();
        let expected_y = 0.5 + i as f32;
        assert!(
            (t.position[1] - expected_y).abs() < 0.08,
            "box {i} settled at unexpected height y={} (expected ~{expected_y})",
            t.position[1]
        );
        let v = physics.linear_velocity(e).unwrap();
        assert!(v.length() < 0.05, "box {i} did not come to rest: linvel={v:?}");
    }
}

#[test]
fn character_walks_up_stairs_and_slopes_and_slides_on_walls() {
    let mut engine = headless_engine();
    // Floor at y = 0.
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(30.0, 0.5, 30.0)));
    // Staircase rising along +X: 4 steps, each 0.25m high and 0.6m deep, plus a top landing.
    for i in 0..4 {
        let h = 0.25 * (i + 1) as f32;
        engine.world_mut().spawn((
            Transform3D::from_position(vec3(2.0 + i as f32 * 0.6 + 0.3, h * 0.5, 0.0)),
            RigidBody3D::fixed(),
            Collider3D::cuboid(0.3, h * 0.5, 2.0),
        ));
    }
    engine.world_mut().spawn((Transform3D::from_position(vec3(6.4, 0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(2.0, 0.5, 2.0)));
    // Gentle legal slope (25 degrees) along +X at z = 6.
    let legal_angle = 25.0_f32.to_radians();
    let mut legal_t = Transform3D::from_position(vec3(3.0, 1.0, 6.0));
    legal_t.set_rotation(Quat::from_rotation_z(legal_angle));
    engine.world_mut().spawn((legal_t, RigidBody3D::fixed(), Collider3D::cuboid(4.0, 0.2, 2.0)));

    // Steep slope (65 degrees) along +X at z = -6.
    let steep_angle = 65.0_f32.to_radians();
    let mut steep_t = Transform3D::from_position(vec3(2.0, 1.5, -6.0));
    steep_t.set_rotation(Quat::from_rotation_z(steep_angle));
    engine.world_mut().spawn((steep_t, RigidBody3D::fixed(), Collider3D::cuboid(3.0, 0.2, 2.0)));

    // Wall at x = 2.0, z = 14.0 facing -X.
    engine.world_mut().spawn((Transform3D::from_position(vec3(2.5, 1.5, 14.0)), RigidBody3D::fixed(), Collider3D::cuboid(0.5, 1.5, 4.0)));

    // Frame 1 has dt == 0 (no FixedUpdate); PreUpdate sync prepares queries immediately.
    engine.run_frames(1, FIXED_DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let ctrl = CharacterController3D::default();
    let filter = QueryFilter3D::new();
    let dt = FIXED_DT as f32;

    // 1. Climb stairs (total climb = 1.0m).
    let mut pos = vec3(0.5, ctrl.total_height() * 0.5, 0.0);
    let mut grounded = false;
    for _ in 0..120 {
        let res = ctrl.move_pure(&physics, pos, vec3(0.05, -0.1, 0.0), dt, &filter).unwrap();
        pos = res.position;
        grounded = res.grounded;
    }
    let feet_y = pos.y - ctrl.total_height() * 0.5;
    assert!(feet_y > 0.9, "character should climb stairs to y~1.0, got feet_y={feet_y}");
    assert!(grounded, "character should be grounded on top of stairs");

    // 2. Climb legal 25-degree slope (max climb = 45 degrees).
    let start_y = 0.0;
    let mut slope_pos = vec3(0.0, ctrl.total_height() * 0.5, 6.0);
    let mut slope_grounded = false;
    // Per-tick downward motion must be realistic gravity (not -0.1 m/tick = 6 m/s downward),
    // because projecting (0.06, -0.1, 0) onto a 25 deg slope only leaves +0.012 m/tick along the ramp.
    for _ in 0..60 {
        let res = ctrl.move_pure(&physics, slope_pos, vec3(0.06, -0.01, 0.0), dt, &filter).unwrap();
        slope_pos = res.position;
        slope_grounded = res.grounded;
    }
    let slope_feet_y = slope_pos.y - ctrl.total_height() * 0.5;
    assert!(slope_feet_y > start_y + 0.8, "character should climb 25 deg slope, got feet_y={slope_feet_y}");
    assert!(slope_grounded, "character should remain grounded on 25 deg slope");

    // 3. Steep 65-degree slope blocks upward climbing.
    let mut steep_pos = vec3(0.0, ctrl.total_height() * 0.5, -6.0);
    for _ in 0..60 {
        let res = ctrl.move_pure(&physics, steep_pos, vec3(0.06, -0.1, 0.0), dt, &filter).unwrap();
        steep_pos = res.position;
    }
    let steep_feet_y = steep_pos.y - ctrl.total_height() * 0.5;
    assert!(steep_feet_y < 0.35, "character must not climb 65 deg slope, got feet_y={steep_feet_y}");

    // 4. Wall stops straight-on motion and allows diagonal sliding.
    let mut wall_pos = vec3(1.0, ctrl.total_height() * 0.5, 14.0);
    for _ in 0..40 {
        wall_pos = ctrl.move_pure(&physics, wall_pos, vec3(0.1, 0.0, 0.0), dt, &filter).unwrap().position;
    }
    assert!(wall_pos.x < 2.0 - ctrl.radius + 0.02, "character penetrated wall: x={}", wall_pos.x);

    let start_z = wall_pos.z;
    for _ in 0..30 {
        wall_pos = ctrl.move_pure(&physics, wall_pos, vec3(0.08, 0.0, 0.08), dt, &filter).unwrap().position;
    }
    assert!(wall_pos.x < 2.0 - ctrl.radius + 0.02, "sliding penetrated wall: x={}", wall_pos.x);
    assert!(wall_pos.z > start_z + 1.5, "character should slide along wall in +Z, moved {}m", wall_pos.z - start_z);
}

#[test]
fn crouch_headroom_and_resize_keep_feet_planted() {
    let mut engine = headless_engine();
    // Floor at y = 0.
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)));
    // Low ceiling spanning x in [-2, 2], bottom at y = 1.4.
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, 1.65, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(2.0, 0.25, 2.0)));
    engine.run_frames(1, FIXED_DT);

    let physics = engine.resources().get::<Physics3D>().unwrap();
    let filter = QueryFilter3D::new();
    let mut ctrl = CharacterController3D::from_total_height(1.8, 0.35).unwrap();
    let start_pos = vec3(0.0, 0.9, 0.0);

    // Crouch down to 1.0m height -> feet stay at y = 0.0.
    let crouched_pos = ctrl.try_resize(&physics, start_pos, 1.0, &filter).unwrap().expect("crouching always succeeds");
    assert!((ctrl.total_height() - 1.0).abs() < 1e-5);
    assert!((crouched_pos.y - 0.5).abs() < 1e-5);

    // Under the 1.4m ceiling, standing up to 1.8m is blocked.
    assert!(!ctrl.can_stand(&physics, crouched_pos, 1.8, &filter).unwrap());
    assert_eq!(ctrl.try_resize(&physics, crouched_pos, 1.8, &filter).unwrap(), None);
    assert!((ctrl.total_height() - 1.0).abs() < 1e-5);

    // Outside the ceiling, standing up succeeds and keeps feet at y = 0.0.
    let open_pos = vec3(5.0, crouched_pos.y, 0.0);
    assert!(ctrl.can_stand(&physics, open_pos, 1.8, &filter).unwrap());
    let standing_pos = ctrl.try_resize(&physics, open_pos, 1.8, &filter).unwrap().expect("headroom is clear");
    assert!((ctrl.total_height() - 1.8).abs() < 1e-5);
    assert!((standing_pos.y - 0.9).abs() < 1e-5);
}

#[test]
fn character_can_optionally_push_dynamic_bodies() {
    let mut engine = headless_engine();
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)));
    let crate_e = engine.world_mut().spawn((
        Transform3D::from_position(vec3(1.2, 0.5, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::cuboid(0.5, 0.5, 0.5).with_mass(10.0),
    ));
    engine.run_frames(1, FIXED_DT);

    let ctrl_no_push = CharacterController3D { push_dynamic_bodies: false, ..CharacterController3D::default() };
    let filter = QueryFilter3D::new();
    let pos = vec3(0.0, ctrl_no_push.total_height() * 0.5, 0.0);
    {
        let physics = engine.resources_mut().get_mut::<Physics3D>().unwrap();
        let _ = physics.move_character(&ctrl_no_push, pos, vec3(0.8, 0.0, 0.0), FIXED_DT as f32, &filter).unwrap();
        assert_eq!(physics.linear_velocity(crate_e).unwrap(), Vec3::ZERO);
    }

    let ctrl_push = CharacterController3D { push_dynamic_bodies: true, mass: 100.0, ..CharacterController3D::default() };
    {
        let physics = engine.resources_mut().get_mut::<Physics3D>().unwrap();
        let _ = physics.move_character(&ctrl_push, pos, vec3(0.8, 0.0, 0.0), FIXED_DT as f32, &filter).unwrap();
        let vel = physics.linear_velocity(crate_e).unwrap();
        assert!(vel.x > 0.1, "expected pushed crate to gain +X velocity, got {vel:?}");
    }
}

#[test]
fn ray_and_shape_queries_hit_nearest_respect_filters_and_work_same_frame() {
    let mut engine = headless_engine();
    let g1 = CollisionGroups3D::new(0b01, 0b01);
    let g2 = CollisionGroups3D::new(0b10, 0b10);

    let sensor = engine.world_mut().spawn((
        Transform3D::from_position(vec3(2.0, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.5, 0.5, 0.5).with_sensor(true).with_collision_groups(g1),
    ));
    let near = engine.world_mut().spawn((
        Transform3D::from_position(vec3(5.0, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.5, 0.5, 0.5).with_collision_groups(g1),
    ));
    let far = engine.world_mut().spawn((
        Transform3D::from_position(vec3(9.0, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.5, 0.5, 0.5).with_collision_groups(g2),
    ));

    // Frame 1 has dt == 0 so FixedUpdate does not run; PreUpdate sync makes queries work immediately.
    engine.run_frames(1, FIXED_DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();

    // Default filter skips sensors -> hits `near` at x = 4.5.
    let hit = physics.cast_ray(Vec3::ZERO, Vec3::X, 20.0, true, &QueryFilter3D::new()).expect("ray hit");
    assert_eq!(hit.entity, near);
    assert!((hit.distance - 4.5).abs() < 1e-4);
    assert!((hit.point - vec3(4.5, 0.0, 0.0)).length() < 1e-4);
    assert!((hit.normal - Vec3::NEG_X).length() < 1e-4);
    assert!(!hit.sensor);

    // With sensors included -> hits `sensor` first at x = 1.5.
    let hit_sensor = physics.cast_ray(Vec3::ZERO, Vec3::X, 20.0, true, &QueryFilter3D::new().with_sensors(true)).expect("sensor hit");
    assert_eq!(hit_sensor.entity, sensor);
    assert!(hit_sensor.sensor);
    assert!((hit_sensor.distance - 1.5).abs() < 1e-4);

    // Exclude nearest solid -> hits `far`.
    let hit_far = physics.cast_ray(Vec3::ZERO, Vec3::X, 20.0, true, &QueryFilter3D::new().exclude(near)).expect("far hit");
    assert_eq!(hit_far.entity, far);
    assert!((hit_far.distance - 8.5).abs() < 1e-4);

    // Group filter matching only g2 -> skips `near`, hits `far`.
    let hit_g2 = physics.cast_ray(Vec3::ZERO, Vec3::X, 20.0, true, &QueryFilter3D::new().with_groups(g2)).expect("g2 hit");
    assert_eq!(hit_g2.entity, far);

    // All hits sorted by distance.
    let all = physics.cast_ray_all(Vec3::ZERO, Vec3::X, 20.0, true, &QueryFilter3D::new().with_sensors(true));
    let ids: Vec<Entity> = all.iter().map(|h| h.entity).collect();
    assert_eq!(ids, vec![sensor, near, far]);

    // Capsule cast, shape overlap, point query, point projection.
    let cap_hit = physics.cast_capsule(0.4, 0.25, Vec3::ZERO, Quat::IDENTITY, Vec3::X, 20.0, &QueryFilter3D::new()).unwrap().unwrap();
    assert_eq!(cap_hit.entity, near);
    assert!((cap_hit.distance - 4.25).abs() < 1e-3);

    let overlapping =
        physics.intersect_shape(&ColliderShape3D::ball(0.8), vec3(5.0, 0.0, 0.0), Quat::IDENTITY, &QueryFilter3D::new()).unwrap();
    assert_eq!(overlapping, vec![near]);

    assert_eq!(physics.intersect_point(vec3(2.0, 0.0, 0.0), &QueryFilter3D::new().with_sensors(true)), vec![sensor]);
    let proj = physics.project_point(vec3(4.0, 0.0, 0.0), 5.0, true, &QueryFilter3D::new()).unwrap();
    assert_eq!(proj.entity, near);
    assert!((proj.distance - 0.5).abs() < 1e-4);
}

#[test]
fn fast_bouncing_ball_with_ccd_does_not_tunnel_through_thin_wall() {
    let mut engine = headless_engine();
    let wall_x = 5.0;
    // Thin wall of total thickness 0.04m.
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(wall_x, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.02, 5.0, 5.0).with_restitution(1.0),
    ));
    let ball = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0).with_ccd(true).with_linear_velocity(vec3(200.0, 0.0, 0.0)),
        Collider3D::ball(0.2).with_restitution(1.0).with_friction(0.0),
    ));

    // At 200 m/s and 1/60s dt, the ball travels 3.33m per step across a 0.04m wall.
    step_seconds(&mut engine, 0.2);

    let t = engine.world().get::<&Transform3D>(ball).unwrap();
    let v = engine.resources().get::<Physics3D>().unwrap().linear_velocity(ball).unwrap();
    assert!(t.position[0] < wall_x, "CCD ball tunneled through thin wall to x={}", t.position[0]);
    assert!(v.x < -50.0, "expected elastic bounce in -X, got vx={}", v.x);
}

#[test]
fn sensors_and_collisions_emit_once_per_transition() {
    let mut engine = headless_engine();
    let sensor = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(2.0, 0.5, 2.0).with_sensor(true),
    ));
    let floor = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, -3.5, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(5.0, 0.5, 5.0),
    ));
    let ball = engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, 2.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.3)));

    #[derive(Default)]
    struct Counts {
        entered: usize,
        exited: usize,
        started: usize,
        stopped: usize,
    }
    engine.insert_resource(Counts::default());
    engine.add_system(Stage::Update, move |cx| {
        let mut s_ev = Vec::new();
        s_ev.extend(cx.events::<SensorEvent3D>().iter().copied());
        let mut c_ev = Vec::new();
        c_ev.extend(cx.events::<CollisionEvent3D>().iter().copied());
        let counts = cx.resources.get_mut::<Counts>().unwrap();
        for ev in s_ev {
            match ev {
                SensorEvent3D::Entered { sensor: s, other: o, .. } if s == sensor && o == ball => counts.entered += 1,
                SensorEvent3D::Exited { sensor: s, other: o, .. } if s == sensor && o == ball => counts.exited += 1,
                _ => {}
            }
        }
        for ev in c_ev {
            match ev {
                CollisionEvent3D::Started { a, b, .. } if (a == ball && b == floor) || (a == floor && b == ball) => counts.started += 1,
                CollisionEvent3D::Stopped { a, b, .. } if (a == ball && b == floor) || (a == floor && b == ball) => counts.stopped += 1,
                _ => {}
            }
        }
    });

    step_seconds(&mut engine, 2.0);
    {
        let c = engine.resources().get::<Counts>().unwrap();
        assert_eq!((c.entered, c.exited), (1, 1), "sensor should enter once and exit once");
        assert_eq!(c.started, 1, "ball should hit floor once and emit Started exactly once");
    }

    // Despawn ball while touching floor -> should emit Stopped exactly once and leak nothing.
    engine.world_mut().despawn(ball).unwrap();
    engine.run_frames(2, FIXED_DT);
    let c = engine.resources().get::<Counts>().unwrap();
    assert_eq!(c.stopped, 1, "despawning touching ball should emit Stopped once");
}

#[test]
fn despawn_component_removal_and_shape_change_clean_up_properly() {
    let mut engine = headless_engine();
    let e_body = engine.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed(), Collider3D::ball(0.5)));
    let e_parent = engine.world_mut().spawn((Transform3D::from_position(vec3(5.0, 0.0, 0.0)), RigidBody3D::fixed()));
    let e_child = engine.world_mut().spawn((Parent::new(e_parent), Transform3D::default(), Collider3D::ball(0.5)));
    let e_standalone = engine.world_mut().spawn((Transform3D::from_position(vec3(10.0, 0.0, 0.0)), Collider3D::ball(0.5)));

    engine.run_frames(2, FIXED_DT);
    {
        let p = engine.resources().get::<Physics3D>().unwrap();
        assert_eq!((p.body_count(), p.collider_count()), (2, 3));
    }

    // Change shape of e_body from Ball(0.5) to Box(2, 2, 2).
    engine.world_mut().get::<&mut Collider3D>(e_body).unwrap().shape = ColliderShape3D::cuboid(2.0, 2.0, 2.0);
    engine.run_frames(1, FIXED_DT);
    {
        let p = engine.resources().get::<Physics3D>().unwrap();
        let hit = p.cast_ray(vec3(-5.0, 0.0, 0.0), Vec3::X, 10.0, true, &QueryFilter3D::new()).unwrap();
        assert_eq!(hit.entity, e_body);
        assert!((hit.distance - 3.0).abs() < 1e-4, "expected updated box face at x=-2 (dist 3.0), got {}", hit.distance);
    }

    // Remove Collider3D from e_standalone and RigidBody3D from e_parent (child collider survives as standalone).
    let _ = engine.world_mut().remove_one::<Collider3D>(e_standalone).unwrap();
    let _ = engine.world_mut().remove_one::<RigidBody3D>(e_parent).unwrap();
    engine.run_frames(2, FIXED_DT);
    {
        let p = engine.resources().get::<Physics3D>().unwrap();
        assert_eq!((p.body_count(), p.collider_count()), (1, 2));
    }

    // Despawn everything remaining.
    engine.world_mut().despawn(e_body).unwrap();
    engine.world_mut().despawn(e_parent).unwrap();
    engine.world_mut().despawn(e_child).unwrap();
    engine.world_mut().despawn(e_standalone).unwrap();
    engine.run_frames(2, FIXED_DT);
    let p = engine.resources().get::<Physics3D>().unwrap();
    assert_eq!((p.body_count(), p.collider_count(), p.tracked_body_count(), p.tracked_collider_count()), (0, 0, 0, 0));
}

#[test]
fn parent_conversion_compound_colliders_and_teleport() {
    let mut engine = headless_engine();
    let mut parent_t = Transform3D::from_position(vec3(10.0, 5.0, 0.0));
    parent_t.set_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
    let parent = engine.world_mut().spawn((parent_t,));

    // Child dynamic body starts at local (0, 0, 2) -> world (12, 5, 0) under +90 deg Y parent.
    let child_body = engine.world_mut().spawn((
        Parent::new(parent),
        Transform3D::from_position(vec3(0.0, 0.0, 2.0)),
        RigidBody3D::dynamic().with_locked_axes(LockedAxes3D::ROTATION),
        Collider3D::ball(0.5),
    ));
    // Grandchild collider offset along local +Y by 1.0m.
    let grandchild_col =
        engine.world_mut().spawn((Parent::new(child_body), Transform3D::from_position(vec3(0.0, 1.0, 0.0)), Collider3D::ball(0.25)));

    step_seconds(&mut engine, 0.5);

    let g = engine.world().get::<&GlobalTransform3D>(child_body).unwrap();
    let gp = g.position();
    assert!((gp.x - 12.0).abs() < 1e-3 && gp.z.abs() < 1e-3, "unexpected world XZ under rotated parent: {gp:?}");
    assert!(gp.y < 4.5, "body should have fallen under gravity, got y={}", gp.y);

    // Compound grandchild collider follows the parent body.
    let p = engine.resources().get::<Physics3D>().unwrap();
    let hit = p.cast_ray(vec3(gp.x - 2.0, gp.y + 1.0, gp.z), Vec3::X, 4.0, true, &QueryFilter3D::new()).expect("compound hit");
    assert_eq!(hit.entity, grandchild_col);
    assert_eq!(hit.body, Some(child_body));

    drop(g);
    drop(p);

    // Game modifies child's Transform3D directly -> teleports the body.
    engine.world_mut().get::<&mut Transform3D>(child_body).unwrap().position = [0.0, 10.0, 0.0];
    engine.run_frames(2, FIXED_DT);
    let g2 = engine.world().get::<&GlobalTransform3D>(child_body).unwrap().position();
    assert!((g2.x - 10.0).abs() < 0.05 && g2.y > 14.0, "game transform write should teleport body, got {g2:?}");
}

#[test]
fn all_shapes_and_heightfield_orientation_work() {
    let mut engine = headless_engine();
    let shapes = [
        (vec3(0.0, 0.0, 0.0), ColliderShape3D::ball(0.5)),
        (vec3(3.0, 0.0, 0.0), ColliderShape3D::cuboid(0.5, 0.5, 0.5)),
        (vec3(6.0, 0.0, 0.0), ColliderShape3D::capsule_y(0.5, 0.3)),
        (vec3(9.0, 0.0, 0.0), ColliderShape3D::cylinder(0.5, 0.4)),
        (
            vec3(12.0, 0.0, 0.0),
            ColliderShape3D::convex_hull(vec![vec3(-0.5, -0.5, -0.5), vec3(0.5, -0.5, -0.5), vec3(0.0, -0.5, 0.5), vec3(0.0, 0.5, 0.0)]),
        ),
        (
            vec3(15.0, 0.0, 0.0),
            ColliderShape3D::trimesh(vec![vec3(-1.0, 0.0, -1.0), vec3(1.0, 0.0, -1.0), vec3(0.0, 0.0, 1.0)], vec![[0, 1, 2]]),
        ),
    ];
    for (pos, shape) in shapes {
        engine.world_mut().spawn((Transform3D::from_position(pos), Collider3D::new(shape)));
    }
    // 2x2 heightfield sloping up along +Z (row 0 = height 0, row 1 = height 2).
    let hf = engine.world_mut().spawn((
        Transform3D::from_position(vec3(25.0, 0.0, 0.0)),
        Collider3D::heightfield(vec![0.0, 0.0, 2.0, 2.0], 2, 2, vec3(4.0, 1.0, 4.0)),
    ));

    engine.run_frames(1, FIXED_DT);
    let p = engine.resources().get::<Physics3D>().unwrap();
    assert_eq!(p.collider_count(), 7);
    let near_low = p.cast_ray(vec3(25.0, 5.0, -1.5), Vec3::NEG_Y, 10.0, true, &QueryFilter3D::new()).unwrap();
    let near_high = p.cast_ray(vec3(25.0, 5.0, 1.5), Vec3::NEG_Y, 10.0, true, &QueryFilter3D::new()).unwrap();
    assert_eq!((near_low.entity, near_high.entity), (hf, hf));
    assert!(near_high.point.y > near_low.point.y + 1.0, "heightfield rows should advance along +Z");
}

#[test]
fn invalid_inputs_never_panic() {
    let mut engine = headless_engine();
    let bad_shapes = [
        ColliderShape3D::ball(0.0),
        ColliderShape3D::ball(-1.0),
        ColliderShape3D::ball(f32::NAN),
        ColliderShape3D::cuboid(1.0, -0.1, 1.0),
        ColliderShape3D::capsule_y(-1.0, 0.5),
        ColliderShape3D::cylinder(0.0, 0.5),
        ColliderShape3D::convex_hull(vec![]),
        ColliderShape3D::convex_hull(vec![Vec3::ZERO, Vec3::X, Vec3::Y, vec3(1.0, 1.0, 0.0)]), // coplanar
        ColliderShape3D::trimesh(vec![], vec![]),
        ColliderShape3D::trimesh(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![[0, 1, 99]]),
        ColliderShape3D::trimesh(vec![Vec3::ZERO, Vec3::X, vec3(2.0, 0.0, 0.0)], vec![[0, 1, 2]]), // degenerate
        ColliderShape3D::heightfield(vec![0.0, 0.0], 1, 2, vec3(1.0, 1.0, 1.0)),
        ColliderShape3D::heightfield(vec![0.0, 0.0, 0.0], 2, 2, vec3(1.0, 1.0, 1.0)),
        ColliderShape3D::heightfield(vec![0.0, f32::NAN, 0.0, 0.0], 2, 2, vec3(1.0, 1.0, 1.0)),
        ColliderShape3D::heightfield(vec![0.0; 4], 2, 2, vec3(-1.0, 1.0, 1.0)),
    ];
    for shape in bad_shapes {
        engine.world_mut().spawn((Transform3D::default(), Collider3D::new(shape)));
    }
    engine.world_mut().spawn((
        Transform3D { position: [f32::NAN, 0.0, 0.0], ..Transform3D::default() },
        RigidBody3D::dynamic(),
        Collider3D::ball(0.5),
    ));
    engine.world_mut().spawn((Transform3D { rotation: [0.0; 4], ..Transform3D::default() }, RigidBody3D::dynamic(), Collider3D::ball(0.5)));
    engine.world_mut().spawn((
        Transform3D { scale: [1.0, -2.0, 1.0], ..Transform3D::default() },
        RigidBody3D::dynamic(),
        Collider3D::ball(0.5),
    ));
    engine.world_mut().spawn((Transform3D::default(), RigidBody3D::dynamic().with_gravity_scale(f32::NAN), Collider3D::ball(0.5)));

    engine.run_frames(3, FIXED_DT);
    let p = engine.resources_mut().get_mut::<Physics3D>().unwrap();
    assert_eq!(p.collider_count(), 0);
    assert!(p.set_gravity(vec3(f32::NAN, 0.0, 0.0)).is_err());
    assert!(p.cast_ray(Vec3::ZERO, Vec3::ZERO, 10.0, true, &QueryFilter3D::new()).is_none());
    assert!(p.cast_ray(vec3(f32::NAN, 0.0, 0.0), Vec3::X, 10.0, true, &QueryFilter3D::new()).is_none());
    assert!(p.cast_ray(Vec3::ZERO, Vec3::X, -1.0, true, &QueryFilter3D::new()).is_none());
    let bad_ctrl = CharacterController3D { radius: -1.0, ..CharacterController3D::default() };
    assert!(bad_ctrl.move_pure(p, Vec3::ZERO, Vec3::X, 0.016, &QueryFilter3D::new()).is_err());
}

#[test]
fn two_runs_are_bit_identical() {
    type BodyBits = ([u32; 3], [u32; 4], [u32; 3]);
    fn run_sim() -> (Vec<BodyBits>, [u32; 3]) {
        let mut engine = headless_engine();
        engine.world_mut().spawn((
            Transform3D::from_position(vec3(0.0, -0.5, 0.0)),
            RigidBody3D::fixed(),
            Collider3D::cuboid(10.0, 0.5, 10.0),
        ));
        let mut dyn_entities = Vec::new();
        for i in 0..4 {
            let e = engine.world_mut().spawn((
                Transform3D::from_position(vec3(i as f32 * 0.4 - 0.6, 1.0 + i as f32 * 1.2, 0.0)),
                RigidBody3D::dynamic().with_linear_velocity(vec3(0.3 * i as f32, 0.0, -0.2)),
                Collider3D::cuboid(0.4, 0.4, 0.4).with_restitution(0.3),
            ));
            dyn_entities.push(e);
        }
        step_seconds(&mut engine, 3.0);

        let p = engine.resources().get::<Physics3D>().unwrap();
        let ctrl = CharacterController3D::default();
        let mut cpos = vec3(-2.0, ctrl.total_height() * 0.5, 2.0);
        for step in 0..30 {
            let wish = vec3(0.05, -0.05, (step as f32 * 0.1).sin() * 0.04);
            cpos = ctrl.move_pure(&p, cpos, wish, FIXED_DT as f32, &QueryFilter3D::new()).unwrap().position;
        }
        let body_bits = dyn_entities
            .iter()
            .map(|&e| {
                let t = engine.world().get::<&Transform3D>(e).unwrap();
                let v = p.linear_velocity(e).unwrap();
                (
                    [t.position[0].to_bits(), t.position[1].to_bits(), t.position[2].to_bits()],
                    [t.rotation[0].to_bits(), t.rotation[1].to_bits(), t.rotation[2].to_bits(), t.rotation[3].to_bits()],
                    [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()],
                )
            })
            .collect();
        (body_bits, [cpos.x.to_bits(), cpos.y.to_bits(), cpos.z.to_bits()])
    }

    let first = run_sim();
    let second = run_sim();
    assert_eq!(first, second, "physics simulation diverged between identical runs");
}

#[test]
fn kinematic_body_triggers_sensor_and_parent_cycle_does_not_hang() {
    let mut engine = headless_engine();
    let sensor = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(1.0, 1.0, 1.0).with_sensor(true),
    ));
    let kin = engine.world_mut().spawn((
        Transform3D::from_position(vec3(-3.0, 0.0, 0.0)),
        RigidBody3D::kinematic_position(),
        Collider3D::ball(0.4),
    ));
    #[derive(Default)]
    struct Hits {
        entered: usize,
        exited: usize,
    }
    engine.insert_resource(Hits::default());
    engine.add_system(Stage::Update, move |cx| {
        let evs: Vec<_> = cx.events::<SensorEvent3D>().iter().copied().collect();
        let h = cx.resources.get_mut::<Hits>().unwrap();
        for ev in evs {
            match ev {
                SensorEvent3D::Entered { sensor: s, other: o, .. } if s == sensor && o == kin => h.entered += 1,
                SensorEvent3D::Exited { sensor: s, other: o, .. } if s == sensor && o == kin => h.exited += 1,
                _ => {}
            }
        }
    });

    // Move kinematic body through sensor and out the other side.
    engine.run_frames(2, FIXED_DT);
    engine.world_mut().get::<&mut Transform3D>(kin).unwrap().position = [0.0, 0.0, 0.0];
    engine.run_frames(2, FIXED_DT);
    engine.world_mut().get::<&mut Transform3D>(kin).unwrap().position = [3.0, 0.0, 0.0];
    engine.run_frames(2, FIXED_DT);
    let h = engine.resources().get::<Hits>().unwrap();
    assert_eq!((h.entered, h.exited), (1, 1), "kinematic body should trigger fixed sensor enter/exit once each");
    drop(h);

    // Parent cycle must terminate cleanly without hanging or panicking.
    let a = engine.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed(), Collider3D::ball(0.2)));
    let b = engine.world_mut().spawn((Transform3D::from_position(vec3(1.0, 0.0, 0.0)), Parent::new(a)));
    engine.world_mut().insert_one(a, Parent::new(b)).unwrap();
    engine.run_frames(2, FIXED_DT);
    let p = engine.resources().get::<Physics3D>().unwrap();
    assert!(p.body_handle(a).is_some());
    assert!(p.bodies().get(p.body_handle(a).unwrap()).is_some());
}

#[test]
fn manual_sync_makes_colliders_queryable_immediately_and_low_dynamic_block_is_not_stepped_when_disabled() {
    let mut world = World::new();
    let mut physics = Physics3D::default();

    let floor = world.spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)));
    let low_crate =
        world.spawn((Transform3D::from_position(vec3(1.0, 0.125, 0.0)), RigidBody3D::dynamic(), Collider3D::cuboid(0.25, 0.125, 0.5)));
    physics.sync(&world);

    let hit = physics.cast_ray(vec3(0.0, 0.125, 0.0), Vec3::X, 5.0, true, &QueryFilter3D::new()).expect("immediate hit");
    assert_eq!(hit.entity, low_crate);
    assert!((hit.distance - 0.75).abs() < 1e-4);

    // With step_include_dynamic == false, character does not step onto or pass through the low dynamic crate.
    let ctrl = CharacterController3D { step_include_dynamic: false, step_height: Some(0.35), ..CharacterController3D::default() };
    let mut pos = vec3(0.0, ctrl.total_height() * 0.5, 0.0);
    for _ in 0..30 {
        pos = ctrl.move_pure(&physics, pos, vec3(0.05, -0.05, 0.0), FIXED_DT as f32, &QueryFilter3D::new()).unwrap().position;
    }
    assert!(pos.x < 0.75 - ctrl.radius + 0.05, "character bypassed dynamic crate: x={}", pos.x);
    let _ = floor;
}
