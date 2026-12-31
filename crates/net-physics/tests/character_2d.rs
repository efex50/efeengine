#![cfg(feature = "dim2")]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::*;
use efeengine_net_physics::*;
use efeengine_physics2d::*;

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

fn sample_arena(scale: f32, epoch: u32, reversed: bool) -> (StaticCollision2d, CharacterMotorConfig2d) {
    let phys_cfg = Physics2DConfig::pixels(scale);
    let motor_cfg = CharacterMotorConfig2d::pixels(scale);
    let mut cols = vec![
        // Flat floor.
        StaticCollider2d::new(1, vec2(0.0, -0.5 * scale), Collider2D::cuboid(20.0 * scale, 0.5 * scale)),
        // Walkable 30-degree ramp on the right.
        StaticCollider2d::new(2, vec2(6.0 * scale, 0.6 * scale), Collider2D::cuboid(3.0 * scale, 0.25 * scale))
            .with_rotation(30.0_f32.to_radians()),
        // One-way platform above the floor.
        StaticCollider2d::new(3, vec2(-2.0 * scale, 2.1 * scale), Collider2D::cuboid(3.0 * scale, 0.2 * scale).with_one_way(true)),
    ];
    if reversed {
        cols.reverse();
    }
    let world = StaticCollision2d::new(phys_cfg, epoch, cols).unwrap();
    (world, motor_cfg)
}

#[test]
fn motor_layout_input_validation_and_static_world_hash() {
    assert_eq!((size_of::<CharacterMotor2d>(), align_of::<CharacterMotor2d>()), (40, 4));

    let inp = CharacterInput2d { move_x: -0.5, jump_held: true, jump_pressed: true };
    let mut w = Writer::new();
    inp.encode(&mut w);
    assert_eq!(w.buf.len(), 5);
    assert_eq!(CharacterInput2d::decode(&mut Reader::new(&w.buf)).unwrap(), inp);

    // Out-of-range move_x and unknown flag bits are refused.
    let mut bad = Writer::new();
    bad.f32(2.0);
    bad.u8(0);
    assert!(CharacterInput2d::decode(&mut Reader::new(&bad.buf)).is_err());
    let mut bad_bits = Writer::new();
    bad_bits.f32(0.0);
    bad_bits.u8(0x80);
    assert!(CharacterInput2d::decode(&mut Reader::new(&bad_bits.buf)).is_err());

    let dup = StaticCollision2d::new(
        Physics2DConfig::meters(),
        0,
        [
            StaticCollider2d::new(7, vec2(0.0, 0.0), Collider2D::cuboid(1.0, 1.0)),
            StaticCollider2d::new(7, vec2(2.0, 0.0), Collider2D::cuboid(1.0, 1.0)),
        ],
    );
    assert!(dup.is_err());

    let (w1, m1) = sample_arena(32.0, 1, false);
    let (w2, m2) = sample_arena(32.0, 1, true);
    let (w3, _) = sample_arena(32.0, 2, false);
    let (w4, m4) = sample_arena(1.0, 1, false);
    assert_eq!(w1.content_hash(), w2.content_hash());
    assert_eq!(geometry_digest_2d(&w1, &m1), geometry_digest_2d(&w2, &m2));
    assert_ne!(w1.content_hash(), w3.content_hash());
    assert_ne!(geometry_digest_2d(&w1, &m1), geometry_digest_2d(&w4, &m4));
}

/// The digest decides whether a client may join. With the platform's `atan2` in it, a browser and
/// a native server disagreed about the same turned walls.
#[test]
fn digest_of_turned_walls_is_the_same_on_every_platform() {
    let mut world = World::new();
    let base = world.spawn((Transform { position: vec2(3.0, -2.0), rotation: 0.2294, scale: vec2(1.5, 0.75) },));
    for i in 0..40 {
        let t = Transform { position: vec2(i as f32, 1.0), rotation: i as f32 * 0.37, scale: Vec2::ONE };
        let wall = Collider2D::cuboid(1.0, 0.25);
        if i % 2 == 0 {
            world.spawn((t, wall));
        } else {
            world.spawn((t, wall, Parent::new(base)));
        }
    }
    let collision = StaticCollision2d::from_world(&world, Physics2DConfig::meters(), 1).unwrap();
    // the value of x86-64 Linux and of wasm32
    assert_eq!(collision.content_hash(), 4_804_766_519_808_630_706, "angles must go through libm, not through the platform");
}

#[test]
fn same_inputs_give_bit_exact_results_at_pixel_and_meter_scales() {
    for scale in [32.0_f32, 1.0_f32] {
        let (world_a, cfg) = sample_arena(scale, 0, false);
        let (world_b, _) = sample_arena(scale, 0, true);
        let start = vec2(-2.0 * scale, 1.2 * scale);
        let mut ma = CharacterMotor2d::at(start);
        let mut mb = CharacterMotor2d::at(start);
        for tick in 0..300u32 {
            let input = CharacterInput2d {
                move_x: if (tick / 40) % 2 == 0 { 1.0 } else { -0.6 },
                jump_held: tick % 50 < 20,
                jump_pressed: tick % 50 == 10,
            };
            predict_character_2d(&mut ma, input, &world_a, &cfg, DTF);
            predict_character_2d(&mut mb, input, &world_b, &cfg, DTF);
            assert_eq!(ma, mb, "scale={scale} diverged at tick {tick}");
        }
    }
}

#[test]
fn slopes_one_way_platforms_jump_coyote_buffer_and_ceiling_hit() {
    let lu = 32.0_f32;
    let phys_cfg = Physics2DConfig::pixels(lu);
    let mut motor_cfg = CharacterMotorConfig2d::pixels(lu);
    motor_cfg.jump_speed = 9.0 * lu;
    motor_cfg.coyote_ticks = 4;
    motor_cfg.jump_buffer_ticks = 4;

    let half_h = motor_cfg.controller.total_height() * 0.5;

    // 1. Walkable slope climbs cleanly and steep slope slides.
    let slope_world = StaticCollision2d::new(
        phys_cfg,
        0,
        [
            StaticCollider2d::new(1, vec2(0.0, -0.5 * lu), Collider2D::cuboid(20.0 * lu, 0.5 * lu)),
            StaticCollider2d::new(2, vec2(4.0 * lu, 0.8 * lu), Collider2D::cuboid(3.0 * lu, 0.25 * lu))
                .with_rotation(28.0_f32.to_radians()),
            StaticCollider2d::new(3, vec2(-5.0 * lu, 2.0 * lu), Collider2D::cuboid(3.0 * lu, 0.25 * lu))
                .with_rotation(-65.0_f32.to_radians()),
        ],
    )
    .unwrap();
    let mut m = CharacterMotor2d::at(vec2(1.0 * lu, half_h));
    for _ in 0..35 {
        predict_character_2d(&mut m, CharacterInput2d { move_x: 1.0, ..Default::default() }, &slope_world, &motor_cfg, DTF);
    }
    assert!(m.position[1] > half_h + 0.5 * lu, "failed to climb walkable slope: y={}", m.position[1]);
    assert!(m.is_grounded());

    // Steep slope sets sliding flag.
    let mut steep = CharacterMotor2d::at(vec2(-4.5 * lu, 3.8 * lu));
    let mut saw_slide = false;
    for _ in 0..40 {
        let r = predict_character_2d(&mut steep, CharacterInput2d::default(), &slope_world, &motor_cfg, DTF);
        saw_slide |= r.is_sliding_down_slope;
    }
    assert!(saw_slide, "steep slope should trigger sliding flag");

    // 2. One-way platform: jump up through it and land on top.
    let one_way_world = StaticCollision2d::new(
        phys_cfg,
        0,
        [
            StaticCollider2d::new(1, vec2(0.0, -0.5 * lu), Collider2D::cuboid(10.0 * lu, 0.5 * lu)),
            StaticCollider2d::new(2, vec2(0.0, 2.0 * lu), Collider2D::cuboid(4.0 * lu, 0.2 * lu).with_one_way(true)),
        ],
    )
    .unwrap();
    let mut ow = CharacterMotor2d::at(vec2(0.0, half_h));
    predict_character_2d(&mut ow, CharacterInput2d::default(), &one_way_world, &motor_cfg, DTF);
    assert!(ow.is_grounded());
    let mut max_y = ow.position[1];
    let mut landed_top = false;
    for t in 0..120 {
        let res = predict_character_2d(
            &mut ow,
            CharacterInput2d { jump_pressed: t == 0, jump_held: true, move_x: 0.0 },
            &one_way_world,
            &motor_cfg,
            DTF,
        );
        max_y = max_y.max(ow.position[1]);
        if t > 15 && res.grounded && ow.position[1] > 2.2 * lu + half_h - 4.0 {
            landed_top = true;
            break;
        }
    }
    assert!(max_y > 2.2 * lu + half_h, "did not pass upward through one-way platform: max_y={max_y}");
    assert!(landed_top, "did not land on top of one-way platform: y={}", ow.position[1]);

    // 3. Ceiling hit zeros upward velocity and sets flag.
    let ceil_world = StaticCollision2d::new(
        phys_cfg,
        0,
        [
            StaticCollider2d::new(1, vec2(0.0, -0.5 * lu), Collider2D::cuboid(10.0 * lu, 0.5 * lu)),
            StaticCollider2d::new(2, vec2(0.0, 2.5 * lu), Collider2D::cuboid(6.0 * lu, 0.3 * lu)),
        ],
    )
    .unwrap();
    let mut cm = CharacterMotor2d::at(vec2(0.0, half_h));
    predict_character_2d(&mut cm, CharacterInput2d::default(), &ceil_world, &motor_cfg, DTF);
    let mut hit_ceil = false;
    for t in 0..40 {
        let res =
            predict_character_2d(&mut cm, CharacterInput2d { jump_pressed: t == 0, ..Default::default() }, &ceil_world, &motor_cfg, DTF);
        if res.ceiling_hit {
            hit_ceil = true;
            assert_eq!(cm.velocity[1], 0.0);
            assert_ne!(cm.flags & MOTOR_FLAG_CEILING_HIT, 0);
            break;
        }
    }
    assert!(hit_ceil, "expected ceiling hit");

    // 4. Coyote time: works within coyote_ticks, fails after, and max_jumps = 1 forbids infinite air jump.
    let ledge_world =
        StaticCollision2d::new(phys_cfg, 0, [StaticCollider2d::new(1, vec2(0.0, -0.5 * lu), Collider2D::cuboid(1.0 * lu, 0.5 * lu))])
            .unwrap();
    let mut coyote_ok = CharacterMotor2d::at(vec2(0.95 * lu, half_h));
    predict_character_2d(&mut coyote_ok, CharacterInput2d::default(), &ledge_world, &motor_cfg, DTF);
    // Step right off the ledge until airborne.
    let mut air_ticks = 0u32;
    let mut tested_coyote = false;
    for _ in 0..40 {
        let r = predict_character_2d(&mut coyote_ok, CharacterInput2d { move_x: 1.0, ..Default::default() }, &ledge_world, &motor_cfg, DTF);
        if !r.grounded {
            air_ticks += 1;
            if air_ticks == 2 {
                let jr = predict_character_2d(
                    &mut coyote_ok,
                    CharacterInput2d { move_x: 1.0, jump_pressed: true, jump_held: true },
                    &ledge_world,
                    &motor_cfg,
                    DTF,
                );
                assert!(jr.jumped, "coyote jump should succeed 2 ticks after leaving ledge");
                tested_coyote = true;
                break;
            }
        }
    }
    assert!(tested_coyote, "never walked off ledge to test coyote jump");
    // Past coyote_ticks, jumping must fail with max_jumps = 1.
    let mut coyote_late = CharacterMotor2d::at(vec2(2.0 * lu, half_h));
    for _ in 0..10 {
        predict_character_2d(&mut coyote_late, CharacterInput2d::default(), &ledge_world, &motor_cfg, DTF);
    }
    assert!(!coyote_late.is_grounded() && coyote_late.coyote_ticks == 0);
    let late = predict_character_2d(
        &mut coyote_late,
        CharacterInput2d { jump_pressed: true, ..Default::default() },
        &ledge_world,
        &motor_cfg,
        DTF,
    );
    assert!(!late.jumped, "air jump must not fire after coyote expires when max_jumps == 1");

    // 5. Double jump (max_jumps = 2) allows exactly one air jump.
    let mut dj_cfg = motor_cfg;
    dj_cfg.max_jumps = 2;
    let mut dj = CharacterMotor2d::at(vec2(0.0, half_h));
    predict_character_2d(&mut dj, CharacterInput2d::default(), &ledge_world, &dj_cfg, DTF);
    assert!(
        predict_character_2d(&mut dj, CharacterInput2d { jump_pressed: true, ..Default::default() }, &ledge_world, &dj_cfg, DTF).jumped
    );
    assert!(
        predict_character_2d(&mut dj, CharacterInput2d { jump_pressed: true, ..Default::default() }, &ledge_world, &dj_cfg, DTF).jumped
    );
    assert!(
        !predict_character_2d(&mut dj, CharacterInput2d { jump_pressed: true, ..Default::default() }, &ledge_world, &dj_cfg, DTF).jumped
    );

    // 6a. Jump buffer expires when pressed too early (~10 ticks before landing with jump_buffer_ticks = 4).
    let mut jb_early = CharacterMotor2d::at(vec2(0.0, half_h + 4.0));
    let mut early_jumped = false;
    for t in 0..30 {
        let r = predict_character_2d(
            &mut jb_early,
            CharacterInput2d { jump_pressed: t == 0, ..Default::default() },
            &one_way_world,
            &motor_cfg,
            DTF,
        );
        early_jumped |= r.jumped;
    }
    assert!(!early_jumped, "jump pressed well before jump_buffer_ticks should expire");

    // 6b. Jump buffer triggers automatically on landing when pressed within jump_buffer_ticks.
    let mut jb_ok = CharacterMotor2d::at(vec2(0.0, half_h + 0.5));
    let mut auto_jumped = false;
    for t in 0..20 {
        let r = predict_character_2d(
            &mut jb_ok,
            CharacterInput2d { jump_pressed: t == 0, ..Default::default() },
            &one_way_world,
            &motor_cfg,
            DTF,
        );
        if r.jumped {
            auto_jumped = true;
            break;
        }
    }
    assert!(auto_jumped, "buffered jump should fire automatically on landing");

    // 7. Left-facing walkable slope climbs identically to right-facing slope (symmetric).
    let left_slope_world = StaticCollision2d::new(
        phys_cfg,
        0,
        [
            StaticCollider2d::new(1, vec2(0.0, -0.5 * lu), Collider2D::cuboid(20.0 * lu, 0.5 * lu)),
            StaticCollider2d::new(2, vec2(-4.0 * lu, 0.8 * lu), Collider2D::cuboid(3.0 * lu, 0.25 * lu))
                .with_rotation(-28.0_f32.to_radians()),
        ],
    )
    .unwrap();
    let mut ml = CharacterMotor2d::at(vec2(-lu, half_h));
    for _ in 0..35 {
        predict_character_2d(&mut ml, CharacterInput2d { move_x: -1.0, ..Default::default() }, &left_slope_world, &motor_cfg, DTF);
    }
    assert!((ml.position[1] - m.position[1]).abs() < 1e-3, "left vs right slope asymmetric: {} vs {}", ml.position[1], m.position[1]);
    assert!(ml.is_grounded());
}

#[derive(Clone)]
struct JumpCounter(Arc<AtomicU64>);

type ExtraStep = Arc<dyn Fn(&mut SimStep<'_, CharacterInput2d>) + Send + Sync>;

fn setup_char_pair(
    net: &SimNetwork,
    net_phys_cfg: NetPhysicsConfig,
    cfg: Config,
    extra_server_step: Option<ExtraStep>,
) -> (Engine, Engine, Arc<AtomicU64>, Arc<AtomicU64>) {
    let (arena_s, motor_cfg) = sample_arena(32.0, 1, false);
    let (arena_c, _) = sample_arena(32.0, 1, true);
    let half_h = motor_cfg.controller.total_height() * 0.5;
    let srv_jumps = Arc::new(AtomicU64::new(0));
    let cli_jumps = Arc::new(AtomicU64::new(0));

    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<CharacterInput2d>::server(net.server(), cfg.clone())).unwrap();
    server.add_plugin(NetPhysics2dPlugin::new(net_phys_cfg)).unwrap();
    server.insert_resource(arena_s);
    server.insert_resource(motor_cfg);
    server.insert_resource(JumpCounter(srv_jumps.clone()));
    server
        .on_join::<CharacterInput2d>(move |engine, _| {
            engine.world_mut().spawn((
                Replicated,
                PredictedCharacter,
                CharacterMotor2d::at(vec2(-64.0, half_h)),
                Transform::from_position(vec2(-64.0, half_h)),
            ))
        })
        .unwrap();
    server
        .set_simulation::<CharacterInput2d>(move |step| {
            let Some(mcfg) = step.resources.get::<CharacterMotorConfig2d>().map(|c| *c) else { return };
            let Ok(mut motor) = step.world.get::<&mut CharacterMotor2d>(step.entity).map(|m| *m) else { return };
            let col_res = step.resources.get::<StaticCollision2d>();
            let Some(collision) = col_res.as_deref() else { return };
            let res = predict_character_2d(&mut motor, *step.input, collision, &mcfg, step.dt);
            drop(col_res);
            if let Ok(mut slot) = step.world.get::<&mut CharacterMotor2d>(step.entity) {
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
    client.add_plugin(MultiplayerPlugin::<CharacterInput2d>::client(net.connect(), cfg)).unwrap();
    client.add_plugin(NetPhysics2dPlugin::new(net_phys_cfg)).unwrap();
    client.insert_resource(arena_c);
    client.insert_resource(motor_cfg);
    client.insert_resource(JumpCounter(cli_jumps.clone()));
    client
        .set_simulation::<CharacterInput2d>(|step| {
            let Some(mcfg) = step.resources.get::<CharacterMotorConfig2d>().map(|c| *c) else { return };
            let Ok(mut motor) = step.world.get::<&mut CharacterMotor2d>(step.entity).map(|m| *m) else { return };
            let col_res = step.resources.get::<StaticCollision2d>();
            let Some(collision) = col_res.as_deref() else { return };
            let res = predict_character_2d(&mut motor, *step.input, collision, &mcfg, step.dt);
            drop(col_res);
            if let Ok(mut slot) = step.world.get::<&mut CharacterMotor2d>(step.entity) {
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
    let avatar = client.resources().get::<ClientSession<CharacterInput2d>>()?.avatar()?;
    if client.world().get::<&PredictedCharacter>(avatar).is_err() {
        let _ = client.world_mut().insert_one(avatar, PredictedCharacter);
    }
    Some(avatar)
}

#[test]
fn rough_network_prediction_converges_without_duplicate_effects_and_history_stays_bounded() {
    let net = SimNetwork::new(rough(100, 30, 0.05), 55);
    let net_phys_cfg = NetPhysicsConfig::predict_local_character().with_teleport_distance(128.0);
    let (mut server, mut client, srv_jumps, cli_jumps) = setup_char_pair(&net, net_phys_cfg, Config::default(), None);

    // Join & settle.
    for _ in 0..40 {
        step_pair(&net, &mut server, &mut client);
    }
    let avatar = attach_predicted_marker(&mut client).expect("avatar");
    let start_x = client.world().get::<&CharacterMotor2d>(avatar).unwrap().position[0];

    // First frame after input moves immediately without waiting for RTT.
    client.resources_mut().get_mut::<LocalInput<CharacterInput2d>>().unwrap().0 = CharacterInput2d { move_x: 1.0, ..Default::default() };
    step_pair(&net, &mut server, &mut client);
    let next_x = client.world().get::<&CharacterMotor2d>(avatar).unwrap().position[0];
    assert!(next_x > start_x, "client did not predict immediately: {start_x} -> {next_x}");

    // Run 600 ticks (> 4x the 128-tick history window) moving and jumping across the ramp.
    for tick in 0..600u32 {
        let input = CharacterInput2d {
            move_x: if (tick / 90) % 2 == 0 { 1.0 } else { -1.0 },
            jump_held: tick % 80 < 20,
            jump_pressed: tick % 80 == 5,
        };
        client.resources_mut().get_mut::<LocalInput<CharacterInput2d>>().unwrap().0 = input;
        step_pair(&net, &mut server, &mut client);
    }

    // Stop moving and let the rough network drain.
    client.resources_mut().get_mut::<LocalInput<CharacterInput2d>>().unwrap().0 = CharacterInput2d::default();
    net.set_conditions(rough(10, 0, 0.0));
    for _ in 0..120 {
        step_pair(&net, &mut server, &mut client);
    }

    let srv_e = server.world().query::<Entity>().with::<&PredictedCharacter>().iter().next().unwrap();
    let srv_m = *server.world().get::<&CharacterMotor2d>(srv_e).unwrap();
    let cli_m = *client.world().get::<&CharacterMotor2d>(avatar).unwrap();
    assert!((cli_m.position_vec() - srv_m.position_vec()).length() < 1.0, "client {:?} vs server {:?}", cli_m.position, srv_m.position);
    assert!(cli_jumps.load(Ordering::Relaxed) <= srv_jumps.load(Ordering::Relaxed) + 1, "duplicate jump effects detected");
    let stats = client.resources().get::<ClientSession<CharacterInput2d>>().unwrap().stats();
    assert!(stats.replayed_ticks <= 600 * 128);
    assert!(client.resources().get::<CharacterPresenter2d>().unwrap().offset(avatar).length() < 1.0);
}

#[test]
fn unpredicted_moving_platform_push_reconciles_smoothly_without_jitter() {
    let net = SimNetwork::new(rough(40, 0, 0.0), 61);
    let net_phys_cfg =
        NetPhysicsConfig::predict_local_character().with_teleport_distance(128.0).with_correction_time(Duration::from_millis(80));
    // Server adds +2 px/tick moving-platform displacement that the client does NOT predict.
    let push: ExtraStep = Arc::new(|step| {
        if step.tick > 30
            && step.tick <= 60
            && let Ok(mut m) = step.world.get::<&mut CharacterMotor2d>(step.entity)
        {
            m.position[0] += 2.0;
        }
    });
    let (mut server, mut client, _, _) = setup_char_pair(&net, net_phys_cfg, Config::default(), Some(push));

    for _ in 0..35 {
        step_pair(&net, &mut server, &mut client);
    }
    let avatar = attach_predicted_marker(&mut client).expect("avatar");
    let mut prev_gt = client.world().get::<&GlobalTransform>(avatar).unwrap().position();
    let mut max_offset = 0.0_f32;
    let mut max_step = 0.0_f32;

    for _ in 0..80 {
        step_pair(&net, &mut server, &mut client);
        let offset = client.resources().get::<CharacterPresenter2d>().unwrap().offset(avatar).length();
        max_offset = max_offset.max(offset);
        assert!(offset <= net_phys_cfg.teleport_distance);
        let gt = client.world().get::<&GlobalTransform>(avatar).unwrap().position();
        max_step = max_step.max((gt - prev_gt).length());
        prev_gt = gt;
        let tf = client.world().get::<&Transform>(avatar).unwrap().position;
        let motor = client.world().get::<&CharacterMotor2d>(avatar).unwrap().position_vec();
        assert!((tf - motor).length() < 1e-4, "visual offset leaked into simulation Transform");
    }

    assert!(client.resources().get::<CharacterPresenter2d>().unwrap().corrections() > 0, "expected smooth corrections");
    assert!(max_offset > 0.1, "expected nonzero visual offset smoothing");
    assert!(max_step < 10.0, "expected smooth presentation without huge jitter jump, max_step={max_step}");
    let srv_e = server.world().query::<Entity>().with::<&PredictedCharacter>().iter().next().unwrap();
    let srv_m = *server.world().get::<&CharacterMotor2d>(srv_e).unwrap();
    let cli_m = *client.world().get::<&CharacterMotor2d>(avatar).unwrap();
    assert!((cli_m.position_vec() - srv_m.position_vec()).length() < 1.0);
}

#[test]
fn teleport_and_geometry_epoch_change_and_history_gap_recover_safely() {
    let net = SimNetwork::new(rough(20, 0, 0.0), 73);
    let net_phys_cfg = NetPhysicsConfig::predict_local_character().with_teleport_distance(64.0);
    let (mut server, mut client, _, _) = setup_char_pair(&net, net_phys_cfg, Config::default(), None);

    for _ in 0..30 {
        step_pair(&net, &mut server, &mut client);
    }
    let avatar = attach_predicted_marker(&mut client).expect("avatar");
    let srv_e = server.world().query::<Entity>().with::<&PredictedCharacter>().iter().next().unwrap();

    // Server teleports character; client must snap with zero visual offset.
    server.world_mut().get::<&mut CharacterMotor2d>(srv_e).unwrap().teleport(vec2(150.0, 40.0), true);
    for _ in 0..20 {
        step_pair(&net, &mut server, &mut client);
    }
    assert!(client.resources().get::<CharacterPresenter2d>().unwrap().snaps() >= 1);
    assert_eq!(client.resources().get::<CharacterPresenter2d>().unwrap().offset(avatar), Vec2::ZERO);

    // Geometry epoch change clears any stale presentation state and increments snaps.
    let snaps_before = client.resources().get::<CharacterPresenter2d>().unwrap().snaps();
    let (new_arena, _) = sample_arena(32.0, 2, false);
    client.insert_resource(new_arena);
    step_pair(&net, &mut server, &mut client);
    assert!(client.resources().get::<CharacterPresenter2d>().unwrap().snaps() > snaps_before);

    // Stall longer than the 128-tick history window -> hard resync and recovery.
    let resyncs_before = client.resources().get::<ClientSession<CharacterInput2d>>().unwrap().stats().resyncs;
    net.stall(Duration::from_secs_f64(DT * 160.0));
    client.resources_mut().get_mut::<LocalInput<CharacterInput2d>>().unwrap().0 = CharacterInput2d { move_x: 1.0, ..Default::default() };
    for _ in 0..170 {
        step_pair(&net, &mut server, &mut client);
    }
    client.resources_mut().get_mut::<LocalInput<CharacterInput2d>>().unwrap().0 = CharacterInput2d::default();
    for _ in 0..40 {
        step_pair(&net, &mut server, &mut client);
    }
    let resyncs_after = client.resources().get::<ClientSession<CharacterInput2d>>().unwrap().stats().resyncs;
    assert!(resyncs_after > resyncs_before, "expected resync after >128-tick gap");
    let srv_pos = server.world().get::<&CharacterMotor2d>(srv_e).unwrap().position_vec();
    let cli_pos = client.world().get::<&CharacterMotor2d>(avatar).unwrap().position_vec();
    assert!((cli_pos - srv_pos).length() < 1.0, "did not converge after resync: {cli_pos} vs {srv_pos}");
}

#[test]
fn static_world_from_world_excludes_dynamic_and_sensors_and_proxy_pushes_box() {
    let mut engine = headless();
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
    engine.world_mut().spawn((Transform::from_position(vec2(0.0, -16.0)), RigidBody2D::fixed(), Collider2D::cuboid(300.0, 16.0)));
    engine.world_mut().spawn((Transform::from_position(vec2(0.0, 100.0)), Collider2D::cuboid(100.0, 16.0).with_sensor(true)));
    let dyn_box =
        engine.world_mut().spawn((Transform::from_position(vec2(48.0, 16.0)), RigidBody2D::dynamic(), Collider2D::cuboid(14.0, 14.0)));
    let char_e = engine.world_mut().spawn((
        Transform::from_position(vec2(0.0, 28.8)),
        RigidBody2D::kinematic_position(),
        Collider2D::capsule_y(0.55 * 32.0, 0.35 * 32.0),
    ));

    let static_world = StaticCollision2d::from_world(engine.world(), Physics2DConfig::pixels(32.0), 1).unwrap();
    assert_eq!(static_world.collider_count(), 1, "only fixed non-sensor collider belongs in static world");

    let motor_cfg = CharacterMotorConfig2d::pixels(32.0);
    let mut motor = CharacterMotor2d::at(vec2(0.0, motor_cfg.controller.total_height() * 0.5));
    engine.run_frames(2, DT);
    for _ in 0..40 {
        predict_character_2d(&mut motor, CharacterInput2d { move_x: 1.0, ..Default::default() }, &static_world, &motor_cfg, DTF);
        let mut phys = engine.resources_mut().remove::<Physics2D>().unwrap();
        sync_character_proxy_2d(engine.world_mut(), &mut phys, char_e, &motor).unwrap();
        engine.insert_resource(phys);
        engine.run_frames(1, DT);
    }
    let box_x = engine.world().get::<&Transform>(dyn_box).unwrap().position.x;
    assert!(box_x > 55.0, "kinematic proxy should push dynamic box on server, box_x={box_x}");
}
