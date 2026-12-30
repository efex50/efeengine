//! Regression tests for ECS -> Rapier sync defects (Findings 1-10) and Rapier sleeping behavior.

use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::engine::log::{LogMsg, Logger, global_info, set_global_logger};
use efeengine_core::math::Quat;
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, ColliderShape3D, CollisionGroups3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D};

const DT: f64 = 1.0 / 60.0;

fn headless_engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("plugin");
    e
}

fn body_pos(e: &Engine, entity: Entity) -> Vec3 {
    let p = e.resources().get::<Physics3D>().unwrap();
    let t = p.bodies().get(p.body_handle(entity).unwrap()).unwrap().translation();
    vec3(t.x, t.y, t.z)
}

fn col_pos(e: &Engine, entity: Entity) -> Vec3 {
    let p = e.resources().get::<Physics3D>().unwrap();
    let t = p.colliders().get(p.collider_handle(entity).unwrap()).unwrap().translation();
    vec3(t.x, t.y, t.z)
}

// Finding 1: Moving or rescaling a RigidBody3D must keep compound child colliders attached and
// move/rescale descendant rigid bodies.
#[test]
fn finding1_moving_or_rescaling_body_keeps_children_and_descendant_bodies() {
    let mut e = headless_engine();
    let parent = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.0, 0.0)), RigidBody3D::fixed()));
    let child_col = e.world_mut().spawn((Parent::new(parent), Transform3D::from_position(vec3(1.0, 0.0, 0.0)), Collider3D::ball(0.5)));
    let child_body = e.world_mut().spawn((
        Parent::new(parent),
        Transform3D::from_position(vec3(0.0, 3.0, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::ball(0.5),
    ));
    e.run_frames(2, DT);

    // Move parent body via Transform3D and rescale to [2, 2, 2].
    {
        let mut t = e.world_mut().get::<&mut Transform3D>(parent).unwrap();
        t.position = [10.0, 0.0, 0.0];
        t.scale = [2.0, 2.0, 2.0];
    }
    e.run_frames(2, DT);

    let p = e.resources().get::<Physics3D>().unwrap();
    let ph = p.body_handle(parent).unwrap();
    let ch = p.collider_handle(child_col).unwrap();
    let co = p.colliders().get(ch).unwrap();
    assert_eq!(co.parent(), Some(ph), "compound child collider detached from moved parent body");
    let cp = co.translation();
    assert!(vec3(cp.x, cp.y, cp.z).distance(vec3(12.0, 0.0, 0.0)) < 1e-3, "compound child collider moved to wrong position: {cp:?}");
    let r = co.shape().as_ball().unwrap().radius;
    assert!((r - 1.0).abs() < 1e-3, "compound child collider failed to rescale: radius={r}");

    let cb_pos = p.bodies().get(p.body_handle(child_body).unwrap()).unwrap().translation();
    assert!(
        vec3(cb_pos.x, cb_pos.y, cb_pos.z).distance(vec3(10.0, 6.0, 0.0)) < 1e-2,
        "child body did not move with parent body: {cb_pos:?}"
    );
    let cb_co = p.colliders().get(p.collider_handle(child_body).unwrap()).unwrap();
    let cbr = cb_co.shape().as_ball().unwrap().radius;
    assert!((cbr - 1.0).abs() < 1e-3, "child body collider failed to rescale: radius={cbr}");
}

// Finding 2: Adding, removing, or recreating RigidBody3D on an entity with Collider3D (or children).
#[test]
fn finding2_add_remove_recreate_body_keeps_collider_attachment_in_sync() {
    // 2.1: Add RigidBody3D to existing standalone Collider3D.
    let mut e = headless_engine();
    let ent = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 5.0, 0.0)), Collider3D::ball(0.5)));
    e.run_frames(2, DT);
    e.world_mut().insert_one(ent, RigidBody3D::dynamic()).unwrap();
    e.run_frames(2, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let bh = p.body_handle(ent).unwrap();
        let co = p.colliders().get(p.collider_handle(ent).unwrap()).unwrap();
        assert_eq!(co.parent(), Some(bh), "existing collider failed to attach when RigidBody3D was added");
    }

    // 2.2: Remove RigidBody3D from entity keeping Collider3D (under a grandparent body).
    let grand = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.0, 0.0)), RigidBody3D::fixed()));
    e.world_mut().insert_one(ent, Parent::new(grand)).unwrap();
    e.run_frames(2, DT);
    e.world_mut().remove_one::<RigidBody3D>(ent).unwrap();
    e.run_frames(2, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let gh = p.body_handle(grand).unwrap();
        let co = p.colliders().get(p.collider_handle(ent).unwrap()).unwrap();
        assert_eq!(co.parent(), Some(gh), "collider did not re-attach to grandparent after removing its own body");
        let hit = p
            .cast_ray(
                vec3(co.translation().x, co.translation().y + 5.0, co.translation().z),
                Vec3::NEG_Y,
                10.0,
                true,
                &QueryFilter3D::new(),
            )
            .expect("ray hit");
        assert_eq!(hit.body, Some(grand), "collider_entities reported stale owning body {:?}", hit.body);
    }

    // 2.3: Remove and re-add RigidBody3D on parent P with child collider C in the same frame.
    let parent = e.world_mut().spawn((Transform3D::from_position(vec3(20.0, 0.0, 0.0)), RigidBody3D::fixed()));
    let child = e.world_mut().spawn((Parent::new(parent), Transform3D::from_position(vec3(0.0, 1.0, 0.0)), Collider3D::ball(0.5)));
    e.run_frames(2, DT);
    e.world_mut().remove_one::<RigidBody3D>(parent).unwrap();
    e.world_mut().insert_one(parent, RigidBody3D::fixed()).unwrap();
    e.run_frames(2, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let ph = p.body_handle(parent).unwrap();
        let co = p.colliders().get(p.collider_handle(child).unwrap()).unwrap();
        assert_eq!(co.parent(), Some(ph), "child collider stayed detached after same-frame body remove+re-add");
    }
}

// Finding 3: Collider3D-only and skipped-physics ancestors propagate moves, reparents, and despawns.
#[test]
fn finding3_collider_only_and_invalid_ancestors_propagate_to_descendants() {
    let mut e = headless_engine();
    let anc = e.world_mut().spawn((Transform3D::from_position(vec3(10.0, 0.0, 0.0)), Collider3D::cuboid(2.0, 0.5, 2.0)));
    let child = e.world_mut().spawn((
        Parent::new(anc),
        Transform3D::from_position(vec3(0.0, 1.0, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::ball(0.5),
    ));
    e.run_frames(40, DT);

    // Move Collider3D-only ancestor.
    e.world_mut().get::<&mut Transform3D>(anc).unwrap().position = [25.0, 0.0, 0.0];
    e.run_frames(2, DT);
    assert!(
        body_pos(&e, child).distance(vec3(25.0, 1.0, 0.0)) < 1e-2,
        "child did not move with Collider3D-only ancestor: {:?}",
        body_pos(&e, child)
    );

    // Reparent Collider3D-only ancestor under a RigidBody3D.
    let grand = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.0, 5.0)), RigidBody3D::fixed()));
    e.world_mut().insert_one(anc, Parent::new(grand)).unwrap();
    e.run_frames(2, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let gh = p.body_handle(grand).unwrap();
        assert_eq!(p.colliders().get(p.collider_handle(anc).unwrap()).unwrap().parent(), Some(gh));
    }
    assert!(
        body_pos(&e, child).distance(vec3(25.0, 1.0, 5.0)) < 1e-2,
        "child did not follow reparented Collider3D-only ancestor: {:?}",
        body_pos(&e, child)
    );

    // Despawn Collider3D-only ancestor -> child falls back to local (0, 1, 0).
    e.world_mut().despawn(anc).unwrap();
    e.run_frames(2, DT);
    assert!(
        body_pos(&e, child).distance(vec3(0.0, 1.0, 0.0)) < 1e-2,
        "child stayed frozen after Collider3D-only ancestor despawn: {:?}",
        body_pos(&e, child)
    );

    // Skipped invalid physics ancestor with valid Transform3D still propagates moves.
    let bad_anc =
        e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.0, 0.0)), RigidBody3D::dynamic().with_gravity_scale(f32::NAN)));
    let leaf = e.world_mut().spawn((Parent::new(bad_anc), Transform3D::from_position(vec3(0.0, 2.0, 0.0)), Collider3D::ball(0.5)));
    e.run_frames(2, DT);
    e.world_mut().get::<&mut Transform3D>(bad_anc).unwrap().position = [7.0, 0.0, 0.0];
    e.run_frames(2, DT);
    assert!(
        col_pos(&e, leaf).distance(vec3(7.0, 2.0, 0.0)) < 1e-2,
        "child did not move with skipped invalid-body ancestor: {:?}",
        col_pos(&e, leaf)
    );
}

// Finding 4: Manual Physics3D::sync must not cause PreUpdate or a second sync to destroy and recreate.
#[test]
fn finding4_manual_sync_keeps_handles_and_velocity_on_next_frame() {
    let mut e = headless_engine();
    e.run_frames(1, DT);

    let ent = e.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 10.0, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::ball(0.5),
    ));
    let (bh1, ch1) = {
        let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
        p.sync(e.world());
        p.set_linear_velocity(ent, vec3(5.0, 0.0, 0.0)).unwrap();
        let handles = (p.body_handle(ent).unwrap(), p.collider_handle(ent).unwrap());
        e.resources_mut().insert(p);
        handles
    };

    // Next PreUpdate + FixedUpdate must preserve handles and velocity.
    e.run_frames(2, DT);
    let p = e.resources().get::<Physics3D>().unwrap();
    assert_eq!(p.body_handle(ent).unwrap(), bh1, "manual sync body handle was destroyed and recreated");
    assert_eq!(p.collider_handle(ent).unwrap(), ch1, "manual sync collider handle was destroyed and recreated");
    let v = p.linear_velocity(ent).unwrap();
    assert!((v.x - 5.0).abs() < 1e-3, "manual sync velocity was wiped: {v:?}");
}

// Finding 5: Parent::default() and same-sync cancellations must not miss Parent/Transform3D removals.
#[test]
fn finding5_parent_default_and_same_sync_removals() {
    // 5.1: Parent::default() present on another collider must not hide Parent removal on A.
    let mut e = headless_engine();
    let p_ent = e.world_mut().spawn((Transform3D::from_position(vec3(10.0, 0.0, 0.0)), RigidBody3D::fixed()));
    let _b = e.world_mut().spawn((Parent::default(), Transform3D::from_position(vec3(0.0, 0.0, 0.0)), Collider3D::ball(0.5)));
    let a = e.world_mut().spawn((Parent::new(p_ent), Transform3D::from_position(vec3(0.0, 1.0, 0.0)), Collider3D::ball(0.5)));
    e.run_frames(2, DT);
    e.world_mut().remove_one::<Parent>(a).unwrap();
    e.run_frames(3, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let co = p.colliders().get(p.collider_handle(a).unwrap()).unwrap();
        assert_eq!(co.parent(), None, "Parent removal was missed because another entity had Parent::default()");
        assert!(col_pos(&e, a).distance(vec3(0.0, 1.0, 0.0)) < 1e-3);
    }

    // 5.2: Remove Transform3D from A while spawning B with Transform3D in the same frame.
    let ta = e.world_mut().spawn((Transform3D::from_position(vec3(5.0, 5.0, 5.0)), RigidBody3D::fixed(), Collider3D::ball(0.5)));
    e.run_frames(2, DT);
    e.world_mut().remove_one::<Transform3D>(ta).unwrap();
    let _tb = e.world_mut().spawn((Transform3D::from_position(vec3(9.0, 0.0, 0.0)), RigidBody3D::fixed(), Collider3D::ball(0.5)));
    // Run a 0-step frame (PreUpdate only).
    e.run_frames(1, 0.0001);
    assert!(body_pos(&e, ta).distance(Vec3::ZERO) < 1e-3, "Transform3D removal cancelled by new spawn: {:?}", body_pos(&e, ta));

    // 5.3: Remove Parent from body A while existing entity B (with unchanged Parent) gains RigidBody3D.
    let anchor = e.world_mut().spawn((Transform3D::from_position(vec3(30.0, 0.0, 0.0)), RigidBody3D::fixed()));
    let pa = e.world_mut().spawn((Parent::new(anchor), Transform3D::from_position(vec3(0.0, 2.0, 0.0)), RigidBody3D::fixed()));
    let pb = e.world_mut().spawn((Parent::new(anchor), Transform3D::from_position(vec3(0.0, 3.0, 0.0))));
    e.run_frames(2, DT);
    e.world_mut().remove_one::<Parent>(pa).unwrap();
    e.world_mut().insert_one(pb, RigidBody3D::fixed()).unwrap();
    e.run_frames(1, 0.0001);
    assert!(
        body_pos(&e, pa).distance(vec3(0.0, 2.0, 0.0)) < 1e-3,
        "Parent removal cancelled by unchanged-Parent entity gaining RigidBody3D: {:?}",
        body_pos(&e, pa)
    );
}

// Finding 6: ColliderPose error recovers when parent scale is repaired, and invalid Collider3D
// update does not drop simultaneous Transform3D move.
#[test]
fn finding6_collider_pose_recovery_and_invalid_update_keeps_move() {
    let mut e = headless_engine();
    let p_ent =
        e.world_mut().spawn((Transform3D { position: [0.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1e-4, 1e-4, 1e-4] },));
    let c_ent = e.world_mut().spawn((
        Parent::new(p_ent),
        Transform3D { position: [0.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1e-4, 1e-4, 1e-4] },
        Collider3D::ball(0.5),
    ));
    e.run_frames(2, DT);
    assert!(e.resources().get::<Physics3D>().unwrap().collider_handle(c_ent).is_none());

    // Repair parent scale -> combined det becomes 1e-12 -> make child scale [1, 1, 1] too or [2, 2, 2].
    e.world_mut().get::<&mut Transform3D>(p_ent).unwrap().scale = [1e4, 1e4, 1e4];
    e.run_frames(2, DT);
    assert!(
        e.resources().get::<Physics3D>().unwrap().collider_handle(c_ent).is_some(),
        "collider did not recover after parent scale was repaired"
    );

    // Invalid Collider3D update must not drop a simultaneous Transform3D move.
    let col = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.0, 0.0)), Collider3D::ball(0.5)));
    e.run_frames(2, DT);
    e.world_mut().get::<&mut Collider3D>(col).unwrap().friction = -1.0;
    e.world_mut().get::<&mut Transform3D>(col).unwrap().position = [8.0, 0.0, 0.0];
    e.run_frames(2, DT);
    assert!(
        col_pos(&e, col).distance(vec3(8.0, 0.0, 0.0)) < 1e-3,
        "invalid Collider3D update dropped simultaneous Transform3D move: {:?}",
        col_pos(&e, col)
    );
}

// Finding 7: Removing Transform3D from a root RigidBody3D resets its Rapier pose to identity.
#[test]
fn finding7_removing_transform_from_root_body_resets_pose_to_identity() {
    let mut e = headless_engine();
    let ent = e.world_mut().spawn((Transform3D::from_position(vec3(10.0, 2.0, -3.0)), RigidBody3D::fixed(), Collider3D::ball(0.5)));
    e.run_frames(2, DT);
    e.world_mut().remove_one::<Transform3D>(ent).unwrap();
    e.run_frames(2, DT);
    assert!(body_pos(&e, ent).distance(Vec3::ZERO) < 1e-3, "removing Transform3D left root body stuck at {:?}", body_pos(&e, ent));
}

// Finding 8: write_back_transforms traverses non-body intermediates and skips invalid parented bodies.
#[test]
fn finding8_writeback_non_body_intermediate_and_invalid_parented_body() {
    // 8.1: P (awake moving body) -> M (non-physics intermediate) -> B (sleeping body).
    let mut e = headless_engine();
    let p_ent = e.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
        RigidBody3D::kinematic_velocity(),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));
    let m_ent = e.world_mut().spawn((Parent::new(p_ent), Transform3D::from_position(vec3(1.0, 0.0, 0.0))));
    let b_ent = e.world_mut().spawn((
        Parent::new(m_ent),
        Transform3D::from_position(vec3(0.0, 2.0, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::ball(0.4),
    ));
    // Let child sleep before moving parent.
    e.run_frames(60, DT);
    assert!(e.resources().get::<Physics3D>().unwrap().is_sleeping(b_ent).unwrap());
    let initial_world = body_pos(&e, b_ent);

    e.resources_mut().get_mut::<Physics3D>().unwrap().set_linear_velocity(p_ent, vec3(6.0, 0.0, 0.0)).unwrap();
    e.run_frames(15, DT);
    let global_b = e.world().get::<&GlobalTransform3D>(b_ent).unwrap().position();
    assert!(
        global_b.distance(initial_world) < 1e-2,
        "sleeping child drifted across non-body intermediate: initial={initial_world:?}, global={global_b:?}"
    );

    // 8.2: Invalid parented body must not have its local Transform3D overwritten with world pose.
    let anchor = e.world_mut().spawn((Transform3D::from_position(vec3(10.0, 0.0, 0.0)), RigidBody3D::fixed()));
    let child = e.world_mut().spawn((
        Parent::new(anchor),
        Transform3D::from_position(vec3(0.0, 5.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.5),
    ));
    e.run_frames(2, DT);
    e.world_mut().get::<&mut Transform3D>(child).unwrap().rotation = [0.0, 0.0, 0.0, 0.0];
    e.run_frames(2, DT);
    let rot = e.world().get::<&Transform3D>(child).unwrap().rotation;
    assert_eq!(rot, [0.0, 0.0, 0.0, 0.0], "writeback overwrote invalid parented body with world pose: {rot:?}");
}

// Finding 9: set_body_position + PreviousTransform3D::teleport() must snap instead of interpolating
// from the stale Transform3D captured before physics3d_step.
#[test]
fn finding9_set_body_position_snaps_previous_transform_3d() {
    let mut e = headless_engine();
    let b = e.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 1.0, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::ball(0.5),
        PreviousTransform3D::default(),
    ));
    e.run_frames(3, DT);
    {
        e.resources_mut().get_mut::<Physics3D>().unwrap().set_body_position(b, vec3(100.0, 1.0, 0.0), Quat::IDENTITY, true).unwrap();
        e.world_mut().get::<&mut PreviousTransform3D>(b).unwrap().teleport();
    }
    // Use a half-step alpha if possible: run 1.5 fixed steps so PostUpdate interpolates if valid == true.
    e.run_frames(1, DT * 1.5);
    let gx = e.world().get::<&GlobalTransform3D>(b).unwrap().position().x;
    assert!((gx - 100.0).abs() < 1e-2, "PreviousTransform3D interpolated from stale position after set_body_position: gx={gx}");
}

struct WarnCapture {
    warns: Arc<Mutex<Vec<String>>>,
    marker_tx: Mutex<Option<mpsc::Sender<()>>>,
}

const FLUSH_MARKER: &str = "__PHYSICS3D_SYNC_REG_FLUSH__";

impl Logger for WarnCapture {
    fn logger_name(&self) -> &str {
        "sync_reg_warn_capture"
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

// Finding 10: root non-physics ancestor gaining RigidBody3D stops latching stale watched state,
// and despawned non-physics ancestors clear their Transform warning latch.
#[test]
fn finding10_root_ancestor_gaining_body_clears_transform_warning_on_removal() {
    let _guard = logger_lock();
    let warns = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::channel();
    set_global_logger(Box::new(WarnCapture { warns: warns.clone(), marker_tx: Mutex::new(Some(tx)) }));

    let mut e = headless_engine();
    let root = e.world_mut().spawn((Transform3D::from_position(vec3(f32::NAN, 0.0, 0.0)),));
    let child = e.world_mut().spawn((Parent::new(root), Transform3D::default(), Collider3D::ball(0.5)));
    e.run_frames(2, DT);

    // Promote root to RigidBody3D, then remove RigidBody3D (root still referenced as ancestor? No, despawn child too).
    e.world_mut().insert_one(root, RigidBody3D::dynamic()).unwrap();
    e.run_frames(2, DT);
    e.world_mut().despawn(child).unwrap();
    e.world_mut().remove_one::<RigidBody3D>(root).unwrap();
    e.run_frames(2, DT);

    // Re-add RigidBody3D with NaN Transform3D -> must warn again (old latch must have been cleared).
    e.world_mut().insert_one(root, RigidBody3D::dynamic()).unwrap();
    e.run_frames(2, DT);

    global_info(FLUSH_MARKER);
    let _ = rx.recv_timeout(Duration::from_secs(2));
    let count = warns.lock().unwrap().iter().filter(|m| m.contains("Transform3D")).count();
    assert_eq!(count, 2, "expected 2 Transform3D warnings after body removal cleared stale ancestor latch, got {count}");
}

// Verify Rapier 0.36.1 sleeping-body waking behavior when supporting floor is mutated or removed.
#[test]
fn rapier_wakes_sleeping_body_when_floor_changes() {
    let mut failed = Vec::new();
    for mode in ["remove_floor", "move_fixed_body", "move_standalone", "toggle_sensor", "reshape", "filter_groups"] {
        let mut e = headless_engine();
        let floor = match mode {
            "move_standalone" => e.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), Collider3D::cuboid(5.0, 0.5, 5.0))),
            _ => e.world_mut().spawn((
                Transform3D::from_position(vec3(0.0, -0.5, 0.0)),
                RigidBody3D::fixed(),
                Collider3D::cuboid(5.0, 0.5, 5.0),
            )),
        };
        let box_e = e.world_mut().spawn((
            Transform3D::from_position(vec3(0.0, 0.5, 0.0)),
            RigidBody3D::dynamic(),
            Collider3D::cuboid(0.5, 0.5, 0.5),
        ));
        e.run_frames(240, DT);
        assert!(e.resources().get::<Physics3D>().unwrap().is_sleeping(box_e).unwrap(), "mode={mode}: box should sleep");

        match mode {
            "remove_floor" => e.world_mut().despawn(floor).unwrap(),
            "move_fixed_body" | "move_standalone" => {
                e.world_mut().get::<&mut Transform3D>(floor).unwrap().position = [0.0, -10.0, 0.0];
            }
            "toggle_sensor" => {
                e.world_mut().get::<&mut Collider3D>(floor).unwrap().sensor = true;
            }
            "reshape" => {
                e.world_mut().get::<&mut Collider3D>(floor).unwrap().shape = ColliderShape3D::cuboid(5.0, 0.1, 5.0);
            }
            "filter_groups" => {
                e.world_mut().get::<&mut Collider3D>(floor).unwrap().collision_groups = CollisionGroups3D::none();
            }
            _ => unreachable!(),
        }

        e.run_frames(30, DT);
        let p = e.resources().get::<Physics3D>().unwrap();
        let sleeping = p.is_sleeping(box_e).unwrap();
        let y = p.bodies().get(p.body_handle(box_e).unwrap()).unwrap().translation().y;
        if y >= 0.45 {
            failed.push(format!("mode={mode}: y={y} sleeping={sleeping}"));
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}
