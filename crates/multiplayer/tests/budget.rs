//! The per-client byte budget, the interest radius and packet sizes.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::*;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork, SimTransport};
use efeengine_multiplayer::*;

/// Records the largest packet sent, and refuses those over `max` as a datagram socket would.
struct Sizes {
    inner: SimTransport,
    max: usize,
    largest: Arc<AtomicUsize>,
}

impl Transport for Sizes {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        self.inner.poll()
    }
    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        if data.len() > self.max {
            self.largest.store(usize::MAX, Ordering::Relaxed);
            return Err(TransportError::TooLarge);
        }
        self.largest.fetch_max(data.len(), Ordering::Relaxed);
        self.inner.send(peer, channel, data)
    }
    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        self.inner.disconnect(peer)
    }
    fn flush(&mut self) -> Result<(), TransportError> {
        self.inner.flush()
    }
    fn max_packet_len(&self) -> usize {
        self.max
    }
}

/// A harness with one client whose server transport records packet sizes.
fn measured(conditions: Conditions, config: Config) -> (Harness, Arc<AtomicUsize>) {
    let net = SimNetwork::new(conditions, 0xC0FFEE);
    let largest = Arc::new(AtomicUsize::new(0));
    let transport = Sizes { inner: net.server(), max: 64 * 1024, largest: largest.clone() };
    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Move>::server(transport, config.clone())).unwrap();
    register(&mut server, Replicate::PREDICTED);
    server.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(), Health { hp: 100, ..Default::default() }))).unwrap();
    let clients = vec![client_with(net.connect(), config, Replicate::PREDICTED)];
    (Harness { net, server, clients }, largest)
}

fn scatter(h: &mut Harness, n: usize, spacing: f32) -> Vec<Entity> {
    (1..=n)
        .map(|i| h.server.world_mut().spawn((Replicated, Transform::from_position(vec2(i as f32 * spacing, 0.0)), Health::default())))
        .collect()
}

fn drift(h: &mut Harness, entities: &[Entity], by: f32) {
    for &e in entities {
        h.server.world_mut().get::<&mut Transform>(e).unwrap().position.y += by;
    }
}

/// Entities of the client's world that came from the server.
fn mirrored(h: &Harness) -> usize {
    h.clients[0].world().query::<&NetId>().iter().count()
}

#[test]
fn a_client_under_budget_pressure_stays_within_it_and_converges() {
    let config = Config { budget: Some(500), ..Config::default() };
    let (mut h, largest) = measured(conditions(60, 20, 0.1), config);
    h.run_until_playing();
    let all = scatter(&mut h, 150, 1.0);
    for _ in 0..120 {
        drift(&mut h, &all, 0.5);
        h.step();
    }
    assert!(largest.load(Ordering::Relaxed) <= 500, "{}", largest.load(Ordering::Relaxed));
    assert_ne!(picture(&h.clients[0]), picture(&h.server), "the budget must be too small to keep up");
    for &e in &all[..20] {
        h.server.world_mut().despawn(e).unwrap();
    }
    h.steps(400);
    assert_eq!(picture(&h.clients[0]), picture(&h.server));
    assert!(largest.load(Ordering::Relaxed) <= 500);
}

#[test]
fn a_far_entity_is_not_starved_by_busy_near_ones() {
    let config = Config { budget: Some(300), ..Config::default() };
    let (mut h, _) = measured(conditions(20, 0, 0.0), config);
    h.run_until_playing();
    let near = scatter(&mut h, 40, 0.1);
    let far = h.server.world_mut().spawn((Replicated, Transform::from_position(vec2(5000.0, 0.0))));
    for tick in 0.. {
        drift(&mut h, &near, 0.01);
        h.step();
        let id = h.session().net_id(far);
        if id.is_some_and(|id| h.client(0).entity(id.0).is_some()) {
            break;
        }
        // weight ratio about 50, a handful of entities per tick
        assert!(tick < 600, "the far entity never arrived");
    }
}

#[test]
fn relevance_decides_who_is_served_first() {
    let config = Config { budget: Some(200), ..Config::default() };
    let (mut h, _) = measured(conditions(10, 0, 0.0), config);
    h.server.set_relevance::<Move>(|r| if r.world.get::<&Health>(r.entity).is_ok_and(|h| h.hp == 7) { 100.0 } else { 0.01 }).unwrap();
    h.run_until_playing();
    scatter(&mut h, 100, 1.0);
    let wanted = h.server.world_mut().spawn((Replicated, Transform::default(), Health { hp: 7, ..Default::default() }));
    h.steps(6);
    let id = h.session().net_id(wanted).unwrap().0;
    assert!(h.client(0).entity(id).is_some(), "the relevant entity goes first");
    assert!(mirrored(&h) < 60, "{}", mirrored(&h));
}

#[test]
fn entities_leave_and_enter_the_interest_radius_cleanly() {
    let config = Config { interest_radius: Some(100.0), ..Config::default() };
    let (mut h, _) = measured(conditions(50, 20, 0.15), config);
    h.run_until_playing();
    let e = h.server.world_mut().spawn((Replicated, Transform::from_position(vec2(50.0, 0.0)), Health { hp: 3, ..Default::default() }));
    let hidden = h.server.world_mut().spawn((Replicated, Transform::from_position(vec2(500.0, 0.0))));
    // no Transform: always relevant; points at whatever is followed
    let pointer = h.server.world_mut().spawn((Replicated, Target { who: e.to_bits().get(), ..Default::default() }));
    h.steps(60);
    let id = |h: &Harness, e| h.session().net_id(e).unwrap().0;
    let (e_id, hidden_id, pointer_id) = (id(&h, e), id(&h, hidden), id(&h, pointer));
    let target = |h: &Harness| {
        let p = h.client(0).entity(pointer_id).unwrap();
        h.clients[0].world().get::<&Target>(p).unwrap().who
    };
    assert!(h.client(0).entity(e_id).is_some());
    assert!(h.client(0).entity(hidden_id).is_none());
    assert_eq!(target(&h), h.client(0).entity(e_id).unwrap().to_bits().get());
    assert_eq!(mirrored(&h), 3, "avatar, e, pointer");

    for round in 0..6 {
        h.server.world_mut().get::<&mut Transform>(e).unwrap().position.x = 400.0;
        // a component goes away while it is out of sight, or just before
        if round % 2 == 0 {
            h.server.world_mut().remove_one::<Health>(e).unwrap();
        }
        // sometimes back before the client has even confirmed it was gone
        h.steps(if round < 3 { 4 } else { 60 });
        if round >= 3 {
            assert!(h.client(0).entity(e_id).is_none());
            assert_eq!(target(&h), 0);
            assert_eq!(mirrored(&h), 2);
        }
        h.server.world_mut().get::<&mut Transform>(e).unwrap().position.x = 50.0;
        h.steps(60);
        let local = h.client(0).entity(e_id).unwrap();
        assert_eq!(h.clients[0].world().get::<&Health>(local).is_ok(), round % 2 != 0, "round {round}");
        assert_eq!(target(&h), local.to_bits().get());
        assert_eq!(mirrored(&h), 3);
        if round % 2 == 0 {
            h.server.world_mut().insert_one(e, Health { hp: 3, ..Default::default() }).unwrap();
        }
    }
    // within the 10% margin an entity that is there stays, one that is not stays out
    h.server.world_mut().get::<&mut Transform>(e).unwrap().position.x = 105.0;
    h.server.world_mut().get::<&mut Transform>(hidden).unwrap().position.x = 105.0;
    h.steps(60);
    assert!(h.client(0).entity(e_id).is_some());
    assert!(h.client(0).entity(hidden_id).is_none());
    h.server.world_mut().despawn(e).unwrap();
    h.steps(60);
    assert_eq!(mirrored(&h), 2);
}

#[test]
fn prediction_is_not_disturbed_by_the_budget() {
    let config = Config { budget: Some(150), ..Config::default() };
    let (mut h, _) = measured(conditions(100, 10, 0.05), config);
    h.run_until_playing();
    let others = scatter(&mut h, 60, 1.0);
    h.steps(120);
    let before = h.client(0).stats().corrections;
    for i in 0..300 {
        h.input(0, Move { dir: vec2(if i % 60 < 30 { 1.0 } else { -1.0 }, 0.5), fire: false });
        drift(&mut h, &others, 0.1);
        h.step();
    }
    // loss of inputs may still cause some
    let corrections = h.client(0).stats().corrections - before;
    assert!(corrections <= 5, "{corrections}");
}

#[test]
fn a_welcome_larger_than_a_packet_is_fragmented() {
    let net = SimNetwork::new(conditions(10, 0, 0.0), 2);
    let content = (0..40).map(|i| [i; 32]).collect();
    let config = Config { content, idle_timeout: Duration::from_secs(60), ..Config::default() };
    let largest = Arc::new(AtomicUsize::new(0));
    let small = |inner| Sizes { inner, max: 200, largest: largest.clone() };
    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Move>::server(small(net.server()), config.clone())).unwrap();
    register(&mut server, Replicate::LATEST);
    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<Move>::client(small(net.connect()), config)).unwrap();
    register(&mut client, Replicate::LATEST);
    let mut h = Harness { net, server, clients: vec![client] };
    for i in 0..30 {
        h.server.world_mut().spawn((Replicated, Transform::from_position(vec2(i as f32, 0.0))));
    }
    h.steps(60);
    assert_eq!(h.client(0).status(), ClientStatus::Playing);
    assert_eq!(picture(&h.clients[0]), picture(&h.server));
    assert!(largest.load(Ordering::Relaxed) <= 200, "something over the limit was sent");
}

#[test]
fn a_slow_link_gets_one_full_snapshot() {
    // one way 1.5 s: the round trip is longer than the 128 tick expiry
    let config = Config { idle_timeout: Duration::from_secs(60), ..Config::default() };
    let net = SimNetwork::new(conditions(1500, 0, 0.0), 9);
    let server = server(&net, config.clone(), Replicate::LATEST);
    let mut h = Harness { server, clients: vec![client_with(net.connect(), config, Replicate::LATEST)], net };
    let kept = h.server.world_mut().spawn((Replicated, Transform::default()));
    let doomed = h.server.world_mut().spawn((Replicated, Transform::default()));
    // the full snapshot is on its way; the world changes meanwhile
    h.steps(120);
    h.server.world_mut().despawn(doomed).unwrap();
    h.server.world_mut().get::<&mut Transform>(kept).unwrap().position.x = 5.0;
    h.steps(600);
    let peer = h.session().clients().next().unwrap();
    assert_eq!(h.session().peer_stats(peer).unwrap().full_snapshots, 1);
    assert_eq!(h.client(0).stats().full_snapshots, 1);
    assert_eq!(picture(&h.clients[0]), picture(&h.server));
}

#[test]
fn a_slow_link_converges_under_a_budget() {
    let config = Config { budget: Some(300), idle_timeout: Duration::from_secs(60), ..Config::default() };
    let (mut h, _) = measured(conditions(1500, 0, 0.0), config);
    h.steps(600);
    let all = scatter(&mut h, 40, 1.0);
    drift(&mut h, &all[..10], 1.0);
    h.steps(1200);
    assert_eq!(picture(&h.clients[0]), picture(&h.server));
    assert_eq!(h.client(0).stats().full_snapshots, 1);
}
