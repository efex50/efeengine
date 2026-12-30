//! Unit tests for `physics2d` scripting state validation, mod quotas, and gravity policy.

use efeengine_core::hecs::World;
use efeengine_core::math::Vec2;

use super::character::{queue_add_character, queue_jump, queue_set_step};
use super::ops::{queue_add_ball, queue_add_body, queue_add_box, queue_add_segment, queue_set_gravity, queue_set_groups};
use super::state::{
    CharacterState, Inner, MAX_MOD_OPS_PER_FRAME, MAX_MOD_QUERIES_PER_FRAME, STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_DENIED,
    STATUS_LIMIT, STATUS_NOT_GROUNDED, STATUS_OK, STATUS_UNAVAILABLE, test_who,
};

#[test]
fn mod_caps_and_gravity_policy() {
    let mut g = Inner::new();
    let mut w = World::new();
    let e = w.spawn(());
    let mod_w = test_who(1, "bad_mod", false);
    let game_w = test_who(2, "main", true);

    assert_eq!(queue_set_gravity(&mut g, &mod_w, Some(Vec2::ZERO)), STATUS_DENIED);
    assert_eq!(queue_set_gravity(&mut g, &game_w, Some(Vec2::ZERO)), STATUS_OK);
    g.gravity_allowed.insert("bad_mod".into());
    assert_eq!(queue_set_gravity(&mut g, &mod_w, Some(Vec2::new(0.0, -100.0))), STATUS_OK);

    g.begin_frame();
    for _ in 0..MAX_MOD_OPS_PER_FRAME {
        assert_eq!(queue_add_ball(&mut g, &mod_w, Some(e), 4.0), STATUS_OK);
    }
    assert_eq!(queue_add_ball(&mut g, &mod_w, Some(e), 4.0), STATUS_LIMIT);
    // Game scripts have no op cap.
    assert_eq!(queue_add_ball(&mut g, &game_w, Some(e), 4.0), STATUS_OK);

    for _ in 0..MAX_MOD_QUERIES_PER_FRAME {
        assert_eq!(g.reserve_query(&mod_w, "cast_ray"), Ok(()));
    }
    assert_eq!(g.reserve_query(&mod_w, "cast_ray"), Err(STATUS_LIMIT));
}

#[test]
fn invalid_inputs_return_expected_status_codes() {
    let mut g = Inner::new();
    let mut w = World::new();
    let e = w.spawn(());
    let who = test_who(1, "main", true);

    assert_eq!(queue_add_body(&mut g, &who, None, "dynamic"), STATUS_BAD_ENTITY);
    assert_eq!(queue_add_body(&mut g, &who, Some(e), "bogus"), STATUS_BAD_ARG);
    assert_eq!(queue_add_box(&mut g, &who, Some(e), Some(Vec2::new(0.0, 1.0))), STATUS_BAD_ARG);
    assert_eq!(queue_add_segment(&mut g, &who, Some(e), Some(Vec2::ZERO), Some(Vec2::ZERO)), STATUS_BAD_ARG);
    assert_eq!(queue_set_groups(&mut g, &who, Some(e), -1, 1), STATUS_BAD_ARG);
    assert_eq!(queue_set_groups(&mut g, &who, Some(e), 1, i64::from(u32::MAX) + 1), STATUS_BAD_ARG);
    assert_eq!(queue_add_character(&mut g, &who, Some(e), 5.0, 5.0), STATUS_BAD_ARG);
    assert_eq!(queue_set_step(&mut g, &who, Some(e), 4.0, 91.0), STATUS_BAD_ARG);
    assert_eq!(queue_jump(&mut g, &who, Some(e), 100.0, false), STATUS_UNAVAILABLE);
    assert_eq!(queue_jump(&mut g, &who, Some(e), 100.0, true), STATUS_BAD_ENTITY);
    g.characters.insert(e, CharacterState::new(10.0, 6.0));
    assert_eq!(queue_jump(&mut g, &who, Some(e), 100.0, true), STATUS_NOT_GROUNDED);
    if let Some(st) = g.characters.get_mut(&e) {
        st.grounded = true;
    }
    assert_eq!(queue_jump(&mut g, &who, Some(e), 100.0, true), STATUS_OK);
    assert_eq!(queue_jump(&mut g, &who, Some(e), 100.0, true), STATUS_NOT_GROUNDED);
}
