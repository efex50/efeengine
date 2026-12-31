//! Two-client virtual-network tests: latency, jitter, loss, immediate local prediction,
//! interpolated remote player and server dynamic boxes, teleport pad snap, handshake digest check,
//! and jump side effects firing once despite replays.

#![cfg(all(feature = "client", feature = "server", not(target_family = "wasm")))]

use std::time::Duration;

use efeengine_core::math::Vec3;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::{ClientSession, ClientStatus, MultiplayerPlugin, NetId, ServerSession};
use efeengine_net_physics::{CharacterInput3d, CharacterMotor3d, CharacterPresenter3d, NetPhysics3dPlugin};
use physics_net::client::{Options as ClientOptions, Steer, setup_with as setup_client};
use physics_net::server::{Kind, Options as ServerOptions, setup_with as setup_server};
use physics_net::{BOX_SPAWNS, FIXED_DT, JumpFx, Player, PushBox, TELEPORT_POS, net_config, net_physics_config};

fn headless() -> Engine {
    Engine::with_config(EngineConfig { fixed_dt: FIXED_DT, ..EngineConfig::headless() }).expect("headless engine")
}

fn rough(latency_ms: u64, jitter_ms: u64, loss: f64) -> Conditions {
    Conditions { latency: Duration::from_millis(latency_ms), jitter: Duration::from_millis(jitter_ms), loss, ..Conditions::default() }
}

fn client_opts() -> ClientOptions {
    ClientOptions { transport: "tcp".into(), connect: "127.0.0.1:0".into(), name: String::new(), bot: false, seconds: 0.0 }
}

fn step_all(net: &SimNetwork, server: &mut Engine, c0: &mut Engine, c1: &mut Engine) {
    net.advance(Duration::from_secs_f64(FIXED_DT));
    server.run_frames(1, FIXED_DT);
    c0.run_frames(1, FIXED_DT);
    c1.run_frames(1, FIXED_DT);
}

#[test]
fn two_clients_rough_network_predict_push_boxes_teleport_and_single_jump_fx() {
    let net = SimNetwork::new(rough(100, 30, 0.05), 42);
    let mut server = headless();
    let s_opts = ServerOptions { kind: Kind::Tcp, listen: "127.0.0.1:0".parse().unwrap(), max_players: 4, seconds: 0.0 };
    setup_server(&mut server, net.server(), &s_opts).unwrap();

    let mut c0 = headless();
    setup_client(&mut c0, net.connect(), &client_opts(), true).unwrap();
    let mut c1 = headless();
    setup_client(&mut c1, net.connect(), &client_opts(), true).unwrap();

    c0.insert_resource(Steer(CharacterInput3d::default()));
    c1.insert_resource(Steer(CharacterInput3d::default()));

    // Wait for both clients to join and settle.
    for _ in 0..90 {
        step_all(&net, &mut server, &mut c0, &mut c1);
    }
    assert_eq!(c0.resources().get::<ClientSession<CharacterInput3d>>().unwrap().status(), ClientStatus::Playing);
    assert_eq!(c1.resources().get::<ClientSession<CharacterInput3d>>().unwrap().status(), ClientStatus::Playing);

    let a0 = c0.resources().get::<ClientSession<CharacterInput3d>>().unwrap().avatar().expect("c0 avatar");
    let a1 = c1.resources().get::<ClientSession<CharacterInput3d>>().unwrap().avatar().expect("c1 avatar");

    // 1. Local prediction responds on the very first frame without waiting for RTT.
    let z_before = c0.world().get::<&CharacterMotor3d>(a0).unwrap().position[2];
    c0.insert_resource(Steer(CharacterInput3d { move_z: 1.0, ..Default::default() }));
    step_all(&net, &mut server, &mut c0, &mut c1);
    let z_after = c0.world().get::<&CharacterMotor3d>(a0).unwrap().position[2];
    assert!(z_after < z_before, "c0 did not predict immediately: {z_before} -> {z_after}");

    // 2. Drive c0 forward straight through box #2 (-1.3, 0.45, -2.0) while jumping 3 times.
    //    Drive c1 toward the teleport pad (0.0, 0.0, -7.5).
    //    A jump takes about 80 ticks, so every press finds c0 on the ground.
    let mut c0_jumps_sent = 0u64;
    for tick in 0..260u32 {
        let jump_pressed = [20, 115, 210].contains(&tick);
        if jump_pressed {
            c0_jumps_sent += 1;
        }
        c0.insert_resource(Steer(CharacterInput3d {
            move_x: 0.0,
            move_z: 1.0,
            yaw: 0.0,
            jump_held: [20, 115, 210].iter().any(|&t| (t..t + 15).contains(&tick)),
            jump_pressed,
        }));

        // Simple steering for c1 toward TELEPORT_POS.
        let p1 = c1.world().get::<&CharacterMotor3d>(a1).unwrap().position_vec();
        let tp1 = c1.world().get::<&Player>(a1).unwrap().teleports;
        let steer1 = if tp1 == 0 {
            let to_pad = TELEPORT_POS - p1;
            let flat = Vec3::new(to_pad.x, 0.0, to_pad.z);
            let dir = flat.normalize_or_zero();
            CharacterInput3d { move_x: dir.x, move_z: -dir.z, yaw: 0.0, ..Default::default() }
        } else {
            CharacterInput3d::default()
        };
        c1.insert_resource(Steer(steer1));

        step_all(&net, &mut server, &mut c0, &mut c1);
    }

    // Stop moving and let the rough network drain so interpolated remote poses settle.
    c0.insert_resource(Steer(CharacterInput3d::default()));
    c1.insert_resource(Steer(CharacterInput3d::default()));
    net.set_conditions(rough(10, 0, 0.0));
    for _ in 0..100 {
        step_all(&net, &mut server, &mut c0, &mut c1);
    }

    // Box #2 must have been pushed significantly by c0's server-side kinematic proxy and replicated to c1.
    let srv_box_pos = server
        .world()
        .query::<(&Transform3D, &PushBox)>()
        .iter()
        .find(|(_, b)| b.index == 2)
        .map(|(t, _)| Vec3::from_array(t.position))
        .expect("server box 2");
    let moved = (srv_box_pos - BOX_SPAWNS[2]).length();
    assert!(moved > 0.5, "c0 did not push dynamic box #2 on server: moved={moved:.2}, pos={srv_box_pos}");
    let c1_box_pos = c1
        .world()
        .query::<(&Transform3D, &PushBox)>()
        .iter()
        .find(|(_, b)| b.index == 2)
        .map(|(t, _)| Vec3::from_array(t.position))
        .expect("c1 box 2");
    assert!((c1_box_pos - srv_box_pos).length() < 0.25, "c1 box diverged: {c1_box_pos} vs {srv_box_pos}");

    // c1 must have hit the teleport pad and snapped with zero residual visual offset.
    assert!(c1.world().get::<&Player>(a1).unwrap().teleports >= 1, "c1 never triggered teleport pad");
    assert!(c1.resources().get::<CharacterPresenter3d>().unwrap().snaps() >= 1, "c1 teleport did not snap");
    assert_eq!(c1.resources().get::<CharacterPresenter3d>().unwrap().offset(a1), Vec3::ZERO);

    // Jump side-effect counter fired strictly once per executed jump (never duplicated by replays).
    // No press is lost either, although clock adjustment skips a fixed step on some frames
    // (c1 never jumps).
    let c0_jumps = c0.resources().get::<JumpFx>().unwrap().count;
    let srv_jumps = server.resources().get::<JumpFx>().unwrap().count;
    assert!(
        c0_jumps == c0_jumps_sent && c0_jumps == srv_jumps,
        "jump effect mismatch: c0={c0_jumps} srv={srv_jumps} frames_sent={c0_jumps_sent}"
    );

    // Both clients converge to the server's positions for both players (own predicted + other interpolated).
    let srv_avatars: Vec<(u64, u32, Vec3)> = {
        let session = server.resources().get::<ServerSession<CharacterInput3d>>().unwrap();
        session
            .clients()
            .filter_map(|p| session.avatar(p))
            .map(|e| {
                let id = server.world().get::<&NetId>(e).unwrap().0;
                let slot = server.world().get::<&Player>(e).unwrap().slot;
                let pos = server.world().get::<&CharacterMotor3d>(e).unwrap().position_vec();
                (id, slot, pos)
            })
            .collect()
    };
    assert_eq!(srv_avatars.len(), 2);
    for (label, cli) in [("c0", &c0), ("c1", &c1)] {
        let sess = cli.resources().get::<ClientSession<CharacterInput3d>>().unwrap();
        for &(id, slot, srv_pos) in &srv_avatars {
            let e = sess.entity(id).expect("replicated player");
            let cli_pos = cli.world().get::<&CharacterMotor3d>(e).unwrap().position_vec();
            assert!((cli_pos - srv_pos).length() < 0.25, "{label} slot {slot} diverged: {cli_pos} vs {srv_pos}");
        }
    }
}

#[test]
fn jump_side_effect_runs_once_even_when_server_forces_replay() {
    let net = SimNetwork::new(rough(60, 0, 0.0), 99);
    let mut server = headless();
    let s_opts = ServerOptions { kind: Kind::Tcp, listen: "127.0.0.1:0".parse().unwrap(), max_players: 2, seconds: 0.0 };
    setup_server(&mut server, net.server(), &s_opts).unwrap();

    let mut c0 = headless();
    setup_client(&mut c0, net.connect(), &client_opts(), true).unwrap();
    c0.insert_resource(Steer(CharacterInput3d::default()));
    for _ in 0..40 {
        net.advance(Duration::from_secs_f64(FIXED_DT));
        server.run_frames(1, FIXED_DT);
        c0.run_frames(1, FIXED_DT);
    }

    // Jump on tick 0, then nudge the server's motor slightly on tick 2 so reconciliation replays past the jump.
    c0.insert_resource(Steer(CharacterInput3d { jump_pressed: true, jump_held: true, ..Default::default() }));
    net.advance(Duration::from_secs_f64(FIXED_DT));
    server.run_frames(1, FIXED_DT);
    c0.run_frames(1, FIXED_DT);
    c0.insert_resource(Steer(CharacterInput3d { jump_held: true, ..Default::default() }));
    for i in 0..30 {
        if i == 2 {
            let srv_e = server.world().query::<Entity>().with::<&Player>().iter().next().unwrap();
            server.world_mut().get::<&mut CharacterMotor3d>(srv_e).unwrap().position[0] += 0.35;
        }
        net.advance(Duration::from_secs_f64(FIXED_DT));
        server.run_frames(1, FIXED_DT);
        c0.run_frames(1, FIXED_DT);
    }

    let stats = c0.resources().get::<ClientSession<CharacterInput3d>>().unwrap().stats();
    assert!(stats.corrections > 0 && stats.replayed_ticks > 0, "expected replay to happen: {stats:?}");
    assert_eq!(c0.resources().get::<JumpFx>().unwrap().count, 1, "jump side effect duplicated during replay");
}

#[test]
fn mismatched_geometry_digest_is_refused_at_handshake() {
    let net = SimNetwork::new(rough(5, 0, 0.0), 7);
    let mut server = headless();
    let s_opts = ServerOptions { kind: Kind::Tcp, listen: "127.0.0.1:0".parse().unwrap(), max_players: 2, seconds: 0.0 };
    setup_server(&mut server, net.server(), &s_opts).unwrap();

    let mut bad_cfg = net_config(1);
    bad_cfg.content[0][0] ^= 0xFF;
    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<CharacterInput3d>::client(net.connect(), bad_cfg)).unwrap();
    client.add_plugin(NetPhysics3dPlugin::new(net_physics_config())).unwrap();
    physics_net::register(&mut client).unwrap();

    for _ in 0..30 {
        net.advance(Duration::from_secs_f64(FIXED_DT));
        server.run_frames(1, FIXED_DT);
        client.run_frames(1, FIXED_DT);
    }
    let status = client.resources().get::<ClientSession<CharacterInput3d>>().unwrap().status();
    assert!(matches!(status, ClientStatus::Rejected(_)), "expected handshake rejection, got {status:?}");
}

/// On a fast display most frames run no fixed step: a press of one frame must still jump, once.
#[test]
fn a_one_frame_press_is_not_lost_between_fixed_steps() {
    let net = SimNetwork::new(rough(5, 0, 0.0), 11);
    let mut server = headless();
    let s_opts = ServerOptions { kind: Kind::Tcp, listen: "127.0.0.1:0".parse().unwrap(), max_players: 2, seconds: 0.0 };
    setup_server(&mut server, net.server(), &s_opts).unwrap();
    let mut c0 = headless();
    setup_client(&mut c0, net.connect(), &client_opts(), true).unwrap();
    c0.insert_resource(Steer(CharacterInput3d::default()));

    let frame = FIXED_DT / 4.0;
    let mut run = |c0: &mut Engine, frames: u32| {
        for _ in 0..frames {
            net.advance(Duration::from_secs_f64(frame));
            server.run_frames(1, frame);
            c0.run_frames(1, frame);
        }
    };
    run(&mut c0, 240);
    for press in 1..=4u64 {
        c0.insert_resource(Steer(CharacterInput3d { jump_pressed: true, jump_held: true, ..Default::default() }));
        run(&mut c0, 1);
        c0.insert_resource(Steer(CharacterInput3d::default()));
        // 401 frames: the next press falls on another quarter of the fixed step
        run(&mut c0, 400);
        assert_eq!(c0.resources().get::<JumpFx>().unwrap().count, press);
    }
}
