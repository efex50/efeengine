//! Regression tests for hierarchy propagation, writeback, scaling, sleep toggling, sync caching, cycles, and heightfields.

use std::time::Instant;

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D};

const DT: f64 = 1.0 / 60.0;

fn headless_engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("plugin");
    e
}

// Finding 2: a simulated child body under a moving simulated parent must keep accurate GlobalTransform3D and not falsely teleport.
#[test]
fn parented_simulated_body_matches_rapier_pose_without_false_teleport() {
    let mut engine = headless_engine();
    let parent = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 2.0, 0.0)),
        RigidBody3D::kinematic_velocity(),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));
    let child = engine.world_mut().spawn((
        Parent::new(parent),
        Transform3D::from_position(vec3(0.0, 0.0, 3.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::ball(0.4),
    ));
    engine.run_frames(2, DT);
    engine.resources_mut().get_mut::<Physics3D>().unwrap().set_linear_velocity(parent, vec3(6.0, 0.0, 0.0)).unwrap();

    for step in 0..20 {
        engine.run_frames(1, DT);
        let global_pos = engine.world().get::<&GlobalTransform3D>(child).unwrap().position();
        let physics = engine.resources().get::<Physics3D>().unwrap();
        let child_handle = physics.body_handle(child).unwrap();
        let rp = physics.bodies().get(child_handle).unwrap().translation();
        let rapier_pos = vec3(rp.x, rp.y, rp.z);
        assert!(
            global_pos.distance(rapier_pos) < 1e-3,
            "step {step}: GlobalTransform3D {global_pos:?} diverged from Rapier {rapier_pos:?}"
        );
        // Child has zero gravity and no forces; it must remain at its initial world position (0, 2, 3).
        assert!(rapier_pos.distance(vec3(0.0, 2.0, 3.0)) < 1e-3, "step {step}: child falsely teleported to {rapier_pos:?}");
    }
}

// Finding 3: -0.0 in Transform3D must not trigger an infinite false-teleport / collider dirty loop against Rapier's +0.0.
#[test]
fn negative_zero_transform_does_not_cause_false_teleport_loop() {
    let mut engine = headless_engine();
    let body = engine.world_mut().spawn((
        Transform3D::from_position(vec3(-0.0, 5.0, -0.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));

    // Step until the floating body sleeps at exact (+0.0, 5.0, +0.0) in Rapier.
    engine.run_frames(60, DT);
    assert!(engine.resources().get::<Physics3D>().unwrap().is_sleeping(body).unwrap(), "expected body to sleep");

    // Re-introduce -0.0 in X and Z (while Rapier holds +0.0).
    {
        let mut t = engine.world_mut().get::<&mut Transform3D>(body).unwrap();
        t.position[0] = -0.0;
        t.position[2] = -0.0;
    }
    engine.run_frames(2, DT);
    let tick_after = engine.change_tick();
    engine.run_frames(10, DT);

    let changed = engine.world().is_changed::<Transform3D>(body, tick_after).unwrap();
    let physics = engine.resources().get::<Physics3D>().unwrap();
    assert!(physics.is_sleeping(body).unwrap(), "-0.0 write falsely woke sleeping body");
    assert!(!changed, "body Transform3D was falsely marked changed after -0.0 write");

    // Also verify writeback normalizes -0.0 to +0.0 on the first writeback when awake.
    drop(physics);
    engine.resources_mut().get_mut::<Physics3D>().unwrap().wake_up(body);
    engine.run_frames(5, DT);
    let pos_bits: [u32; 3] = {
        let p = engine.world().get::<&Transform3D>(body).unwrap().position;
        [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()]
    };
    assert_eq!(pos_bits[0], 0.0_f32.to_bits(), "expected writeback to overwrite -0.0 with +0.0, got {:#x}", pos_bits[0]);
    assert_eq!(pos_bits[2], 0.0_f32.to_bits(), "expected writeback to overwrite -0.0 with +0.0, got {:#x}", pos_bits[2]);
}

// Finding 8: scaled bodies must offset compound child colliders by scaled world offset and apply parent scale to body-owned colliders.
#[test]
fn scaled_body_places_compound_child_and_scales_owned_collider() {
    let mut engine = headless_engine();
    let parent_body = engine
        .world_mut()
        .spawn((Transform3D { position: [0.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [2.0, 2.0, 2.0] }, RigidBody3D::fixed()));
    let child_col =
        engine.world_mut().spawn((Parent::new(parent_body), Transform3D::from_position(vec3(1.0, 0.0, 0.0)), Collider3D::ball(0.5)));

    let scaled_root =
        engine.world_mut().spawn((Transform3D { position: [0.0, 0.0, 10.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [2.0, 2.0, 2.0] },));
    let owned_child =
        engine.world_mut().spawn((Parent::new(scaled_root), Transform3D::default(), RigidBody3D::fixed(), Collider3D::ball(0.5)));

    engine.run_frames(2, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let filter = QueryFilter3D::new();

    // Compound child local (1,0,0) under scale 2 sits at world (2,0,0) with radius 1.0 (spans x in [1, 3]).
    let hit = physics.cast_ray(vec3(2.0, 5.0, 0.0), Vec3::NEG_Y, 10.0, true, &filter).expect("compound child at x=2");
    assert_eq!(hit.entity, child_col);
    assert!((hit.point.y - 1.0).abs() < 1e-3, "expected scaled ball top y=1.0, got {:?}", hit.point);

    // Body-owned collider under scaled parent has world scale 2 -> radius 1.0 (top y=1.0).
    let hit2 = physics.cast_ray(vec3(0.0, 5.0, 10.0), Vec3::NEG_Y, 10.0, true, &filter).expect("parent-scaled body collider");
    assert_eq!(hit2.entity, owned_child);
    assert!((hit2.point.y - 1.0).abs() < 1e-3, "expected parent-scaled ball top y=1.0, got {:?}", hit2.point);
}

// Finding 9: toggling RigidBody3D::can_sleep at runtime must update both linear and angular thresholds.
#[test]
fn toggling_can_sleep_updates_both_thresholds_and_allows_sleeping() {
    let mut engine = headless_engine();
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)));
    let e = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.5, 0.0)),
        RigidBody3D::dynamic().with_can_sleep(false),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));
    engine.run_frames(10, DT);
    {
        let p = engine.resources().get::<Physics3D>().unwrap();
        let rb = p.bodies().get(p.body_handle(e).unwrap()).unwrap();
        assert!(rb.activation().normalized_linear_threshold < 0.0);
        assert!(rb.activation().angular_threshold < 0.0);
    }

    // Toggle false -> true: both thresholds must be restored and the resting body must sleep.
    engine.world_mut().get::<&mut RigidBody3D>(e).unwrap().can_sleep = true;
    engine.run_frames(2, DT);
    {
        let p = engine.resources().get::<Physics3D>().unwrap();
        let rb = p.bodies().get(p.body_handle(e).unwrap()).unwrap();
        assert!(rb.activation().normalized_linear_threshold > 0.0);
        assert!(rb.activation().angular_threshold > 0.0, "angular_threshold remained stale: {}", rb.activation().angular_threshold);
    }
    engine.run_frames(180, DT);
    assert!(engine.resources().get::<Physics3D>().unwrap().is_sleeping(e).unwrap(), "body should sleep after can_sleep toggled true");

    // Toggle true -> false: both thresholds must go negative and body must wake up.
    engine.world_mut().get::<&mut RigidBody3D>(e).unwrap().can_sleep = false;
    engine.run_frames(2, DT);
    {
        let p = engine.resources().get::<Physics3D>().unwrap();
        let rb = p.bodies().get(p.body_handle(e).unwrap()).unwrap();
        assert!(rb.activation().normalized_linear_threshold < 0.0);
        assert!(rb.activation().angular_threshold < 0.0, "angular_threshold remained positive: {}", rb.activation().angular_threshold);
        assert!(!rb.is_sleeping());
    }
}

// Finding 10: unchanged large HeightField colliders must not be cloned on every sync.
#[test]
fn idle_large_heightfields_are_not_cloned_per_tick() {
    let mut engine = headless_engine();
    let n = 192;
    let heights = vec![0.0_f32; n * n];
    for i in 0..16 {
        engine.world_mut().spawn((
            Transform3D::from_position(vec3(i as f32 * 20.0, 0.0, 0.0)),
            Collider3D::heightfield(heights.clone(), n, n, vec3(10.0, 1.0, 10.0)),
        ));
    }
    engine.run_frames(4, DT);
    let t = Instant::now();
    engine.run_frames(60, DT);
    let elapsed = t.elapsed();
    // Cloning 16 * 147KB twice per frame for 60 frames (~280 MB) takes far longer than 50ms even in release.
    assert!(elapsed.as_millis() < 150, "idle heightfield sync appears to clone buffers every frame: {elapsed:?}");
}

// Finding 11: write_back_transforms must not stamp Changed<Transform3D> on sleeping dynamic or stationary kinematic bodies.
#[test]
fn sleeping_and_stationary_bodies_do_not_stamp_changed_transform() {
    let mut engine = headless_engine();
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(10.0, 0.5, 10.0)));
    let dyn_box = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.5, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));
    let kin = engine.world_mut().spawn((
        Transform3D::from_position(vec3(4.0, 1.0, 0.0)),
        RigidBody3D::kinematic_position(),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));
    engine.run_frames(180, DT);
    assert!(engine.resources().get::<Physics3D>().unwrap().is_sleeping(dyn_box).unwrap());

    let tick = engine.change_tick();
    engine.run_frames(10, DT);
    assert!(!engine.world().is_changed::<Transform3D>(dyn_box, tick).unwrap(), "sleeping dynamic body stamped Changed<Transform3D>");
    assert!(!engine.world().is_changed::<Transform3D>(kin, tick).unwrap(), "stationary kinematic body stamped Changed<Transform3D>");
}

// Finding 12: single sync tick prevents double shape rebuilds, invalid transform does not lose Collider3D edits,
// and moving bodies do not rewrite attached colliders' position_wrt_parent every tick.
#[test]
fn collider_edits_rebuild_once_survive_invalid_transform_and_keep_identity_offset() {
    // 12.1: shape pointer must stay identical between PreUpdate and FixedUpdate and across manual sync.
    let mut engine = headless_engine();
    let e = engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, 5.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.5)));
    let ptr_in_update = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let ptr_capture = ptr_in_update.clone();
    engine.add_system(Stage::Update, move |cx| {
        let p = cx.resources.get::<Physics3D>().unwrap();
        let co = p.colliders().get(p.collider_handle(e).unwrap()).unwrap();
        *ptr_capture.lock().unwrap() = std::ptr::from_ref(co.shape()).cast::<()>() as usize;
    });
    // Record shape pointer right after PreUpdate (frame 1 has dt == 0 so no FixedUpdate).
    engine.run_frames(1, DT);
    let after_pre = *ptr_in_update.lock().unwrap();
    assert_ne!(after_pre, 0);
    // Run frame 2 (runs FixedUpdate step); shape must NOT be rebuilt a second time.
    engine.run_frames(1, DT);
    let after_fixed = *ptr_in_update.lock().unwrap();
    assert_eq!(after_pre, after_fixed, "Collider3D shape was rebuilt twice (PreUpdate and FixedUpdate)");

    // Manual sync with no edits must not rebuild the shape either.
    {
        let mut p = engine.resources_mut().remove::<Physics3D>().unwrap();
        p.sync(engine.world());
        let co = p.colliders().get(p.collider_handle(e).unwrap()).unwrap();
        let after_manual = std::ptr::from_ref(co.shape()).cast::<()>() as usize;
        engine.resources_mut().insert(p);
        assert_eq!(after_pre, after_manual, "manual Physics3D::sync rebuilt an unchanged collider shape");
    }

    // 12.2: Collider3D edit made while Transform3D is NaN must apply once Transform3D is repaired.
    engine.world_mut().get::<&mut Transform3D>(e).unwrap().position = [f32::NAN, 0.0, 0.0];
    engine.world_mut().get::<&mut Collider3D>(e).unwrap().shape = efeengine_physics3d::ColliderShape3D::ball(1.5);
    engine.run_frames(3, DT);
    engine.world_mut().get::<&mut Transform3D>(e).unwrap().position = [0.0, 5.0, 0.0];
    engine.run_frames(2, DT);
    {
        let p = engine.resources().get::<Physics3D>().unwrap();
        let co = p.colliders().get(p.collider_handle(e).unwrap()).unwrap();
        let radius = co.shape().as_ball().expect("ball shape").radius;
        assert!((radius - 1.5).abs() < 1e-4, "Collider3D edit made while Transform3D was NaN was lost (radius={radius})");
    }

    // 12.3: moving dynamic body's own collider keeps exact Pose::IDENTITY wrt parent with no per-tick drift.
    engine.run_frames(20, DT);
    {
        let p = engine.resources().get::<Physics3D>().unwrap();
        let co = p.colliders().get(p.collider_handle(e).unwrap()).unwrap();
        let rel = *co.position_wrt_parent().unwrap();
        assert_eq!(rel, efeengine_physics3d::rapier3d::math::Pose::IDENTITY, "attached body collider drifted from exact IDENTITY: {rel:?}");
    }
}

// Finding 17: 2-cycle (A.parent = B, B.parent = A) must break at A (lowest entity id), matching core's GlobalTransform3D.
#[test]
fn parent_cycle_breaks_identically_to_core_propagate_transforms() {
    let mut engine = headless_engine();
    let a = engine.world_mut().spawn((Transform3D::from_position(vec3(10.0, 0.0, 0.0)), RigidBody3D::fixed(), Collider3D::ball(0.5)));
    let b = engine.world_mut().spawn((
        Parent::new(a),
        Transform3D::from_position(vec3(0.0, 5.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::ball(0.5),
    ));
    engine.world_mut().insert_one(a, Parent::new(b)).unwrap();
    // Ensure a has lower id than b (core sorts by e.id()).
    assert!(a.id() < b.id());

    engine.run_frames(2, DT);
    let ga = engine.world().get::<&GlobalTransform3D>(a).unwrap().position();
    let gb = engine.world().get::<&GlobalTransform3D>(b).unwrap().position();
    let physics = engine.resources().get::<Physics3D>().unwrap();
    let pa = physics.bodies().get(physics.body_handle(a).unwrap()).unwrap().translation();
    let pb = physics.bodies().get(physics.body_handle(b).unwrap()).unwrap().translation();
    assert!(ga.distance(vec3(pa.x, pa.y, pa.z)) < 1e-4, "entity A mismatch: GlobalTransform3D={ga:?} vs Rapier={pa:?}");
    assert!(gb.distance(vec3(pb.x, pb.y, pb.z)) < 1e-4, "entity B mismatch: GlobalTransform3D={gb:?} vs Rapier={pb:?}");
}

// Finding 18: HeightField must reject samples where height * scale.y overflows f32 to infinity.
#[test]
fn heightfield_rejects_scaled_height_overflow() {
    let mut engine = headless_engine();
    let e = engine
        .world_mut()
        .spawn((Transform3D::default(), Collider3D::heightfield(vec![f32::MAX, 0.0, 0.0, 0.0], 2, 2, vec3(1.0, 2.0, 1.0))));
    engine.run_frames(2, DT);
    let physics = engine.resources().get::<Physics3D>().unwrap();
    assert_eq!(physics.collider_count(), 0, "overflowing HeightField must be rejected instead of producing infinite AABB");
    assert!(physics.collider_handle(e).is_none());
}
