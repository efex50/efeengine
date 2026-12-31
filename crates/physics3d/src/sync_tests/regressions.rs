//! Internal invariant and regression tests for `Physics3D` sync and quarantine recovery.

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::math::Quat;
use efeengine_core::prelude::*;

use super::{DT, body_world_pos};
use crate::components::{Collider3D, ColliderShape3D, RigidBody3D, RigidBodyType3D};
use crate::plugin::Physics3DPlugin;
use crate::world::{Physics3D, Physics3DConfig};

#[test]
fn warnings_clear_for_despawned_non_physics_ancestor_and_collider_pose_error() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("plugin");

    // Warned non-physics ancestor -> despawn child -> latch clears.
    let anc = engine.world_mut().spawn((Transform3D::from_position(vec3(f32::NAN, 0.0, 0.0)),));
    let child = engine.world_mut().spawn((Parent::new(anc), Transform3D::default(), Collider3D::ball(0.5)));
    engine.run_frames(2, DT);
    assert!(engine.resources().get::<Physics3D>().unwrap().warnings.active_len() > 0);
    engine.world_mut().despawn(child).unwrap();
    engine.run_frames(1, DT);
    assert_eq!(engine.resources().get::<Physics3D>().unwrap().warnings.active_len(), 0, "stale ancestor warning leaked");

    // ColliderPose error -> despawn -> latch clears.
    let p_ent = engine.world_mut().spawn((Transform3D { position: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1e-4; 3] },));
    let c_ent = engine.world_mut().spawn((
        Parent::new(p_ent),
        Transform3D { position: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1e-4; 3] },
        Collider3D::ball(0.5),
    ));
    engine.run_frames(2, DT);
    assert!(engine.resources().get::<Physics3D>().unwrap().warnings.active_len() > 0);
    engine.world_mut().despawn(c_ent).unwrap();
    engine.run_frames(1, DT);
    assert_eq!(engine.resources().get::<Physics3D>().unwrap().warnings.active_len(), 0, "stale ColliderPose warning leaked");
}

#[test]
fn same_tick_world_mut_edits_and_in_place_heightfield_edits_apply() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("plugin");

    let e = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.0, 0.0)),
        RigidBody3D::dynamic().with_gravity_scale(1.0),
        Collider3D::ball(0.5),
    ));
    engine.run_frames(1, DT);

    // Same-tick world_mut edits without advancing change_tick.
    {
        let mut p = engine.resources_mut().remove::<Physics3D>().unwrap();
        let tick_before = engine.change_tick();
        engine.world_mut().get::<&mut RigidBody3D>(e).unwrap().gravity_scale = 0.0;
        engine.world_mut().get::<&mut Collider3D>(e).unwrap().shape = ColliderShape3D::ball(1.5);
        engine.world_mut().get::<&mut Transform3D>(e).unwrap().position = [3.0, 4.0, 5.0];
        assert_eq!(engine.change_tick(), tick_before);
        p.sync(engine.world());
        let rb = p.bodies().get(p.body_handle(e).unwrap()).unwrap();
        assert_eq!(rb.gravity_scale(), 0.0);
        assert!((rb.translation().x - 3.0).abs() < 1e-4);
        let co = p.colliders().get(p.collider_handle(e).unwrap()).unwrap();
        assert!((co.shape().as_ball().unwrap().radius - 1.5).abs() < 1e-4);
        engine.resources_mut().insert(p);
    }

    // In-place HeightField buffer edit on a new tick (same ptr and len) must rebuild.
    let hf = engine.world_mut().spawn((
        Transform3D::from_position(vec3(10.0, 0.0, 0.0)),
        Collider3D::heightfield(vec![0.0, 0.0, 0.0, 0.0], 2, 2, vec3(2.0, 1.0, 2.0)),
    ));
    engine.run_frames(2, DT);
    if let ColliderShape3D::HeightField { heights, .. } = &mut engine.world_mut().get::<&mut Collider3D>(hf).unwrap().shape {
        heights[0] = 0.75;
    }
    engine.run_frames(2, DT);
    let p = engine.resources().get::<Physics3D>().unwrap();
    let co = p.colliders().get(p.collider_handle(hf).unwrap()).unwrap();
    let h = co.shape().as_heightfield().unwrap().heights()[(0, 0)];
    assert!((h - 0.75).abs() < 1e-4, "in-place heightfield edit missed: {h}");
}

#[test]
fn entity_table_handles_generation_reuse_and_overflow_ids() {
    use crate::records::EntityTable;
    let mut world = World::new();
    let a = world.spawn(());
    world.despawn(a).unwrap();
    let b = world.spawn(());
    assert_eq!(a.id(), b.id());
    assert_ne!(a, b);

    let mut table: EntityTable<u32> = EntityTable::default();
    assert_eq!(table.insert(a, 10), None);
    assert_eq!(table.len(), 1);
    assert_eq!(table.insert(b, 20), None);
    assert_eq!(table.len(), 2);
    assert_eq!(table.get(&a), Some(&10));
    assert_eq!(table.get(&b), Some(&20));
    assert_eq!(table.insert(a, 30), Some(10));
    assert_eq!(table.len(), 2);
    assert_eq!(table.get(&a), Some(&30));
    assert_eq!(table.get(&b), Some(&20));
    assert_eq!(table.remove(&a), Some(30));
    assert_eq!(table.len(), 1);
    assert_eq!(table.get(&a), None);
    assert_eq!(table.get(&b), Some(&20));
    assert_eq!(table.remove(&b), Some(20));
    assert_eq!(table.len(), 0);
}

#[test]
fn detached_collider_whose_rel_pose_matches_standalone_pose_repositions() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: Vec3::ZERO })).expect("plugin");
    let body = engine.world_mut().spawn((Transform3D::from_position(vec3(10.0, 0.0, 0.0)), RigidBody3D::fixed()));
    // Relative pose wrt body is (1, 2, -1); standalone pose after body removal is also (1, 2, -1).
    let col = engine.world_mut().spawn((Parent::new(body), Transform3D::from_position(vec3(1.0, 2.0, -1.0)), Collider3D::ball(0.5)));
    engine.run_frames(2, DT);
    // Remove body so `col` detaches to standalone at world (1, 2, -1), NOT body's old (11, 2, -1).
    engine.world_mut().despawn(body).unwrap();
    engine.run_frames(2, DT);
    let p = engine.resources().get::<Physics3D>().unwrap();
    let co = p.colliders().get(p.collider_handle(col).unwrap()).unwrap();
    assert_eq!(co.parent(), None);
    let pos = co.translation();
    assert!(
        (pos.x - 1.0).abs() < 1e-3 && (pos.y - 2.0).abs() < 1e-3 && (pos.z + 1.0).abs() < 1e-3,
        "detached collider remained stuck at old body-relative world pos: {pos:?}"
    );
}

#[test]
fn kinematic_position_change_to_other_type_flushes_pending_pose() {
    for target in [RigidBody3D::fixed(), RigidBody3D::dynamic().with_gravity_scale(0.0), RigidBody3D::kinematic_velocity()] {
        let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        e.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: Vec3::ZERO })).expect("plugin");
        let b = e.world_mut().spawn((Transform3D::default(), RigidBody3D::kinematic_position(), Collider3D::ball(0.5)));
        e.run_frames(2, DT);

        // Queue `set_next_kinematic_position` via manual sync without stepping, then change body_type.
        e.world_mut().get::<&mut Transform3D>(b).unwrap().position = [5.0, -2.0, 3.0];
        let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
        p.sync(e.world());
        e.resources_mut().insert(p);
        e.world_mut().insert_one(b, target).unwrap();
        e.run_frames(2, DT);

        let pos = body_world_pos(&e, b);
        assert!(pos.distance(vec3(5.0, -2.0, 3.0)) < 1e-3, "type {:?} lost pending pose: {pos:?}", target.body_type);
        let p = e.resources().get::<Physics3D>().unwrap();
        let ct = p.colliders().get(p.collider_handle(b).unwrap()).unwrap().translation();
        assert!(vec3(ct.x, ct.y, ct.z).distance(vec3(5.0, -2.0, 3.0)) < 1e-3, "stale collider pose: {ct:?}");
        let hit = p.cast_ray(vec3(5.0, 2.0, 3.0), Vec3::NEG_Y, 10.0, true, &crate::QueryFilter3D::new()).expect("broadphase updated");
        assert_eq!(hit.entity, b);
    }
}

#[test]
fn parent_cycle_with_lower_id_collider_only_node_does_not_drift() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: Vec3::ZERO })).expect("plugin");

    // Ids ascend: `anchor_col` < `body` < `mid`. Seeding {body, anchor_col} breaks the cycle at
    // `mid`, whereas seeding {body} alone breaks it at `body` and writes world coords as local.
    let anchor_col = e.world_mut().spawn((Transform3D::default(), Collider3D::ball(0.2)));
    let body =
        e.world_mut().spawn((Transform3D::from_position(vec3(1.0, 2.0, 3.0)), RigidBody3D::kinematic_position(), Collider3D::ball(0.5)));
    let mid = e.world_mut().spawn((Parent::new(body), Transform3D::from_position(vec3(4.0, -8.0, 2.0))));
    e.world_mut().insert_one(anchor_col, Parent::new(mid)).unwrap();
    e.world_mut().insert_one(body, Parent::new(mid)).unwrap();
    assert!(anchor_col.id() < body.id() && body.id() < mid.id());

    e.run_frames(10, DT);

    let pos = body_world_pos(&e, body);
    assert!(pos.distance(vec3(5.0, -6.0, 5.0)) < 1e-3, "cyclic body drifted: {pos:?}");
    let local = Vec3::from_array(e.world().get::<&Transform3D>(body).unwrap().position);
    assert!(local.distance(vec3(1.0, 2.0, 3.0)) < 1e-3, "cyclic body local Transform3D drifted: {local:?}");
}

#[test]
fn repairing_invalid_transform_to_pre_error_pose_repositions_body() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: Vec3::ZERO })).expect("plugin");

    // Keep a parented body so writeback uses the hierarchy path that excludes invalid bodies.
    let anchor = e.world_mut().spawn((Transform3D::from_position(vec3(20.0, 0.0, 0.0)), RigidBody3D::fixed()));
    let _other = e.world_mut().spawn((Parent::new(anchor), Transform3D::default(), RigidBody3D::dynamic().with_gravity_scale(0.0)));

    let b = e.world_mut().spawn((
        Transform3D::from_position(vec3(1.0, 2.0, -1.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0).with_linear_velocity(vec3(6.0, 0.0, 0.0)),
        Collider3D::ball(0.5),
    ));
    e.run_frames(1, DT);
    let saved = Vec3::from_array(e.world().get::<&Transform3D>(b).unwrap().position);
    e.world_mut().get::<&mut Transform3D>(b).unwrap().position = [f32::NAN, 0.0, 0.0];
    e.world_mut().insert_one(b, RigidBody3D::fixed()).unwrap();
    e.run_frames(2, DT);
    assert!(body_world_pos(&e, b).distance(saved) > 0.05, "expected drift while Transform3D was invalid");

    // Repair to the exact pre-error bits: must still snap the now-Fixed body back to `saved`.
    e.world_mut().get::<&mut Transform3D>(b).unwrap().position = saved.to_array();
    e.run_frames(2, DT);
    let after = body_world_pos(&e, b);
    assert!(after.distance(saved) < 1e-3, "repaired body stayed at drifted pose {after:?} instead of {saved:?}");
}

#[test]
fn sleeping_kinematic_position_body_moves_on_transform_edit() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: Vec3::ZERO })).expect("plugin");
    let k = e.world_mut().spawn((Transform3D::default(), RigidBody3D::kinematic_position(), Collider3D::ball(0.5)));
    e.run_frames(120, DT);
    assert!(e.resources().get::<Physics3D>().unwrap().is_sleeping(k).unwrap());
    e.world_mut().get::<&mut Transform3D>(k).unwrap().position = [4.0, 0.0, 0.0];
    e.run_frames(2, DT);
    assert!(body_world_pos(&e, k).distance(vec3(4.0, 0.0, 0.0)) < 1e-3);
}

#[test]
fn kinematic_position_body_in_nan_quarantine_island_keeps_moving() {
    // Reproduces the rapier3d 0.36.1 (`worker.rs:975`) leak from invalid seed 9611066998224903131:
    // a tiny valid scaled capsule dynamic body overlapping a `KinematicPositionBased` ball makes
    // the island solver emit NaN velocities for the kinematic body while leaving its
    // `next_position` finite, so `Quarantine::apply_end_step` misses it and the next
    // `bodies.get_mut` would permanently disable it.
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: Vec3::ZERO })).expect("plugin");

    let parent = e.world_mut().spawn((
        Transform3D { position: [1.0, 2.0, -1.0], rotation: [-0.79026, -0.267015, -0.159861, 0.5278605], scale: [1.0, 1.0, 1.0] },
        RigidBody3D::fixed(),
    ));
    let _tiny_dyn = e.world_mut().spawn((
        Parent::new(parent),
        Transform3D {
            position: [-4.541731, -4.0606904, 5.761944],
            rotation: [0.014045745, -0.037125587, -5.9604645e-8, 0.99921197],
            scale: [1.0, 1.0, 1.0],
        },
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::capsule_y(0.08502945, 0.366697),
    ));
    let _kv1 = e.world_mut().spawn((
        Transform3D::from_position(vec3(1.0, 2.0, -1.0)),
        RigidBody3D::kinematic_velocity(),
        Collider3D::ball(0.56218684),
    ));
    let _kv2 =
        e.world_mut().spawn((Transform3D::from_position(vec3(1.0, 2.0, -1.0)), RigidBody3D::kinematic_velocity(), Collider3D::ball(0.5)));
    let kin = e.world_mut().spawn((
        Transform3D::from_position(vec3(1.0, 2.0, -1.0)),
        RigidBody3D::kinematic_position().with_can_sleep(false),
        Collider3D::ball(1.0052468),
    ));
    e.run_frames(1, DT);
    e.world_mut().get::<&mut Transform3D>(parent).unwrap().scale = [1.05e-4, 1.05e-4, 1.05e-4];
    e.run_frames(1, DT);

    // Even if another body in the island blew up and was quarantined, `kin` stays finite and
    // enabled, and editing its `Transform3D` moves it to the new target pose.
    e.world_mut().get::<&mut Transform3D>(kin).unwrap().position = [-7.582209, 1.4044346, -4.5616465];
    e.run_frames(3, DT);
    let pos = body_world_pos(&e, kin);
    assert!(
        pos.distance(vec3(-7.582209, 1.4044346, -4.5616465)) < 1e-3,
        "kinematic body failed to move after island NaN quarantine: {pos:?}"
    );
    let p = e.resources().get::<Physics3D>().unwrap();
    let rb = p.bodies().get(p.body_handle(kin).unwrap()).unwrap();
    assert!(rb.is_enabled(), "kinematic body was left disabled after island NaN");
    assert!(rb.linvel().is_finite() && rb.angvel().is_finite(), "kinematic body kept non-finite velocity");
}

#[test]
fn quarantined_body_revives_on_transform_edit_without_overriding_manual_disable() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: Vec3::ZERO })).expect("plugin");

    let q_body = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.5)));
    let manual_off = e.world_mut().spawn((Transform3D::from_position(vec3(10.0, 0.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.5)));
    e.run_frames(2, DT);

    {
        let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
        let qh = p.body_handle(q_body).unwrap();
        let mh = p.body_handle(manual_off).unwrap();
        p.bodies_mut().get_mut(qh).unwrap().set_linvel(rapier3d::math::Vector::new(f32::NAN, 0.0, 0.0), true);
        p.bodies_mut().get_mut(mh).unwrap().set_enabled(false);
        e.resources_mut().insert(p);
    }
    e.run_frames(2, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        assert!(!p.bodies().get(p.body_handle(q_body).unwrap()).unwrap().is_enabled(), "expected Rapier quarantine to disable q_body");
        assert!(p.quarantined_bodies.contains(&p.body_handle(q_body).unwrap()));
        assert!(!p.quarantined_bodies.contains(&p.body_handle(manual_off).unwrap()));
    }

    // Moving both entities revives the quarantined body while leaving the manually disabled body off.
    e.world_mut().get::<&mut Transform3D>(q_body).unwrap().position = [5.0, 2.0, -3.0];
    e.world_mut().get::<&mut Transform3D>(manual_off).unwrap().position = [15.0, 2.0, -3.0];
    e.run_frames(2, DT);
    let p = e.resources().get::<Physics3D>().unwrap();
    let q_rb = p.bodies().get(p.body_handle(q_body).unwrap()).unwrap();
    let m_rb = p.bodies().get(p.body_handle(manual_off).unwrap()).unwrap();
    assert!(q_rb.is_enabled(), "quarantined body should re-enable after Transform3D edit");
    assert!(
        vec3(q_rb.translation().x, q_rb.translation().y, q_rb.translation().z).distance(vec3(5.0, 2.0, -3.0)) < 1e-3,
        "quarantined body did not move: {:?}",
        q_rb.translation()
    );
    assert!(!m_rb.is_enabled(), "manually disabled body must not be re-enabled by sync");
}

#[test]
fn set_next_kinematic_position_survives_resync_and_flushes_on_type_change() {
    for target in [RigidBody3D::fixed(), RigidBody3D::dynamic().with_gravity_scale(0.0), RigidBody3D::kinematic_velocity()] {
        let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        e.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: Vec3::ZERO })).expect("plugin");
        let b = e.world_mut().spawn((Transform3D::default(), RigidBody3D::kinematic_position(), Collider3D::ball(0.5)));
        e.run_frames(2, DT);

        // Queue target via the game-facing API without modifying Transform3D.
        {
            let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
            p.set_next_kinematic_position(b, vec3(5.0, -2.0, 3.0), Quat::IDENTITY).unwrap();
            assert!(p.body_records.get(&b).unwrap().pending_kinematic_pose);
            // Re-syncing before the next step (including unrelated field edits) must keep the target.
            p.sync(e.world());
            e.world_mut().get::<&mut RigidBody3D>(b).unwrap().can_sleep = false;
            p.sync(e.world());
            let rb = p.bodies().get(p.body_handle(b).unwrap()).unwrap();
            let nxt = rb.next_position().translation;
            assert!(vec3(nxt.x, nxt.y, nxt.z).distance(vec3(5.0, -2.0, 3.0)) < 1e-3, "re-sync dropped target: {nxt:?}");
            assert!(p.body_records.get(&b).unwrap().pending_kinematic_pose);
            e.resources_mut().insert(p);
        }

        // Changing body_type before stepping must flush the queued target into Rapier and broad-phase.
        e.world_mut().insert_one(b, target).unwrap();
        let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
        p.sync(e.world());
        assert!(!p.body_records.get(&b).unwrap().pending_kinematic_pose);
        let rb = p.bodies().get(p.body_handle(b).unwrap()).unwrap();
        let pos = vec3(rb.translation().x, rb.translation().y, rb.translation().z);
        assert!(pos.distance(vec3(5.0, -2.0, 3.0)) < 1e-3, "type {:?} lost API pending pose: {pos:?}", target.body_type);
        let ct = p.colliders().get(p.collider_handle(b).unwrap()).unwrap().translation();
        assert!(vec3(ct.x, ct.y, ct.z).distance(vec3(5.0, -2.0, 3.0)) < 1e-3, "stale collider pose: {ct:?}");
        let hit = p.cast_ray(vec3(5.0, 2.0, 3.0), Vec3::NEG_Y, 10.0, true, &crate::QueryFilter3D::new()).expect("broadphase updated");
        assert_eq!(hit.entity, b);
        e.resources_mut().insert(p);

        if target.body_type != RigidBodyType3D::Fixed {
            e.run_frames(1, DT);
            let t_pos = Vec3::from_array(e.world().get::<&Transform3D>(b).unwrap().position);
            assert!(t_pos.distance(vec3(5.0, -2.0, 3.0)) < 1e-3, "type {:?} writeback missed flushed pose: {t_pos:?}", target.body_type);
        }
    }

    // `set_body_position` clears `pending_kinematic_pose`, and velocity-based kinematic bodies do not set it.
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: Vec3::ZERO })).expect("plugin");
    let kp = e.world_mut().spawn((Transform3D::default(), RigidBody3D::kinematic_position(), Collider3D::ball(0.5)));
    let kv = e.world_mut().spawn((Transform3D::default(), RigidBody3D::kinematic_velocity(), Collider3D::ball(0.5)));
    e.run_frames(2, DT);
    let mut p = e.resources_mut().remove::<Physics3D>().unwrap();
    p.set_next_kinematic_position(kp, vec3(3.0, 0.0, 0.0), Quat::IDENTITY).unwrap();
    assert!(p.body_records.get(&kp).unwrap().pending_kinematic_pose);
    p.set_body_position(kp, vec3(-4.0, 0.0, 0.0), Quat::IDENTITY, true).unwrap();
    assert!(!p.body_records.get(&kp).unwrap().pending_kinematic_pose);
    p.set_next_kinematic_position(kv, vec3(9.0, 0.0, 0.0), Quat::IDENTITY).unwrap();
    assert!(!p.body_records.get(&kv).unwrap().pending_kinematic_pose);
    e.resources_mut().insert(p);
}

#[test]
fn insert_static_collider_supports_only_fixed_rotation_scale_and_validation() {
    use crate::{CharacterController3D, Physics3DConfig, QueryFilter3D};

    let mut scratch = efeengine_core::hecs::World::new();
    let floor_e = scratch.spawn(());
    let wall_e = scratch.spawn(());
    let mut physics = Physics3D::new(Physics3DConfig::default());

    assert!(
        physics
            .insert_static_collider(floor_e, &Collider3D::cuboid(1.0, 1.0, 1.0), vec3(f32::NAN, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE)
            .is_err()
    );
    assert!(
        physics
            .insert_static_collider(floor_e, &Collider3D::cuboid(1.0, 1.0, 1.0), Vec3::ZERO, Quat::from_xyzw(0.0, 0.0, 0.0, 0.0), Vec3::ONE)
            .is_err()
    );
    assert!(
        physics
            .insert_static_collider(floor_e, &Collider3D::cuboid(1.0, 1.0, 1.0), Vec3::ZERO, Quat::IDENTITY, vec3(1.0, 0.0, 1.0))
            .is_err()
    );

    physics.insert_static_collider(floor_e, &Collider3D::cuboid(10.0, 0.5, 10.0), vec3(0.0, -0.5, 0.0), Quat::IDENTITY, Vec3::ONE).unwrap();
    let rot = Quat::from_rotation_x(30.0_f32.to_radians());
    physics.insert_static_collider(wall_e, &Collider3D::cuboid(2.0, 0.5, 2.0), vec3(0.0, 0.5, -5.0), rot, vec3(1.0, 1.0, 2.0)).unwrap();

    let ctrl = CharacterController3D::new(0.55, 0.35);
    let filter = QueryFilter3D::new().only_fixed();
    let res = physics
        .move_character_pure(&ctrl, vec3(0.0, ctrl.total_height() * 0.5 + 0.01, 0.0), vec3(0.0, -0.2, 0.0), DT as f32, &filter)
        .unwrap();
    assert!(res.grounded);
    assert!(res.position.y >= ctrl.total_height() * 0.5 - 0.01);

    let hit = physics.cast_ray(vec3(0.0, 5.0, -5.0), Vec3::NEG_Y, 10.0, true, &filter).expect("rotated scaled static collider hit");
    assert_eq!(hit.entity, wall_e);
}

#[test]
fn character_is_sliding_down_slope_is_false_on_flat_floor_and_true_on_steep_slope() {
    use crate::{CharacterController3D, Physics3DConfig, QueryFilter3D};

    let mut scratch = efeengine_core::hecs::World::new();
    let floor_e = scratch.spawn(());
    let slope_e = scratch.spawn(());
    let mut physics = Physics3D::new(Physics3DConfig::default());
    physics.insert_static_collider(floor_e, &Collider3D::cuboid(10.0, 0.5, 10.0), vec3(0.0, -0.5, 0.0), Quat::IDENTITY, Vec3::ONE).unwrap();
    let steep_rot = Quat::from_rotation_z(60.0_f32.to_radians());
    physics.insert_static_collider(slope_e, &Collider3D::cuboid(3.0, 0.25, 2.0), vec3(2.0, 1.5, 0.0), steep_rot, Vec3::ONE).unwrap();

    let ctrl = CharacterController3D::new(0.55, 0.35);
    let filter = QueryFilter3D::new().only_fixed();
    let flat = physics
        .move_character_pure(&ctrl, vec3(-4.0, ctrl.total_height() * 0.5, 0.0), vec3(0.0, -0.003, -0.05), DT as f32, &filter)
        .unwrap();
    assert!(flat.grounded && !flat.is_sliding_down_slope, "flat floor falsely reported sliding: {flat:?}");

    let mut pos = vec3(1.5, 3.0, 0.0);
    let mut saw_steep_slide = false;
    for _ in 0..30 {
        let r = physics.move_character_pure(&ctrl, pos, vec3(0.0, -0.08, 0.0), DT as f32, &filter).unwrap();
        pos = r.position;
        if r.is_sliding_down_slope {
            assert!(!r.grounded, "steep slope should not report grounded while sliding");
            saw_steep_slide = true;
            break;
        }
    }
    assert!(saw_steep_slide, "expected sliding on 60-degree slope");
}
