use super::joints::{
    queue_add_joint_ball, queue_add_joint_fixed, queue_add_joint_hinge, queue_add_joint_rope, queue_add_joint_slider,
    queue_add_joint_spring, queue_remove_joint, queue_set_joint_break_force, queue_set_joint_break_impulse, queue_set_joint_limits,
    queue_set_joint_motor,
};
use super::state::{Inner, MAX_MOD_OPS_PER_FRAME, STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_LIMIT, STATUS_OK, test_who};
use efeengine_core::hecs::World;
use efeengine_core::math::Vec3;

#[test]
fn joint_validation_and_mod_quota() {
    let mut world = World::new();
    let j = world.spawn(());
    let a = world.spawn(());
    let b = world.spawn(());
    let mut g = Inner::new();
    let m = test_who(1, "mod_j", false);

    // Refused calls must not consume mod quota.
    assert_eq!(queue_add_joint_fixed(&mut g, &m, None, Some(a), Some(b), Some(Vec3::ZERO), Some(Vec3::ZERO)), STATUS_BAD_ENTITY);
    assert_eq!(queue_add_joint_fixed(&mut g, &m, Some(j), Some(a), Some(a), Some(Vec3::ZERO), Some(Vec3::ZERO)), STATUS_BAD_ARG);
    assert_eq!(queue_add_joint_ball(&mut g, &m, Some(j), Some(a), Some(b), None, Some(Vec3::ZERO)), STATUS_BAD_ARG);
    assert_eq!(
        queue_add_joint_hinge(&mut g, &m, Some(j), Some(a), Some(b), Some(Vec3::ZERO), Some(Vec3::ZERO), Some(Vec3::ZERO)),
        STATUS_BAD_ARG
    );
    assert_eq!(
        queue_add_joint_slider(&mut g, &m, Some(j), Some(a), Some(b), Some(Vec3::ZERO), Some(Vec3::ZERO), Some(Vec3::splat(f32::NAN))),
        STATUS_BAD_ARG
    );
    for bad in [f32::NAN, f32::INFINITY, 0.0, -1.0] {
        assert_eq!(queue_add_joint_rope(&mut g, &m, Some(j), Some(a), Some(b), Some(Vec3::ZERO), Some(Vec3::ZERO), bad), STATUS_BAD_ARG);
        assert_eq!(queue_set_joint_break_force(&mut g, &m, Some(j), bad), STATUS_BAD_ARG);
        assert_eq!(queue_set_joint_break_impulse(&mut g, &m, Some(j), bad), STATUS_BAD_ARG);
    }
    assert_eq!(
        queue_add_joint_spring(&mut g, &m, Some(j), Some(a), Some(b), Some(Vec3::ZERO), Some(Vec3::ZERO), -0.1, 1.0, 1.0),
        STATUS_BAD_ARG
    );
    assert_eq!(queue_set_joint_limits(&mut g, &m, Some(j), 2.0, 1.0), STATUS_BAD_ARG);
    assert_eq!(queue_set_joint_motor(&mut g, &m, Some(j), "unknown", 0.0, 0.0, 0.0, 1.0), STATUS_BAD_ARG);
    assert_eq!(queue_set_joint_motor(&mut g, &m, Some(j), "position", 0.0, -1.0, 0.0, 1.0), STATUS_BAD_ARG);
    assert_eq!(queue_remove_joint(&mut g, &m, None), STATUS_BAD_ENTITY);

    assert_eq!(
        queue_add_joint_spring(&mut g, &m, Some(j), Some(a), Some(b), Some(Vec3::ZERO), Some(Vec3::ZERO), 0.0, 10.0, 2.0),
        STATUS_OK
    );
    assert_eq!(queue_set_joint_motor(&mut g, &m, Some(j), "off", 0.0, 0.0, 0.0, 0.0), STATUS_OK);

    // Remaining quota should allow MAX_MOD_OPS_PER_FRAME - 2 ops.
    for _ in 0..(MAX_MOD_OPS_PER_FRAME - 2) {
        assert_eq!(queue_set_joint_limits(&mut g, &m, Some(j), -1.0, 1.0), STATUS_OK);
    }
    assert_eq!(queue_set_joint_limits(&mut g, &m, Some(j), -1.0, 1.0), STATUS_LIMIT);
}
