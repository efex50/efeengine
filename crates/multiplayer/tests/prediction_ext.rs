//! Tests for package C0: typed interpolation with teleport detection, owners without prediction,
//! absence of predicted components and resources on reconciliation, and hard reset on history gaps.

mod common;

use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use efeengine_core::engine::schedule::Stage;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{SimNetwork, SimTransport};
use efeengine_multiplayer::*;

#[script_component]
#[derive(Debug, Default, PartialEq)]
struct Pose2d {
    x: f32,
    y: f32,
    angle: f32,
    discontinuity: u32,
}

#[script_component]
#[derive(Debug, Default, PartialEq)]
struct Shield {
    amount: f32,
}

#[derive(Debug, Clone, PartialEq)]
struct Buff(u32);

#[derive(Debug, Clone, Default, PartialEq)]
struct Action {
    dir: Vec2,
    toggle_shield: u8,
    give_buff: u8,
    drop_buff: u8,
}

impl NetInput for Action {
    fn encode(&self, w: &mut Writer) {
        w.f32(self.dir.x);
        w.f32(self.dir.y);
        w.u8(self.toggle_shield);
        w.u8(self.give_buff);
        w.u8(self.drop_buff);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self { dir: vec2(r.f32()?, r.f32()?), toggle_shield: r.u8()?, give_buff: r.u8()?, drop_buff: r.u8()? })
    }
}

fn wrap_angle(a: f32, b: f32, t: f32) -> f32 {
    let diff = (b - a + PI).rem_euclid(TAU) - PI;
    a + diff * t
}

fn interpolate_pose(a: Pose2d, b: Pose2d, t: f32) -> Pose2d {
    if a.discontinuity != b.discontinuity {
        return b;
    }
    Pose2d { x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t, angle: wrap_angle(a.angle, b.angle, t), discontinuity: a.discontinuity }
}

fn interpolate_pose_distance_snap(a: Pose2d, b: Pose2d, t: f32) -> Pose2d {
    let dist = vec2(b.x - a.x, b.y - a.y).length();
    if a.discontinuity != b.discontinuity || dist > 50.0 {
        return b;
    }
    interpolate_pose(a, b, t)
}

fn interpolate_target_preserve_entity(a: Target, b: Target, t: f32) -> Target {
    Target { who: b.who, weight: a.weight + (b.weight - a.weight) * t, _pad: 0 }
}

fn interpolate_pose_nan(_a: Pose2d, _b: Pose2d, _t: f32) -> Pose2d {
    Pose2d { x: f32::NAN, y: 0.0, angle: 0.0, discontinuity: 0 }
}

fn set_pose_interpolator(engine: &mut Engine, f: fn(Pose2d, Pose2d, f32) -> Pose2d) {
    engine.resources_mut().get_mut::<Replication>().expect("replication").set_interpolator::<Pose2d>(f).expect("set_interpolator");
}

#[test]
fn typed_interpolator_blends_angles_and_snaps_on_discontinuity_without_changing_schema_hash() {
    let config = Config { interpolation_delay: 6..=6, ..Config::default() };
    let net = SimNetwork::new(conditions(10, 0, 0.0), 1);
    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Move>::server(net.server(), config.clone())).unwrap();
    server.replicate::<Pose2d>(Replicate::INTERPOLATED).unwrap();
    let entity = server.world_mut().spawn((Replicated, Pose2d { x: 0.0, y: 0.0, angle: PI - 0.1, discontinuity: 0 }));

    let gate = Arc::new(Mutex::new(GateState::default()));
    let release_one = Arc::new(Mutex::new(None));
    let mut client = headless();
    client
        .add_plugin(MultiplayerPlugin::<Move>::client(
            ReplayOneTransport { inner: net.connect(), state: gate.clone(), release_one },
            config,
        ))
        .unwrap();
    client.replicate::<Pose2d>(Replicate::INTERPOLATED).unwrap();
    let hash_before = client.resources().get::<Replication>().unwrap().schema_hash();
    set_pose_interpolator(&mut client, interpolate_pose);
    let hash_after = client.resources().get::<Replication>().unwrap().schema_hash();
    assert_eq!(hash_before, hash_after);
    assert_eq!(hash_after, server.resources().get::<Replication>().unwrap().schema_hash());

    let step = |net: &SimNetwork, server: &mut Engine, client: &mut Engine| {
        net.advance(Duration::from_secs_f64(DT));
        server.run_frames(1, DT);
        client.run_frames(1, DT);
    };

    for _ in 0..40 {
        step(&net, &mut server, &mut client);
    }
    assert_eq!(client.resources().get::<ClientSession<Move>>().unwrap().status(), ClientStatus::Playing);
    let net_id = server.world().get::<&NetId>(entity).unwrap().0;
    let local = client.resources().get::<ClientSession<Move>>().unwrap().entity(net_id).unwrap();

    // Skip 3 snapshots between samples so playback evaluates fractional t in (0, 1).
    // Rotate across +PI / -PI: custom interpolator must take the short arc near +-PI, not 0.
    gate.lock().expect("lock").hold = true;
    server.world_mut().get::<&mut Pose2d>(entity).unwrap().angle = -PI + 0.1;
    for _ in 0..3 {
        step(&net, &mut server, &mut client);
    }
    gate.lock().expect("lock").hold = false;
    gate.lock().expect("lock").held.clear();
    let mut saw_mid = false;
    for _ in 0..20 {
        step(&net, &mut server, &mut client);
        let p = *client.world().get::<&Pose2d>(local).unwrap();
        assert!(p.angle.abs() > PI - 0.25, "angle crossed 0 instead of PI: {}", p.angle);
        if (p.angle - (PI - 0.1)).abs() > 1e-3 && (p.angle - (-PI + 0.1)).abs() > 1e-3 {
            saw_mid = true;
        }
    }
    assert!(saw_mid, "expected intermediate wrapped angle samples");

    // Change discontinuity counter and teleport across a multi-tick sample span: must snap to 200.
    gate.lock().expect("lock").hold = true;
    {
        let mut p = server.world_mut().get::<&mut Pose2d>(entity).unwrap();
        p.x = 200.0;
        p.discontinuity = 1;
    }
    for _ in 0..3 {
        step(&net, &mut server, &mut client);
    }
    gate.lock().expect("lock").hold = false;
    gate.lock().expect("lock").held.clear();
    for _ in 0..20 {
        step(&net, &mut server, &mut client);
        let p = *client.world().get::<&Pose2d>(local).unwrap();
        assert!(p.x == 0.0 || p.x == 200.0, "blended across discontinuity: {p:?}");
        if p.x == 200.0 {
            assert_eq!(p.discontinuity, 1);
        }
    }
    assert_eq!(client.world().get::<&Pose2d>(local).unwrap().x, 200.0);
}

#[test]
fn typed_interpolator_errors_distance_snap_invalid_output_and_entity_fields() {
    let config = Config { interpolation_delay: 4..=4, ..Config::default() };
    let net = SimNetwork::new(conditions(10, 0, 0.0), 1);
    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Move>::server(net.server(), config.clone())).unwrap();
    server.replicate::<Pose2d>(Replicate::INTERPOLATED).unwrap();
    server.replicate::<Target>(Replicate::INTERPOLATED).unwrap();
    let anchor = server.world_mut().spawn((Replicated,));
    let mover = server.world_mut().spawn((
        Replicated,
        Pose2d { x: 0.0, y: 0.0, angle: 0.0, discontinuity: 0 },
        Target { who: anchor.to_bits().get(), weight: 0.0, _pad: 0 },
    ));

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<Move>::client(net.connect(), config)).unwrap();
    // Must fail before the component is replicated.
    let err = client.resources_mut().get_mut::<Replication>().unwrap().set_interpolator::<Pose2d>(interpolate_pose).unwrap_err();
    assert!(matches!(err, NetError::Schema(_)), "unexpected error: {err}");

    client.replicate::<Pose2d>(Replicate::INTERPOLATED).unwrap();
    client.replicate::<Target>(Replicate::INTERPOLATED).unwrap();
    // Distance threshold teleport snaps without discontinuity increment.
    set_pose_interpolator(&mut client, interpolate_pose_distance_snap);
    client.resources_mut().get_mut::<Replication>().unwrap().set_interpolator::<Target>(interpolate_target_preserve_entity).unwrap();

    let step = |net: &SimNetwork, server: &mut Engine, client: &mut Engine| {
        net.advance(Duration::from_secs_f64(DT));
        server.run_frames(1, DT);
        client.run_frames(1, DT);
    };
    for _ in 0..40 {
        step(&net, &mut server, &mut client);
    }
    let anchor_id = server.world().get::<&NetId>(anchor).unwrap().0;
    let mover_id = server.world().get::<&NetId>(mover).unwrap().0;
    let local_anchor = client.resources().get::<ClientSession<Move>>().unwrap().entity(anchor_id).unwrap();
    let local_mover = client.resources().get::<ClientSession<Move>>().unwrap().entity(mover_id).unwrap();

    server.world_mut().get::<&mut Pose2d>(mover).unwrap().x = 120.0;
    server.world_mut().get::<&mut Target>(mover).unwrap().weight = 10.0;
    for _ in 0..16 {
        step(&net, &mut server, &mut client);
        let p = *client.world().get::<&Pose2d>(local_mover).unwrap();
        assert!(p.x == 0.0 || p.x == 120.0, "distance teleport blended: {p:?}");
        let t = *client.world().get::<&Target>(local_mover).unwrap();
        assert_eq!(efeengine_core::ecs::entity_from_bits(t.who), Some(local_anchor), "entity handle must stay mapped");
    }
    assert_eq!(client.world().get::<&Pose2d>(local_mover).unwrap().x, 120.0);
    assert!((client.world().get::<&Target>(local_mover).unwrap().weight - 10.0).abs() < 1e-3);

    // Non-finite output from a buggy custom interpolator falls back safely to sample `b`.
    set_pose_interpolator(&mut client, interpolate_pose_nan);
    server.world_mut().get::<&mut Pose2d>(mover).unwrap().x = 150.0;
    for _ in 0..16 {
        step(&net, &mut server, &mut client);
    }
    assert_eq!(client.world().get::<&Pose2d>(local_mover).unwrap().x, 150.0);
}

#[test]
fn owner_without_prediction_receives_latest_and_interpolated_state() {
    // Part 1: owner with Replicate::LATEST receives updates immediately.
    {
        let mut h = Harness::new(conditions(15, 0, 0.0), 1, Config::default(), Replicate::LATEST);
        h.run_until_playing();
        h.steps(20);
        let peer = h.session().clients().next().unwrap();
        let server_avatar = h.session().avatar(peer).unwrap();
        let client_avatar = h.client(0).avatar().unwrap();
        h.server.world_mut().get::<&mut Transform>(server_avatar).unwrap().position.x = 77.0;
        h.steps(10);
        assert_eq!(h.clients[0].world().get::<&Transform>(client_avatar).unwrap().position.x, 77.0);
    }

    // Part 2: owner with Replicate::INTERPOLATED (not predicted) interpolates without flickering to latest.
    {
        let config = Config { interpolation_delay: 6..=6, ..Config::default() };
        let net = SimNetwork::new(conditions(15, 0, 0.0), 1);
        let mut server = headless();
        server.add_plugin(MultiplayerPlugin::<Move>::server(net.server(), config.clone())).unwrap();
        server.replicate::<Transform>(Replicate::INTERPOLATED).unwrap();
        server.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(),))).unwrap();
        server
            .add_system(Stage::FixedUpdate, |cx: &mut efeengine_core::engine::schedule::Ctx<'_>| {
                let mut q = cx.world.query::<(&Replicated, &mut Transform)>();
                for (_, t) in &mut q {
                    t.position.x += 2.0;
                }
            })
            .order(NET_SIMULATE + 1);

        let mut client = headless();
        client.add_plugin(MultiplayerPlugin::<Move>::client(net.connect(), config)).unwrap();
        client.replicate::<Transform>(Replicate::INTERPOLATED).unwrap();
        let seen_in_update = Arc::new(Mutex::new(Vec::<f32>::new()));
        let sink = seen_in_update.clone();
        client
            .add_system(Stage::Update, move |cx: &mut efeengine_core::engine::schedule::Ctx<'_>| {
                let avatar = cx.resources.get::<ClientSession<Move>>().and_then(|s| s.avatar());
                if let Some(e) = avatar
                    && let Ok(t) = cx.world.get::<&Transform>(e)
                {
                    sink.lock().expect("lock").push(t.position.x);
                }
            })
            .order(order::USER);

        for _ in 0..80 {
            net.advance(Duration::from_secs_f64(DT));
            server.run_frames(1, DT);
            client.run_frames(1, DT);
        }
        let avatar = client.resources().get::<ClientSession<Move>>().unwrap().avatar().unwrap();
        let peer = server.resources().get::<ServerSession<Move>>().unwrap().clients().next().unwrap();
        let server_avatar = server.resources().get::<ServerSession<Move>>().unwrap().avatar(peer).unwrap();

        let before_samples = seen_in_update.lock().expect("lock").len();
        let mut prev = client.world().get::<&Transform>(avatar).unwrap().position.x;
        let mut moved_steps = 0;
        for _ in 0..60 {
            net.advance(Duration::from_secs_f64(DT));
            server.run_frames(1, DT);
            // Run Update right after PreUpdate receive, checking no flicker to raw latest.
            client.run_frames(1, DT);
            let now = client.world().get::<&Transform>(avatar).unwrap().position.x;
            let server_x = server.world().get::<&Transform>(server_avatar).unwrap().position.x;
            assert!(now >= prev - 1e-3, "owner interpolation moved backwards: {prev} -> {now}");
            assert!(now < server_x - 4.0, "owner must be interpolated in the past: {now} vs server {server_x}");
            if (now - prev) > 0.5 {
                moved_steps += 1;
            }
            prev = now;
        }
        assert!(moved_steps >= 50, "owner interpolated smoothly on most steps: {moved_steps}");
        // Verify Update never saw a jump forward followed by a step back.
        let update_xs = seen_in_update.lock().expect("lock");
        for w in update_xs[before_samples..].windows(2) {
            assert!(w[1] >= w[0] - 1e-3, "flickered to latest during Update: {} -> {}", w[0], w[1]);
        }
    }

    // Part 3: same avatar with one PREDICTED component and one INTERPOLATED (unpredicted) component.
    {
        let config = Config { interpolation_delay: 6..=6, ..Config::default() };
        let net = SimNetwork::new(conditions(15, 0, 0.0), 1);
        let mut server = headless();
        server.add_plugin(MultiplayerPlugin::<Move>::server(net.server(), config.clone())).unwrap();
        server.replicate::<Transform>(Replicate::PREDICTED).unwrap();
        server.replicate::<Pose2d>(Replicate::INTERPOLATED).unwrap();
        server.set_simulation::<Move>(movement).unwrap();
        server.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(), Pose2d::default()))).unwrap();

        let gate = Arc::new(Mutex::new(GateState::default()));
        let release_one = Arc::new(Mutex::new(None));
        let mut client = headless();
        client
            .add_plugin(MultiplayerPlugin::<Move>::client(
                ReplayOneTransport { inner: net.connect(), state: gate.clone(), release_one },
                config,
            ))
            .unwrap();
        client.replicate::<Transform>(Replicate::PREDICTED).unwrap();
        client.replicate::<Pose2d>(Replicate::INTERPOLATED).unwrap();
        set_pose_interpolator(&mut client, interpolate_pose);
        client.set_simulation::<Move>(movement).unwrap();

        for _ in 0..60 {
            net.advance(Duration::from_secs_f64(DT));
            server.run_frames(1, DT);
            client.run_frames(1, DT);
        }
        let avatar = client.resources().get::<ClientSession<Move>>().unwrap().avatar().unwrap();
        let peer = server.resources().get::<ServerSession<Move>>().unwrap().clients().next().unwrap();
        let server_avatar = server.resources().get::<ServerSession<Move>>().unwrap().avatar(peer).unwrap();

        client.insert_resource(LocalInput(Move { dir: vec2(1.0, 0.0), fire: false }));
        // Skip 3 snapshots so interpolation spans multiple ticks and evaluates fractional t.
        gate.lock().expect("lock").hold = true;
        server.world_mut().get::<&mut Pose2d>(server_avatar).unwrap().x = 100.0;
        net.advance(Duration::from_secs_f64(DT));
        server.run_frames(1, DT);
        client.run_frames(1, DT);
        // Predicted Transform moves immediately on the client.
        assert!(client.world().get::<&Transform>(avatar).unwrap().position.x > 0.0);
        for _ in 0..2 {
            net.advance(Duration::from_secs_f64(DT));
            server.run_frames(1, DT);
            client.run_frames(1, DT);
        }
        gate.lock().expect("lock").hold = false;
        gate.lock().expect("lock").held.clear();

        let mut saw_mid = false;
        for _ in 0..24 {
            net.advance(Duration::from_secs_f64(DT));
            server.run_frames(1, DT);
            client.run_frames(1, DT);
            let px = client.world().get::<&Pose2d>(avatar).unwrap().x;
            if px > 0.0 && px < 100.0 {
                saw_mid = true;
            }
        }
        assert!(saw_mid, "unpredicted Pose2d on predicted avatar must interpolate");
        assert_eq!(client.world().get::<&Pose2d>(avatar).unwrap().x, 100.0);
    }
}

fn action_sim(step: &mut SimStep<'_, Action>) {
    if let Ok(mut t) = step.world.get::<&mut Transform>(step.entity) {
        t.position += step.input.dir * SPEED * step.dt;
    }
    if step.input.toggle_shield == 1 {
        let _ = step.world.insert_one(step.entity, Shield { amount: 25.0 });
    } else if step.input.toggle_shield == 2 {
        let _ = step.world.remove_one::<Shield>(step.entity);
    }
    if step.input.give_buff == 1 && step.resources.get::<Buff>().is_none() {
        step.resources.insert(Buff(step.tick));
    }
    if step.input.drop_buff == 1 {
        step.resources.remove::<Buff>();
    }
}

#[test]
fn reconciliation_handles_absent_predicted_components_and_resources() {
    let config = Config::default();
    let net = SimNetwork::new(conditions(60, 0, 0.0), 1);

    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Action>::server(net.server(), config.clone())).unwrap();
    server.replicate::<Transform>(Replicate::PREDICTED).unwrap();
    server.replicate::<Shield>(Replicate::PREDICTED).unwrap();
    server.predict_resource::<Buff>().unwrap();
    server.set_simulation::<Action>(action_sim).unwrap();
    server.on_join::<Action>(|e, _| e.world_mut().spawn((Transform::default(),))).unwrap();

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<Action>::client(net.connect(), config)).unwrap();
    client.replicate::<Transform>(Replicate::PREDICTED).unwrap();
    client.replicate::<Shield>(Replicate::PREDICTED).unwrap();
    client.predict_resource::<Buff>().unwrap();
    client.set_simulation::<Action>(action_sim).unwrap();

    let step = |net: &SimNetwork, server: &mut Engine, client: &mut Engine| {
        net.advance(Duration::from_secs_f64(DT));
        server.run_frames(1, DT);
        client.run_frames(1, DT);
    };
    for _ in 0..80 {
        step(&net, &mut server, &mut client);
    }
    let client_avatar = client.resources().get::<ClientSession<Action>>().unwrap().avatar().unwrap();
    let peer = server.resources().get::<ServerSession<Action>>().unwrap().clients().next().unwrap();
    let server_avatar = server.resources().get::<ServerSession<Action>>().unwrap().avatar(peer).unwrap();

    // Absent on both server and client: no spurious correction.
    let base_corrections = client.resources().get::<ClientSession<Action>>().unwrap().stats().corrections;
    for _ in 0..20 {
        step(&net, &mut server, &mut client);
    }
    assert_eq!(client.resources().get::<ClientSession<Action>>().unwrap().stats().corrections, base_corrections);

    // Client predicts Shield present while server strips toggle_shield -> server absence removes Shield.
    client.insert_resource(LocalInput(Action { toggle_shield: 1, ..Action::default() }));
    server
        .set_input_validator::<Action>(|_, a| {
            a.toggle_shield = 0;
            a.give_buff = 0;
            true
        })
        .unwrap();
    step(&net, &mut server, &mut client);
    assert!(client.world().get::<&Shield>(client_avatar).is_ok());
    client.insert_resource(LocalInput(Action::default()));
    for _ in 0..30 {
        step(&net, &mut server, &mut client);
    }
    assert!(server.world().get::<&Shield>(server_avatar).is_err());
    assert!(client.world().get::<&Shield>(client_avatar).is_err(), "server absence must remove predicted component");

    // Resource absent at tick T0, inserted locally afterward, then server forces a correction at T0:
    // Buff must be removed before replay and remain absent.
    assert!(client.resources().get::<Buff>().is_none());
    for _ in 0..3 {
        step(&net, &mut server, &mut client);
    }
    // Mutate server Transform so a correction arrives for a tick where Buff was still absent.
    server.world_mut().get::<&mut Transform>(server_avatar).unwrap().position.y = 20.0;
    step(&net, &mut server, &mut client);
    client.insert_resource(Buff(555));
    let mut removed = false;
    for _ in 0..20 {
        step(&net, &mut server, &mut client);
        if client.resources().get::<Buff>().is_none() {
            removed = true;
            break;
        }
    }
    assert!(removed, "reconciliation must remove a predicted resource that was absent at the restored tick");

    // Reverse component case: server adds Shield when client lacks it -> reconciliation inserts it.
    server.world_mut().insert_one(server_avatar, Shield { amount: 88.0 }).unwrap();
    for _ in 0..30 {
        step(&net, &mut server, &mut client);
    }
    assert_eq!(client.world().get::<&Shield>(client_avatar).unwrap().amount, 88.0);

    // Resource present at tick T, removed locally by prediction, then server forces correction at T:
    // Buff must be restored before replay.
    client.insert_resource(Buff(999));
    // Run past the client's lead so the next server correction tick already recorded Buff(999).
    for _ in 0..16 {
        step(&net, &mut server, &mut client);
    }
    // Remove Buff on the client right before a server correction arrives for an earlier tick that had Buff(999).
    server.world_mut().get::<&mut Transform>(server_avatar).unwrap().position.y = 42.0;
    step(&net, &mut server, &mut client);
    client.resources_mut().remove::<Buff>();
    let mut restored = false;
    for _ in 0..20 {
        step(&net, &mut server, &mut client);
        if client.resources().get::<Buff>().as_deref() == Some(&Buff(999)) {
            restored = true;
            break;
        }
    }
    assert!(restored, "reconciliation must restore a predicted resource that was present at the restored tick");
}

#[derive(Clone, Default)]
struct GateState {
    hold: bool,
    held: VecDeque<TransportEvent>,
}

/// Injects one previously held packet into the client transport on demand.
struct ReplayOneTransport {
    inner: SimTransport,
    state: Arc<Mutex<GateState>>,
    release_one: Arc<Mutex<Option<TransportEvent>>>,
}

impl Transport for ReplayOneTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        if let Some(ev) = self.release_one.lock().expect("lock").take() {
            return Ok(Some(ev));
        }
        let mut s = self.state.lock().expect("lock");
        while let Some(ev) = self.inner.poll()? {
            if s.hold && matches!(ev, TransportEvent::Packet(..)) {
                s.held.push_back(ev);
            } else {
                return Ok(Some(ev));
            }
        }
        Ok(None)
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        self.inner.send(peer, channel, data)
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        self.inner.disconnect(peer)
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        self.inner.flush()
    }

    fn max_packet_len(&self) -> usize {
        self.inner.max_packet_len()
    }
}

#[test]
fn history_gap_triggers_hard_reset_without_stale_replay() {
    let config = Config { idle_timeout: Duration::from_secs(60), expiry_ticks: 300, ..Config::default() };
    let net = SimNetwork::new(conditions(10, 0, 0.0), 1);
    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Move>::server(net.server(), config.clone())).unwrap();
    register(&mut server, Replicate::PREDICTED.smoothed());
    server.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(), Health::default()))).unwrap();

    let gate = Arc::new(Mutex::new(GateState::default()));
    let release_one = Arc::new(Mutex::new(None));
    let mut client = headless();
    client
        .add_plugin(MultiplayerPlugin::<Move>::client(
            ReplayOneTransport { inner: net.connect(), state: gate.clone(), release_one: release_one.clone() },
            config,
        ))
        .unwrap();
    register(&mut client, Replicate::PREDICTED.smoothed());

    let step = |net: &SimNetwork, server: &mut Engine, client: &mut Engine| {
        net.advance(Duration::from_secs_f64(DT));
        server.run_frames(1, DT);
        client.run_frames(1, DT);
    };
    for _ in 0..40 {
        step(&net, &mut server, &mut client);
    }
    let client_avatar = client.resources().get::<ClientSession<Move>>().unwrap().avatar().unwrap();
    let peer = server.resources().get::<ServerSession<Move>>().unwrap().clients().next().unwrap();
    let server_avatar = server.resources().get::<ServerSession<Move>>().unwrap().avatar(peer).unwrap();

    // Seed a small smoothing offset first so we can verify the hard reset clears it too.
    server.world_mut().get::<&mut Transform>(server_avatar).unwrap().position.y = 10.0;
    for _ in 0..10 {
        step(&net, &mut server, &mut client);
    }
    let offset_before = client.world().get::<&Transform>(client_avatar).unwrap().position.y
        - client.resources().get::<ClientSession<Move>>().unwrap().presented::<Transform>(&client).unwrap().position.y;
    assert!(offset_before.abs() > 0.1, "expected active smoothing offset before gap: {offset_before}");

    // Stop delivering server packets to the client, move the server avatar to a distinctive pose,
    // and let the client keep predicting past the 128-tick history window.
    gate.lock().expect("lock").hold = true;
    server.world_mut().get::<&mut Transform>(server_avatar).unwrap().position = vec2(50.0, 777.0);
    client.insert_resource(LocalInput(Move { dir: vec2(1.0, 0.0), fire: false }));
    for _ in 0..150 {
        step(&net, &mut server, &mut client);
    }
    // Grab the first held snapshot carrying the server's tick right after gating started.
    // Wait: pick the 3rd held packet to be sure it contains the (50.0, 777.0) change and is still
    // strictly older than the 128-tick history retained on the client.
    let old_packet = {
        let mut s = gate.lock().expect("lock");
        assert!(s.held.len() > 130, "expected > 130 held packets, got {}", s.held.len());
        s.held.remove(2).expect("held snapshot")
    };
    client.insert_resource(LocalInput(Move::default()));
    let stats_before = client.resources().get::<ClientSession<Move>>().unwrap().stats();
    let dist_before = client.resources().get::<Distance>().unwrap().0;

    // Deliver only that old snapshot (newer than client.applied, older than oldest retained history frame).
    *release_one.lock().expect("lock") = Some(old_packet);
    step(&net, &mut server, &mut client);

    let stats_after = client.resources().get::<ClientSession<Move>>().unwrap().stats();
    let pos_after = client.world().get::<&Transform>(client_avatar).unwrap().position;
    let presented_after = client.resources().get::<ClientSession<Move>>().unwrap().presented::<Transform>(&client).unwrap().position;
    let dist_after = client.resources().get::<Distance>().unwrap().0;

    assert_eq!(pos_after, vec2(50.0, 777.0), "must hard-reset to authoritative pose without replaying across missing ticks");
    assert_eq!(presented_after, pos_after, "hard reset must clear stale smoothing offset");
    assert_eq!(stats_after.replayed_ticks, stats_before.replayed_ticks, "must not replay across a history gap");
    assert_eq!(stats_after.resyncs, stats_before.resyncs + 1, "must record a resync on history gap");
    assert_eq!(dist_after, dist_before, "must not double-apply 128 ticks to predicted resources");

    // Reopen the gate: clock and prediction recover cleanly and converge with the server.
    gate.lock().expect("lock").hold = false;
    gate.lock().expect("lock").held.clear();
    for _ in 0..80 {
        step(&net, &mut server, &mut client);
    }
    let final_client = client.world().get::<&Transform>(client_avatar).unwrap().position;
    let final_server = server.world().get::<&Transform>(server_avatar).unwrap().position;
    assert_eq!(final_client, final_server, "must resume normal prediction after history gap");
}
