#![cfg(feature = "dim3")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use efeengine_core::math::{Quat, Vec3};
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::*;
use efeengine_net_physics::*;
use efeengine_physics3d::*;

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
}

impl CountingTransport {
    fn wrap(inner: impl Transport + 'static) -> (Self, Arc<Mutex<u64>>) {
        let bytes = Arc::new(Mutex::new(0u64));
        (Self { inner: Arc::new(Mutex::new(Box::new(inner))), sent_bytes: bytes.clone() }, bytes)
    }
}

impl Transport for CountingTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        self.inner.lock().unwrap().poll()
    }
    fn send(&mut self, to: PeerId, channel: Channel, bytes: Arc<[u8]>) -> Result<(), TransportError> {
        *self.sent_bytes.lock().unwrap() += bytes.len() as u64;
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
fn pose3d_layout_shortest_path_quat_invalid_quat_and_discontinuity() {
    assert_eq!((size_of::<NetworkPose3d>(), align_of::<NetworkPose3d>()), (32, 4));

    let q = Quat::from_rotation_y(0.9).to_array();
    let neg_q = [-q[0], -q[1], -q[2], -q[3]];
    let a = NetworkPose3d::new([0.0; 3], q, 0);
    let b = NetworkPose3d::new([0.0; 3], neg_q, 0);
    assert!(a.same_bits(b), "q and -q must canonicalize identically");

    let mid = interpolate_pose_3d(a, b, 0.5);
    assert!(Quat::from_array(mid.rotation).angle_between(Quat::from_array(q)) < 1e-5);

    let zero = NetworkPose3d { position: [1.0, 2.0, 3.0], rotation: [0.0; 4], discontinuity: 0 };
    assert_eq!(zero.canonicalized().rotation, [0.0, 0.0, 0.0, 1.0]);
    let nan = NetworkPose3d { position: [f32::NAN, 0.0, 0.0], rotation: [f32::NAN, 0.0, 0.0, 1.0], discontinuity: 0 };
    let safe = interpolate_pose_3d(nan, b, 0.5);
    assert_eq!(safe, b);

    let jumped = NetworkPose3d::new([50.0, 1.0, 2.0], q, 1);
    assert_eq!(interpolate_pose_3d(a, jumped, 0.1), jumped);
}

#[test]
fn dynamic_body_3d_replicates_over_rough_network_and_converges() {
    let cfg = Config { interpolation_delay: 4..=16, ..Config::default() };
    let net_cfg = NetPhysicsConfig::authoritative().with_teleport_distance(10.0);
    let net = SimNetwork::new(rough(100, 30, 0.05), 23);
    let mut server = headless();
    server.add_plugin(Physics3DPlugin::new()).unwrap();
    server.add_plugin(MultiplayerPlugin::<DummyInput>::server(net.server(), cfg.clone())).unwrap();
    server.add_plugin(NetPhysics3dPlugin::new(net_cfg)).unwrap();

    server.world_mut().spawn((Transform3D::from_position(Vec3::ZERO), RigidBody3D::fixed(), Collider3D::cuboid(20.0, 0.5, 20.0)));
    let box_e = server.world_mut().spawn((
        Replicated,
        NetworkBody,
        NetworkPose3d::default(),
        Transform3D::from_position(Vec3::new(0.0, 5.0, 0.0)),
        RigidBody3D::dynamic().with_linear_velocity(Vec3::new(1.5, 0.0, 0.5)).with_angular_velocity(Vec3::new(0.0, 2.0, 0.0)),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), cfg)).unwrap();
    client.add_plugin(NetPhysics3dPlugin::new(net_cfg)).unwrap();

    for _ in 0..240 {
        step_pair(&net, &mut server, &mut client);
    }
    net.set_conditions(rough(10, 0, 0.0));
    for _ in 0..40 {
        step_pair(&net, &mut server, &mut client);
    }

    let id = server.world().get::<&NetId>(box_e).unwrap().0;
    let srv_tf = *server.world().get::<&Transform3D>(box_e).unwrap();
    let cli_e = client.resources().get::<ClientSession<DummyInput>>().unwrap().entity(id).unwrap();
    let cli_tf = *client.world().get::<&Transform3D>(cli_e).unwrap();
    let cli_gt = *client.world().get::<&GlobalTransform3D>(cli_e).unwrap();
    assert!(Vec3::from_array(cli_tf.position).distance(Vec3::from_array(srv_tf.position)) < 0.25);
    assert!(cli_gt.position().distance(Vec3::from_array(cli_tf.position)) < 1e-3);
    assert!(Quat::from_array(cli_tf.rotation).angle_between(Quat::from_array(srv_tf.rotation)) < 0.15);
}

#[test]
fn single_smoothing_and_sleeping_zero_traffic_and_opt_in_3d() {
    let run_case = |with_bodies: bool| -> u64 {
        let cfg = Config { interpolation_delay: 3..=3, ..Config::default() };
        let net_cfg = NetPhysicsConfig::authoritative().with_teleport_distance(10.0);
        let net = SimNetwork::new(rough(10, 0, 0.0), 29);
        let (srv_tx, sent_bytes) = CountingTransport::wrap(net.server());
        let mut server = headless();
        server.add_plugin(Physics3DPlugin::new()).unwrap();
        server.add_plugin(MultiplayerPlugin::<DummyInput>::server(srv_tx, cfg.clone())).unwrap();
        server.add_plugin(NetPhysics3dPlugin::new(net_cfg)).unwrap();
        server.world_mut().spawn((Transform3D::from_position(Vec3::ZERO), RigidBody3D::fixed(), Collider3D::cuboid(30.0, 0.5, 30.0)));

        let mut bodies = Vec::new();
        let mut ignored = Vec::new();
        if with_bodies {
            for i in 0..4 {
                let e = server.world_mut().spawn((
                    Replicated,
                    NetworkBody,
                    NetworkPose3d::default(),
                    Transform3D::from_position(Vec3::new((i as f32 - 1.5) * 2.0, 1.0, 0.0)),
                    RigidBody3D::dynamic(),
                    Collider3D::cuboid(0.5, 0.5, 0.5),
                ));
                bodies.push(e);
            }
            ignored.push(server.world_mut().spawn((
                Replicated,
                NetworkPose3d::default(),
                Transform3D::from_position(Vec3::new(0.0, 10.0, 0.0)),
                RigidBody3D::dynamic(),
                Collider3D::cuboid(0.5, 0.5, 0.5),
            )));
            ignored.push(server.world_mut().spawn((
                Replicated,
                NetworkBody,
                CosmeticPhysics,
                NetworkPose3d::default(),
                Transform3D::from_position(Vec3::new(4.0, 10.0, 0.0)),
                RigidBody3D::dynamic(),
                Collider3D::cuboid(0.5, 0.5, 0.5),
            )));
        }

        let mut client = headless();
        client.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), cfg)).unwrap();
        client.add_plugin(NetPhysics3dPlugin::new(net_cfg)).unwrap();

        for _ in 0..240 {
            step_pair(&net, &mut server, &mut client);
        }
        if with_bodies {
            for e in &ignored {
                assert_eq!(*server.world().get::<&NetworkPose3d>(*e).unwrap(), NetworkPose3d::default());
            }
            let phys = server.resources().get::<Physics3D>().unwrap();
            assert!(bodies.iter().all(|&e| phys.is_sleeping(e) == Some(true)), "3D bodies should sleep");
            let id = server.world().get::<&NetId>(bodies[0]).unwrap().0;
            let cli_e = client.resources().get::<ClientSession<DummyInput>>().unwrap().entity(id).unwrap();
            let mut stale = PreviousTransform3D::new(Transform3D::from_position(Vec3::new(-99.0, -99.0, -99.0)));
            stale.valid = true;
            client.world_mut().insert_one(cli_e, stale).unwrap();
            client.run_frames(1, DT * 0.5);
            assert!(!client.world().get::<&PreviousTransform3D>(cli_e).unwrap().valid);
            let tf = Vec3::from_array(client.world().get::<&Transform3D>(cli_e).unwrap().position);
            let gt = client.world().get::<&GlobalTransform3D>(cli_e).unwrap().position();
            assert!(gt.distance(tf) < 1e-3);
        }
        let bytes_before = *sent_bytes.lock().unwrap();
        for _ in 0..60 {
            step_pair(&net, &mut server, &mut client);
        }
        *sent_bytes.lock().unwrap() - bytes_before
    };

    let empty = run_case(false);
    let sleeping = run_case(true);
    assert_eq!(sleeping, empty, "sleeping 3D bodies sent extra bytes: {sleeping} vs empty {empty}");
}

#[test]
fn teleport_3d_spawn_despawn_and_unpredicted_owner() {
    let cfg = Config { interpolation_delay: 4..=4, ..Config::default() };
    let net_cfg = NetPhysicsConfig::authoritative().with_teleport_distance(5.0);
    let net = SimNetwork::new(rough(10, 0, 0.0), 31);
    let mut server = headless();
    server.add_plugin(Physics3DPlugin::new()).unwrap();
    server.add_plugin(MultiplayerPlugin::<DummyInput>::server(net.server(), cfg.clone())).unwrap();
    server.add_plugin(NetPhysics3dPlugin::new(net_cfg)).unwrap();
    server
        .on_join::<DummyInput>(|engine, _| {
            engine.world_mut().spawn((
                Replicated,
                NetworkBody,
                NetworkPose3d::default(),
                Transform3D::from_position(Vec3::new(0.0, 5.0, 0.0)),
                RigidBody3D::dynamic(),
                Collider3D::cuboid(0.5, 0.5, 0.5),
            ))
        })
        .unwrap();

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<DummyInput>::client(net.connect(), cfg)).unwrap();
    client.add_plugin(NetPhysics3dPlugin::new(net_cfg)).unwrap();

    for _ in 0..30 {
        step_pair(&net, &mut server, &mut client);
    }
    let avatar = client.resources().get::<ClientSession<DummyInput>>().unwrap().avatar().expect("avatar");
    assert!(client.world().get::<&Transform3D>(avatar).unwrap().position[1] < 4.5);

    let e = server.world_mut().spawn((
        Replicated,
        NetworkBody,
        NetworkPose3d::default(),
        Transform3D::from_position(Vec3::ZERO),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));
    for _ in 0..20 {
        step_pair(&net, &mut server, &mut client);
    }
    let id = server.world().get::<&NetId>(e).unwrap().0;
    let cli_e = client.resources().get::<ClientSession<DummyInput>>().unwrap().entity(id).unwrap();

    // Small explicit teleport (< teleport_distance = 5.0) snaps cleanly without sliding.
    let mut phys = server.resources_mut().remove::<Physics3D>().unwrap();
    teleport_body_3d(server.world_mut(), Some(&mut phys), e, Vec3::new(2.0, 0.0, 0.0), Quat::IDENTITY, true).unwrap();
    server.insert_resource(phys);
    let mut saw_mid = false;
    for _ in 0..20 {
        step_pair(&net, &mut server, &mut client);
        let x = client.world().get::<&Transform3D>(cli_e).unwrap().position[0];
        if x > 0.1 && x < 1.9 {
            saw_mid = true;
        }
    }
    assert!(!saw_mid, "small 3D explicit teleport slid instead of snapping");
    assert!((client.world().get::<&Transform3D>(cli_e).unwrap().position[0] - 2.0).abs() < 1e-3);

    // Despawn removes it from client.
    server.world_mut().despawn(e).unwrap();
    for _ in 0..20 {
        step_pair(&net, &mut server, &mut client);
    }
    assert!(!client.world().contains(cli_e));
}

/// A fixed or sleeping body costs nothing while it rests, but one the server moves without
/// `teleport_body_3d` (a door, a lift that is parked) must still reach the clients.
#[test]
fn resting_bodies_moved_directly_are_still_captured() {
    let net = SimNetwork::new(rough(0, 0, 0.0), 37);
    let mut server = headless();
    server.add_plugin(Physics3DPlugin::new()).unwrap();
    server.add_plugin(MultiplayerPlugin::<DummyInput>::server(net.server(), Config::default())).unwrap();
    server.add_plugin(NetPhysics3dPlugin::authoritative()).unwrap();
    let door = server.world_mut().spawn((
        Replicated,
        NetworkBody,
        NetworkPose3d::default(),
        Transform3D::from_position(Vec3::new(10.0, 0.0, -2.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(1.0, 1.0, 1.0),
    ));
    server.run_frames(10, DT);
    let p0 = *server.world().get::<&NetworkPose3d>(door).unwrap();
    assert_eq!(p0.position, [10.0, 0.0, -2.0]);
    server
        .resources_mut()
        .get_mut::<Physics3D>()
        .unwrap()
        .set_body_position(door, Vec3::new(30.0, 4.0, 5.0), Quat::IDENTITY, false)
        .unwrap();
    server.run_frames(3, DT);
    let pose = *server.world().get::<&NetworkPose3d>(door).unwrap();
    assert_eq!(pose.position, [30.0, 4.0, 5.0]);
}
