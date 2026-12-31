#![cfg(feature = "dim2")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use efeengine_core::engine::schedule::Stage;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::*;
use efeengine_net_physics::*;
use efeengine_physics2d::*;

const DT: f64 = 1.0 / 60.0;

#[derive(Clone, Default, PartialEq)]
struct DummyInput;

impl NetInput for DummyInput {
    fn encode(&self, _: &mut Writer) {}
    fn decode(_: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self)
    }
}

#[derive(Clone)]
struct CountingTransport {
    inner: Arc<Mutex<Box<dyn Transport>>>,
    sent_bytes: Arc<Mutex<u64>>,
    sent_state_packets: Arc<Mutex<u64>>,
}

impl CountingTransport {
    fn wrap(inner: impl Transport + 'static) -> (Self, Arc<Mutex<u64>>, Arc<Mutex<u64>>) {
        let bytes = Arc::new(Mutex::new(0u64));
        let state = Arc::new(Mutex::new(0u64));
        (Self { inner: Arc::new(Mutex::new(Box::new(inner))), sent_bytes: bytes.clone(), sent_state_packets: state.clone() }, bytes, state)
    }
}

impl Transport for CountingTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        self.inner.lock().unwrap().poll()
    }
    fn send(&mut self, to: PeerId, channel: Channel, bytes: Arc<[u8]>) -> Result<(), TransportError> {
        *self.sent_bytes.lock().unwrap() += bytes.len() as u64;
        if channel == Channel::State {
            *self.sent_state_packets.lock().unwrap() += 1;
        }
        self.inner.lock().unwrap().send(to, channel, bytes)
    }
    fn flush(&mut self) -> Result<(), TransportError> {
        self.inner.lock().unwrap().flush()
    }
    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        self.inner.lock().unwrap().disconnect(peer)
    }
    fn max_packet_len(&self) -> usize {
        self.inner.lock().unwrap().max_packet_len()
    }
}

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

#[test]
fn pose_layout_and_angle_wrap_and_discontinuity_snap() {
    assert_eq!((size_of::<NetworkPose2d>(), align_of::<NetworkPose2d>()), (16, 4));
    let pi = std::f32::consts::PI;
    let a = NetworkPose2d::new(0.0, 0.0, pi - 0.1, 0);
    let b = NetworkPose2d::new(10.0, 0.0, -pi + 0.1, 0);
    let mid = interpolate_pose_2d(a, b, 0.5);
    assert!((mid.x - 5.0).abs() < 1e-5);
    assert!(mid.angle.abs() > 3.0, "expected shortest arc through +-PI, got {}", mid.angle);

    let jumped = NetworkPose2d::new(100.0, 50.0, 0.5, 1);
    assert_eq!(interpolate_pose_2d(a, jumped, 0.25), jumped);

    let bad = NetworkPose2d { x: f32::NAN, y: f32::INFINITY, angle: f32::NAN, discontinuity: 0 };
    let safe = interpolate_pose_2d(bad, b, 0.5);
    assert!(safe.x.is_finite() && safe.y.is_finite() && safe.angle.is_finite());
    assert_eq!(safe, b);
}

#[test]
fn schedule_constants_enforce_physics_capture_and_single_presentation_order() {
    const { assert!(order::PHYSICS < CAPTURE_ORDER && CAPTURE_ORDER < NET_CAPTURE) };
    const { assert!(PRESENT_ORDER < order::TRANSFORM && order::TRANSFORM < CHARACTER_PRESENT_ORDER) };
    const { assert!(PRE_RECEIVE_ORDER < NET_RECEIVE && POST_RECEIVE_ORDER < NET_SIMULATE) };
}

#[test]
fn opt_in_and_cosmetic_bodies_are_ignored_and_no_multiplayer_skips_plugin() {
    // Without MultiplayerPlugin, NetPhysics2dPlugin adds no systems and physics runs normally.
    let mut standalone = headless();
    standalone.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
    standalone.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();
    let e =
        standalone.world_mut().spawn((Transform::from_position(vec2(0.0, 100.0)), RigidBody2D::dynamic(), Collider2D::cuboid(10.0, 10.0)));
    standalone.run_frames(10, DT);
    assert!(standalone.world().get::<&Transform>(e).unwrap().position.y < 100.0);

    let cfg = Config { interpolation_delay: 3..=3, ..Config::default() };
    let net = SimNetwork::new(rough(10, 0, 0.0), 1);
    let mut server = headless();
    server.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
    server.add_plugin(MultiplayerPlugin::<DummyInput>::server(net.server(), cfg.clone())).unwrap();
    server.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();

    let opted_in = server.world_mut().spawn((
        Replicated,
        NetworkBody,
        NetworkPose2d::default(),
        Transform::from_position(vec2(0.0, 100.0)),
        RigidBody2D::dynamic(),
        Collider2D::cuboid(10.0, 10.0),
    ));
    let opted_out = server.world_mut().spawn((
        Replicated,
        NetworkPose2d::default(),
        Transform::from_position(vec2(40.0, 100.0)),
        RigidBody2D::dynamic(),
        Collider2D::cuboid(10.0, 10.0),
    ));
    let cosmetic = server.world_mut().spawn((
        Replicated,
        NetworkBody,
        CosmeticPhysics,
        NetworkPose2d::default(),
        Transform::from_position(vec2(80.0, 100.0)),
        RigidBody2D::dynamic(),
        Collider2D::cuboid(10.0, 10.0),
    ));

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), cfg)).unwrap();
    client.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();

    for _ in 0..40 {
        step_pair(&net, &mut server, &mut client);
    }

    assert!(server.world().get::<&NetworkPose2d>(opted_in).unwrap().y < 95.0);
    assert_eq!(*server.world().get::<&NetworkPose2d>(opted_out).unwrap(), NetworkPose2d::default());
    assert_eq!(*server.world().get::<&NetworkPose2d>(cosmetic).unwrap(), NetworkPose2d::default());

    let c_in =
        client.resources().get::<ClientSession<DummyInput>>().unwrap().entity(server.world().get::<&NetId>(opted_in).unwrap().0).unwrap();
    assert!(client.world().get::<&Transform>(c_in).unwrap().position.y < 95.0);
}

#[test]
fn dynamic_body_replicates_over_rough_network_and_captures_post_step_on_tick_one() {
    let cfg = Config { interpolation_delay: 4..=16, ..Config::default() };
    let net = SimNetwork::new(rough(100, 30, 0.05), 42);
    let mut server = headless();
    server.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
    server.add_plugin(MultiplayerPlugin::<DummyInput>::server(net.server(), cfg.clone())).unwrap();
    server.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();

    // Floor and a falling box.
    server.world_mut().spawn((Transform::from_position(vec2(0.0, 0.0)), RigidBody2D::fixed(), Collider2D::cuboid(300.0, 16.0)));
    let box_e = server.world_mut().spawn((
        Replicated,
        NetworkBody,
        NetworkPose2d::default(),
        Transform::from_position(vec2(0.0, 160.0)),
        RigidBody2D::dynamic().with_linear_velocity(vec2(40.0, 0.0)),
        Collider2D::cuboid(16.0, 16.0),
    ));

    // Tick 1 capture must reflect post-step physics position (not spawn pose).
    server.run_frames(2, DT); // frame 0 has dt=0; frame 1 runs first FixedUpdate
    let tick1_pose = *server.world().get::<&NetworkPose2d>(box_e).unwrap();
    let tick1_tf = server.world().get::<&Transform>(box_e).unwrap().position;
    assert!((tick1_pose.x - tick1_tf.x).abs() < 1e-4 && (tick1_pose.y - tick1_tf.y).abs() < 1e-4);
    assert!(tick1_pose.x > 0.0 && tick1_pose.y < 160.0);

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), cfg)).unwrap();
    client.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();

    for _ in 0..240 {
        step_pair(&net, &mut server, &mut client);
    }
    // Wait for packets to drain with network turned lossless so both sides settle at the exact pose.
    net.set_conditions(rough(10, 0, 0.0));
    for _ in 0..40 {
        step_pair(&net, &mut server, &mut client);
    }

    let box_id = server.world().get::<&NetId>(box_e).unwrap().0;
    let srv_tf = *server.world().get::<&Transform>(box_e).unwrap();
    let cli_e = client.resources().get::<ClientSession<DummyInput>>().unwrap().entity(box_id).unwrap();
    let cli_tf = *client.world().get::<&Transform>(cli_e).unwrap();
    let cli_gt = *client.world().get::<&GlobalTransform>(cli_e).unwrap();
    assert!((cli_tf.position - srv_tf.position).length() < 1.0, "client {} vs server {}", cli_tf.position, srv_tf.position);
    assert!((cli_gt.position() - cli_tf.position).length() < 1e-3);
}

#[test]
fn single_smoothing_disables_previous_transform_on_remote_bodies() {
    let cfg = Config { interpolation_delay: 3..=3, ..Config::default() };
    let net = SimNetwork::new(rough(10, 0, 0.0), 7);
    let mut server = headless();
    server.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
    server.add_plugin(MultiplayerPlugin::<DummyInput>::server(net.server(), cfg.clone())).unwrap();
    server.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();

    let box_e = server.world_mut().spawn((
        Replicated,
        NetworkBody,
        NetworkPose2d::default(),
        Transform::from_position(vec2(50.0, 20.0)),
        RigidBody2D::dynamic().with_gravity_scale(0.0).with_linear_velocity(vec2(30.0, 0.0)),
        Collider2D::cuboid(8.0, 8.0),
    ));

    let mut client = headless();
    client.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
    client.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), cfg)).unwrap();
    client.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();

    for _ in 0..20 {
        step_pair(&net, &mut server, &mut client);
    }
    let id = server.world().get::<&NetId>(box_e).unwrap().0;
    let cli_e = client.resources().get::<ClientSession<DummyInput>>().unwrap().entity(id).unwrap();
    // Attach a stale PreviousTransform far away; presentation must disable it so GlobalTransform matches Transform.
    let mut stale = PreviousTransform::new(Transform::from_position(vec2(-500.0, -500.0)));
    stale.valid = true;
    client.world_mut().insert_one(cli_e, stale).unwrap();

    // Run a single frame with partial alpha between fixed steps.
    client.add_system(Stage::PostUpdate, |cx| {
        let _ = cx;
    });
    net.advance(Duration::from_secs_f64(DT * 0.5));
    client.run_frames(1, DT * 0.5);
    assert!(!client.world().get::<&PreviousTransform>(cli_e).unwrap().valid, "PreviousTransform must be disabled");
    let tf = client.world().get::<&Transform>(cli_e).unwrap().position;
    let gt = client.world().get::<&GlobalTransform>(cli_e).unwrap().position();
    assert!((gt - tf).length() < 1e-3, "double smoothing occurred: gt={gt} tf={tf}");
}

#[test]
fn teleport_jumps_without_sliding_for_explicit_small_and_auto_distance_and_sleeping_body() {
    let cfg = Config { interpolation_delay: 4..=4, ..Config::default() };
    let net_cfg = NetPhysicsConfig::authoritative().with_teleport_distance(64.0);
    let net = SimNetwork::new(rough(10, 0, 0.0), 9);
    let mut server = headless();
    server.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
    server.add_plugin(MultiplayerPlugin::<DummyInput>::server(net.server(), cfg.clone())).unwrap();
    server.add_plugin(NetPhysics2dPlugin::new(net_cfg)).unwrap();

    let e = server.world_mut().spawn((
        Replicated,
        NetworkBody,
        NetworkPose2d::default(),
        Transform::from_position(vec2(0.0, 0.0)),
        RigidBody2D::dynamic().with_gravity_scale(0.0),
        Collider2D::cuboid(8.0, 8.0),
    ));

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), cfg)).unwrap();
    client.add_plugin(NetPhysics2dPlugin::new(net_cfg)).unwrap();

    for _ in 0..25 {
        step_pair(&net, &mut server, &mut client);
    }
    let id = server.world().get::<&NetId>(e).unwrap().0;
    let cli_e = client.resources().get::<ClientSession<DummyInput>>().unwrap().entity(id).unwrap();

    // Case A: explicit small teleport (< teleport_distance = 64) still jumps cleanly without sliding.
    let mut phys = server.resources_mut().remove::<Physics2D>().unwrap();
    teleport_body_2d(server.world_mut(), Some(&mut phys), e, vec2(20.0, 0.0), 0.0, true).unwrap();
    server.insert_resource(phys);
    let mut saw_mid = false;
    for _ in 0..20 {
        step_pair(&net, &mut server, &mut client);
        let x = client.world().get::<&Transform>(cli_e).unwrap().position.x;
        if x > 0.5 && x < 19.5 {
            saw_mid = true;
        }
    }
    assert!(!saw_mid, "small explicit teleport slid through intermediate positions");
    assert!((client.world().get::<&Transform>(cli_e).unwrap().position.x - 20.0).abs() < 1e-3);

    // Case B: direct Physics2D jump > teleport_distance auto-bumps discontinuity and snaps.
    server.resources_mut().get_mut::<Physics2D>().unwrap().set_body_position(e, vec2(220.0, 0.0), 0.0, true).unwrap();
    let mut saw_mid_far = false;
    for _ in 0..20 {
        step_pair(&net, &mut server, &mut client);
        let x = client.world().get::<&Transform>(cli_e).unwrap().position.x;
        if x > 20.5 && x < 219.5 {
            saw_mid_far = true;
        }
    }
    assert!(!saw_mid_far, "large teleport slid through intermediate positions");
    assert!((client.world().get::<&Transform>(cli_e).unwrap().position.x - 220.0).abs() < 1e-3);

    // Case C: sleeping body teleported with wake_up = false still updates clients.
    let bh = server.resources().get::<Physics2D>().unwrap().body_handle(e).unwrap();
    server.resources_mut().get_mut::<Physics2D>().unwrap().bodies_mut().get_mut(bh).unwrap().sleep();
    for _ in 0..5 {
        step_pair(&net, &mut server, &mut client);
    }
    let mut phys = server.resources_mut().remove::<Physics2D>().unwrap();
    teleport_body_2d(server.world_mut(), Some(&mut phys), e, vec2(300.0, 10.0), 0.0, false).unwrap();
    server.insert_resource(phys);
    for _ in 0..20 {
        step_pair(&net, &mut server, &mut client);
    }
    let final_pos = client.world().get::<&Transform>(cli_e).unwrap().position;
    assert!((final_pos - vec2(300.0, 10.0)).length() < 1e-3, "sleeping teleport failed: {final_pos}");
}

#[test]
fn spawn_and_despawn_replicate_cleanly() {
    let cfg = Config { interpolation_delay: 2..=2, ..Config::default() };
    let net = SimNetwork::new(rough(10, 0, 0.0), 11);
    let mut server = headless();
    server.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
    server.add_plugin(MultiplayerPlugin::<DummyInput>::server(net.server(), cfg.clone())).unwrap();
    server.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), cfg)).unwrap();
    client.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();

    for _ in 0..10 {
        step_pair(&net, &mut server, &mut client);
    }
    let spawned = server.world_mut().spawn((
        Replicated,
        NetworkBody,
        NetworkPose2d::default(),
        Transform::from_position(vec2(77.0, 88.0)),
        RigidBody2D::dynamic().with_gravity_scale(0.0),
        Collider2D::cuboid(10.0, 10.0),
    ));
    for _ in 0..15 {
        step_pair(&net, &mut server, &mut client);
    }
    let id = server.world().get::<&NetId>(spawned).unwrap().0;
    let cli_e = client.resources().get::<ClientSession<DummyInput>>().unwrap().entity(id).expect("spawned body missing on client");
    let pos = client.world().get::<&GlobalTransform>(cli_e).unwrap().position();
    assert!((pos - vec2(77.0, 88.0)).length() < 1e-2);

    server.world_mut().despawn(spawned).unwrap();
    for _ in 0..15 {
        step_pair(&net, &mut server, &mut client);
    }
    assert!(client.resources().get::<ClientSession<DummyInput>>().unwrap().entity(id).is_none());
    assert!(!client.world().contains(cli_e));
}

#[test]
fn sleeping_bodies_cost_zero_traffic() {
    let run_case = |with_bodies: bool| -> (u64, u32) {
        let cfg = Config { interpolation_delay: 2..=2, ..Config::default() };
        let net = SimNetwork::new(rough(10, 0, 0.0), 13);
        let (srv_tx, sent_bytes, _) = CountingTransport::wrap(net.server());
        let mut server = headless();
        server.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
        server.add_plugin(MultiplayerPlugin::<DummyInput>::server(srv_tx, cfg.clone())).unwrap();
        server.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();
        server.world_mut().spawn((Transform::from_position(vec2(0.0, 0.0)), RigidBody2D::fixed(), Collider2D::cuboid(400.0, 16.0)));

        let mut bodies = Vec::new();
        if with_bodies {
            for i in 0..8 {
                let e = server.world_mut().spawn((
                    Replicated,
                    NetworkBody,
                    NetworkPose2d::default(),
                    Transform::from_position(vec2((i as f32 - 3.5) * 40.0, 32.0)),
                    RigidBody2D::dynamic(),
                    Collider2D::cuboid(12.0, 12.0),
                ));
                bodies.push(e);
            }
        }

        let mut client = headless();
        client.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), cfg)).unwrap();
        client.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();

        // Settle until all bodies sleep (or matching warmup for empty control world).
        for _ in 0..240 {
            step_pair(&net, &mut server, &mut client);
        }
        if with_bodies {
            let phys = server.resources().get::<Physics2D>().unwrap();
            assert!(bodies.iter().all(|&e| phys.is_sleeping(e) == Some(true)), "bodies should be sleeping");
        }
        let pose_cid = server.types().of::<NetworkPose2d>().unwrap().component_id(server.world()).unwrap();
        let changed_before = if with_bodies {
            bodies.iter().map(|&e| server.world().component_ticks(e, pose_cid).unwrap().unwrap().changed.get()).max().unwrap()
        } else {
            0
        };
        let bytes_before = *sent_bytes.lock().unwrap();
        for _ in 0..60 {
            step_pair(&net, &mut server, &mut client);
        }
        let bytes_delta = *sent_bytes.lock().unwrap() - bytes_before;
        let changed_after = if with_bodies {
            bodies.iter().map(|&e| server.world().component_ticks(e, pose_cid).unwrap().unwrap().changed.get()).max().unwrap()
        } else {
            0
        };
        assert_eq!(changed_before, changed_after, "sleeping body stamped Changed<NetworkPose2d>");
        (bytes_delta, changed_after)
    };

    let (empty_bytes, _) = run_case(false);
    let (sleeping_bytes, _) = run_case(true);
    assert_eq!(sleeping_bytes, empty_bytes, "sleeping bodies sent extra bytes: {sleeping_bytes} vs empty {empty_bytes}");
}

#[test]
fn unpredicted_owner_receives_authoritative_physics_pose() {
    let cfg = Config { interpolation_delay: 3..=3, ..Config::default() };
    let net = SimNetwork::new(rough(10, 0, 0.0), 17);
    let mut server = headless();
    server.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
    server.add_plugin(MultiplayerPlugin::<DummyInput>::server(net.server(), cfg.clone())).unwrap();
    server.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();
    server
        .on_join::<DummyInput>(|engine, _| {
            engine.world_mut().spawn((
                Replicated,
                NetworkBody,
                NetworkPose2d::default(),
                Transform::from_position(vec2(10.0, 120.0)),
                RigidBody2D::dynamic(),
                Collider2D::cuboid(12.0, 12.0),
            ))
        })
        .unwrap();

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), cfg)).unwrap();
    client.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();

    for _ in 0..40 {
        step_pair(&net, &mut server, &mut client);
    }
    let avatar = client.resources().get::<ClientSession<DummyInput>>().unwrap().avatar().expect("avatar");
    let pos = client.world().get::<&Transform>(avatar).unwrap().position;
    assert!(pos.y < 100.0 && (pos.x - 10.0).abs() < 1e-3, "unpredicted owner did not receive falling pose: {pos}");
}

/// A fixed or sleeping body costs nothing while it rests, but one the server moves without
/// `teleport_body_2d` (a door, a lift that is parked) must still reach the clients.
#[test]
fn resting_bodies_moved_directly_are_still_captured() {
    let net = SimNetwork::new(rough(0, 0, 0.0), 5);
    let mut server = headless();
    server.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::pixels(32.0))).unwrap();
    server.add_plugin(MultiplayerPlugin::<DummyInput>::server(net.server(), Config::default())).unwrap();
    server.add_plugin(NetPhysics2dPlugin::authoritative()).unwrap();
    let door = server.world_mut().spawn((
        Replicated,
        NetworkBody,
        NetworkPose2d::default(),
        Transform::from_position(vec2(10.0, 0.0)),
        RigidBody2D::fixed(),
        Collider2D::cuboid(8.0, 8.0),
    ));
    server.run_frames(10, DT);
    assert_eq!(server.world().get::<&NetworkPose2d>(door).unwrap().x, 10.0);
    server.resources_mut().get_mut::<Physics2D>().unwrap().set_body_position(door, vec2(30.0, 4.0), 0.0, false).unwrap();
    server.run_frames(3, DT);
    let pose = *server.world().get::<&NetworkPose2d>(door).unwrap();
    assert_eq!((pose.x, pose.y), (30.0, 4.0));
}
