//! Integration tests for `efeengine-physics2d`: shapes, units/scales, top-down zero gravity,
//! compound bodies, events, queries, CCD, raw Rapier joints, and coexistence with `physics3d`.

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics2d::{
    Collider2D, CollisionEvent2D, CollisionGroups2D, DEFAULT_LENGTH_UNIT, LockedAxes2D, Physics2D, Physics2DConfig, Physics2DPlugin,
    QueryFilter2D, RigidBody2D, SensorEvent2D,
};

const DT: f64 = 1.0 / 60.0;

fn engine_with(cfg: Physics2DConfig) -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics2DPlugin::with_config(cfg)).expect("physics2d");
    e
}

#[test]
fn pixel_and_meter_scales_fall_identically_and_density_scales_mass() {
    for lu in [1.0_f32, DEFAULT_LENGTH_UNIT, 100.0_f32] {
        let mut e = engine_with(Physics2DConfig::pixels(lu));
        let floor = e.world_mut().spawn((
            Transform::from_position(vec2(0.0, -0.5 * lu)),
            RigidBody2D::fixed(),
            Collider2D::cuboid(10.0 * lu, 0.5 * lu),
        ));
        let bx = e.world_mut().spawn((
            Transform::from_position(vec2(0.0, 3.0 * lu)),
            RigidBody2D::dynamic(),
            Collider2D::cuboid(0.5 * lu, 0.5 * lu), // 1m x 1m -> mass ~ 1 kg at density 1.0
        ));
        e.run_frames(1, DT);
        {
            let p = e.resources().get::<Physics2D>().unwrap();
            let rb = p.bodies().get(p.body_handle(bx).unwrap()).unwrap();
            assert!((rb.mass() - 1.0).abs() < 1e-3, "lu={lu}: expected mass 1.0 kg, got {}", rb.mass());
            assert_eq!(p.length_unit(), lu);
            assert!(p.body_handle(floor).is_some());
        }
        e.run_frames(180, DT);
        let y_m = e.world().get::<&Transform>(bx).unwrap().position.y / lu;
        assert!((y_m - 0.5).abs() < 0.05, "lu={lu}: expected rest at 0.5m, got {y_m}m");
    }
}

#[test]
fn top_down_zero_gravity_moves_only_by_velocity_and_impulse() {
    let mut e = engine_with(Physics2DConfig::top_down());
    let puck = e.world_mut().spawn((
        Transform::from_position(Vec2::ZERO),
        RigidBody2D::dynamic().with_locked_axes(LockedAxes2D::ROTATION),
        Collider2D::ball(16.0).with_mass(2.0),
    ));
    e.run_frames(1, DT);
    e.resources_mut().get_mut::<Physics2D>().unwrap().apply_impulse(puck, vec2(200.0, 0.0)).unwrap();
    e.run_frames(60, DT);
    let pos = e.world().get::<&Transform>(puck).unwrap().position;
    assert!((pos.x - 100.0).abs() < 3.0, "expected ~100 units right, got {pos:?}");
    assert!(pos.y.abs() < 1e-3, "zero gravity must not pull down: {pos:?}");
}

#[test]
fn all_eight_shapes_sync_and_simulate() {
    let mut e = engine_with(Physics2DConfig::meters());
    // Flat floor made of polyline, segment, heightfield, and trimesh.
    let seg = e.world_mut().spawn((Transform::default(), Collider2D::segment(vec2(-10.0, 0.0), vec2(10.0, 0.0))));
    let poly = e.world_mut().spawn((
        Transform::from_position(vec2(0.0, -2.0)),
        Collider2D::polyline(vec![vec2(-10.0, 0.0), vec2(0.0, 0.0), vec2(10.0, 1.0)], None),
    ));
    let hf = e
        .world_mut()
        .spawn((Transform::from_position(vec2(0.0, -4.0)), Collider2D::heightfield(vec![0.0, 0.5, 0.0, 0.5], vec2(20.0, 1.0))));
    let tm = e.world_mut().spawn((
        Transform::from_position(vec2(0.0, -6.0)),
        Collider2D::trimesh(vec![vec2(-5.0, 0.0), vec2(5.0, 0.0), vec2(0.0, -1.0)], vec![[0, 1, 2]]),
    ));
    let ball = e.world_mut().spawn((Transform::from_position(vec2(-2.0, 2.0)), RigidBody2D::dynamic(), Collider2D::ball(0.4)));
    let bx = e.world_mut().spawn((Transform::from_position(vec2(0.0, 2.0)), RigidBody2D::dynamic(), Collider2D::cuboid(0.4, 0.4)));
    let cap = e.world_mut().spawn((Transform::from_position(vec2(2.0, 2.0)), RigidBody2D::dynamic(), Collider2D::capsule_y(0.3, 0.2)));
    let hull = e.world_mut().spawn((
        Transform::from_position(vec2(4.0, 2.0)),
        RigidBody2D::dynamic(),
        Collider2D::convex_hull(vec![vec2(-0.4, -0.3), vec2(0.4, -0.3), vec2(0.0, 0.5)]),
    ));
    e.run_frames(120, DT);
    let p = e.resources().get::<Physics2D>().unwrap();
    assert_eq!(p.collider_count(), 8);
    for ent in [seg, poly, hf, tm] {
        assert!(p.collider_handle(ent).is_some());
    }
    for ent in [ball, bx, cap, hull] {
        let y = e.world().get::<&Transform>(ent).unwrap().position.y;
        assert!(y > 0.0 && y < 1.5, "dynamic shape fell through or bounced oddly: y={y}");
    }
}

#[test]
fn compound_bodies_queries_groups_and_events() {
    let mut e = engine_with(Physics2DConfig::meters());
    let body = e.world_mut().spawn((Transform::from_position(vec2(0.0, 2.0)), RigidBody2D::dynamic()));
    let c1 = e.world_mut().spawn((Parent::new(body), Transform::from_position(vec2(-1.0, 0.0)), Collider2D::ball(0.4)));
    let c2 = e.world_mut().spawn((Parent::new(body), Transform::from_position(vec2(1.0, 0.0)), Collider2D::ball(0.4)));
    let sensor = e.world_mut().spawn((
        Transform::from_position(vec2(0.0, 0.0)),
        Collider2D::cuboid(3.0, 0.5).with_sensor(true).with_collision_groups(CollisionGroups2D::new(0b10, 0b11)),
    ));
    let floor = e.world_mut().spawn((Transform::from_position(vec2(0.0, -2.0)), Collider2D::cuboid(10.0, 0.5)));

    let entered = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let collided = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let en = entered.clone();
    let co = collided.clone();
    e.add_system(Stage::Update, move |cx| {
        for ev in cx.events::<SensorEvent2D>() {
            if let SensorEvent2D::Entered { sensor: s, other, other_body, .. } = *ev {
                en.lock().unwrap().push((s, other, other_body));
            }
        }
        for ev in cx.events::<CollisionEvent2D>() {
            if let CollisionEvent2D::Started { a, b, body_a, body_b } = *ev {
                co.lock().unwrap().push((a, b, body_a, body_b));
            }
        }
    });

    e.run_frames(1, DT);
    {
        let p = e.resources().get::<Physics2D>().unwrap();
        assert_eq!((p.body_count(), p.collider_count()), (1, 4));
        // Default query excludes sensors and hits child collider with owning body.
        let hit = p.cast_ray(vec2(-1.0, 5.0), Vec2::NEG_Y, 10.0, true, &QueryFilter2D::new()).unwrap();
        assert_eq!(hit.entity, c1);
        assert_eq!(hit.body, Some(body));
        let all = p.cast_ray_all(vec2(-1.0, 5.0), Vec2::NEG_Y, 10.0, true, &QueryFilter2D::new().with_sensors(true));
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].entity, c1);
        assert_eq!(all[1].entity, sensor);
        assert_eq!(all[2].entity, floor);
        let proj = p.project_point(vec2(1.0, 3.0), 5.0, true, &QueryFilter2D::new()).unwrap();
        assert_eq!(proj.entity, c2);
        let pts = p.intersect_point(vec2(0.0, 0.0), &QueryFilter2D::new().with_sensors(true));
        assert_eq!(pts, vec![sensor]);
    }

    e.run_frames(120, DT);
    assert!(!entered.lock().unwrap().is_empty(), "expected SensorEvent2D::Entered");
    assert!(entered.lock().unwrap().iter().all(|(s, _, ob)| *s == sensor && *ob == Some(body)));
    assert!(!collided.lock().unwrap().is_empty(), "expected CollisionEvent2D::Started");
}

#[test]
fn ccd_stops_fast_ball_tunneling_and_raw_joint_works() {
    let mut e = engine_with(Physics2DConfig::meters());
    e.world_mut().spawn((Transform::from_position(vec2(5.0, 0.0)), RigidBody2D::fixed(), Collider2D::cuboid(0.05, 5.0)));
    let bullet = e.world_mut().spawn((
        Transform::from_position(vec2(0.0, 0.0)),
        RigidBody2D::dynamic().with_gravity_scale(0.0).with_ccd(true).with_linear_velocity(vec2(200.0, 0.0)),
        Collider2D::ball(0.2).with_restitution(0.8),
    ));
    e.run_frames(10, DT);
    let x = e.world().get::<&Transform>(bullet).unwrap().position.x;
    assert!(x < 5.0, "CCD bullet tunneled through thin wall: x={x}");

    // Raw rapier2d revolute joint keeps weight suspended from hook.
    let hook = e.world_mut().spawn((Transform::from_position(vec2(0.0, 10.0)), RigidBody2D::fixed()));
    let weight = e.world_mut().spawn((Transform::from_position(vec2(0.0, 8.0)), RigidBody2D::dynamic(), Collider2D::ball(0.3)));
    e.run_frames(1, DT);
    {
        let mut p = e.resources_mut().remove::<Physics2D>().unwrap();
        let a = p.body_handle(hook).unwrap();
        let b = p.body_handle(weight).unwrap();
        let joint = rapier2d::dynamics::RevoluteJointBuilder::new().local_anchor2(rapier2d::math::Vector::new(0.0, 2.0));
        p.impulse_joints_mut().insert(a, b, joint, true);
        e.resources_mut().insert(p);
    }
    e.run_frames(120, DT);
    let y = e.world().get::<&Transform>(weight).unwrap().position.y;
    assert!((y - 8.0).abs() < 0.2, "joint did not hold weight: y={y}");
}

#[test]
fn invalid_inputs_never_panic() {
    let mut e = engine_with(Physics2DConfig::pixels(-5.0).with_gravity(vec2(f32::NAN, 0.0)));
    assert_eq!(e.resources().get::<Physics2D>().unwrap().length_unit(), DEFAULT_LENGTH_UNIT);
    e.world_mut().spawn((Transform::default(), Collider2D::ball(-1.0)));
    e.world_mut().spawn((Transform::default(), Collider2D::segment(Vec2::ZERO, Vec2::ZERO)));
    e.world_mut().spawn((Transform::default(), Collider2D::polyline(vec![Vec2::ZERO], None)));
    e.world_mut().spawn((Transform::default(), Collider2D::convex_hull(vec![Vec2::ZERO, Vec2::X, vec2(2.0, 0.0)])));
    e.world_mut().spawn((Transform::default(), Collider2D::heightfield(vec![0.0], vec2(10.0, 1.0))));
    e.world_mut().spawn((Transform::default(), Collider2D::trimesh(vec![], vec![])));
    e.world_mut().spawn((Transform::from_position(vec2(f32::NAN, 0.0)), RigidBody2D::dynamic(), Collider2D::ball(5.0)));
    e.run_frames(3, DT);
    let p = e.resources().get::<Physics2D>().unwrap();
    assert_eq!(p.collider_count(), 0);
    assert!(p.cast_ray(Vec2::ZERO, Vec2::ZERO, 10.0, true, &QueryFilter2D::new()).is_none());
    assert!(p.cast_ray_all(Vec2::ZERO, Vec2::X, -1.0, true, &QueryFilter2D::new()).is_empty());
    assert!(p.intersect_point(vec2(f32::NAN, 0.0), &QueryFilter2D::new()).is_empty());
}

#[test]
fn physics2d_and_physics3d_coexist_in_same_engine() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("physics2d");
    e.add_plugin(efeengine_physics3d::Physics3DPlugin::new()).expect("physics3d");
    let b2 = e.world_mut().spawn((Transform::from_position(vec2(0.0, 5.0)), RigidBody2D::dynamic(), Collider2D::ball(0.5)));
    let b3 = e.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 5.0, 0.0)),
        efeengine_physics3d::RigidBody3D::dynamic(),
        efeengine_physics3d::Collider3D::ball(0.5),
    ));
    e.run_frames(60, DT);
    assert!(e.world().get::<&Transform>(b2).unwrap().position.y < 1.0);
    assert!(e.world().get::<&Transform3D>(b3).unwrap().position[1] < 1.0);
}
