use super::character::{queue_add_character, queue_jump, queue_set_step, queue_set_velocity};
use super::ops::{
    queue_add_ball, queue_add_body, queue_add_box, queue_add_capsule, queue_add_cylinder, queue_set_damping, queue_set_gravity,
    queue_set_gravity_scale, queue_set_groups, queue_set_mass, queue_set_material,
};
use super::state::{
    CharacterState, Inner, MAX_MOD_OPS_PER_FRAME, MAX_MOD_QUERIES_PER_FRAME, Op, STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_DENIED,
    STATUS_LIMIT, STATUS_NOT_GROUNDED, STATUS_OK, STATUS_UNAVAILABLE, test_who, valid_dir, valid_group_mask,
};
use crate::components::RigidBodyType3D;
use efeengine_core::hecs::World;
use efeengine_core::math::Vec3;

#[test]
fn validates_numbers_directions_and_masks() {
    let mut world = World::new();
    let e = world.spawn(());
    let mut g = Inner::new();
    let game = test_who(0, "game", true);

    assert_eq!(queue_add_body(&mut g, &game, None, "dynamic"), STATUS_BAD_ENTITY);
    assert_eq!(queue_add_body(&mut g, &game, Some(e), "bogus"), STATUS_BAD_ARG);
    for kind in ["dynamic", "fixed", "kinematic", "kinematic_velocity"] {
        assert_eq!(queue_add_body(&mut g, &game, Some(e), kind), STATUS_OK);
    }

    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.0] {
        assert_eq!(queue_add_ball(&mut g, &game, Some(e), bad), STATUS_BAD_ARG);
        assert_eq!(queue_add_box(&mut g, &game, Some(e), Some(Vec3::new(bad, 1.0, 1.0))), STATUS_BAD_ARG);
        assert_eq!(queue_add_cylinder(&mut g, &game, Some(e), bad, 1.0), STATUS_BAD_ARG);
        assert_eq!(queue_add_cylinder(&mut g, &game, Some(e), 1.0, bad), STATUS_BAD_ARG);
        assert_eq!(queue_add_capsule(&mut g, &game, Some(e), 1.0, bad), STATUS_BAD_ARG);
        assert_eq!(queue_set_mass(&mut g, &game, Some(e), bad), STATUS_BAD_ARG);
    }
    assert_eq!(queue_add_capsule(&mut g, &game, Some(e), 0.0, 0.5), STATUS_OK);
    assert_eq!(queue_add_capsule(&mut g, &game, Some(e), -0.01, 0.5), STATUS_BAD_ARG);
    assert_eq!(queue_add_box(&mut g, &game, Some(e), None), STATUS_BAD_ARG);

    assert_eq!(queue_set_material(&mut g, &game, Some(e), -0.1, 0.0), STATUS_BAD_ARG);
    assert_eq!(queue_set_material(&mut g, &game, Some(e), 0.5, f32::NAN), STATUS_BAD_ARG);
    assert_eq!(queue_set_material(&mut g, &game, Some(e), 0.0, 1.0), STATUS_OK);

    assert_eq!(queue_set_damping(&mut g, &game, Some(e), -1.0, 0.0), STATUS_BAD_ARG);
    assert_eq!(queue_set_damping(&mut g, &game, Some(e), 0.0, f32::INFINITY), STATUS_BAD_ARG);
    assert_eq!(queue_set_damping(&mut g, &game, Some(e), 0.1, 0.2), STATUS_OK);

    assert_eq!(queue_set_gravity_scale(&mut g, &game, Some(e), f32::NAN), STATUS_BAD_ARG);
    assert_eq!(queue_set_gravity_scale(&mut g, &game, Some(e), -0.5), STATUS_OK);

    assert_eq!(queue_set_groups(&mut g, &game, Some(e), -1, 1), STATUS_BAD_ARG);
    assert_eq!(queue_set_groups(&mut g, &game, Some(e), 1, 1i64 << 32), STATUS_BAD_ARG);
    assert_eq!(queue_set_groups(&mut g, &game, Some(e), 0xFFFF_FFFF, 0xFFFF_FFFF), STATUS_OK);

    assert!(valid_dir(Vec3::ZERO).is_none());
    assert!(valid_dir(Vec3::new(1e-9, 0.0, 0.0)).is_none());
    assert!(valid_dir(Vec3::new(f32::NAN, 1.0, 0.0)).is_none());
    assert!(valid_dir(Vec3::new(f32::INFINITY, 0.0, 0.0)).is_none());
    let n = valid_dir(Vec3::new(0.0, 3.0, 4.0)).expect("normalized");
    assert!((n - Vec3::new(0.0, 0.6, 0.8)).length() < 1e-6);

    assert_eq!(valid_group_mask(0), Some(0));
    assert_eq!(valid_group_mask(u32::MAX as i64), Some(u32::MAX));
    assert_eq!(valid_group_mask(-1), None);
    assert_eq!(valid_group_mask(u32::MAX as i64 + 1), None);
}

#[test]
fn mod_caps_and_refused_calls_do_not_consume_quota() {
    let mut world = World::new();
    let e = world.spawn(());
    let mut g = Inner::new();
    let m = test_who(1, "mod_a", false);
    let game = test_who(2, "game", true);

    // Refused calls must not burn quota.
    for _ in 0..10 {
        assert_eq!(queue_add_ball(&mut g, &m, Some(e), -1.0), STATUS_BAD_ARG);
        assert_eq!(queue_set_gravity(&mut g, &m, Some(Vec3::ZERO)), STATUS_DENIED);
    }
    for _ in 0..MAX_MOD_OPS_PER_FRAME {
        assert_eq!(queue_add_ball(&mut g, &m, Some(e), 0.5), STATUS_OK);
    }
    assert_eq!(queue_add_ball(&mut g, &m, Some(e), 0.5), STATUS_LIMIT);
    // Trusted scripts have no cap.
    for _ in 0..MAX_MOD_OPS_PER_FRAME + 10 {
        assert_eq!(queue_add_ball(&mut g, &game, Some(e), 0.5), STATUS_OK);
    }

    // Query cap is independent and resets on begin_frame.
    for _ in 0..MAX_MOD_QUERIES_PER_FRAME {
        assert_eq!(g.reserve_query(&m, "cast_ray"), Ok(()));
    }
    assert_eq!(g.reserve_query(&m, "cast_ray"), Err(STATUS_LIMIT));
    assert_eq!(g.reserve_query(&game, "cast_ray"), Ok(()));

    g.begin_frame();
    assert_eq!(queue_add_ball(&mut g, &m, Some(e), 0.5), STATUS_OK);
    assert_eq!(g.reserve_query(&m, "cast_ray"), Ok(()));
}

#[test]
fn gravity_policy_and_op_ordering_by_module_and_seq() {
    let mut world = World::new();
    let e = world.spawn(());
    let mut g = Inner::new();
    let m = test_who(10, "grav_mod", false);
    let a = test_who(1, "mod_a", false);

    assert_eq!(queue_set_gravity(&mut g, &m, Some(Vec3::new(0.0, -2.0, 0.0))), STATUS_DENIED);
    g.gravity_allowed.insert("grav_mod".to_string());
    assert_eq!(queue_set_gravity(&mut g, &m, Some(Vec3::new(0.0, -2.0, 0.0))), STATUS_OK);
    assert_eq!(queue_set_gravity(&mut g, &m, None), STATUS_BAD_ARG);

    assert_eq!(queue_add_body(&mut g, &a, Some(e), "fixed"), STATUS_OK);
    assert_eq!(queue_add_body(&mut g, &a, Some(e), "dynamic"), STATUS_OK);

    let mut ops = std::mem::take(&mut g.ops);
    ops.sort_by_key(|(mid, _, seq, _)| (*mid, *seq));
    assert_eq!(ops.len(), 3);
    assert_eq!(ops[0].0, 1);
    assert!(matches!(ops[0].3, Op::AddBody { body_type: RigidBodyType3D::Fixed, .. }));
    assert_eq!(ops[1].0, 1);
    assert!(matches!(ops[1].3, Op::AddBody { body_type: RigidBodyType3D::Dynamic, .. }));
    assert_eq!(ops[2].0, 10);
    assert!(matches!(ops[2].3, Op::SetGravity { .. }));
}

#[test]
fn character_validation_and_jump_acceptance() {
    let mut world = World::new();
    let e = world.spawn(());
    let mut g = Inner::new();
    let game = test_who(0, "game", true);

    assert_eq!(queue_add_character(&mut g, &game, None, 1.8, 0.35), STATUS_BAD_ENTITY);
    assert_eq!(queue_add_character(&mut g, &game, Some(e), 0.5, 0.35), STATUS_BAD_ARG);
    assert_eq!(queue_add_character(&mut g, &game, Some(e), 1.8, 0.35), STATUS_OK);
    assert_eq!(queue_set_velocity(&mut g, &game, Some(e), None), STATUS_BAD_ARG);
    assert_eq!(queue_set_step(&mut g, &game, Some(e), -0.1, 45.0), STATUS_BAD_ARG);
    assert_eq!(queue_set_step(&mut g, &game, Some(e), 0.3, 95.0), STATUS_BAD_ARG);
    assert_eq!(queue_set_step(&mut g, &game, Some(e), 0.3, 45.0), STATUS_OK);

    assert_eq!(queue_jump(&mut g, &game, Some(e), 0.0, true), STATUS_BAD_ARG);
    assert_eq!(queue_jump(&mut g, &game, Some(e), 5.0, false), STATUS_UNAVAILABLE);
    assert_eq!(queue_jump(&mut g, &game, Some(e), 5.0, true), STATUS_BAD_ENTITY);

    let mut st = CharacterState::new(0.55, 0.35);
    st.grounded = false;
    g.characters.insert(e, st);
    assert_eq!(queue_jump(&mut g, &game, Some(e), 5.0, true), STATUS_NOT_GROUNDED);
    g.characters.get_mut(&e).unwrap().grounded = true;
    assert_eq!(queue_jump(&mut g, &game, Some(e), 5.0, true), STATUS_OK);
    assert_eq!(queue_jump(&mut g, &game, Some(e), 5.0, true), STATUS_NOT_GROUNDED);
}
