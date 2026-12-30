//! Integration tests for [`Joint3D`], [`JointBroken3D`], level-triggered joint sync, compound
//! bodies, raw joint coexistence, wake behavior, warn-once handling, and an ignored 2000-joint
//! idle-cost benchmark.

use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use efeengine_core::engine::log::{LogMsg, Logger, global_info, set_global_logger};
use std::time::Instant;

use efeengine_core::math::{Quat, Vec3};
use efeengine_core::prelude::*;
use efeengine_physics3d::rapier3d::dynamics::SphericalJointBuilder;
use efeengine_physics3d::{
    Collider3D, Joint3D, JointBroken3D, JointKind3D, JointLimits3D, JointMotor3D, Physics3D, Physics3DConfig, Physics3DPlugin, RigidBody3D,
    RigidBodyType3D,
};

const DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("plugin");
    e
}

fn engine_with_gravity(gravity: Vec3) -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity })).expect("plugin");
    e
}

fn body_pose(e: &Engine, entity: Entity) -> (Vec3, Quat) {
    let p = e.resources().get::<Physics3D>().unwrap();
    let rb = p.bodies().get(p.body_handle(entity).unwrap()).unwrap();
    let t = rb.translation();
    let r = rb.rotation();
    (Vec3::new(t.x, t.y, t.z), Quat::from_xyzw(r.x, r.y, r.z, r.w))
}

fn yaw_of(q: Quat) -> f32 {
    let fwd = q * Vec3::X;
    (-fwd.z).atan2(fwd.x)
}

#[derive(Default)]
struct BrokenLog(Vec<JointBroken3D>);

fn record_broken(e: &mut Engine) {
    e.insert_resource(BrokenLog::default());
    e.add_system(Stage::Update, |cx| {
        let evs: Vec<JointBroken3D> = cx.events::<JointBroken3D>().iter().copied().collect();
        if !evs.is_empty()
            && let Some(log) = cx.resources.get_mut::<BrokenLog>()
        {
            log.0.extend(evs);
        }
    });
}

struct WarnCapture {
    warns: Arc<Mutex<Vec<String>>>,
    marker_tx: Mutex<Option<mpsc::Sender<()>>>,
}

const FLUSH_MARKER: &str = "__PHYSICS3D_JOINTS_WARN_FLUSH__";

impl Logger for WarnCapture {
    fn logger_name(&self) -> &str {
        "joints warn capture"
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

fn install_warn_capture() -> (Arc<Mutex<Vec<String>>>, mpsc::Receiver<()>) {
    let warns = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::channel();
    set_global_logger(Box::new(WarnCapture { warns: warns.clone(), marker_tx: Mutex::new(Some(tx)) }));
    (warns, rx)
}

fn flush_and_drain(warns: &Arc<Mutex<Vec<String>>>, rx: &mpsc::Receiver<()>) -> Vec<String> {
    global_info(FLUSH_MARKER);
    let _ = rx.recv_timeout(Duration::from_secs(2));
    std::mem::take(&mut *warns.lock().unwrap())
}

// ---------------------------------------------------------------------------
// Physics behaviour tests
// ---------------------------------------------------------------------------

#[test]
fn hinge_door_respects_limits() {
    let mut e = engine_with_gravity(Vec3::ZERO);
    let post = e.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed(), Collider3D::cuboid(0.1, 1.0, 0.1)));
    let door =
        e.world_mut().spawn((Transform3D::from_position(vec3(0.5, 0.0, 0.0)), RigidBody3D::dynamic(), Collider3D::cuboid(0.5, 1.0, 0.05)));
    let min_a = 0.0;
    let max_a = std::f32::consts::FRAC_PI_2;
    e.world_mut().spawn((Joint3D::revolute(post, door, Vec3::Y)
        .with_local_anchors(Vec3::ZERO, vec3(-0.5, 0.0, 0.0))
        .with_limits(min_a, max_a)
        .with_contacts_enabled(false),));

    e.run_frames(2, DT);

    // Push strongly past the upper limit (+Y torque swings +X toward -Z -> positive yaw).
    e.resources_mut().get_mut::<Physics3D>().unwrap().apply_torque_impulse(door, vec3(0.0, 1.5, 0.0)).unwrap();
    e.run_frames(120, DT);
    let (_, rot_hi) = body_pose(&e, door);
    let angle_hi = yaw_of(rot_hi);
    assert!(angle_hi <= max_a + 0.08 && angle_hi > 1.0, "expected angle clamped near +{max_a}, got {angle_hi}");

    // Push strongly past the lower limit (negative yaw -> should clamp at 0).
    e.resources_mut().get_mut::<Physics3D>().unwrap().apply_torque_impulse(door, vec3(0.0, -3.0, 0.0)).unwrap();
    e.run_frames(120, DT);
    let (_, rot_lo) = body_pose(&e, door);
    let angle_lo = yaw_of(rot_lo);
    assert!(angle_lo >= min_a - 0.08 && angle_lo < 0.2, "expected angle clamped near {min_a}, got {angle_lo}");
}

#[test]
fn motor_turns_wheel_and_updates_without_recreating() {
    let mut e = engine_with_gravity(Vec3::ZERO);
    let hub = e.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed()));
    let wheel = e.world_mut().spawn((Transform3D::default(), RigidBody3D::dynamic(), Collider3D::cylinder(0.1, 0.5)));
    let joint = e
        .world_mut()
        .spawn((Joint3D::revolute(hub, wheel, Vec3::Z).with_motor(JointMotor3D::velocity(6.0, 5.0)).with_contacts_enabled(false),));

    e.run_frames(60, DT);
    let (h_before, wz_pos) = {
        let p = e.resources().get::<Physics3D>().unwrap();
        (p.joint_handle(joint).unwrap(), p.angular_velocity(wheel).unwrap().z)
    };
    assert!(wz_pos > 4.0, "expected wheel spinning forward, wz = {wz_pos}");

    // Reverse motor target: must keep the exact same Rapier handle (no recreate).
    {
        let mut j = e.world_mut().get::<&mut Joint3D>(joint).unwrap();
        if let JointKind3D::Revolute { motor, .. } = &mut j.kind {
            *motor = Some(JointMotor3D::velocity(-4.0, 5.0));
        }
    }
    e.run_frames(1, DT);
    let h_after = e.resources().get::<Physics3D>().unwrap().joint_handle(joint).unwrap();
    assert_eq!(h_before, h_after, "updating motor target must not recreate the joint");

    e.run_frames(90, DT);
    let wz_neg = e.resources().get::<Physics3D>().unwrap().angular_velocity(wheel).unwrap().z;
    assert!(wz_neg < -2.5, "expected wheel spinning backward, wz = {wz_neg}");

    // Switch to position motor and then turn motor off, still keeping the same handle.
    {
        let mut j = e.world_mut().get::<&mut Joint3D>(joint).unwrap();
        if let JointKind3D::Revolute { motor, .. } = &mut j.kind {
            *motor = Some(JointMotor3D::position(1.0, 40.0, 8.0));
        }
    }
    e.run_frames(120, DT);
    let h_pos = e.resources().get::<Physics3D>().unwrap().joint_handle(joint).unwrap();
    assert_eq!(h_before, h_pos, "switching velocity->position motor must update in place");
    let (_, q) = body_pose(&e, wheel);
    let angle = q.to_axis_angle().1 * if q.to_axis_angle().0.z >= 0.0 { 1.0 } else { -1.0 };
    assert!((angle - 1.0).abs() < 0.15, "expected position motor near 1.0 rad, got {angle}");

    // Clear motor and limits in place.
    {
        let mut j = e.world_mut().get::<&mut Joint3D>(joint).unwrap();
        if let JointKind3D::Revolute { motor, limits, .. } = &mut j.kind {
            *motor = None;
            *limits = None;
        }
    }
    e.run_frames(1, DT);
    let p = e.resources().get::<Physics3D>().unwrap();
    let h_off = p.joint_handle(joint).unwrap();
    assert_eq!(h_before, h_off);
    assert!(p.impulse_joints().get(h_off).unwrap().data.motor_axes.is_empty());
}

#[test]
fn chain_of_ten_rope_and_ball_joints_hang_connected() {
    for use_rope in [true, false] {
        let mut e = engine();
        let link_len = 0.5f32;
        let anchor = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 10.0, 0.0)), RigidBody3D::fixed()));
        let mut prev = anchor;
        let mut links = Vec::new();
        for i in 0..10 {
            let y = 10.0 - (i as f32 + 1.0) * link_len;
            let body = e.world_mut().spawn((
                Transform3D::from_position(vec3(0.0, y, 0.0)),
                RigidBody3D::dynamic(),
                Collider3D::ball(0.15).with_mass(1.0),
            ));
            let joint = if use_rope {
                Joint3D::rope(prev, body, link_len).with_contacts_enabled(false)
            } else {
                Joint3D::spherical(prev, body).with_local_anchors(Vec3::ZERO, vec3(0.0, link_len, 0.0)).with_contacts_enabled(false)
            };
            e.world_mut().spawn((joint,));
            prev = body;
            links.push(body);
        }
        e.run_frames(240, DT);

        let mut prev_pos = body_pose(&e, anchor).0;
        for (i, &link) in links.iter().enumerate() {
            let cur = body_pose(&e, link).0;
            let dist = (cur - prev_pos).length();
            assert!(dist <= link_len + 0.15, "rope={use_rope} link {i} stretched too far: dist={dist} (max={link_len})");
            assert!(cur.y < prev_pos.y - 0.1, "rope={use_rope} link {i} should hang below previous: {cur:?} vs {prev_pos:?}");
            prev_pos = cur;
        }
    }
}

#[test]
fn slider_moves_on_its_axis_only_and_respects_limits() {
    let mut e = engine_with_gravity(vec3(5.0, -9.81, 3.0));
    let rail = e.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed()));
    let cart = e.world_mut().spawn((Transform3D::default(), RigidBody3D::dynamic(), Collider3D::cuboid(0.25, 0.25, 0.25)));
    let joint = e.world_mut().spawn((Joint3D::prismatic(rail, cart, Vec3::X).with_limits(-1.0, 2.0).with_contacts_enabled(false),));

    e.run_frames(180, DT);
    let (pos, _) = body_pose(&e, cart);
    assert!(pos.y.abs() < 0.05 && pos.z.abs() < 0.05, "slider drifted off X axis: {pos:?}");
    assert!(pos.x <= 2.05 && pos.x > 1.8, "slider should rest at +2.0 limit under +X gravity: {pos:?}");

    // Tighten upper limit in place without recreating the joint.
    let h_before = e.resources().get::<Physics3D>().unwrap().joint_handle(joint).unwrap();
    if let JointKind3D::Prismatic { limits, .. } = &mut e.world_mut().get::<&mut Joint3D>(joint).unwrap().kind {
        *limits = Some(JointLimits3D::new(-1.0, 1.0));
    }
    e.run_frames(60, DT);
    let h_after = e.resources().get::<Physics3D>().unwrap().joint_handle(joint).unwrap();
    assert_eq!(h_before, h_after, "updating slider limits must not recreate the joint");
    let (pos2, _) = body_pose(&e, cart);
    assert!(pos2.x <= 1.08 && pos2.y.abs() < 0.05 && pos2.z.abs() < 0.05, "slider did not honor new limit: {pos2:?}");
}

#[test]
fn spring_settles_at_rest_length() {
    let mut e = engine_with_gravity(Vec3::ZERO);
    let anchor = e.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed()));
    let weight = e.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, -5.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.2).with_mass(1.0),
    ));
    let rest = 2.0;
    e.world_mut().spawn((Joint3D::spring(anchor, weight, rest, 40.0, 8.0).with_contacts_enabled(false),));

    e.run_frames(300, DT);
    let (pos, _) = body_pose(&e, weight);
    let dist = pos.length();
    assert!((dist - rest).abs() < 0.05, "spring should settle at rest_length={rest}, got dist={dist} (pos={pos:?})");
}

#[test]
fn fixed_joint_keeps_relative_pose() {
    let mut e = engine();
    let a = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 5.0, 0.0)), RigidBody3D::fixed()));
    let b =
        e.world_mut().spawn((Transform3D::from_position(vec3(1.0, 5.0, 0.0)), RigidBody3D::dynamic(), Collider3D::cuboid(0.3, 0.3, 0.3)));
    e.world_mut().spawn((Joint3D::fixed(a, b).with_local_anchors(vec3(1.0, 0.0, 0.0), Vec3::ZERO),));
    e.run_frames(120, DT);
    let (pos, _) = body_pose(&e, b);
    assert!((pos - vec3(1.0, 5.0, 0.0)).length() < 0.05, "fixed body moved: {pos:?}");
}

#[test]
fn breaking_by_force_and_impulse_fires_once_and_removes_joint() {
    // 1. Break by force (rope holding a heavy falling weight).
    let mut e = engine();
    record_broken(&mut e);
    let hook = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 5.0, 0.0)), RigidBody3D::fixed()));
    let weight = e.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 4.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.2).with_mass(10.0),
    ));
    // Weight is ~98 N under gravity; threshold 20 N must snap once taut.
    let j = e.world_mut().spawn((Joint3D::rope(hook, weight, 1.0).with_break_force(20.0),));

    e.run_frames(120, DT);
    let events = &e.resources().get::<BrokenLog>().unwrap().0;
    assert_eq!(events.len(), 1, "expected exactly 1 JointBroken3D event, got {events:?}");
    assert_eq!((events[0].entity, events[0].body1, events[0].body2), (j, hook, weight));
    assert!(events[0].force > 80.0 && events[0].force < 120.0, "expected ~98.1 N force, got {}", events[0].force);
    assert!(e.world().get::<&Joint3D>(j).is_err(), "STEP_SYSTEM should remove Joint3D after break");
    assert_eq!(e.resources().get::<Physics3D>().unwrap().impulse_joints().len(), 0);
    assert!(body_pose(&e, weight).0.y < 1.0, "broken weight should keep falling");

    // 2. Break by impulse on direct step_raw + sync without STEP_SYSTEM: must NOT recreate or refire!
    let mut w = World::new();
    let mut p = Physics3D::new(Physics3DConfig::default());
    p.integration_parameters_mut().num_solver_iterations = 1;
    let a = w.spawn((Transform3D::from_position(vec3(0.0, 5.0, 0.0)), RigidBody3D::fixed()));
    let b = w.spawn((Transform3D::from_position(vec3(0.0, 4.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.2).with_mass(1.0)));
    let jb = w.spawn((Joint3D::spherical(a, b).with_local_anchors(Vec3::ZERO, vec3(0.0, 1.0, 0.0)).with_break_impulse(0.5),));
    p.sync(&w);
    p.step_raw(1.0 / 60.0);
    assert!(p.last_broken_joint_events().is_empty());
    p.apply_impulse(b, vec3(0.0, -20.0, 0.0)).unwrap();
    p.step_raw(1.0 / 60.0);
    assert_eq!(p.last_broken_joint_events().len(), 1);
    assert_eq!(p.last_broken_joint_events()[0].entity, jb);
    assert_eq!(p.impulse_joints().len(), 0);
    // Syncing again with the exact same component still present must NOT recreate the broken joint.
    p.sync(&w);
    assert_eq!(p.impulse_joints().len(), 0);
    p.step_raw(1.0 / 60.0);
    assert!(p.last_broken_joint_events().is_empty());

    // 3. Spring joint breaks when stretched sharply.
    let mut es = engine_with_gravity(Vec3::ZERO);
    record_broken(&mut es);
    let sa = es.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed()));
    let sb = es.world_mut().spawn((Transform3D::from_position(vec3(5.0, 0.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.2)));
    let sj = es.world_mut().spawn((Joint3D::spring(sa, sb, 1.0, 200.0, 5.0).with_break_force(10.0),));
    es.run_frames(20, DT);
    let sev = &es.resources().get::<BrokenLog>().unwrap().0;
    assert_eq!(sev.len(), 1, "spring should break exactly once: {sev:?}");
    assert_eq!(sev[0].entity, sj);
}

// ---------------------------------------------------------------------------
// Sync lifecycle, compound bodies, raw joints, wake, warnings
// ---------------------------------------------------------------------------

#[test]
fn sync_lifecycle_spawn_before_bodies_recreate_body_type_change_and_removal() {
    let mut e = engine();

    // Joint spawned BEFORE either body exists: zero warnings, no Rapier joint yet.
    let a = e.world_mut().spawn((Transform3D::default(),));
    let b = e.world_mut().spawn((Transform3D::from_position(vec3(1.0, 0.0, 0.0)),));
    let j = e.world_mut().spawn((Joint3D::spherical(a, b).with_local_anchors(vec3(1.0, 0.0, 0.0), Vec3::ZERO),));
    e.run_frames(1, DT);
    assert_eq!(e.resources().get::<Physics3D>().unwrap().impulse_joints().len(), 0);
    assert_eq!(e.resources().get::<Physics3D>().unwrap().tracked_joint_count(), 1);

    // Add both bodies -> joint appears.
    e.world_mut().insert(a, (RigidBody3D::fixed(), Collider3D::ball(0.2))).unwrap();
    e.world_mut().insert(b, (RigidBody3D::dynamic(), Collider3D::ball(0.2))).unwrap();
    e.run_frames(1, DT);
    let h1 = e.resources().get::<Physics3D>().unwrap().joint_handle(j).expect("joint created");
    assert_eq!(e.resources().get::<Physics3D>().unwrap().impulse_joints().len(), 1);

    // Body type change keeps joint alive and valid.
    e.world_mut().get::<&mut RigidBody3D>(b).unwrap().body_type = RigidBodyType3D::KinematicVelocityBased;
    e.run_frames(1, DT);
    assert!(e.resources().get::<Physics3D>().unwrap().joint_handle(j).is_some());
    e.world_mut().get::<&mut RigidBody3D>(b).unwrap().body_type = RigidBodyType3D::Dynamic;
    e.run_frames(1, DT);

    // Remove and re-insert body `a` (body recreated) -> joint is recreated on the new handle.
    e.world_mut().remove_one::<RigidBody3D>(a).unwrap();
    e.run_frames(1, DT);
    assert!(e.resources().get::<Physics3D>().unwrap().joint_handle(j).is_none());
    assert_eq!(e.resources().get::<Physics3D>().unwrap().impulse_joints().len(), 0);

    e.world_mut().insert_one(a, RigidBody3D::fixed()).unwrap();
    e.run_frames(1, DT);
    let h2 = e.resources().get::<Physics3D>().unwrap().joint_handle(j).expect("joint recreated");
    let p = e.resources().get::<Physics3D>().unwrap();
    assert_eq!(p.impulse_joints().get(h2).unwrap().body1(), p.body_handle(a).unwrap());
    assert_eq!(p.impulse_joints().get(h2).unwrap().body2(), p.body_handle(b).unwrap());
    assert_ne!(h1, h2);
    drop(p);

    // Same-tick remove + re-insert of RigidBody3D on `b` (advancing change tick).
    e.world_mut().remove_one::<RigidBody3D>(b).unwrap();
    e.world_mut().increment_change_tick();
    e.world_mut().insert_one(b, RigidBody3D::dynamic()).unwrap();
    e.run_frames(1, DT);
    let h3 = e.resources().get::<Physics3D>().unwrap().joint_handle(j).expect("joint recreated after same-frame body reinsert");
    assert_ne!(h2, h3);

    // Remove Joint3D component -> joint gone, bodies remain.
    e.world_mut().remove_one::<Joint3D>(j).unwrap();
    e.run_frames(1, DT);
    let p = e.resources().get::<Physics3D>().unwrap();
    assert_eq!(p.impulse_joints().len(), 0);
    assert_eq!(p.body_count(), 2);
    drop(p);

    // Joint placed directly on one of the bodies (`b`), then despawning `a` removes it.
    e.world_mut().insert_one(b, Joint3D::fixed(a, b)).unwrap();
    e.run_frames(1, DT);
    assert_eq!(e.resources().get::<Physics3D>().unwrap().impulse_joints().len(), 1);
    e.world_mut().despawn(a).unwrap();
    e.run_frames(1, DT);
    let p = e.resources().get::<Physics3D>().unwrap();
    assert_eq!(p.impulse_joints().len(), 0);
    assert_eq!(p.body_count(), 1);
}

#[test]
fn raw_impulse_joints_stay_untouched_and_changes_wake_sleeping_bodies() {
    let mut e = engine();
    e.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(20.0, 0.5, 20.0)));
    let b1 =
        e.world_mut().spawn((Transform3D::from_position(vec3(-2.0, 0.5, 0.0)), RigidBody3D::dynamic(), Collider3D::cuboid(0.5, 0.5, 0.5)));
    let b2 =
        e.world_mut().spawn((Transform3D::from_position(vec3(2.0, 0.5, 0.0)), RigidBody3D::dynamic(), Collider3D::cuboid(0.5, 0.5, 0.5)));
    e.run_frames(200, DT);

    let (rb1, rb2) = {
        let p = e.resources().get::<Physics3D>().unwrap();
        assert_eq!(p.is_sleeping(b1), Some(true));
        assert_eq!(p.is_sleeping(b2), Some(true));
        (p.body_handle(b1).unwrap(), p.body_handle(b2).unwrap())
    };

    // Insert a raw joint through impulse_joints_mut.
    let raw_h = e.resources_mut().get_mut::<Physics3D>().unwrap().impulse_joints_mut().insert(
        rb1,
        rb2,
        SphericalJointBuilder::new().local_anchor1(rapier3d_vec(2.0, 0.0, 0.0)).local_anchor2(rapier3d_vec(-2.0, 0.0, 0.0)),
        false,
    );

    // Spawn and remove an ECS joint on a separate pair: raw joint must remain untouched.
    let c1 =
        e.world_mut().spawn((Transform3D::from_position(vec3(-2.0, 0.5, 5.0)), RigidBody3D::dynamic(), Collider3D::cuboid(0.5, 0.5, 0.5)));
    let c2 =
        e.world_mut().spawn((Transform3D::from_position(vec3(2.0, 0.5, 5.0)), RigidBody3D::dynamic(), Collider3D::cuboid(0.5, 0.5, 0.5)));
    e.run_frames(200, DT);
    assert_eq!(e.resources().get::<Physics3D>().unwrap().is_sleeping(c1), Some(true));
    assert_eq!(e.resources().get::<Physics3D>().unwrap().is_sleeping(c2), Some(true));

    let j = e.world_mut().spawn((Joint3D::rope(c1, c2, 5.0),));
    let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
    p.sync(e.world());
    e.insert_resource(p);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        assert!(p.impulse_joints().contains(raw_h), "raw joint must stay untouched");
        assert_eq!(p.is_sleeping(c1), Some(false), "creating joint must wake body1");
        assert_eq!(p.is_sleeping(c2), Some(false), "creating joint must wake body2");
    }

    // Let c1/c2 sleep again, then edit joint -> wakes both immediately on sync.
    e.run_frames(200, DT);
    assert_eq!(e.resources().get::<Physics3D>().unwrap().is_sleeping(c1), Some(true));
    e.world_mut().get::<&mut Joint3D>(j).unwrap().kind = JointKind3D::Rope { max_length: 6.0 };
    let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
    p.sync(e.world());
    e.insert_resource(p);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        assert_eq!(p.is_sleeping(c1), Some(false), "changing joint must wake body1");
        assert_eq!(p.is_sleeping(c2), Some(false), "changing joint must wake body2");
        assert!(p.impulse_joints().contains(raw_h));
    }

    // Remove joint while sleeping -> wakes both and keeps raw joint.
    e.run_frames(200, DT);
    e.world_mut().despawn(j).unwrap();
    let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
    p.sync(e.world());
    e.insert_resource(p);
    let p = e.resources().get::<Physics3D>().unwrap();
    assert_eq!(p.is_sleeping(c1), Some(false), "removing joint must wake body1");
    assert_eq!(p.is_sleeping(c2), Some(false), "removing joint must wake body2");
    assert!(p.impulse_joints().contains(raw_h), "raw joint must survive ECS joint removal");
}

fn rapier3d_vec(x: f32, y: f32, z: f32) -> efeengine_physics3d::rapier3d::math::Vector {
    efeengine_physics3d::rapier3d::math::Vector::new(x, y, z)
}

#[test]
fn compound_child_collider_resolves_to_owning_body_and_tracks_offset() {
    let mut e = engine();
    let root = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 5.0, 0.0)), RigidBody3D::fixed()));
    let body = e
        .world_mut()
        .spawn((Transform3D { position: [0.0, 3.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [2.0, 2.0, 2.0] }, RigidBody3D::dynamic()));
    let child = e.world_mut().spawn((Parent::new(body), Transform3D::from_position(vec3(0.0, 1.0, 0.0)), Collider3D::ball(0.25)));
    let j = e.world_mut().spawn((Joint3D::spherical(root, child),));

    e.run_frames(1, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let jh = p.joint_handle(j).expect("joint attached through child collider");
        let rj = p.impulse_joints().get(jh).unwrap();
        assert_eq!(rj.body1(), p.body_handle(root).unwrap());
        assert_eq!(rj.body2(), p.body_handle(body).unwrap());
        // Child local (0,1,0) * body scale (2,2,2) => (0,2,0) in body local space.
        let a2 = rj.data.local_anchor2();
        assert!((a2.y - 2.0).abs() < 1e-4, "expected scaled compound anchor y=2.0, got {a2:?}");
    }

    // Moving the child collider updates the joint anchor in place.
    e.world_mut().get::<&mut Transform3D>(child).unwrap().position = [0.5, 1.0, 0.0];
    e.run_frames(1, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let jh = p.joint_handle(j).unwrap();
        let a2 = p.impulse_joints().get(jh).unwrap().data.local_anchor2();
        assert!((a2.x - 1.0).abs() < 1e-4 && (a2.y - 2.0).abs() < 1e-4, "expected updated anchor (1,2,0), got {a2:?}");
    }

    // Hanging under gravity keeps the scaled child near the root hook at y = 5.
    e.run_frames(120, DT);
    let (bpos, brot) = body_pose(&e, body);
    let child_world = bpos + brot * vec3(1.0, 2.0, 0.0);
    assert!((child_world - vec3(0.0, 5.0, 0.0)).length() < 0.2, "compound anchor drifted: {child_world:?}");
}

#[test]
fn invalid_joint_values_warn_once_never_panic_and_recover() {
    let _guard = logger_lock();
    let (warns_buf, rx) = install_warn_capture();

    let mut e = engine();
    let a = e.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed()));
    let b = e.world_mut().spawn((Transform3D::from_position(vec3(1.0, 0.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.2)));

    // 1. Self-joint (both endpoints resolve to same body) warns once.
    let self_j = e.world_mut().spawn((Joint3D::fixed(a, a),));
    e.run_frames(3, DT);
    let warns: Vec<_> = warns_buf.lock().unwrap().drain(..).collect();
    assert_eq!(warns.len(), 1, "expected 1 self-joint warning, got {warns:?}");
    assert!(e.resources().get::<Physics3D>().unwrap().joint_handle(self_j).is_none());

    // 2. Hostile invalid values warn once each per entity and never panic.
    let bad = e.world_mut().spawn((Joint3D::rope(a, b, -1.0),));
    e.run_frames(3, DT);
    assert_eq!(warns_buf.lock().unwrap().drain(..).count(), 1, "expected 1 warn for bad rope length across 3 frames");
    assert!(e.resources().get::<Physics3D>().unwrap().joint_handle(bad).is_none());

    // Fix to valid -> clears warning and creates joint.
    e.world_mut().get::<&mut Joint3D>(bad).unwrap().kind = JointKind3D::Rope { max_length: 2.0 };
    e.run_frames(1, DT);
    let valid_h = e.resources().get::<Physics3D>().unwrap().joint_handle(bad).expect("recovered joint");
    assert_eq!(warns_buf.lock().unwrap().drain(..).count(), 0);

    // Break again with invalid axis/limits/NaN -> warns once and keeps the last good joint.
    e.world_mut().get::<&mut Joint3D>(bad).unwrap().kind =
        JointKind3D::Revolute { axis1: Vec3::ZERO, axis2: Vec3::Y, limits: Some(JointLimits3D::new(2.0, 1.0)), motor: None };
    e.run_frames(3, DT);
    assert_eq!(warns_buf.lock().unwrap().drain(..).count(), 1, "re-armed warning should fire once");
    assert_eq!(e.resources().get::<Physics3D>().unwrap().joint_handle(bad), Some(valid_h));

    // Recover back to exact pre-error value `Rope { max_length: 2.0 }`.
    e.world_mut().get::<&mut Joint3D>(bad).unwrap().kind = JointKind3D::Rope { max_length: 2.0 };
    e.run_frames(1, DT);
    assert_eq!(warns_buf.lock().unwrap().drain(..).count(), 0);
    assert!(e.resources().get::<Physics3D>().unwrap().joint_handle(bad).is_some());

    // NaN anchor, antiparallel -X axis, negative break force: never panic.
    e.world_mut().spawn((Joint3D::fixed(a, b).with_local_anchor1(Vec3::splat(f32::NAN)),));
    e.world_mut().spawn((Joint3D::prismatic(a, b, Vec3::NEG_X),));
    e.world_mut().spawn((Joint3D::spherical(a, b).with_break_force(-5.0),));
    e.run_frames(2, DT);
    let rest = flush_and_drain(&warns_buf, &rx);
    assert_eq!(rest.len(), 2, "expected warnings only for NaN anchor and negative break force, got {rest:?}");

    // 0-step frame clears last_broken_joint_events, invalid dt clears it too.
    let mut p = Physics3D::new(Physics3DConfig::default());
    p.step_raw(f32::NAN);
    assert!(p.last_broken_joint_events().is_empty());
}

#[test]
#[ignore = "timing; run with --release --nocapture"]
fn unchanged_2000_joints_idle_cost() {
    let mut e = engine();
    let anchor = e.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed()));
    for i in 0..2000 {
        let x = (i % 50) as f32 * 2.0;
        let z = (i / 50) as f32 * 2.0;
        let b = e.world_mut().spawn((Transform3D::from_position(vec3(x, -1.0, z)), RigidBody3D::dynamic(), Collider3D::ball(0.2)));
        e.world_mut()
            .spawn((Joint3D::spherical(anchor, b).with_local_anchors(vec3(x, 0.0, z), vec3(0.0, 1.0, 0.0)).with_contacts_enabled(false),));
    }
    e.run_frames(300, DT);
    assert_eq!(e.resources().get::<Physics3D>().unwrap().impulse_joints().len(), 2000);

    // Measure full frame (PreUpdate sync + FixedUpdate sync/step/writeback).
    let t_frame = Instant::now();
    e.run_frames(200, DT);
    let per_frame = t_frame.elapsed() / 200;

    // Measure sync alone.
    let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
    let t_sync = Instant::now();
    for _ in 0..200 {
        p.sync(e.world());
    }
    let per_sync = t_sync.elapsed() / 200;
    e.insert_resource(p);

    println!("2000 unchanged joints: full_frame={per_frame:?}, sync_only={per_sync:?}");
}
