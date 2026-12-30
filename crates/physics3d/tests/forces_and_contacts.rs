//! Integration tests for forces, `ConstantForce3D`, `explosion`, `Impact3D`, and `contacts`.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::engine::config::EngineConfig;
use efeengine_core::math::Quat;
use efeengine_core::prelude::*;
use efeengine_physics3d::{
    Collider3D, CollisionEvent3D, ConstantForce3D, ForceSpace3D, Impact3D, Physics3D, Physics3DError, Physics3DPlugin, QueryFilter3D,
    RigidBody3D,
};

const FIXED_DT: f64 = 1.0 / 60.0;
const G: f32 = 9.81;

fn engine() -> Engine {
    let cfg = EngineConfig { fixed_dt: FIXED_DT, ..EngineConfig::headless() };
    let mut e = Engine::with_config(cfg).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    e
}

#[derive(Clone, Default)]
struct ImpactCapture(Arc<Mutex<Vec<Impact3D>>>);

fn capture_impacts(engine: &mut Engine) -> ImpactCapture {
    let cap = ImpactCapture::default();
    let c = cap.clone();
    engine.add_system(Stage::Update, move |cx| {
        c.0.lock().unwrap().extend(cx.events::<Impact3D>().iter().copied());
    });
    cap
}

#[test]
fn apply_force_mg_holds_body_still_in_update_and_fixed_update_at_30_60_144_fps() {
    for stage in [Stage::Update, Stage::FixedUpdate] {
        for fps in [30.0_f64, 60.0, 144.0] {
            let mut e = engine();
            let mass = 2.5_f32;
            let start_y = 5.0_f32;
            let body = e.world_mut().spawn((
                Transform3D::from_position(vec3(0.0, start_y, 0.0)),
                RigidBody3D::dynamic().with_can_sleep(false),
                Collider3D::cuboid(0.5, 0.5, 0.5).with_mass(mass),
            ));
            // Run one zero-delta frame first so the body is synced before `Update` begins queuing forces.
            e.run_frames(1, 0.0);
            e.add_system(stage, move |cx| {
                if let Some(p) = cx.resources.get_mut::<Physics3D>() {
                    p.apply_force(body, vec3(0.0, mass * G, 0.0)).expect("apply_force");
                }
            });
            // Warm up with one zero-delta frame so `Stage::Update` seeds `frame_forces` before step 1.
            if stage == Stage::Update {
                e.run_frames(1, 0.0);
            }
            let frames = fps as usize * 2;
            e.run_frames(frames, 1.0 / fps);
            let y = e.world().get::<&Transform3D>(body).unwrap().position[1];
            let vy = e.resources().get::<Physics3D>().unwrap().linear_velocity(body).unwrap().y;
            assert!((y - start_y).abs() < 0.02, "stage={stage:?} fps={fps}: drifted y={y} (start={start_y})");
            assert!(vy.abs() < 0.02, "stage={stage:?} fps={fps}: drifted vy={vy}");
        }
    }
}

#[test]
fn apply_force_horizontal_is_frame_rate_independent_and_does_not_disturb_raw_forces() {
    let mut final_xs = Vec::new();
    for fps in [30.0_f64, 60.0, 144.0] {
        let mut e = Engine::with_config(EngineConfig { fixed_dt: FIXED_DT, ..EngineConfig::headless() }).unwrap();
        e.add_plugin(Physics3DPlugin::with_config(efeengine_physics3d::Physics3DConfig { gravity: Vec3::ZERO })).unwrap();
        let body = e.world_mut().spawn((
            Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
            RigidBody3D::dynamic().with_can_sleep(false),
            Collider3D::ball(0.5).with_mass(2.0),
        ));
        e.run_frames(1, 1.0 / fps);
        let raw_body = e.world_mut().spawn((
            Transform3D::from_position(vec3(0.0, 5.0, 0.0)),
            RigidBody3D::dynamic().with_can_sleep(false),
            Collider3D::ball(0.5).with_mass(1.0),
        ));
        e.run_frames(1, 1.0 / fps);
        let raw_f = efeengine_physics3d::rapier3d::math::Vector::new(1.5, 0.25, -0.75);
        let raw_t = efeengine_physics3d::rapier3d::math::Vector::new(0.0, 0.5, 0.0);
        {
            let p = e.resources_mut().get_mut::<Physics3D>().unwrap();
            let h = p.body_handle(raw_body).unwrap();
            p.bodies_mut().get_mut(h).unwrap().add_force(raw_f, true);
            p.bodies_mut().get_mut(h).unwrap().add_torque(raw_t, true);
        }
        e.add_system(Stage::Update, move |cx| {
            if let Some(p) = cx.resources.get_mut::<Physics3D>() {
                p.apply_force(body, vec3(4.0, 0.0, 0.0)).unwrap();
                p.apply_force(raw_body, vec3(2.0, 0.0, 0.0)).unwrap();
            }
        });
        let frames = fps as usize;
        e.run_frames(frames, 1.0 / fps);
        let x = e.world().get::<&Transform3D>(body).unwrap().position[0];
        final_xs.push((fps, x));
        let p = e.resources().get::<Physics3D>().unwrap();
        let h = p.body_handle(raw_body).unwrap();
        let rb = p.bodies().get(h).unwrap();
        assert_eq!(rb.user_force(), raw_f, "fps={fps}: raw user_force disturbed");
        assert_eq!(rb.user_torque(), raw_t, "fps={fps}: raw user_torque disturbed");
        // Combined acceleration on raw_body (mass 1): 1.5 + 2.0 = 3.5 m/s^2.
        let vx = rb.linvel().x;
        assert!(vx > 2.5 && vx < 4.5, "fps={fps}: expected combined raw+queued acceleration, got vx={vx}");
    }
    // 1.0 s of F=4N on m=2kg -> a=2 m/s^2 -> x ≈ 1.0 m (accumulator rounding differs by at most ~1-2 fixed steps).
    for (fps, x) in &final_xs {
        assert!((*x - 1.0).abs() < 0.15, "fps={fps}: expected x ~ 1.0, got {x}");
    }
    let min_x = final_xs.iter().map(|(_, x)| *x).fold(f32::INFINITY, f32::min);
    let max_x = final_xs.iter().map(|(_, x)| *x).fold(f32::NEG_INFINITY, f32::max);
    assert!(max_x - min_x < 0.12, "frame-rate divergence: {final_xs:?}");
}

#[test]
fn standalone_step_raw_consumes_apply_force_once() {
    let mut world = World::new();
    let e = world.spawn((
        Transform3D::default(),
        RigidBody3D::dynamic().with_gravity_scale(0.0).with_can_sleep(false),
        Collider3D::ball(0.5).with_mass(1.0),
    ));
    let mut p = Physics3D::default();
    p.sync(&world);
    p.apply_force(e, vec3(60.0, 0.0, 0.0)).unwrap();
    p.step_raw(1.0 / 60.0);
    let v1 = p.linear_velocity(e).unwrap().x;
    assert!((v1 - 1.0).abs() < 1e-4, "expected v1=1.0, got {v1}");
    p.step_raw(1.0 / 60.0);
    let v2 = p.linear_velocity(e).unwrap().x;
    assert!((v2 - 1.0).abs() < 1e-4, "expected force cleared after 1 step, got v2={v2}");
}

#[test]
fn off_center_impulse_and_force_and_torque_give_expected_spin() {
    let mut world = World::new();
    // Solid cube of side 1.0 (half_extents 0.5), mass 6.0 -> I = m * s^2 / 6 = 1.0 kg*m^2.
    let e = world.spawn((
        Transform3D::default(),
        RigidBody3D::dynamic().with_gravity_scale(0.0).with_can_sleep(false),
        Collider3D::cuboid(0.5, 0.5, 0.5).with_mass(6.0),
    ));
    let mut p = Physics3D::default();
    p.sync(&world);

    // Off-center impulse J = (0, 0, -3) at r = (0.5, 0, 0) -> tau = r x J = (0, 1.5, 0).
    p.apply_impulse_at_point(e, vec3(0.0, 0.0, -3.0), vec3(0.5, 0.0, 0.0)).unwrap();
    let lv = p.linear_velocity(e).unwrap();
    let av = p.angular_velocity(e).unwrap();
    assert!((lv.z + 0.5).abs() < 1e-4, "expected vz=-0.5, got {lv:?}");
    assert!((av.y - 1.5).abs() < 1e-4, "expected wy=1.5, got {av:?}");

    // Reset and test apply_force_at_point for one step.
    p.set_linear_velocity(e, Vec3::ZERO).unwrap();
    p.set_angular_velocity(e, Vec3::ZERO).unwrap();
    p.apply_force_at_point(e, vec3(0.0, 0.0, -60.0), vec3(0.5, 0.0, 0.0)).unwrap();
    p.step_raw(1.0 / 60.0);
    assert!((p.linear_velocity(e).unwrap().z + 1.0 / 6.0).abs() < 1e-3);
    assert!((p.angular_velocity(e).unwrap().y - 0.5).abs() < 1e-3);

    // Pure torque about +X.
    p.set_angular_velocity(e, Vec3::ZERO).unwrap();
    p.apply_torque(e, vec3(60.0, 0.0, 0.0)).unwrap();
    p.step_raw(1.0 / 60.0);
    assert!((p.angular_velocity(e).unwrap().x - 1.0).abs() < 1e-3);
}

#[test]
fn constant_force_world_local_lifecycle_and_invalid_values() {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: FIXED_DT, ..EngineConfig::headless() }).unwrap();
    e.add_plugin(Physics3DPlugin::with_config(efeengine_physics3d::Physics3DConfig { gravity: Vec3::ZERO })).unwrap();

    // Local thruster rotated 90 deg around +Y pushes along local +Z == world +X.
    let rot90 = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    let thruster = e.world_mut().spawn((
        Transform3D { position: [0.0, 0.0, 0.0], rotation: rot90.to_array(), scale: [1.0, 1.0, 1.0] },
        RigidBody3D::dynamic().with_can_sleep(false),
        Collider3D::ball(0.5).with_mass(1.0),
        ConstantForce3D::local(vec3(0.0, 0.0, 2.0)),
    ));
    e.run_frames(61, FIXED_DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let v = p.linear_velocity(thruster).unwrap();
        assert!(v.x > 1.8 && v.z.abs() < 0.05, "expected local +Z rotated to world +X, got {v:?}");
    }

    // Remove ConstantForce3D -> acceleration stops immediately.
    e.world_mut().remove_one::<ConstantForce3D>(thruster).unwrap();
    e.run_frames(2, FIXED_DT);
    let v_after_remove = e.resources().get::<Physics3D>().unwrap().linear_velocity(thruster).unwrap();
    e.run_frames(30, FIXED_DT);
    let v_later = e.resources().get::<Physics3D>().unwrap().linear_velocity(thruster).unwrap();
    assert!((v_later - v_after_remove).length() < 1e-3, "force kept applying after removal: {v_after_remove:?} -> {v_later:?}");

    // Same-tick remove + re-insert with world force wakes a sleeping body.
    {
        let p = e.resources_mut().get_mut::<Physics3D>().unwrap();
        p.set_linear_velocity(thruster, Vec3::ZERO).unwrap();
        let h = p.body_handle(thruster).unwrap();
        p.bodies_mut().get_mut(h).unwrap().sleep();
        assert!(p.is_sleeping(thruster).unwrap());
    }
    e.world_mut().insert_one(thruster, ConstantForce3D::world(vec3(0.0, 3.0, 0.0)).with_torque(vec3(0.0, 1.0, 0.0))).unwrap();
    e.run_frames(15, FIXED_DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        assert!(p.linear_velocity(thruster).unwrap().y > 0.5);
        assert!(p.angular_velocity(thruster).unwrap().y > 0.05);
    }

    // Editing to NaN warns and keeps last valid state without poisoning.
    e.world_mut().get::<&mut ConstantForce3D>(thruster).unwrap().force = Vec3::splat(f32::NAN);
    e.run_frames(5, FIXED_DT);
    assert!(e.resources().get::<Physics3D>().unwrap().linear_velocity(thruster).unwrap().is_finite());

    // Repairing to a finite value switches cleanly.
    *e.world_mut().get::<&mut ConstantForce3D>(thruster).unwrap() =
        ConstantForce3D::default().with_force(vec3(-5.0, 0.0, 0.0)).with_space(ForceSpace3D::World);
    let vx0 = e.resources().get::<Physics3D>().unwrap().linear_velocity(thruster).unwrap().x;
    e.run_frames(30, FIXED_DT);
    let vx1 = e.resources().get::<Physics3D>().unwrap().linear_velocity(thruster).unwrap().x;
    assert!(vx1 < vx0 - 1.0, "repaired constant force did not apply: {vx0} -> {vx1}");

    // Despawn removes constant force tracking cleanly.
    e.world_mut().despawn(thruster).unwrap();
    e.run_frames(2, FIXED_DT);
    assert_eq!(e.resources().get::<Physics3D>().unwrap().body_count(), 0);
}

#[test]
fn explosion_falloff_determinism_compound_and_walls() {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: FIXED_DT, ..EngineConfig::headless() }).unwrap();
    e.add_plugin(Physics3DPlugin::with_config(efeengine_physics3d::Physics3DConfig { gravity: Vec3::ZERO })).unwrap();

    let near = e.world_mut().spawn((
        Transform3D::from_position(vec3(2.0, 0.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.4).with_mass(1.0),
    ));
    let far = e.world_mut().spawn((
        Transform3D::from_position(vec3(6.0, 0.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.4).with_mass(1.0),
    ));
    let out_of_range = e.world_mut().spawn((
        Transform3D::from_position(vec3(12.0, 0.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.4).with_mass(1.0),
    ));
    let behind_wall = e.world_mut().spawn((
        Transform3D::from_position(vec3(-4.0, 0.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.4).with_mass(1.0),
    ));
    let wall =
        e.world_mut().spawn((Transform3D::from_position(vec3(-2.0, 0.0, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(0.2, 2.0, 2.0)));
    // Compound body with two child colliders in range -> must be hit ONCE.
    let compound = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 3.0, 0.0)), RigidBody3D::dynamic()));
    e.world_mut().spawn((Parent::new(compound), Transform3D::from_position(vec3(-0.3, 0.0, 0.0)), Collider3D::ball(0.3).with_mass(0.5)));
    e.world_mut().spawn((Parent::new(compound), Transform3D::from_position(vec3(0.3, 0.0, 0.0)), Collider3D::ball(0.3).with_mass(0.5)));
    e.run_frames(1, FIXED_DT);

    // Invalid inputs rejected.
    {
        let p = e.resources_mut().get_mut::<Physics3D>().unwrap();
        assert!(matches!(p.explosion(Vec3::splat(f32::NAN), 10.0, 10.0, &QueryFilter3D::new()), Err(Physics3DError::InvalidValue { .. })));
        assert!(matches!(p.explosion(Vec3::ZERO, 0.0, 10.0, &QueryFilter3D::new()), Err(Physics3DError::InvalidValue { .. })));
        assert!(matches!(p.explosion(Vec3::ZERO, -5.0, 10.0, &QueryFilter3D::new()), Err(Physics3DError::InvalidValue { .. })));
        assert!(matches!(p.explosion(Vec3::ZERO, 5.0, -1.0, &QueryFilter3D::new()), Err(Physics3DError::InvalidValue { .. })));
    }

    // Occluded explosion blocks `behind_wall` and respects linear falloff.
    let hits = e
        .resources_mut()
        .get_mut::<Physics3D>()
        .unwrap()
        .explosion_occluded(Vec3::ZERO, 10.0, 10.0, &QueryFilter3D::new(), &QueryFilter3D::new().only_fixed())
        .unwrap();
    let hit_ids: Vec<u64> = hits.iter().map(|h| entity_to_bits(h.body)).collect();
    let mut sorted = hit_ids.clone();
    sorted.sort_unstable();
    assert_eq!(hit_ids, sorted, "explosion hits must be deterministically ordered");
    assert_eq!(hits.iter().filter(|h| h.body == compound).count(), 1, "compound body hit more than once");
    assert!(!hits.iter().any(|h| h.body == behind_wall || h.body == out_of_range || h.body == wall));

    let near_hit = hits.iter().find(|h| h.body == near).unwrap();
    let far_hit = hits.iter().find(|h| h.body == far).unwrap();
    assert!((near_hit.impulse.x - 8.0).abs() < 1e-4, "expected 10*(1-2/10)=8, got {:?}", near_hit.impulse);
    assert!((far_hit.impulse.x - 4.0).abs() < 1e-4, "expected 10*(1-6/10)=4, got {:?}", far_hit.impulse);

    // Unblocked explosion hits `behind_wall` too.
    let unblocked = e.resources_mut().get_mut::<Physics3D>().unwrap().explosion(Vec3::ZERO, 10.0, 5.0, &QueryFilter3D::new()).unwrap();
    assert!(unblocked.iter().any(|h| h.body == behind_wall));
}

#[test]
fn impacts_off_by_default_and_momentum_scales_with_height_and_normal_direction() {
    // 1. Default off -> zero Impact3D events.
    let mut e0 = engine();
    let cap0 = capture_impacts(&mut e0);
    e0.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)));
    e0.world_mut().spawn((Transform3D::from_position(vec3(0.0, 3.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.5)));
    e0.run_frames(120, FIXED_DT);
    assert!(cap0.0.lock().unwrap().is_empty(), "impacts must be off by default");

    // 2. Compare two drop heights (h=2.0 vs h=8.0) and verify impulse ≈ m * sqrt(2*g*h).
    let mut impulses = Vec::new();
    for (ball_first, height) in [(true, 2.0_f32), (false, 8.0_f32)] {
        let mut e = engine();
        let cap = capture_impacts(&mut e);
        let mass = 2.0_f32;
        let radius = 0.5_f32;
        let spawn_ball = |w: &mut World| {
            w.spawn((
                Transform3D::from_position(vec3(0.0, height + radius, 0.0)),
                RigidBody3D::dynamic().with_can_sleep(false),
                Collider3D::ball(radius).with_mass(mass).with_restitution(0.0).with_impact_events(true),
            ))
        };
        let spawn_floor = |w: &mut World| {
            w.spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)))
        };
        let (ball, floor) = if ball_first {
            let b = spawn_ball(e.world_mut());
            let f = spawn_floor(e.world_mut());
            (b, f)
        } else {
            let f = spawn_floor(e.world_mut());
            let b = spawn_ball(e.world_mut());
            (b, f)
        };
        e.run_frames(180, FIXED_DT);
        let list = cap.0.lock().unwrap();
        assert_eq!(list.len(), 1, "ball_first={ball_first} h={height}: expected exactly 1 impact (no resting spam), got {list:?}");
        let ev = list[0];
        assert!(entity_to_bits(ev.a) <= entity_to_bits(ev.b));
        let expected_p = mass * (2.0 * G * height).sqrt();
        assert!((ev.impulse - expected_p).abs() / expected_p < 0.15, "h={height}: expected impulse ~ {expected_p}, got {}", ev.impulse);
        // Contact point on floor surface y ≈ 0.
        assert!(ev.point.x.abs() < 0.05 && ev.point.z.abs() < 0.05 && ev.point.y.abs() < 0.1, "bad point: {:?}", ev.point);
        // Normal always points from `a` toward `b`.
        let expected_ny = if ev.a == ball { -1.0 } else { 1.0 };
        assert!(
            (ev.normal.y - expected_ny).abs() < 0.05,
            "expected ny={expected_ny}, got {:?} (a={:?}, ball={ball:?}, floor={floor:?})",
            ev.normal,
            ev.a
        );
        assert_eq!(ev.body_a, Some(ev.a));
        assert_eq!(ev.body_b, Some(ev.b));
        impulses.push(ev.impulse);
    }
    assert!(impulses[1] > impulses[0] * 1.7, "expected higher drop to have stronger impact: {impulses:?}");
}

#[test]
fn impacts_threshold_sensors_removal_no_collision_events_and_multistep_frames() {
    // Sensors never emit Impact3D even when impact_events = true.
    let mut es = engine();
    let caps = capture_impacts(&mut es);
    es.world_mut().spawn((
        Transform3D::default(),
        RigidBody3D::fixed(),
        Collider3D::cuboid(2.0, 2.0, 2.0).with_sensor(true).with_impact_events(true),
    ));
    es.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 4.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.5).with_impact_events(true),
    ));
    es.run_frames(90, FIXED_DT);
    assert!(caps.0.lock().unwrap().is_empty(), "sensors must never emit Impact3D");

    // Threshold filters out light drop; also works with `events = false` and across bounce + multi-step frames (30 fps).
    let mut e = engine();
    let cap = capture_impacts(&mut e);
    let floor = e.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, -0.5, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(10.0, 0.5, 10.0).with_events(false).with_restitution(0.8),
    ));
    let light = e.world_mut().spawn((
        Transform3D::from_position(vec3(-2.0, 1.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.5).with_mass(1.0).with_events(false).with_impact_events(true).with_impact_threshold(10.0),
    ));
    let bouncy = e.world_mut().spawn((
        Transform3D::from_position(vec3(2.0, 4.5, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.5).with_mass(1.0).with_restitution(0.8).with_events(false).with_impact_events(true).with_impact_threshold(2.0),
    ));
    // Run at 30 fps (2 fixed steps per frame).
    e.run_frames(75, 1.0 / 30.0);
    let list = cap.0.lock().unwrap().clone();
    assert!(!list.iter().any(|ev| ev.a == light || ev.b == light), "light drop below threshold emitted: {list:?}");
    let bouncy_hits = list.iter().filter(|ev| ev.a == bouncy || ev.b == bouncy).count();
    assert!(bouncy_hits >= 2, "expected bouncy ball to re-emit Impact3D after bouncing with events=false, got {bouncy_hits}");
    // Confirm CollisionEvent3D was suppressed when events=false.
    assert!(e.resources().get::<Physics3D>().unwrap().last_collision_events().is_empty());

    // Remove the floor while touching, verify no panic and clean state.
    e.world_mut().remove_one::<Collider3D>(floor).unwrap();
    e.run_frames(3, 1.0 / 30.0);
    assert!(e.resources().get::<Physics3D>().unwrap().contacts(bouncy).is_empty());

    // Invalid impact_threshold never panics.
    e.world_mut().get::<&mut Collider3D>(bouncy).unwrap().impact_threshold = f32::NAN;
    e.run_frames(2, FIXED_DT);
}

#[test]
fn impacts_zero_step_frame_clears_last_impacts_and_toggle_off_stops_events() {
    let mut e = engine();
    let floor =
        e.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)));
    let ball = e.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.6, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.5).with_impact_events(true),
    ));
    // First find the exact step where last_impact_events is non-empty.
    let mut saw_last = false;
    for _ in 0..40 {
        e.run_frames(1, FIXED_DT);
        if !e.resources().get::<Physics3D>().unwrap().last_impact_events().is_empty() {
            saw_last = true;
            break;
        }
    }
    assert!(saw_last, "expected impact during fall");
    // A tiny frame with 0 fixed steps must clear last_impact_events.
    e.run_frames(1, 0.0001);
    assert!(e.resources().get::<Physics3D>().unwrap().last_impact_events().is_empty());

    // Toggle impact_events off and ensure no further impacts fire even on a fresh collision.
    e.world_mut().get::<&mut Collider3D>(ball).unwrap().impact_events = false;
    e.world_mut().get::<&mut Transform3D>(ball).unwrap().position = [0.0, 3.0, 0.0];
    let cap = capture_impacts(&mut e);
    e.run_frames(90, FIXED_DT);
    assert!(cap.0.lock().unwrap().is_empty(), "toggling impact_events off must stop impacts");
    let _ = floor;
}

#[test]
fn contacts_query_reports_other_point_normal_depth_and_compound_bodies() {
    let mut e = engine();
    let floor =
        e.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)));
    let cube =
        e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.5, 0.0)), RigidBody3D::dynamic(), Collider3D::cuboid(0.5, 0.5, 0.5)));
    let compound = e.world_mut().spawn((Transform3D::from_position(vec3(3.0, 0.4, 0.0)), RigidBody3D::dynamic()));
    let foot = e.world_mut().spawn((Parent::new(compound), Transform3D::default(), Collider3D::ball(0.4)));
    let sensor = e.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.5, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(2.0, 2.0, 2.0).with_sensor(true),
    ));
    e.run_frames(30, FIXED_DT);

    let p = e.resources().get::<Physics3D>().unwrap();
    let cube_c = p.contacts(cube);
    assert!(!cube_c.is_empty(), "expected resting cube contacts");
    assert!(cube_c.iter().all(|c| c.self_entity == cube && c.other == floor && c.other_body == Some(floor)));
    assert!(cube_c.iter().all(|c| c.normal.y < -0.9 && c.point.y.abs() < 0.05 && c.depth >= 0.0));

    let floor_cube_c: Vec<_> = p.contacts(floor).into_iter().filter(|c| c.other == cube).collect();
    assert!(!floor_cube_c.is_empty());
    assert!(floor_cube_c.iter().all(|c| c.normal.y > 0.9), "floor normal must point up toward cube: {floor_cube_c:?}");

    let comp_c = p.contacts(compound);
    assert!(!comp_c.is_empty());
    assert!(comp_c.iter().all(|c| c.self_entity == foot && c.other == floor));

    assert!(p.contacts(sensor).is_empty(), "sensors must not return solid contacts");
    assert!(p.contacts(Entity::DANGLING).is_empty());
    drop(p);

    // Prevent unused warning on CollisionEvent3D import (confirms match with `..` stays intact).
    let _ = |ev: CollisionEvent3D| matches!(ev, CollisionEvent3D::Started { .. } | CollisionEvent3D::Stopped { .. });
}

#[test]
fn forces_and_impacts_edge_cases_compound_overflow_reinsert_and_type_change() {
    let mut e = engine();
    let floor =
        e.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)));
    // Compound child collider emits child as `a`/`b` and parent as `body_a`/`body_b`.
    let body = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 3.5, 0.0)), RigidBody3D::dynamic()));
    let child = e.world_mut().spawn((
        Parent::new(body),
        Transform3D::default(),
        Collider3D::ball(0.5).with_mass(2.0).with_restitution(0.5).with_impact_events(true),
    ));
    let cap = capture_impacts(&mut e);
    e.run_frames(90, FIXED_DT);
    {
        let list = cap.0.lock().unwrap();
        assert!(!list.is_empty(), "expected compound impact");
        let ev = list[0];
        let (col_side, body_side) = if ev.a == child { (ev.a, ev.body_a) } else { (ev.b, ev.body_b) };
        assert_eq!(col_side, child);
        assert_eq!(body_side, Some(body));
        let other_side = if ev.a == child { ev.b } else { ev.a };
        assert_eq!(other_side, floor);
        // Restitution 0.5 on 3.0 m drop -> impulse ≈ (1 + 0.5) * 2 * sqrt(2*9.81*3) ≈ 23.0 N*s.
        let expected_p = 1.5 * 2.0 * (2.0 * G * 3.0).sqrt();
        assert!((ev.impulse - expected_p).abs() / expected_p < 0.25, "expected ~{expected_p}, got {}", ev.impulse);
    }

    // Overflowing off-center impulse/force rejected without panicking or poisoning the body.
    {
        let p = e.resources_mut().get_mut::<Physics3D>().unwrap();
        assert!(matches!(
            p.apply_impulse_at_point(body, vec3(0.0, 1e25, 0.0), vec3(1e25, 0.0, 0.0)),
            Err(Physics3DError::InvalidValue { .. })
        ));
        assert!(matches!(
            p.apply_force_at_point(body, vec3(0.0, 1e25, 0.0), vec3(1e25, 0.0, 0.0)),
            Err(Physics3DError::InvalidValue { .. })
        ));
        assert!(p.apply_force(body, Vec3::splat(f32::NAN)).is_err());
        assert!(p.apply_torque(body, Vec3::splat(f32::INFINITY)).is_err());
        assert!(p.linear_velocity(body).unwrap().is_finite());
    }

    // Same-tick remove + re-insert of RigidBody3D ignores stale queued force from the old handle.
    let target = e.world_mut().spawn((
        Transform3D::from_position(vec3(5.0, 5.0, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0).with_can_sleep(false),
        Collider3D::ball(0.5).with_mass(1.0),
    ));
    e.run_frames(1, FIXED_DT);
    e.resources_mut().get_mut::<Physics3D>().unwrap().apply_force(target, vec3(500.0, 0.0, 0.0)).unwrap();
    e.world_mut().remove_one::<RigidBody3D>(target).unwrap();
    e.world_mut().insert_one(target, RigidBody3D::dynamic().with_gravity_scale(0.0).with_can_sleep(false)).unwrap();
    e.run_frames(2, FIXED_DT);
    let vx = e.resources().get::<Physics3D>().unwrap().linear_velocity(target).unwrap().x;
    assert!(vx.abs() < 1e-4, "stale force leaked onto re-inserted body: vx={vx}");

    // ConstantForce3D wakes when body_type switches Fixed -> Dynamic.
    let switcher = e.world_mut().spawn((
        Transform3D::from_position(vec3(-5.0, 5.0, 0.0)),
        RigidBody3D::fixed().with_gravity_scale(0.0),
        Collider3D::ball(0.5).with_mass(1.0),
        ConstantForce3D::world(vec3(0.0, 4.0, 0.0)),
    ));
    e.run_frames(2, FIXED_DT);
    e.world_mut().get::<&mut RigidBody3D>(switcher).unwrap().body_type = efeengine_physics3d::RigidBodyType3D::Dynamic;
    e.run_frames(30, FIXED_DT);
    assert!(e.resources().get::<Physics3D>().unwrap().linear_velocity(switcher).unwrap().y > 1.0);
}

#[test]
#[ignore = "timing; run with --release --nocapture"]
fn impact_events_1000_resting_boxes_cost() {
    for impact_on in [false, true] {
        let mut e = engine();
        e.world_mut().spawn((
            Transform3D::from_position(vec3(0.0, -0.5, 0.0)),
            RigidBody3D::fixed(),
            Collider3D::cuboid(200.0, 0.5, 200.0),
        ));
        for i in 0..1000 {
            let x = (i % 40) as f32 * 2.0 - 40.0;
            let z = (i / 40) as f32 * 2.0 - 25.0;
            e.world_mut().spawn((
                Transform3D::from_position(vec3(x, 0.5, z)),
                RigidBody3D::dynamic(),
                Collider3D::cuboid(0.4, 0.4, 0.4).with_impact_events(impact_on),
            ));
        }
        // First 60 frames include settling & impacts; next 200 frames measure resting/sleeping steady state.
        let t_settle = Instant::now();
        e.run_frames(60, FIXED_DT);
        let settle_per_frame = t_settle.elapsed() / 60;

        e.run_frames(180, FIXED_DT);
        let t_rest = Instant::now();
        e.run_frames(200, FIXED_DT);
        let rest_per_frame = t_rest.elapsed() / 200;
        println!("1000 boxes (impact_events={impact_on}): settle={settle_per_frame:?}/frame, resting={rest_per_frame:?}/frame");
    }
}
