//! Regression tests for sensor/collision events, raw colliders, and warning deduplication.

use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::engine::config::EngineConfig;
use efeengine_core::engine::log::{LogMsg, Logger, global_info, set_global_logger};
use efeengine_core::math::Quat;
use efeengine_core::prelude::*;
use efeengine_physics3d::rapier3d::geometry::ColliderBuilder;
use efeengine_physics3d::{Collider3D, CollisionEvent3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D, SensorEvent3D};

const DT: f64 = 1.0 / 60.0;

fn headless_engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("plugin");
    e
}

fn sensor_pair_ball_lower_bits(engine: &mut Engine) -> (Entity, Entity) {
    // Spawn ball before trigger so entity_to_bits(ball) < entity_to_bits(trigger);
    // if sensor/other classification falls through to tie-breaking, they get swapped.
    let ball = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::ball(0.5),
    ));
    let trigger = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(1.0, 1.0, 1.0).with_sensor(true),
    ));
    assert!(entity_to_bits(ball) < entity_to_bits(trigger));
    (ball, trigger)
}

#[derive(Clone, Default)]
struct CapturedEvents {
    sensors: Arc<Mutex<Vec<SensorEvent3D>>>,
    collisions: Arc<Mutex<Vec<CollisionEvent3D>>>,
}

fn attach_event_capture(engine: &mut Engine) -> CapturedEvents {
    let cap = CapturedEvents::default();
    let cap_clone = cap.clone();
    engine.add_system(Stage::Update, move |cx| {
        cap_clone.sensors.lock().unwrap().extend(cx.events::<SensorEvent3D>().iter().copied());
        cap_clone.collisions.lock().unwrap().extend(cx.events::<CollisionEvent3D>().iter().copied());
    });
    cap
}

// Finding 1: SensorEvent3D::Exited must keep `sensor` and `other` in order on despawn, collider removal, and sensor toggle.
#[test]
fn sensor_exited_preserves_sensor_role_on_despawn_removal_and_toggle() {
    for mode in ["despawn", "remove_collider", "toggle_non_sensor"] {
        let mut engine = headless_engine();
        let cap = attach_event_capture(&mut engine);
        let (ball, trigger) = sensor_pair_ball_lower_bits(&mut engine);
        engine.run_frames(3, DT);
        {
            let entered = cap.sensors.lock().unwrap();
            assert_eq!(
                entered.as_slice(),
                &[SensorEvent3D::Entered { sensor: trigger, other: ball, sensor_body: Some(trigger), other_body: Some(ball) }],
                "mode={mode}: expected initial Entered event"
            );
        }
        cap.sensors.lock().unwrap().clear();

        match mode {
            "despawn" => engine.world_mut().despawn(trigger).unwrap(),
            "remove_collider" => {
                engine.world_mut().remove_one::<Collider3D>(trigger).unwrap();
            }
            "toggle_non_sensor" => {
                engine.world_mut().get::<&mut Collider3D>(trigger).unwrap().sensor = false;
            }
            _ => unreachable!(),
        }
        engine.run_frames(2, DT);

        let exited = cap.sensors.lock().unwrap();
        assert_eq!(
            exited.as_slice(),
            &[SensorEvent3D::Exited { sensor: trigger, other: ball, sensor_body: Some(trigger), other_body: Some(ball) }],
            "mode={mode}: Exited swapped sensor and other"
        );
    }
}

// Finding 14: last_*_events must clear when step_raw skips on invalid dt and on 0-step frames.
#[test]
fn last_events_cleared_on_invalid_dt_and_zero_step_frame() {
    let mut engine = headless_engine();
    let _pair = sensor_pair_ball_lower_bits(&mut engine);
    // Run enough frames so a fixed step emits SensorEvent3D::Entered.
    engine.run_frames(2, DT);
    assert!(!engine.resources().get::<Physics3D>().unwrap().last_sensor_events().is_empty(), "expected sensor event on stepping frame");

    // Zero-step frame (clock advances by less than fixed_dt).
    engine.run_frames(1, 0.0001);
    assert!(
        engine.resources().get::<Physics3D>().unwrap().last_sensor_events().is_empty(),
        "0-step frame retained stale last_sensor_events"
    );

    // Also verify step_raw with dt == 0 clears last events instead of leaving stale events.
    let mut physics = Physics3D::default();
    let mut world = World::new();
    world.spawn((Transform3D::from_position(vec3(0.0, 0.0, 0.0)), RigidBody3D::dynamic().with_gravity_scale(0.0), Collider3D::ball(0.5)));
    world.spawn((
        Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(1.0, 1.0, 1.0).with_sensor(true),
    ));
    physics.sync(&world);
    let (_, s) = physics.step_raw(1.0 / 60.0);
    assert!(!s.is_empty());
    assert!(!physics.last_sensor_events().is_empty());
    let (c0, s0) = physics.step_raw(0.0);
    assert!(c0.is_empty() && s0.is_empty());
    assert!(physics.last_sensor_events().is_empty(), "step_raw(0.0) left stale last_sensor_events");
    assert!(physics.last_collision_events().is_empty(), "step_raw(0.0) left stale last_collision_events");
}

// Finding 15: set_body_position moves Rapier body/collider directly without mutating ECS Transform3D.
#[test]
fn set_body_position_updates_rapier_queries_immediately() {
    let mut engine = headless_engine();
    let e = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));
    engine.run_frames(1, DT);
    {
        let physics = engine.resources_mut().get_mut::<Physics3D>().unwrap();
        physics.set_body_position(e, vec3(5.0, 0.0, 0.0), Quat::IDENTITY, false).unwrap();
        let hit = physics.cast_ray(vec3(5.0, 5.0, 0.0), Vec3::NEG_Y, 10.0, true, &QueryFilter3D::new()).expect("hit moved collider");
        assert_eq!(hit.entity, e);
    }
}

// Finding 16: a raw Rapier collider placed in front of an ECS collider must not swallow ECS query hits.
#[test]
fn raw_rapier_collider_does_not_swallow_ecs_query_hits() {
    let mut engine = headless_engine();
    let ecs_wall = engine.world_mut().spawn((
        Transform3D::from_position(vec3(5.0, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.5, 2.0, 2.0),
    ));
    engine.run_frames(1, DT);

    {
        let physics = engine.resources_mut().get_mut::<Physics3D>().unwrap();
        let raw_col =
            ColliderBuilder::cuboid(0.5, 2.0, 2.0).translation(efeengine_physics3d::rapier3d::math::Vector::new(2.0, 0.0, 0.0)).build();
        let _raw_h = physics.colliders_mut().insert(raw_col);
    }
    // Step once so broad-phase registers the raw collider inserted directly via colliders_mut().
    engine.run_frames(2, DT);

    let physics = engine.resources().get::<Physics3D>().unwrap();
    let filter = QueryFilter3D::new();
    let ray_hit = physics.cast_ray(vec3(0.0, 0.0, 0.0), Vec3::X, 10.0, true, &filter).expect("ECS wall should still be hit");
    assert_eq!(ray_hit.entity, ecs_wall);
    let shape_hit = physics
        .cast_capsule(0.5, 0.3, vec3(0.0, 0.0, 0.0), Quat::IDENTITY, Vec3::X, 10.0, &filter)
        .unwrap()
        .expect("ECS wall should still be hit by cast_capsule");
    assert_eq!(shape_hit.entity, ecs_wall);
    let proj = physics.project_point(vec3(2.0, 0.0, 0.0), 10.0, true, &filter).expect("ECS wall should still be returned by project_point");
    assert_eq!(proj.entity, ecs_wall);
}

struct WarnCapture {
    warns: Arc<Mutex<Vec<String>>>,
    marker_tx: Mutex<Option<mpsc::Sender<()>>>,
}

const FLUSH_MARKER: &str = "__PHYSICS3D_WARN_FLUSH__";

impl Logger for WarnCapture {
    fn logger_name(&self) -> &str {
        "warn capture"
    }
    fn info(&mut self, log: &str) {
        if log == FLUSH_MARKER
            && let Some(tx) = self.marker_tx.lock().unwrap().take()
        {
            let _ = tx.send(());
        }
    }
    fn warn(&mut self, log: &str) {
        self.warns.lock().unwrap_or_else(|e| e.into_inner()).push(log.to_string());
    }
    fn error(&mut self, _log: &str) {}
    fn alert(&mut self, _log: &str) {}
    fn log(&mut self, msg: &LogMsg) {
        match msg {
            LogMsg::Info(s) => self.info(s),
            LogMsg::Warn(s) => self.warn(s),
            _ => {}
        }
    }
}

fn logger_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
}

// Finding B: invalid component warns once per entity and kind, stays silent across ticks, and warns again only after being valid in between.
#[test]
fn invalid_component_warns_once_and_rearms_after_becoming_valid() {
    let _guard = logger_lock();
    let warns = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::channel();
    set_global_logger(Box::new(WarnCapture { warns: warns.clone(), marker_tx: Mutex::new(Some(tx)) }));

    let mut engine = headless_engine();
    let e = engine.world_mut().spawn((Transform3D::from_position(vec3(f32::NAN, 0.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.5)));
    engine.run_frames(10, DT);

    // Repair Transform3D (clears Transform warning), then break Collider3D.
    engine.world_mut().get::<&mut Transform3D>(e).unwrap().position = [0.0, 1.0, 0.0];
    engine.run_frames(3, DT);
    // Break Transform3D again -> must warn a second time.
    engine.world_mut().get::<&mut Transform3D>(e).unwrap().position = [f32::INFINITY, 0.0, 0.0];
    engine.run_frames(5, DT);

    // Break Collider3D (separate warning kind) repeatedly.
    engine.world_mut().get::<&mut Transform3D>(e).unwrap().position = [0.0, 1.0, 0.0];
    engine.world_mut().get::<&mut Collider3D>(e).unwrap().friction = -1.0;
    engine.run_frames(5, DT);
    // Repair Collider3D, then break it again.
    engine.world_mut().get::<&mut Collider3D>(e).unwrap().friction = 0.5;
    engine.run_frames(2, DT);
    engine.world_mut().get::<&mut Collider3D>(e).unwrap().friction = -2.0;
    engine.run_frames(5, DT);

    global_info(FLUSH_MARKER);
    let _ = rx.recv_timeout(Duration::from_secs(2));

    let list = warns.lock().unwrap_or_else(|e| e.into_inner());
    let transform_warns = list.iter().filter(|m| m.contains("Transform3D")).count();
    let collider_warns = list.iter().filter(|m| m.contains("Collider3D")).count();
    assert_eq!(transform_warns, 2, "expected 2 Transform3D warnings (initial + after repair), got {transform_warns}: {list:?}");
    assert_eq!(collider_warns, 2, "expected 2 Collider3D warnings (initial + after repair), got {collider_warns}: {list:?}");
}
