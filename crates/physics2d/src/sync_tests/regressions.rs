//! Internal invariant and regression tests for `Physics2D` sync and quarantine recovery.

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;

use super::{DT, body_world_pos};
use crate::components::{Collider2D, ColliderShape2D, PreviousTransform, RigidBody2D, RigidBodyType2D};
use crate::plugin::Physics2DPlugin;
use crate::world::{Physics2D, Physics2DConfig};

#[test]
fn warnings_clear_for_despawned_non_physics_ancestor_and_collider_pose_error() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics2DPlugin::new()).expect("plugin");

    let anc = engine.world_mut().spawn((Transform::from_position(vec2(f32::NAN, 0.0)),));
    let child = engine.world_mut().spawn((Parent::new(anc), Transform::default(), Collider2D::ball(8.0)));
    engine.run_frames(2, DT);
    assert!(engine.resources().get::<Physics2D>().unwrap().warnings.active_len() > 0);
    engine.world_mut().despawn(child).unwrap();
    engine.run_frames(1, DT);
    assert_eq!(engine.resources().get::<Physics2D>().unwrap().warnings.active_len(), 0, "stale ancestor warning leaked");

    let p_ent = engine.world_mut().spawn((Transform { position: Vec2::ZERO, rotation: 0.0, scale: Vec2::splat(1e-4) },));
    let c_ent = engine.world_mut().spawn((
        Parent::new(p_ent),
        Transform { position: Vec2::ZERO, rotation: 0.0, scale: Vec2::splat(1e-4) },
        Collider2D::ball(8.0),
    ));
    engine.run_frames(2, DT);
    assert!(engine.resources().get::<Physics2D>().unwrap().warnings.active_len() > 0);
    engine.world_mut().despawn(c_ent).unwrap();
    engine.run_frames(1, DT);
    assert_eq!(engine.resources().get::<Physics2D>().unwrap().warnings.active_len(), 0, "stale ColliderPose warning leaked");
}

#[test]
fn same_tick_world_mut_edits_and_in_place_heightfield_edits_apply() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("plugin");

    let e = engine.world_mut().spawn((
        Transform::from_position(Vec2::ZERO),
        RigidBody2D::dynamic().with_gravity_scale(1.0),
        Collider2D::ball(0.5),
    ));
    engine.run_frames(1, DT);

    {
        let mut p = engine.resources_mut().remove::<Physics2D>().unwrap();
        let tick_before = engine.change_tick();
        engine.world_mut().get::<&mut RigidBody2D>(e).unwrap().gravity_scale = 0.0;
        engine.world_mut().get::<&mut Collider2D>(e).unwrap().shape = ColliderShape2D::ball(1.5);
        engine.world_mut().get::<&mut Transform>(e).unwrap().position = vec2(3.0, 4.0);
        assert_eq!(engine.change_tick(), tick_before);
        p.sync(engine.world());
        let bh = p.body_handle(e).unwrap();
        let ch = p.collider_handle(e).unwrap();
        assert_eq!(p.bodies().get(bh).unwrap().gravity_scale(), 0.0);
        assert_eq!(p.colliders().get(ch).unwrap().shape().as_ball().unwrap().radius, 1.5);
        assert!((p.bodies().get(bh).unwrap().translation().x - 3.0).abs() < 1e-4);
        engine.resources_mut().insert(p);
    }

    // In-place heightfield edit advances change_tick and rebuilds.
    let hf = engine.world_mut().spawn((
        Transform::from_position(vec2(0.0, -5.0)),
        RigidBody2D::fixed(),
        Collider2D::heightfield(vec![0.0, 0.0, 0.0], vec2(10.0, 1.0)),
    ));
    engine.run_frames(1, DT);
    let _ = engine.change_tick();
    engine.world_mut().increment_change_tick();
    if let ColliderShape2D::HeightField { heights, .. } = &mut engine.world_mut().get::<&mut Collider2D>(hf).unwrap().shape {
        heights[1] = 2.0;
    }
    engine.run_frames(1, DT);
    let p = engine.resources().get::<Physics2D>().unwrap();
    let ch = p.collider_handle(hf).unwrap();
    let shape = p.colliders().get(ch).unwrap().shape().as_heightfield().unwrap();
    assert!((shape.heights()[1] - 2.0).abs() < 1e-5);
}

#[test]
fn entity_table_handles_generation_reuse_and_overflow_ids() {
    use crate::records::EntityTable;
    let mut w = World::new();
    let e1 = w.spawn(());
    w.despawn(e1).unwrap();
    let e2 = w.spawn(());
    assert_eq!(e1.id(), e2.id());
    assert_ne!(e1, e2);

    let mut t = EntityTable::default();
    t.insert(e1, 11);
    t.insert(e2, 22);
    assert_eq!(t.len(), 2);
    assert_eq!(t.get(&e1), Some(&11));
    assert_eq!(t.get(&e2), Some(&22));
    assert_eq!(t.remove(&e1), Some(11));
    assert_eq!(t.len(), 1);
    assert_eq!(t.get(&e2), Some(&22));
    assert_eq!(t.keys().count(), 1);
}

#[test]
fn detached_collider_whose_rel_pose_matches_standalone_pose_repositions() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("plugin");
    let body = engine.world_mut().spawn((Transform::from_position(vec2(10.0, 0.0)), RigidBody2D::fixed()));
    let child = engine.world_mut().spawn((Parent::new(body), Transform::from_position(vec2(2.0, 0.0)), Collider2D::ball(0.5)));
    engine.run_frames(1, DT);

    engine.world_mut().remove_one::<RigidBody2D>(body).unwrap();
    engine.run_frames(1, DT);
    let p = engine.resources().get::<Physics2D>().unwrap();
    let ch = p.collider_handle(child).unwrap();
    let pos = p.colliders().get(ch).unwrap().translation();
    assert!((pos.x - 12.0).abs() < 1e-4, "expected standalone world x=12, got {pos:?}");
}

#[test]
fn kinematic_position_change_to_other_type_flushes_pending_pose() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("plugin");
    let k = engine.world_mut().spawn((Transform::from_position(Vec2::ZERO), RigidBody2D::kinematic_position(), Collider2D::ball(0.5)));
    engine.run_frames(1, DT);
    engine.world_mut().get::<&mut Transform>(k).unwrap().position = vec2(5.0, 0.0);
    engine.world_mut().get::<&mut RigidBody2D>(k).unwrap().body_type = RigidBodyType2D::Fixed;
    engine.run_frames(1, DT);
    assert!((body_world_pos(&engine, k).x - 5.0).abs() < 1e-4);
}

#[test]
fn parent_cycle_with_lower_id_collider_only_node_does_not_drift() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("plugin");
    let a = engine.world_mut().spawn((Transform::from_position(vec2(1.0, 0.0)), Collider2D::ball(0.3)));
    let b =
        engine.world_mut().spawn((Parent::new(a), Transform::from_position(vec2(2.0, 0.0)), RigidBody2D::dynamic(), Collider2D::ball(0.3)));
    engine.world_mut().insert_one(a, Parent::new(b)).unwrap();
    engine.run_frames(10, DT);
    let pos = body_world_pos(&engine, b);
    assert!(pos.is_finite() && pos.x.abs() < 10.0, "cycle drifted: {pos:?}");
}

#[test]
fn repairing_invalid_transform_to_pre_error_pose_repositions_body() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("plugin");
    let b = engine.world_mut().spawn((Transform::from_position(vec2(0.0, 5.0)), RigidBody2D::dynamic(), Collider2D::ball(0.5)));
    engine.run_frames(1, DT);
    engine.world_mut().get::<&mut Transform>(b).unwrap().position = vec2(f32::NAN, 0.0);
    engine.run_frames(10, DT);
    engine.world_mut().get::<&mut Transform>(b).unwrap().position = vec2(0.0, 5.0);
    engine.run_frames(1, DT);
    let pos = body_world_pos(&engine, b);
    assert!((pos.y - 5.0).abs() < 0.2, "repaired body did not reposition: {pos:?}");
}

#[test]
fn set_next_kinematic_position_survives_resync_and_flushes_on_type_change() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("plugin");
    let k = engine.world_mut().spawn((Transform::from_position(Vec2::ZERO), RigidBody2D::kinematic_position(), Collider2D::ball(0.5)));
    engine.run_frames(1, DT);
    engine.resources_mut().get_mut::<Physics2D>().unwrap().set_next_kinematic_position(k, vec2(7.0, 2.0), 0.0).unwrap();
    {
        let mut p = engine.resources_mut().remove::<Physics2D>().unwrap();
        p.sync(engine.world());
        engine.resources_mut().insert(p);
    }
    engine.world_mut().get::<&mut RigidBody2D>(k).unwrap().body_type = RigidBodyType2D::Fixed;
    engine.run_frames(1, DT);
    let pos = body_world_pos(&engine, k);
    assert!((pos.x - 7.0).abs() < 1e-3 && (pos.y - 2.0).abs() < 1e-3, "pending kinematic pose dropped: {pos:?}");
}

#[test]
fn quarantined_body_revives_on_transform_edit_without_overriding_manual_disable() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("plugin");
    let b = engine.world_mut().spawn((Transform::from_position(vec2(0.0, 2.0)), RigidBody2D::dynamic(), Collider2D::ball(0.5)));
    let m = engine.world_mut().spawn((Transform::from_position(vec2(5.0, 2.0)), RigidBody2D::dynamic(), Collider2D::ball(0.5)));
    engine.run_frames(1, DT);

    {
        let mut p = engine.resources_mut().remove::<Physics2D>().unwrap();
        let bh = p.body_handle(b).unwrap();
        let mh = p.body_handle(m).unwrap();
        p.bodies_mut().get_mut(bh).unwrap().set_linvel(rapier2d::math::Vector::new(f32::NAN, 0.0), true);
        p.bodies_mut().get_mut(mh).unwrap().set_enabled(false);
        p.step_raw(DT as f32);
        assert!(!p.bodies().get(bh).unwrap().is_enabled());
        engine.resources_mut().insert(p);
    }

    engine.world_mut().get::<&mut Transform>(b).unwrap().position = vec2(0.0, 4.0);
    engine.world_mut().get::<&mut Transform>(m).unwrap().position = vec2(6.0, 4.0);
    engine.run_frames(1, DT);

    let p = engine.resources().get::<Physics2D>().unwrap();
    assert!(p.bodies().get(p.body_handle(b).unwrap()).unwrap().is_enabled(), "quarantined body should revive");
    assert!(!p.bodies().get(p.body_handle(m).unwrap()).unwrap().is_enabled(), "manually disabled body must stay disabled");
}

#[test]
fn set_body_position_clears_previous_transform_valid() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("plugin");
    let b = engine.world_mut().spawn((
        Transform::from_position(Vec2::ZERO),
        PreviousTransform::default(),
        RigidBody2D::dynamic().with_gravity_scale(0.0),
        Collider2D::ball(0.5),
    ));
    engine.run_frames(2, DT);
    assert!(engine.world().get::<&PreviousTransform>(b).unwrap().valid);
    engine.resources_mut().get_mut::<Physics2D>().unwrap().set_body_position(b, vec2(100.0, 0.0), 0.0, true).unwrap();
    engine.run_frames(1, DT);
    let gx = engine.world().get::<&GlobalTransform>(b).unwrap().position().x;
    assert!((gx - 100.0).abs() < 1e-2, "PreviousTransform interpolated from stale pose: gx={gx}");
}

#[test]
fn insert_static_collider_supports_one_way_and_only_fixed_filter() {
    let mut world = World::new();
    let plat_e = world.spawn(());
    let floor_e = world.spawn(());
    let mut physics = Physics2D::new(Physics2DConfig::pixels(32.0));
    physics.insert_static_collider(floor_e, &Collider2D::cuboid(200.0, 16.0), vec2(0.0, -16.0), 0.0, Vec2::ONE).unwrap();
    physics.insert_static_collider(plat_e, &Collider2D::cuboid(80.0, 8.0).with_one_way(true), vec2(0.0, 60.0), 0.0, Vec2::ONE).unwrap();

    let ctrl = crate::CharacterController2D::new(16.0, 10.0);
    let filter = crate::QueryFilter2D::new().only_fixed();
    // Moving upward from below passes right through the one-way platform.
    let up = physics.move_character_pure(&ctrl, vec2(0.0, 30.0), vec2(0.0, 60.0), DT as f32, &filter).unwrap();
    assert!((up.position.y - 90.0).abs() < 1e-2, "expected pass-through upward, got {}", up.position.y);
    // Falling from above lands on the one-way platform top (y = 68 + 26 = 94).
    let down = physics.move_character_pure(&ctrl, vec2(0.0, 110.0), vec2(0.0, -40.0), DT as f32, &filter).unwrap();
    assert!(down.grounded);
    assert!(down.position.y >= 93.0, "expected landing on top of one-way platform, got {}", down.position.y);
}
