//! Character controller regression tests: sinking on flat/box/segment/polyline/heightfield/trimesh
//! floors at both metre and pixel scales, symmetric left/right walls and slopes (verifying both
//! `parry2d` 0.31.1 and `rapier2d` 0.36.1 upstream bugs are fixed), stairs, snap-to-ground,
//! jump-safety, crouch/stand, pushing dynamic bodies, 30 fps vs 144 fps, and `set_gravity` waking.

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics2d::{
    CharacterController2D, Collider2D, DEFAULT_LENGTH_UNIT, Physics2D, Physics2DConfig, Physics2DPlugin, QueryFilter2D, RigidBody2D,
};

const DT: f32 = 1.0 / 60.0;
const OFFSETS: [f32; 5] = [0.005, 0.01, 0.02, 0.05, 0.1];
const DYS: [f32; 12] = [-0.0005, -0.001, -0.0025, -0.005, -0.01, -0.02, -0.05, -0.067, -0.1, -0.2, -0.35, -0.5];

fn engine_with(cfg: Physics2DConfig) -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics2DPlugin::with_config(cfg)).expect("plugin");
    e
}

/// Checks directly whether raw `rapier2d 0.36.1` `KinematicCharacterController` suffers from the
/// same sinking bug and the signed `Vec2::angle_to` bug on right-facing steep slopes.
#[test]
fn raw_rapier2d_upstream_bugs_are_documented() {
    use rapier2d::control::{CharacterLength, KinematicCharacterController};
    use rapier2d::math::{Pose, Vector};
    use rapier2d::pipeline::QueryFilter;
    use rapier2d::prelude::SharedShape;

    // 1. Sinking check on flat floor with small downward moves.
    let mut e = engine_with(Physics2DConfig::meters());
    e.world_mut().spawn((Transform::from_position(vec2(0.0, -0.5)), RigidBody2D::fixed(), Collider2D::cuboid(15.0, 0.5)));
    e.run_frames(1, DT as f64);
    let p = e.resources().get::<Physics2D>().unwrap();
    let qp = p.broad_phase().as_query_pipeline(p.narrow_phase().query_dispatcher(), p.bodies(), p.colliders(), QueryFilter::default());
    let shape = SharedShape::capsule_y(0.55, 0.35);
    let half_h = 0.9_f32;
    let ctrl = KinematicCharacterController { offset: CharacterLength::Absolute(0.01), ..Default::default() };
    let mut pos = Vector::new(0.0, half_h + 0.01);
    let mut min_feet = pos.y - half_h;
    for _ in 0..600 {
        let m = ctrl.move_shape(DT, &qp, shape.as_ref(), &Pose::from_translation(pos), Vector::new(0.0, -0.0025), |_| {});
        pos += m.translation;
        min_feet = min_feet.min(pos.y - half_h);
    }
    eprintln!("raw rapier2d 0.36.1 min_feet after 600 small moves: {min_feet}");

    // 2. Right-facing 70-degree wall vs left-facing 70-degree wall (signed `Vec2::angle_to` bug).
    let mut e2 = engine_with(Physics2DConfig::meters());
    e2.world_mut().spawn((Transform::from_position(vec2(0.0, -0.5)), RigidBody2D::fixed(), Collider2D::cuboid(30.0, 0.5)));
    // Steep right-facing ramp (local +Y tilted right: normal ~ (+0.94, +0.34)).
    e2.world_mut().spawn((
        Transform { position: vec2(-3.0, 1.5), rotation: -70.0_f32.to_radians(), scale: Vec2::ONE },
        RigidBody2D::fixed(),
        Collider2D::cuboid(3.0, 0.2),
    ));
    // Steep left-facing ramp (local +Y tilted left: normal ~ (-0.94, +0.34)).
    e2.world_mut().spawn((
        Transform { position: vec2(3.0, 1.5), rotation: 70.0_f32.to_radians(), scale: Vec2::ONE },
        RigidBody2D::fixed(),
        Collider2D::cuboid(3.0, 0.2),
    ));
    e2.run_frames(1, DT as f64);
    let p2 = e2.resources().get::<Physics2D>().unwrap();
    let qp2 = p2.broad_phase().as_query_pipeline(p2.narrow_phase().query_dispatcher(), p2.bodies(), p2.colliders(), QueryFilter::default());
    let mut pl = Vector::new(-1.0, half_h + 0.01);
    let mut pr = Vector::new(1.0, half_h + 0.01);
    for _ in 0..100 {
        pl += ctrl.move_shape(DT, &qp2, shape.as_ref(), &Pose::from_translation(pl), Vector::new(-0.06, -0.02), |_| {}).translation;
        pr += ctrl.move_shape(DT, &qp2, shape.as_ref(), &Pose::from_translation(pr), Vector::new(0.06, -0.02), |_| {}).translation;
    }
    eprintln!("raw rapier2d 0.36.1 steep 70deg ramp walk: left={pl:?} right={pr:?}");
}

#[test]
fn character_flat_floor_sweep_does_not_sink_at_both_scales() {
    for lu in [1.0_f32, DEFAULT_LENGTH_UNIT] {
        let mut e = engine_with(Physics2DConfig::pixels(lu));
        e.world_mut().spawn((
            Transform::from_position(vec2(0.0, -0.5 * lu)),
            RigidBody2D::fixed(),
            Collider2D::cuboid(15.0 * lu, 0.5 * lu),
        ));
        e.run_frames(1, DT as f64);
        let p = e.resources().get::<Physics2D>().unwrap();
        let filter = QueryFilter2D::new();

        for raw_offset in OFFSETS {
            let offset = raw_offset * lu;
            for snap in [Some(0.25 * lu), None] {
                for step_height in [Some(0.35 * lu), None] {
                    let ctrl = CharacterController2D {
                        half_height: 0.55 * lu,
                        radius: 0.35 * lu,
                        offset,
                        snap_to_ground: snap,
                        step_height,
                        step_min_width: 0.15 * lu,
                        ..CharacterController2D::default()
                    };
                    let half_h = ctrl.total_height() * 0.5;
                    let max_drift = offset + 1e-3 * lu;

                    for raw_dy in DYS {
                        let dy = raw_dy * lu;
                        let mut pos = vec2(0.0, half_h + offset);
                        for step in 0..600 {
                            let res = ctrl.move_pure(&p, pos, vec2(0.0, dy), DT, &filter).unwrap();
                            pos = res.position;
                            let feet = pos.y - half_h;
                            assert!(
                                feet >= -1e-3 * lu && feet <= max_drift,
                                "lu={lu} offset={offset} snap={snap:?} step={step_height:?} dy={dy} iter={step} feet={feet}"
                            );
                            assert!(res.grounded, "lu={lu} lost grounded: offset={offset} dy={dy} iter={step}");
                        }
                    }

                    // Integrated gravity while grounded.
                    let mut pos = vec2(0.0, half_h + offset);
                    let mut vy = 0.0_f32;
                    for step in 0..600 {
                        vy = (vy - 9.81 * lu * DT).max(-20.0 * lu);
                        let res = ctrl.move_pure(&p, pos, vec2(0.0, vy * DT), DT, &filter).unwrap();
                        pos = res.position;
                        let feet = pos.y - half_h;
                        assert!(feet >= -1e-3 * lu && feet <= max_drift, "lu={lu} gravity drift iter={step} feet={feet}");
                        assert!(res.grounded, "lu={lu} lost grounded under gravity iter={step}");
                    }
                }
            }
        }
    }
}

#[test]
fn character_walking_on_all_floor_shapes_does_not_sink() {
    for kind in ["box", "segment", "polyline", "heightfield", "trimesh"] {
        let mut e = engine_with(Physics2DConfig::meters());
        match kind {
            "box" => {
                e.world_mut().spawn((Transform::from_position(vec2(0.0, -0.5)), RigidBody2D::fixed(), Collider2D::cuboid(15.0, 0.5)));
            }
            "segment" => {
                e.world_mut().spawn((Transform::default(), RigidBody2D::fixed(), Collider2D::segment(vec2(-15.0, 0.0), vec2(15.0, 0.0))));
            }
            "polyline" => {
                e.world_mut().spawn((
                    Transform::default(),
                    RigidBody2D::fixed(),
                    Collider2D::polyline(vec![vec2(-15.0, 0.0), vec2(0.0, 0.0), vec2(15.0, 0.0)], None),
                ));
            }
            "heightfield" => {
                e.world_mut().spawn((Transform::default(), RigidBody2D::fixed(), Collider2D::heightfield(vec![0.0; 6], vec2(30.0, 1.0))));
            }
            "trimesh" => {
                e.world_mut().spawn((
                    Transform::default(),
                    RigidBody2D::fixed(),
                    Collider2D::trimesh(vec![vec2(-15.0, 0.0), vec2(15.0, 0.0), vec2(0.0, -2.0)], vec![[0, 1, 2]]),
                ));
            }
            _ => unreachable!(),
        }
        e.run_frames(1, DT as f64);
        let p = e.resources().get::<Physics2D>().unwrap();
        let filter = QueryFilter2D::new();
        for offset in OFFSETS {
            let ctrl = CharacterController2D { half_height: 0.55, radius: 0.35, offset, snap_to_ground: Some(0.25), ..Default::default() };
            let half_h = ctrl.total_height() * 0.5;
            let mut pos = vec2(0.0, half_h + offset);
            for step in 0..400 {
                let dx = if (step / 100) % 2 == 0 { 0.04 } else { -0.04 };
                let res = ctrl.move_pure(&p, pos, vec2(dx, -0.02), DT, &filter).unwrap();
                pos = res.position;
                let feet = pos.y - half_h;
                assert!(feet >= -1e-3 && feet <= offset + 1e-3, "{kind} offset={offset} step={step} feet={feet}");
                assert!(res.grounded, "{kind} lost grounded: offset={offset} step={step}");
            }
        }
    }
}

#[test]
fn slopes_walls_and_stairs_are_symmetric_left_and_right() {
    let mut e = engine_with(Physics2DConfig::meters());
    e.world_mut().spawn((Transform::from_position(vec2(0.0, -0.5)), RigidBody2D::fixed(), Collider2D::cuboid(30.0, 0.5)));
    // Walkable 25-degree ramps on both sides.
    e.world_mut().spawn((
        Transform { position: vec2(5.0, 0.5), rotation: 25.0_f32.to_radians(), scale: Vec2::ONE },
        RigidBody2D::fixed(),
        Collider2D::cuboid(3.0, 0.1),
    ));
    e.world_mut().spawn((
        Transform { position: vec2(-5.0, 0.5), rotation: -25.0_f32.to_radians(), scale: Vec2::ONE },
        RigidBody2D::fixed(),
        Collider2D::cuboid(3.0, 0.1),
    ));
    // Steep 70-degree walls on both sides (farther out).
    e.world_mut().spawn((
        Transform { position: vec2(12.0, 2.0), rotation: 70.0_f32.to_radians(), scale: Vec2::ONE },
        RigidBody2D::fixed(),
        Collider2D::cuboid(3.0, 0.2),
    ));
    e.world_mut().spawn((
        Transform { position: vec2(-12.0, 2.0), rotation: -70.0_f32.to_radians(), scale: Vec2::ONE },
        RigidBody2D::fixed(),
        Collider2D::cuboid(3.0, 0.2),
    ));
    // Steps on both sides.
    e.world_mut().spawn((Transform::from_position(vec2(20.0, 0.12)), RigidBody2D::fixed(), Collider2D::cuboid(0.8, 0.12)));
    e.world_mut().spawn((Transform::from_position(vec2(-20.0, 0.12)), RigidBody2D::fixed(), Collider2D::cuboid(0.8, 0.12)));
    e.run_frames(1, DT as f64);

    let p = e.resources().get::<Physics2D>().unwrap();
    let ctrl = CharacterController2D::new(0.55, 0.35);
    let half_h = ctrl.total_height() * 0.5;
    let filter = QueryFilter2D::new();

    // 1. Climb left and right 25-deg ramps symmetrically.
    let mut pr = vec2(2.0, half_h + ctrl.offset);
    let mut pl = vec2(-2.0, half_h + ctrl.offset);
    for _ in 0..80 {
        pr = ctrl.move_pure(&p, pr, vec2(0.05, -0.02), DT, &filter).unwrap().position;
        pl = ctrl.move_pure(&p, pl, vec2(-0.05, -0.02), DT, &filter).unwrap().position;
    }
    assert!(pr.y > half_h + 0.5 && pl.y > half_h + 0.5, "ramps not climbed: pr={pr:?} pl={pl:?}");
    assert!((pr.y - pl.y).abs() < 0.05, "left/right ramp asymmetry: pr={pr:?} pl={pl:?}");

    // 2. Blocked by BOTH steep 70-deg slopes (no climbing right-facing wall!).
    let mut wr = vec2(9.5, half_h + ctrl.offset);
    let mut wl = vec2(-9.5, half_h + ctrl.offset);
    for _ in 0..100 {
        wr = ctrl.move_pure(&p, wr, vec2(0.06, -0.02), DT, &filter).unwrap().position;
        wl = ctrl.move_pure(&p, wl, vec2(-0.06, -0.02), DT, &filter).unwrap().position;
    }
    assert!(wr.y < half_h + 0.25 && wl.y < half_h + 0.25, "climbed steep 70-deg wall! wr={wr:?} wl={wl:?}");
    assert!((wr.x.abs() - wl.x.abs()).abs() < 0.05, "left/right steep wall asymmetry: wr={wr:?} wl={wl:?}");

    // 3. Step up symmetrically on both sides.
    let mut sr = vec2(18.6, half_h + ctrl.offset);
    let mut sl = vec2(-18.6, half_h + ctrl.offset);
    let mut max_yr = 0.0_f32;
    let mut max_yl = 0.0_f32;
    for _ in 0..60 {
        sr = ctrl.move_pure(&p, sr, vec2(0.05, -0.02), DT, &filter).unwrap().position;
        sl = ctrl.move_pure(&p, sl, vec2(-0.05, -0.02), DT, &filter).unwrap().position;
        max_yr = max_yr.max(sr.y);
        max_yl = max_yl.max(sl.y);
    }
    assert!(max_yr - half_h > 0.2 && max_yl - half_h > 0.2, "did not climb stairs: max_yr={max_yr} max_yl={max_yl}");
    assert!((sr.x.abs() - sl.x.abs()).abs() < 0.02 && (sr.y - sl.y).abs() < 0.02, "left/right stair asymmetry: sr={sr:?} sl={sl:?}");
}

#[test]
fn crouch_headroom_push_dynamic_and_set_gravity_wakes_sleepers() {
    let mut e = engine_with(Physics2DConfig::meters());
    e.world_mut().spawn((Transform::from_position(vec2(0.0, -0.5)), RigidBody2D::fixed(), Collider2D::cuboid(10.0, 0.5)));
    e.world_mut().spawn((Transform::from_position(vec2(0.0, 1.5)), RigidBody2D::fixed(), Collider2D::cuboid(2.0, 0.2)));
    let crate_e = e.world_mut().spawn((Transform::from_position(vec2(4.0, 0.5)), RigidBody2D::dynamic(), Collider2D::cuboid(0.5, 0.5)));
    e.run_frames(180, DT as f64);

    // Crouch / stand headroom.
    {
        let p = e.resources().get::<Physics2D>().unwrap();
        let mut ctrl = CharacterController2D::from_total_height(1.0, 0.3).unwrap();
        let pos = vec2(0.0, 0.5 + ctrl.offset);
        assert!(!ctrl.can_stand(&p, pos, 1.8, &QueryFilter2D::new()).unwrap());
        assert!(ctrl.try_resize(&p, pos, 1.8, &QueryFilter2D::new()).unwrap().is_none());
        assert!(ctrl.can_stand(&p, vec2(6.0, 0.5 + ctrl.offset), 1.8, &QueryFilter2D::new()).unwrap());
    }

    // Push dynamic box.
    {
        let mut p = e.resources_mut().remove::<Physics2D>().unwrap();
        let ctrl = CharacterController2D { push_dynamic_bodies: true, mass: 80.0, ..CharacterController2D::new(0.55, 0.35) };
        let start_x = e.world().get::<&Transform>(crate_e).unwrap().position.x;
        let mut pos = vec2(3.0, ctrl.total_height() * 0.5 + ctrl.offset);
        for _ in 0..30 {
            let res = p.move_character(&ctrl, pos, vec2(0.08, -0.02), DT, &QueryFilter2D::new()).unwrap();
            pos = res.position;
            p.step_raw(DT);
        }
        let end_x = p.bodies().get(p.body_handle(crate_e).unwrap()).unwrap().translation().x;
        assert!(end_x > start_x + 0.5, "character did not push dynamic crate: {start_x} -> {end_x}");
        // Wait for sleep, then flip gravity and confirm it wakes.
        for _ in 0..240 {
            p.step_raw(DT);
        }
        assert_eq!(p.is_sleeping(crate_e), Some(true));
        p.set_gravity(vec2(0.0, 9.81)).unwrap();
        assert_eq!(p.is_sleeping(crate_e), Some(false), "set_gravity must wake sleeping bodies");
        e.resources_mut().insert(p);
    }
}

#[test]
fn character_30_vs_144_fps_parity() {
    fn run_at(fps: f64) -> Vec2 {
        let mut e = engine_with(Physics2DConfig::default());
        let lu = DEFAULT_LENGTH_UNIT;
        e.world_mut().spawn((
            Transform::from_position(vec2(0.0, -0.5 * lu)),
            RigidBody2D::fixed(),
            Collider2D::cuboid(20.0 * lu, 0.5 * lu),
        ));
        let ctrl = CharacterController2D::default();
        let half_h = ctrl.total_height() * 0.5;
        let pos_res = std::sync::Arc::new(std::sync::Mutex::new((vec2(0.0, half_h + ctrl.offset), 0.0_f32, true)));
        let pr = pos_res.clone();
        e.add_system(Stage::FixedUpdate, move |cx| {
            let dt = cx.time.fixed_delta();
            let Some(p) = cx.resources.get::<Physics2D>() else { return };
            let mut st = pr.lock().unwrap();
            if st.2 && st.1 <= 0.0 {
                st.1 = 6.0 * lu;
            }
            st.1 -= 9.81 * lu * dt;
            let res = ctrl.move_pure(&p, st.0, vec2(4.0 * lu * dt, st.1 * dt), dt, &QueryFilter2D::new()).unwrap();
            st.0 = res.position;
            st.2 = res.grounded;
            if st.2 && st.1 < 0.0 {
                st.1 = 0.0;
            }
        });
        let frames = (1.5 * fps) as usize;
        e.run_frames(frames, 1.0 / fps);
        pos_res.lock().unwrap().0
    }
    let p30 = run_at(30.0);
    let p144 = run_at(144.0);
    assert!((p30 - p144).length() < 10.0, "30 vs 144 fps diverged: p30={p30:?} p144={p144:?}");
}
