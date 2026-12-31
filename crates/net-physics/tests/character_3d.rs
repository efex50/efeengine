#![cfg(feature = "dim3")]

use std::f32::consts::{FRAC_PI_2, PI};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use efeengine_core::math::{Quat, Vec3, vec3};
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::*;
use efeengine_net_physics::*;
use efeengine_physics3d::*;

const DT: f64 = 1.0 / 60.0;
const DTF: f32 = 1.0 / 60.0;

fn headless() -> Engine {
    Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).expect("headless engine")
}

fn rough(latency_ms: u64, jitter_ms: u64, loss: f64) -> Conditions {
    Conditions { latency: Duration::from_millis(latency_ms), jitter: Duration::from_millis(jitter_ms), loss, ..Conditions::default() }
}

fn step_pair(net: &SimNetwork, server: &mut Engine, client: &mut Engine) {
    net.advance(Duration::from_secs_f64(DT));
    server.run_frames(1, DT);
    client.run_frames(1, DT);
}

fn sample_arena(epoch: u32, reversed: bool) -> (StaticCollision3d, CharacterMotorConfig3d) {
    let phys_cfg = Physics3DConfig::default();
    let motor_cfg = CharacterMotorConfig3d::meters();
    let run = 3.0_f32;
    let rise = 1.4_f32;
    let angle = rise.atan2(run);
    let ramp_half_z = run.hypot(rise) * 0.5;
    let ramp_hy = 0.25_f32;
    let ramp_normal = vec3(0.0, angle.cos(), angle.sin());
    let ramp_center = vec3(4.5, rise * 0.5, -3.1) - ramp_normal * ramp_hy;

    let mut cols = vec![
        // Flat floor (`y = 0` top surface).
        StaticCollider3d::new(1, vec3(0.0, -0.5, 0.0), Collider3D::cuboid(20.0, 0.5, 20.0)),
        // 5-step stairs along -Z at x = -4.5 (each rise 0.28 m < step_height 0.35 m).
        StaticCollider3d::new(2, vec3(-4.5, 0.14, -2.0), Collider3D::cuboid(1.5, 0.14, 0.4)),
        StaticCollider3d::new(3, vec3(-4.5, 0.28, -2.8), Collider3D::cuboid(1.5, 0.28, 0.4)),
        StaticCollider3d::new(4, vec3(-4.5, 0.42, -3.6), Collider3D::cuboid(1.5, 0.42, 0.4)),
        StaticCollider3d::new(5, vec3(-4.5, 0.56, -4.4), Collider3D::cuboid(1.5, 0.56, 0.4)),
        StaticCollider3d::new(6, vec3(-4.5, 0.70, -6.0), Collider3D::cuboid(1.5, 0.70, 1.2)),
        // Walkable ~25-degree ramp along -Z at x = +4.5.
        StaticCollider3d::new(7, ramp_center, Collider3D::cuboid(1.5, ramp_hy, ramp_half_z)).with_rotation(Quat::from_rotation_x(angle)),
        StaticCollider3d::new(8, vec3(4.5, 0.70, -6.0), Collider3D::cuboid(1.5, 0.70, 1.4)),
    ];
    if reversed {
        cols.reverse();
    }
    let world = StaticCollision3d::new(phys_cfg, epoch, cols).unwrap();
    (world, motor_cfg)
}

#[test]
fn motor3d_layout_input_validation_yaw_interpolation_and_static_world_hash() {
    assert_eq!((size_of::<CharacterMotor3d>(), align_of::<CharacterMotor3d>()), (52, 4));

    let inp = CharacterInput3d { move_x: -0.5, move_z: 0.75, yaw: 1.2, jump_held: true, jump_pressed: true };
    let mut w = Writer::new();
    inp.encode(&mut w);
    assert_eq!(w.buf.len(), 13);
    assert_eq!(CharacterInput3d::decode(&mut Reader::new(&w.buf)).unwrap(), inp);

    // Out-of-range axes, out-of-range yaw, and unknown flag bits are refused.
    for (mx, mz, yaw, bits) in
        [(2.0, 0.0, 0.0, 0), (0.0, -1.5, 0.0, 0), (0.0, 0.0, PI + 0.5, 0), (0.0, 0.0, f32::NAN, 0), (0.0, 0.0, 0.0, 0x80)]
    {
        let mut bad = Writer::new();
        bad.f32(mx);
        bad.f32(mz);
        bad.f32(yaw);
        bad.u8(bits);
        assert!(CharacterInput3d::decode(&mut Reader::new(&bad.buf)).is_err());
    }

    // Shortest-arc yaw interpolation across +-PI boundary and snap on discontinuity.
    let a = CharacterMotor3d::at_with_yaw(vec3(0.0, 1.0, 0.0), PI - 0.1);
    let b = CharacterMotor3d::at_with_yaw(vec3(2.0, 1.0, 0.0), -PI + 0.1);
    let mid = interpolate_motor_3d(a, b, 0.5);
    assert!((mid.position[0] - 1.0).abs() < 1e-5);
    assert!(mid.yaw.abs() > PI - 0.05, "yaw did not wrap across +-PI: {}", mid.yaw);
    let mut jumped = b;
    jumped.discontinuity = 1;
    assert_eq!(interpolate_motor_3d(a, jumped, 0.1), jumped);

    // Duplicate IDs and invalid rotation quaternions are rejected.
    assert!(
        StaticCollision3d::new(
            Physics3DConfig::default(),
            0,
            [
                StaticCollider3d::new(7, Vec3::ZERO, Collider3D::cuboid(1.0, 1.0, 1.0)),
                StaticCollider3d::new(7, vec3(2.0, 0.0, 0.0), Collider3D::cuboid(1.0, 1.0, 1.0)),
            ],
        )
        .is_err()
    );
    assert!(
        StaticCollision3d::new(
            Physics3DConfig::default(),
            0,
            [StaticCollider3d::new(1, Vec3::ZERO, Collider3D::cuboid(1.0, 1.0, 1.0)).with_rotation(Quat::from_xyzw(0.0, 0.0, 0.0, 0.0))],
        )
        .is_err()
    );

    let (w1, m1) = sample_arena(1, false);
    let (w2, m2) = sample_arena(1, true);
    let (w3, _) = sample_arena(2, false);
    let mut m3 = m1;
    m3.move_speed += 1.0;
    assert_eq!(w1.content_hash(), w2.content_hash());
    assert_eq!(geometry_digest_3d(&w1, &m1), geometry_digest_3d(&w2, &m2));
    assert_ne!(w1.content_hash(), w3.content_hash());
    assert_ne!(geometry_digest_3d(&w1, &m1), geometry_digest_3d(&w1, &m3));
}

/// `Quat::from_rotation_y` gives other last bits in a browser than on a native server.
#[test]
fn digest_ignores_the_last_bits_of_a_rotation() {
    let digest = |rotation| {
        let wall = StaticCollider3d::new(1, Vec3::ZERO, Collider3D::cuboid(1.0, 1.0, 1.0)).with_rotation(rotation);
        StaticCollision3d::new(Physics3DConfig::default(), 0, [wall]).unwrap().content_hash()
    };
    let q = Quat::from_rotation_y(0.7);
    let other = Quat::from_xyzw(q.x, f32::from_bits(q.y.to_bits() + 1), q.z, f32::from_bits(q.w.to_bits() - 1));
    assert_eq!(digest(q), digest(other));
    assert_ne!(digest(q), digest(Quat::from_rotation_y(0.701)));
}

#[test]
fn same_inputs_give_bit_exact_results_and_yaw_controls_direction() {
    let (world_a, cfg) = sample_arena(0, false);
    let (world_b, _) = sample_arena(0, true);
    let half_h = cfg.controller.total_height() * 0.5;

    // Identical inputs against identically built worlds (reversed collider input order) are bit-equal.
    let start = vec3(0.0, half_h + 0.01, 2.0);
    let mut ma = CharacterMotor3d::at(start);
    let mut mb = CharacterMotor3d::at(start);
    for tick in 0..300u32 {
        let input = CharacterInput3d {
            move_x: if (tick / 50) % 2 == 0 { 0.7 } else { -0.5 },
            move_z: 1.0,
            yaw: (tick as f32 * 0.03).sin() * 1.4,
            jump_held: tick % 60 < 20,
            jump_pressed: tick % 60 == 4,
        };
        let ra = predict_character_3d(&mut ma, input, &world_a, &cfg, DTF);
        let rb = predict_character_3d(&mut mb, input, &world_b, &cfg, DTF);
        assert_eq!(ma.position.map(f32::to_bits), mb.position.map(f32::to_bits));
        assert_eq!(ma.velocity.map(f32::to_bits), mb.velocity.map(f32::to_bits));
        assert_eq!(ma.yaw.to_bits(), mb.yaw.to_bits());
        assert_eq!(ma.grounded, mb.grounded);
        assert_eq!(ma.jumps_left, mb.jumps_left);
        assert_eq!(ma.coyote_ticks, mb.coyote_ticks);
        assert_eq!(ma.jump_buffer_ticks, mb.jump_buffer_ticks);
        assert_eq!(ma.flags, mb.flags);
        assert_eq!(ra.jumped, rb.jumped);
    }

    // View yaw = 0 faces -Z; yaw = +PI/2 turns left and faces -X; diagonal speed is clamped to unit.
    let run_forward = |yaw: f32, mx: f32, mz: f32| {
        let mut m = CharacterMotor3d::at_with_yaw(vec3(0.0, half_h, 0.0), yaw);
        let inp = CharacterInput3d { move_x: mx, move_z: mz, yaw, ..Default::default() };
        for _ in 0..30 {
            predict_character_3d(&mut m, inp, &world_a, &cfg, DTF);
        }
        m.position_vec()
    };
    let p_fwd0 = run_forward(0.0, 0.0, 1.0);
    let p_fwd90 = run_forward(FRAC_PI_2, 0.0, 1.0);
    let p_strafe0 = run_forward(0.0, 1.0, 0.0);
    let p_diag = run_forward(0.0, 1.0, 1.0);
    assert!(p_fwd0.z < -2.0 && p_fwd0.x.abs() < 1e-3, "yaw=0 forward should move along -Z: {p_fwd0}");
    assert!(p_fwd90.x < -2.0 && p_fwd90.z.abs() < 1e-3, "yaw=+PI/2 forward should move along -X: {p_fwd90}");
    assert!(p_strafe0.x > 2.0 && p_strafe0.z.abs() < 1e-3, "yaw=0 strafe right should move along +X: {p_strafe0}");
    let fwd_dist = Vec3::new(p_fwd0.x, 0.0, p_fwd0.z).length();
    let diag_dist = Vec3::new(p_diag.x, 0.0, p_diag.z).length();
    assert!((diag_dist - fwd_dist).abs() < 1e-2, "diagonal must not outrun cardinal: {diag_dist} vs {fwd_dist}");
}

#[test]
fn stairs_slopes_steep_slopes_ceilings_jump_coyote_buffer_and_snap() {
    let (arena, mut motor_cfg) = sample_arena(1, false);
    motor_cfg.coyote_ticks = 6;
    motor_cfg.jump_buffer_ticks = 4;
    let half_h = motor_cfg.controller.total_height() * 0.5;

    // 1. Climb up 5-step static stairs to y = 1.40 m landing platform (z in [-7.2, -4.8]).
    let mut stairs_m = CharacterMotor3d::at(vec3(-4.5, half_h, -0.5));
    for _ in 0..55 {
        predict_character_3d(&mut stairs_m, CharacterInput3d { move_z: 1.0, ..Default::default() }, &arena, &motor_cfg, DTF);
    }
    assert!(stairs_m.position[1] > half_h + 1.3, "did not climb 3D stairs: {:?}", stairs_m.position);
    assert!(
        stairs_m.is_grounded(),
        "should end grounded on top stair landing: pos={:?} vel={:?} flags={:#x}",
        stairs_m.position,
        stairs_m.velocity,
        stairs_m.flags
    );

    // 2. Walk back down the stairs -> snap_to_ground keeps character grounded without bouncing airborne.
    let mut airborne_ticks_down = 0u32;
    for _ in 0..60 {
        let r = predict_character_3d(&mut stairs_m, CharacterInput3d { move_z: -1.0, ..Default::default() }, &arena, &motor_cfg, DTF);
        if !r.grounded {
            airborne_ticks_down += 1;
        }
    }
    assert!(stairs_m.position[1] < half_h + 0.15, "did not descend back to floor: {:?}", stairs_m.position);
    assert!(airborne_ticks_down <= 10, "lost ground snap descending stairs: airborne_ticks={airborne_ticks_down}");

    // 3. Walk up walkable ~25-degree ramp to y = 1.40 m landing platform (z in [-7.4, -4.6]).
    let mut ramp_m = CharacterMotor3d::at(vec3(4.5, half_h, -0.5));
    for _ in 0..55 {
        predict_character_3d(&mut ramp_m, CharacterInput3d { move_z: 1.0, ..Default::default() }, &arena, &motor_cfg, DTF);
    }
    assert!(ramp_m.position[1] > half_h + 1.3, "did not climb 3D ramp: {:?}", ramp_m.position);
    assert!(ramp_m.is_grounded());

    // Symmetric ramp climbing along +X and -X.
    let sym_world = StaticCollision3d::new(
        Physics3DConfig::default(),
        0,
        [
            StaticCollider3d::new(1, vec3(0.0, -0.5, 0.0), Collider3D::cuboid(20.0, 0.5, 20.0)),
            StaticCollider3d::new(2, vec3(4.0, 0.6, 0.0), Collider3D::cuboid(3.0, 0.25, 2.0))
                .with_rotation(Quat::from_rotation_z(28.0_f32.to_radians())),
            StaticCollider3d::new(3, vec3(-4.0, 0.6, 0.0), Collider3D::cuboid(3.0, 0.25, 2.0))
                .with_rotation(Quat::from_rotation_z(-28.0_f32.to_radians())),
        ],
    )
    .unwrap();
    let mut mr = CharacterMotor3d::at(vec3(1.0, half_h, 0.0));
    let mut ml = CharacterMotor3d::at(vec3(-1.0, half_h, 0.0));
    for _ in 0..45 {
        predict_character_3d(&mut mr, CharacterInput3d { move_x: 1.0, ..Default::default() }, &sym_world, &motor_cfg, DTF);
        predict_character_3d(&mut ml, CharacterInput3d { move_x: -1.0, ..Default::default() }, &sym_world, &motor_cfg, DTF);
    }
    assert!(mr.position[1] > half_h + 0.5 && (mr.position[1] - ml.position[1]).abs() < 1e-3, "asymmetric ramp climb: {mr:?} vs {ml:?}");

    // 4. Steep 60-degree slope triggers sliding and refuses to stay grounded on the slope.
    let steep_world = StaticCollision3d::new(
        Physics3DConfig::default(),
        0,
        [
            StaticCollider3d::new(1, vec3(0.0, -0.5, 0.0), Collider3D::cuboid(20.0, 0.5, 20.0)),
            StaticCollider3d::new(2, vec3(2.0, 1.5, 0.0), Collider3D::cuboid(3.0, 0.25, 2.0))
                .with_rotation(Quat::from_rotation_z(60.0_f32.to_radians())),
        ],
    )
    .unwrap();
    let mut ms = CharacterMotor3d::at(vec3(1.5, 3.4, 0.0));
    let mut saw_slide = false;
    let mut start_x = ms.position[0];
    let mut start_y = ms.position[1];
    for _ in 0..90 {
        let r = predict_character_3d(&mut ms, CharacterInput3d::default(), &steep_world, &motor_cfg, DTF);
        if r.is_sliding_down_slope && !saw_slide {
            start_x = ms.position[0];
            start_y = ms.position[1];
            saw_slide = true;
        }
    }
    assert!(saw_slide, "expected sliding down 60-degree slope, end={:?}", ms.position);
    assert!(
        ms.position[0] < start_x - 0.1 && ms.position[1] < start_y - 0.1,
        "character should slide down steep slope: from ({start_x}, {start_y}) to {:?}",
        ms.position
    );

    // 5. Low ceiling stops upward velocity and sets ceiling_hit flag.
    let ceil_world = StaticCollision3d::new(
        Physics3DConfig::default(),
        0,
        [
            StaticCollider3d::new(1, vec3(0.0, -0.5, 0.0), Collider3D::cuboid(10.0, 0.5, 10.0)),
            StaticCollider3d::new(2, vec3(0.0, 2.5, 0.0), Collider3D::cuboid(10.0, 0.2, 10.0)),
        ],
    )
    .unwrap();
    let mut mc = CharacterMotor3d::at(vec3(0.0, half_h, 0.0));
    predict_character_3d(&mut mc, CharacterInput3d::default(), &ceil_world, &motor_cfg, DTF);
    let mut hit_ceil = false;
    for t in 0..30 {
        let r = predict_character_3d(
            &mut mc,
            CharacterInput3d { jump_pressed: t == 0, jump_held: true, ..Default::default() },
            &ceil_world,
            &motor_cfg,
            DTF,
        );
        if r.ceiling_hit {
            hit_ceil = true;
            assert!(mc.velocity[1] <= 0.0, "ceiling hit must zero upward velocity");
            assert_ne!(mc.flags & MOTOR_FLAG_CEILING_HIT, 0);
            break;
        }
    }
    assert!(hit_ceil, "expected low ceiling hit during jump");

    // 6. Coyote time works within coyote_ticks and expires after.
    let ledge_world = StaticCollision3d::new(
        Physics3DConfig::default(),
        0,
        [StaticCollider3d::new(1, vec3(0.0, -0.5, 0.0), Collider3D::cuboid(2.0, 0.5, 2.0))],
    )
    .unwrap();
    let mut mcoy = CharacterMotor3d::at(vec3(1.9, half_h, 0.0));
    predict_character_3d(&mut mcoy, CharacterInput3d::default(), &ledge_world, &motor_cfg, DTF);
    assert!(mcoy.is_grounded());
    for _ in 0..10 {
        let r = predict_character_3d(&mut mcoy, CharacterInput3d { move_x: 1.0, ..Default::default() }, &ledge_world, &motor_cfg, DTF);
        if !r.grounded {
            break;
        }
    }
    assert!(!mcoy.is_grounded() && mcoy.coyote_ticks > 0);
    let r_coy =
        predict_character_3d(&mut mcoy, CharacterInput3d { jump_pressed: true, ..Default::default() }, &ledge_world, &motor_cfg, DTF);
    assert!(r_coy.jumped, "coyote jump should succeed shortly after leaving ledge");

    // 7. Double jump (max_jumps = 2) allows exactly one air jump.
    let mut dj_cfg = motor_cfg;
    dj_cfg.max_jumps = 2;
    let mut dj = CharacterMotor3d::at(vec3(0.0, half_h, 0.0));
    predict_character_3d(&mut dj, CharacterInput3d::default(), &ledge_world, &dj_cfg, DTF);
    assert!(
        predict_character_3d(&mut dj, CharacterInput3d { jump_pressed: true, ..Default::default() }, &ledge_world, &dj_cfg, DTF).jumped
    );
    assert!(
        predict_character_3d(&mut dj, CharacterInput3d { jump_pressed: true, ..Default::default() }, &ledge_world, &dj_cfg, DTF).jumped
    );
    assert!(
        !predict_character_3d(&mut dj, CharacterInput3d { jump_pressed: true, ..Default::default() }, &ledge_world, &dj_cfg, DTF).jumped
    );

    // 8a. Jump buffer pressed too early expires before landing.
    let mut jb_early = CharacterMotor3d::at(vec3(0.0, half_h + 4.0, 0.0));
    let mut early_jumped = false;
    for t in 0..30 {
        let r =
            predict_character_3d(&mut jb_early, CharacterInput3d { jump_pressed: t == 0, ..Default::default() }, &arena, &motor_cfg, DTF);
        early_jumped |= r.jumped;
    }
    assert!(!early_jumped, "jump pressed well before jump_buffer_ticks should expire");

    // 8b. Jump buffer triggers automatically on landing when pressed while still airborne within jump_buffer_ticks.
    let mut jb_ok = CharacterMotor3d::at(vec3(0.0, half_h + 0.5, 0.0));
    let mut pressed_airborne = false;
    let mut auto_jumped = false;
    for t in 0..30 {
        // Press once when still airborne and shortly above landing so the 4-tick jump buffer fires on landing.
        let r = predict_character_3d(&mut jb_ok, CharacterInput3d { jump_pressed: t == 15, ..Default::default() }, &arena, &motor_cfg, DTF);
        if t == 15 {
            assert!(!r.grounded && !r.jumped, "expected airborne buffer press at t=15, pos={:?}", jb_ok.position);
            pressed_airborne = true;
        } else if t > 15 && r.jumped {
            auto_jumped = true;
            break;
        }
    }
    assert!(pressed_airborne && auto_jumped, "buffered jump should fire automatically on landing");
}

#[derive(Clone)]
struct JumpCounter(Arc<AtomicU64>);

type ExtraStep = Arc<dyn Fn(&mut SimStep<'_, CharacterInput3d>) + Send + Sync>;

fn setup_char_pair_3d(
    net: &SimNetwork,
    net_phys_cfg: NetPhysicsConfig,
    cfg: Config,
    extra_server_step: Option<ExtraStep>,
) -> (Engine, Engine, Arc<AtomicU64>, Arc<AtomicU64>) {
    let (arena_s, motor_cfg) = sample_arena(1, false);
    let (arena_c, _) = sample_arena(1, true);
    let half_h = motor_cfg.controller.total_height() * 0.5;
    let srv_jumps = Arc::new(AtomicU64::new(0));
    let cli_jumps = Arc::new(AtomicU64::new(0));

    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<CharacterInput3d>::server(net.server(), cfg.clone())).unwrap();
    server.add_plugin(NetPhysics3dPlugin::new(net_phys_cfg)).unwrap();
    server.insert_resource(arena_s);
    server.insert_resource(motor_cfg);
    server.insert_resource(JumpCounter(srv_jumps.clone()));
    server
        .on_join::<CharacterInput3d>(move |engine, _| {
            engine.world_mut().spawn((
                Replicated,
                PredictedCharacter,
                CharacterMotor3d::at(vec3(-4.5, half_h, 0.5)),
                Transform3D::from_position(vec3(-4.5, half_h, 0.5)),
            ))
        })
        .unwrap();
    server
        .set_simulation::<CharacterInput3d>(move |step| {
            let Some(mcfg) = step.resources.get::<CharacterMotorConfig3d>().map(|c| *c) else { return };
            let Ok(mut motor) = step.world.get::<&mut CharacterMotor3d>(step.entity).map(|m| *m) else { return };
            let col_res = step.resources.get::<StaticCollision3d>();
            let Some(collision) = col_res.as_deref() else { return };
            let res = predict_character_3d(&mut motor, *step.input, collision, &mcfg, step.dt);
            drop(col_res);
            if let Ok(mut slot) = step.world.get::<&mut CharacterMotor3d>(step.entity) {
                *slot = motor;
            }
            if res.jumped {
                step.effect(|r| {
                    if let Some(c) = r.get::<JumpCounter>() {
                        c.0.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            if let Some(extra) = &extra_server_step {
                extra(step);
            }
        })
        .unwrap();

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<CharacterInput3d>::client(net.connect(), cfg)).unwrap();
    client.add_plugin(NetPhysics3dPlugin::new(net_phys_cfg)).unwrap();
    client.insert_resource(arena_c);
    client.insert_resource(motor_cfg);
    client.insert_resource(JumpCounter(cli_jumps.clone()));
    client
        .set_simulation::<CharacterInput3d>(|step| {
            let Some(mcfg) = step.resources.get::<CharacterMotorConfig3d>().map(|c| *c) else { return };
            let Ok(mut motor) = step.world.get::<&mut CharacterMotor3d>(step.entity).map(|m| *m) else { return };
            let col_res = step.resources.get::<StaticCollision3d>();
            let Some(collision) = col_res.as_deref() else { return };
            let res = predict_character_3d(&mut motor, *step.input, collision, &mcfg, step.dt);
            drop(col_res);
            if let Ok(mut slot) = step.world.get::<&mut CharacterMotor3d>(step.entity) {
                *slot = motor;
            }
            if res.jumped {
                step.effect(|r| {
                    if let Some(c) = r.get::<JumpCounter>() {
                        c.0.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        })
        .unwrap();

    (server, client, srv_jumps, cli_jumps)
}

fn attach_predicted_marker(client: &mut Engine) -> Option<Entity> {
    let avatar = client.resources().get::<ClientSession<CharacterInput3d>>()?.avatar()?;
    if client.world().get::<&PredictedCharacter>(avatar).is_err() {
        let _ = client.world_mut().insert_one(avatar, PredictedCharacter);
    }
    Some(avatar)
}

#[test]
fn rough_network_prediction_converges_without_duplicate_effects_and_history_stays_bounded() {
    let net = SimNetwork::new(rough(100, 30, 0.05), 55);
    let net_phys_cfg = NetPhysicsConfig::predict_local_character().with_teleport_distance(12.0);
    let (mut server, mut client, srv_jumps, cli_jumps) = setup_char_pair_3d(&net, net_phys_cfg, Config::default(), None);

    for _ in 0..40 {
        step_pair(&net, &mut server, &mut client);
    }
    let avatar = attach_predicted_marker(&mut client).expect("avatar");
    let start_z = client.world().get::<&CharacterMotor3d>(avatar).unwrap().position[2];

    // First frame after input predicts immediately without waiting for RTT.
    client.resources_mut().get_mut::<LocalInput<CharacterInput3d>>().unwrap().0 = CharacterInput3d { move_z: 1.0, ..Default::default() };
    step_pair(&net, &mut server, &mut client);
    let next_z = client.world().get::<&CharacterMotor3d>(avatar).unwrap().position[2];
    assert!(next_z < start_z, "client did not predict immediately: {start_z} -> {next_z}");

    // Walk up/down stairs and turn/jump across 600 ticks (> 4x the 128-tick history window).
    for tick in 0..600u32 {
        let input = CharacterInput3d {
            move_x: 0.0,
            move_z: if (tick / 90) % 2 == 0 { 1.0 } else { -1.0 },
            yaw: if (tick / 150) % 2 == 0 { 0.0 } else { 0.15 },
            jump_held: tick % 80 < 20,
            jump_pressed: tick % 80 == 5,
        };
        client.resources_mut().get_mut::<LocalInput<CharacterInput3d>>().unwrap().0 = input;
        step_pair(&net, &mut server, &mut client);
    }

    client.resources_mut().get_mut::<LocalInput<CharacterInput3d>>().unwrap().0 = CharacterInput3d::default();
    net.set_conditions(rough(10, 0, 0.0));
    for _ in 0..120 {
        step_pair(&net, &mut server, &mut client);
    }

    let srv_e = server.world().query::<Entity>().with::<&PredictedCharacter>().iter().next().unwrap();
    let srv_m = *server.world().get::<&CharacterMotor3d>(srv_e).unwrap();
    let cli_m = *client.world().get::<&CharacterMotor3d>(avatar).unwrap();
    assert!((cli_m.position_vec() - srv_m.position_vec()).length() < 0.25, "client {:?} vs server {:?}", cli_m.position, srv_m.position);
    assert!(cli_jumps.load(Ordering::Relaxed) <= srv_jumps.load(Ordering::Relaxed) + 1, "duplicate jump effects detected");
    let stats = client.resources().get::<ClientSession<CharacterInput3d>>().unwrap().stats();
    assert!(stats.replayed_ticks <= 600 * 128);
    assert!(client.resources().get::<CharacterPresenter3d>().unwrap().offset(avatar).length() < 0.25);
}

#[test]
fn unpredicted_moving_platform_push_reconciles_smoothly_in_3d() {
    let net = SimNetwork::new(rough(40, 0, 0.0), 61);
    let net_phys_cfg =
        NetPhysicsConfig::predict_local_character().with_teleport_distance(8.0).with_correction_time(Duration::from_millis(80));
    let push: ExtraStep = Arc::new(|step| {
        if step.tick > 30
            && step.tick <= 60
            && let Ok(mut m) = step.world.get::<&mut CharacterMotor3d>(step.entity)
        {
            m.position[0] += 0.12;
        }
    });
    let (mut server, mut client, _, _) = setup_char_pair_3d(&net, net_phys_cfg, Config::default(), Some(push));

    for _ in 0..35 {
        step_pair(&net, &mut server, &mut client);
    }
    let avatar = attach_predicted_marker(&mut client).expect("avatar");
    // Attach a child entity to confirm visual offsets shift descendants too.
    let child = client.world_mut().spawn((Parent::new(avatar), Transform3D::from_position(vec3(0.0, 1.0, 0.0))));
    client.run_frames(1, DT);
    let mut prev_gt = client.world().get::<&GlobalTransform3D>(avatar).unwrap().position();
    let mut max_offset = 0.0_f32;
    let mut max_step = 0.0_f32;

    for _ in 0..80 {
        step_pair(&net, &mut server, &mut client);
        let offset = client.resources().get::<CharacterPresenter3d>().unwrap().offset(avatar).length();
        max_offset = max_offset.max(offset);
        assert!(offset <= net_phys_cfg.teleport_distance);
        let gt = client.world().get::<&GlobalTransform3D>(avatar).unwrap().position();
        let child_gt = client.world().get::<&GlobalTransform3D>(child).unwrap().position();
        assert!((child_gt - (gt + vec3(0.0, 1.0, 0.0))).length() < 1e-4, "child did not inherit 3D visual offset");
        max_step = max_step.max((gt - prev_gt).length());
        prev_gt = gt;
        let tf = Vec3::from_array(client.world().get::<&Transform3D>(avatar).unwrap().position);
        let motor = client.world().get::<&CharacterMotor3d>(avatar).unwrap().position_vec();
        assert!((tf - motor).length() < 1e-4, "visual offset leaked into simulation Transform3D");
    }

    assert!(client.resources().get::<CharacterPresenter3d>().unwrap().corrections() > 0, "expected smooth corrections");
    assert!(max_offset > 0.02, "expected nonzero visual offset smoothing");
    assert!(max_step < 0.8, "expected smooth presentation without huge jitter jump, max_step={max_step}");
    let srv_e = server.world().query::<Entity>().with::<&PredictedCharacter>().iter().next().unwrap();
    let srv_m = *server.world().get::<&CharacterMotor3d>(srv_e).unwrap();
    let cli_m = *client.world().get::<&CharacterMotor3d>(avatar).unwrap();
    assert!((cli_m.position_vec() - srv_m.position_vec()).length() < 0.15);
}

#[test]
fn teleport_and_geometry_epoch_change_and_history_gap_recover_safely_3d() {
    let net = SimNetwork::new(rough(20, 0, 0.0), 73);
    let net_phys_cfg = NetPhysicsConfig::predict_local_character().with_teleport_distance(5.0);
    let (mut server, mut client, _, _) = setup_char_pair_3d(&net, net_phys_cfg, Config::default(), None);

    for _ in 0..30 {
        step_pair(&net, &mut server, &mut client);
    }
    let avatar = attach_predicted_marker(&mut client).expect("avatar");
    let srv_e = server.world().query::<Entity>().with::<&PredictedCharacter>().iter().next().unwrap();

    // Server teleports character; client must snap with zero visual offset.
    server.world_mut().get::<&mut CharacterMotor3d>(srv_e).unwrap().teleport(vec3(6.0, 2.0, 4.0), true);
    for _ in 0..20 {
        step_pair(&net, &mut server, &mut client);
    }
    assert!(client.resources().get::<CharacterPresenter3d>().unwrap().snaps() >= 1);
    assert_eq!(client.resources().get::<CharacterPresenter3d>().unwrap().offset(avatar), Vec3::ZERO);

    // Geometry epoch change clears any stale presentation state and increments snaps.
    let snaps_before = client.resources().get::<CharacterPresenter3d>().unwrap().snaps();
    let (new_arena, _) = sample_arena(2, false);
    client.insert_resource(new_arena);
    step_pair(&net, &mut server, &mut client);
    assert!(client.resources().get::<CharacterPresenter3d>().unwrap().snaps() > snaps_before);

    // Stall longer than the 128-tick history window -> hard resync and recovery.
    let resyncs_before = client.resources().get::<ClientSession<CharacterInput3d>>().unwrap().stats().resyncs;
    net.stall(Duration::from_secs_f64(DT * 160.0));
    client.resources_mut().get_mut::<LocalInput<CharacterInput3d>>().unwrap().0 = CharacterInput3d { move_x: 1.0, ..Default::default() };
    for _ in 0..170 {
        step_pair(&net, &mut server, &mut client);
    }
    client.resources_mut().get_mut::<LocalInput<CharacterInput3d>>().unwrap().0 = CharacterInput3d::default();
    for _ in 0..40 {
        step_pair(&net, &mut server, &mut client);
    }
    let resyncs_after = client.resources().get::<ClientSession<CharacterInput3d>>().unwrap().stats().resyncs;
    assert!(resyncs_after > resyncs_before, "expected resync after >128-tick gap");
    let srv_pos = server.world().get::<&CharacterMotor3d>(srv_e).unwrap().position_vec();
    let cli_pos = client.world().get::<&CharacterMotor3d>(avatar).unwrap().position_vec();
    assert!((cli_pos - srv_pos).length() < 0.25, "did not converge after resync: {cli_pos} vs {srv_pos}");
}

#[test]
fn static_world_from_world_3d_excludes_dynamic_and_sensors_and_proxy_pushes_box() {
    let mut engine = headless();
    engine.add_plugin(Physics3DPlugin::new()).unwrap();
    let root = engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed()));
    engine.world_mut().spawn((Parent::new(root), Transform3D::default(), Collider3D::cuboid(15.0, 0.5, 15.0)));
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, 3.0, 0.0)), Collider3D::cuboid(3.0, 1.0, 3.0).with_sensor(true)));
    let dyn_box = engine.world_mut().spawn((
        Transform3D::from_position(vec3(2.0, 0.45, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::cuboid(0.45, 0.45, 0.45),
    ));
    let char_e = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.9, 0.0)),
        RigidBody3D::kinematic_position(),
        Collider3D::capsule_y(0.55, 0.35),
    ));

    let static_world = StaticCollision3d::from_world(engine.world(), Physics3DConfig::default(), 1).unwrap();
    assert_eq!(static_world.collider_count(), 1, "only fixed non-sensor collider belongs in static world");

    let motor_cfg = CharacterMotorConfig3d::meters();
    let mut motor = CharacterMotor3d::at(vec3(0.0, motor_cfg.controller.total_height() * 0.5, 0.0));
    engine.run_frames(2, DT);
    for _ in 0..45 {
        predict_character_3d(&mut motor, CharacterInput3d { move_x: 1.0, ..Default::default() }, &static_world, &motor_cfg, DTF);
        let mut phys = engine.resources_mut().remove::<Physics3D>().unwrap();
        sync_character_proxy_3d(engine.world_mut(), &mut phys, char_e, &motor).unwrap();
        engine.insert_resource(phys);
        engine.run_frames(1, DT);
    }
    let box_x = engine.world().get::<&Transform3D>(dyn_box).unwrap().position[0];
    assert!(box_x > 2.5, "kinematic proxy should push dynamic 3D box on server, box_x={box_x}");
}
