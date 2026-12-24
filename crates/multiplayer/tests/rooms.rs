mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use efeengine_core::engine::Engine;
use efeengine_core::engine::schedule::{Ctx, Stage};
use efeengine_core::prelude::*;
use efeengine_multiplayer::protocol::{Header, Message, encode, unwrap_room, wrap_room};
use efeengine_multiplayer::rooms::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SERVER, SimNetwork, SimTransport};
use efeengine_multiplayer::*;

/// Put into a room's engine to make its simulation panic.
struct Boom;
/// Only in the client's scene loader, to see that scenery goes away with the room.
struct Scenery;

fn catalogue() -> SceneCatalogue {
    let load = |e: &mut Engine| {
        e.world_mut().spawn((Scenery,));
        Ok(())
    };
    SceneCatalogue::new().with("arena", load).with("cave", load)
}

fn factory(spec: &RoomSpec) -> Result<Engine, String> {
    if spec.kind == "broken" {
        return Err("no such mode".into());
    }
    let mut e = headless();
    e.add_plugin(spec.plugin::<Move>()).map_err(|e| e.to_string())?;
    register(&mut e, Replicate::PREDICTED);
    e.on_join::<Move>(|e, _| {
        let room = e.resources().get::<RoomInfo>().expect("room info").id as i32;
        e.world_mut().spawn((Transform::default(), Health { hp: secret(room as u64), ..Default::default() }))
    })
    .map_err(|e| e.to_string())?;
    e.add_system(Stage::FixedUpdate, |cx: &mut Ctx<'_>| {
        assert!(cx.resources.get::<Boom>().is_none(), "boom");
    });
    Ok(e)
}

/// A value only the members of `room` may ever see.
fn secret(room: u64) -> i32 {
    0x5EC0_0000 + room as i32
}

/// Keeps a copy of everything a client receives.
struct Tap(SimTransport, Arc<Mutex<Vec<Vec<u8>>>>, Arc<AtomicUsize>);

impl Transport for Tap {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        let event = self.0.poll()?;
        if let Some(TransportEvent::Packet(_, _, data)) = &event {
            self.1.lock().unwrap().push(data.to_vec());
        }
        Ok(event)
    }
    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        if self.2.load(Ordering::Relaxed) > 0 {
            self.2.fetch_sub(1, Ordering::Relaxed);
            return Err(TransportError::WouldBlock);
        }
        self.0.send(peer, channel, data)
    }
    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        self.0.disconnect(peer)
    }
    fn flush(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
    fn max_packet_len(&self) -> usize {
        self.0.max_packet_len()
    }
}

struct Client {
    engine: Engine,
    peer: PeerId,
    received: Arc<Mutex<Vec<Vec<u8>>>>,
    events: Vec<RoomEvent>,
    /// This many sends are refused with `WouldBlock`.
    blocked: Arc<AtomicUsize>,
}

impl Client {
    fn rooms(&self) -> efeengine_core::engine::resources::Res<'_, RoomClient> {
        self.engine.resources().get::<RoomClient>().unwrap()
    }
    fn session(&self) -> efeengine_core::engine::resources::Res<'_, ClientSession<Move>> {
        self.engine.resources().get::<ClientSession<Move>>().unwrap()
    }
    fn join(&mut self, target: JoinTarget) {
        self.engine.resources_mut().get_mut::<RoomClient>().unwrap().join(target).unwrap();
    }
    fn room(&self) -> Option<u64> {
        self.rooms().room().map(|r| r.id)
    }
    fn scenery(&self) -> usize {
        self.engine.world().query::<&Scenery>().iter().count()
    }
    /// The `Health::hp` of every replicated entity it sees.
    fn healths(&self) -> Vec<i32> {
        let mut v: Vec<i32> = self.engine.world().query::<&Health>().iter().map(|h| h.hp).collect();
        v.sort_unstable();
        v
    }
    fn saw_secret_of(&self, room: u64) -> bool {
        let needle = secret(room).to_le_bytes();
        self.received.lock().unwrap().iter().any(|p| p.windows(4).any(|w| w == needle))
    }
}

struct World {
    net: SimNetwork,
    server: RoomServer<Move>,
    clients: Vec<Client>,
}

impl World {
    fn new(conditions: Conditions, config: RoomsConfig) -> Self {
        let net = SimNetwork::new(conditions, 0xBEEF);
        let server = RoomServer::new(net.server(), config, catalogue(), factory);
        Self { net, server, clients: Vec::new() }
    }

    fn client_with(&mut self, catalogue: SceneCatalogue, config: Config) -> usize {
        let transport = self.net.connect();
        let peer = transport.peer_id();
        let received = Arc::new(Mutex::new(Vec::new()));
        let blocked = Arc::new(AtomicUsize::new(0));
        let mut engine = headless();
        RoomClient::install::<Move>(&mut engine, Tap(transport, received.clone(), blocked.clone()), config, catalogue).unwrap();
        register(&mut engine, Replicate::PREDICTED);
        self.clients.push(Client { engine, peer, received, events: Vec::new(), blocked });
        self.clients.len() - 1
    }

    fn client(&mut self) -> usize {
        self.client_with(catalogue(), Config::default())
    }

    fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.net.advance(Duration::from_secs_f64(DT));
            self.server.update(DT);
            for c in &mut self.clients {
                c.engine.run_frames(1, DT);
                let events = c.engine.resources_mut().get_mut::<RoomClient>().unwrap().take_events();
                c.events.extend(events);
            }
        }
    }

    fn join(&mut self, i: usize, target: JoinTarget) -> Option<RoomEvent> {
        self.clients[i].events.clear();
        self.clients[i].join(target);
        for _ in 0..200 {
            self.steps(1);
            if let Some(e) = self.clients[i].events.iter().find(|e| matches!(e, RoomEvent::Joined(_) | RoomEvent::Refused(_))) {
                return Some(e.clone());
            }
        }
        None
    }

    fn joined(&mut self, i: usize, target: JoinTarget) -> u64 {
        match self.join(i, target) {
            Some(RoomEvent::Joined(info)) => info.id,
            other => panic!("not joined: {other:?}"),
        }
    }

    fn playing(&self, i: usize) -> bool {
        self.clients[i].session().status() == ClientStatus::Playing && self.clients[i].session().avatar().is_some()
    }

    fn server_healths(&self, room: u64) -> Vec<i32> {
        let mut v: Vec<i32> = self.server.engine(room).unwrap().world().query::<&Health>().iter().map(|h| h.hp).collect();
        v.sort_unstable();
        v
    }

    fn avatar_position(&self, room: u64, client: usize) -> Vec2 {
        let engine = self.server.engine(room).unwrap();
        let session = engine.resources().get::<ServerSession<Move>>().unwrap();
        position(engine, session.avatar(self.clients[client].peer).expect("avatar"))
    }
}

fn create(kind: &str) -> JoinTarget {
    JoinTarget::Create { kind: kind.into(), scene: "arena".into() }
}

fn any_or_create(kind: &str) -> JoinTarget {
    JoinTarget::AnyOrCreate { kind: kind.into(), scene: "arena".into() }
}

fn any(kind: &str) -> JoinTarget {
    JoinTarget::Any { kind: kind.into() }
}

/// Two rooms with two clients each, all playing.
fn two_rooms(conditions: Conditions, config: RoomsConfig) -> (World, u64, u64) {
    let mut w = World::new(conditions, config);
    for _ in 0..4 {
        w.client();
    }
    let a = w.joined(0, create("duel"));
    assert_eq!(w.joined(1, JoinTarget::Id(a)), a);
    let b = w.joined(2, create("duel"));
    assert_eq!(w.joined(3, JoinTarget::Id(b)), b);
    w.steps(200);
    assert!((0..4).all(|i| w.playing(i)));
    (w, a, b)
}

#[test]
fn two_rooms_stay_isolated_and_replicate_under_loss() {
    let (mut w, a, b) = two_rooms(conditions(40, 15, 0.1), RoomsConfig { max_players: 2, ..Default::default() });
    assert_ne!(a, b);
    let seeds: Vec<u64> = w.server.rooms().map(|r| r.seed).collect();
    assert_ne!(seeds[0], seeds[1]);
    w.clients[0].engine.insert_resource(LocalInput(Move { dir: vec2(1.0, 0.0), fire: false }));
    w.steps(120);
    w.clients[0].engine.insert_resource(LocalInput(Move::default()));
    w.steps(300);

    for (i, room) in [(0, a), (1, a), (2, b), (3, b)] {
        assert_eq!(w.clients[i].room(), Some(room));
        assert_eq!(w.clients[i].healths(), [secret(room); 2], "client {i}");
        assert_eq!(w.server_healths(room), [secret(room); 2]);
        assert_eq!(w.clients[i].scenery(), 1);
    }
    for i in [0, 1] {
        assert!(!w.clients[i].saw_secret_of(b));
        assert!(w.clients[i].saw_secret_of(a), "the check can see secrets");
    }
    for i in [2, 3] {
        assert!(!w.clients[i].saw_secret_of(a));
    }
    let moved = w.avatar_position(a, 0);
    assert!(moved.x > 100.0, "{moved}");
    assert_eq!(w.avatar_position(a, 1), Vec2::ZERO);
    assert_eq!(w.avatar_position(b, 2), Vec2::ZERO);
    let seen = |i: usize| {
        let s = w.clients[i].session();
        position(&w.clients[i].engine, s.avatar().unwrap())
    };
    assert_eq!(seen(0), moved);
    assert_eq!(seen(2), Vec2::ZERO);
}

#[test]
fn a_client_changes_rooms_without_reconnecting() {
    let (mut w, a, b) = two_rooms(conditions(50, 30, 0.15), RoomsConfig::default());
    w.clients[0].engine.insert_resource(LocalInput(Move { dir: vec2(0.0, 1.0), fire: false }));
    for round in 0..4 {
        let (to, from) = if round % 2 == 0 { (b, a) } else { (a, b) };
        assert_eq!(w.joined(0, JoinTarget::Id(to)), to);
        w.clients[0].received.lock().unwrap().clear();
        w.steps(200);
        assert!(w.playing(0), "{:?}", w.clients[0].session().status());
        // room a has two members when the client is in it, room b gets a third
        let players = if to == a { 2 } else { 3 };
        assert_eq!(w.clients[0].healths(), vec![secret(to); players]);
        assert_eq!(w.clients[0].scenery(), 1, "the old room's scenery is gone");
        assert!(!w.clients[0].saw_secret_of(from), "nothing of the old room arrives after the switch");
        assert_eq!(w.server_healths(from).len(), if from == a { 1 } else { 2 }, "the avatar left with the client");
        assert!(w.avatar_position(to, 0).y > 50.0);
    }
    assert_eq!(w.server.peer_count(), 4);
    // the others did not notice
    assert_eq!(w.clients[1].healths(), [secret(a); 2]);

    w.clients[0].events.clear();
    w.clients[0].engine.resources_mut().get_mut::<RoomClient>().unwrap().leave();
    w.steps(100);
    assert_eq!(w.clients[0].events, [RoomEvent::Closed { room: a, reason: RoomReason::Left }]);
    assert!(w.clients[0].healths().is_empty());
    assert_eq!(w.clients[0].scenery(), 0);
    assert_eq!(w.server.room_of(w.clients[0].peer), None);
    // longer than the handshake timeout: waiting in the lobby is not a failed handshake
    w.steps(400);
    assert_eq!(w.joined(0, JoinTarget::Id(a)), a);
    w.steps(200);
    assert!(w.playing(0));
}

#[test]
fn leaving_and_rejoining_within_one_tick_keeps_the_membership() {
    let mut w = World::new(Conditions::default(), RoomsConfig::default());
    let i = w.client();
    let a = w.joined(i, create("duel"));
    w.steps(30);
    let peer = w.clients[i].peer;
    // the room sees the disconnect and the new connection in one batch
    let mut raw = w.net.connect();
    let other = raw.peer_id();
    for message in [
        Message::RoomJoin { game: "game".into(), target: JoinTarget::Id(a) },
        Message::RoomLeave { epoch: 2 },
        Message::RoomJoin { game: "game".into(), target: JoinTarget::Id(a) },
    ] {
        raw.send(SERVER, Channel::Control, encode(&Header::default(), &message).into()).unwrap();
    }
    w.steps(10);
    assert_eq!(w.server.room_of(other), Some(a));
    assert_eq!(w.server.players(a).collect::<Vec<_>>(), [peer, other]);
}

#[test]
fn refusals() {
    let config = RoomsConfig { max_players: 1, max_rooms: 2, ..Default::default() };
    let mut w = World::new(Conditions::default(), config);
    for _ in 0..3 {
        w.client();
    }
    let a = w.joined(0, create("duel"));
    let refused = |w: &mut World, i, target| match w.join(i, target) {
        Some(RoomEvent::Refused(reason)) => reason,
        other => panic!("not refused: {other:?}"),
    };
    assert_eq!(refused(&mut w, 1, JoinTarget::Id(a)), RoomReason::Full);
    assert_eq!(refused(&mut w, 1, any("duel")), RoomReason::NoRoom);
    assert_eq!(refused(&mut w, 1, JoinTarget::Id(999)), RoomReason::UnknownRoom);
    let unknown = JoinTarget::Create { kind: "duel".into(), scene: "../etc/passwd".into() };
    assert_eq!(refused(&mut w, 1, unknown), RoomReason::UnknownScene);
    assert_eq!(refused(&mut w, 1, create("broken")), RoomReason::Failed);
    assert_eq!(refused(&mut w, 0, JoinTarget::Id(a)), RoomReason::AlreadyThere);
    let b = w.joined(1, any_or_create("duel"));
    assert_ne!(a, b, "the full room is not chosen");
    assert_eq!(refused(&mut w, 2, create("duel")), RoomReason::RoomLimit);
    assert_eq!(w.server.rooms().count(), 2);

    let stranger = w.client_with(catalogue(), Config { game: "other".into(), ..Config::default() });
    assert_eq!(refused(&mut w, stranger, any("duel")), RoomReason::Game);
    // a refused client that was in a room stays there
    w.steps(100);
    assert_eq!(w.clients[0].room(), Some(a));
    assert!(w.playing(0));
}

#[test]
fn a_scene_unknown_to_the_client_is_refused() {
    let mut w = World::new(Conditions::default(), RoomsConfig::default());
    let i = w.client_with(SceneCatalogue::new(), Config::default());
    assert_eq!(w.join(i, create("duel")), Some(RoomEvent::Refused(RoomReason::UnknownScene)));
    w.steps(60);
    assert_eq!(w.clients[i].room(), None);
    assert_eq!(w.server.room_of(w.clients[i].peer), None);
    assert!(w.clients[i].healths().is_empty());
}

#[test]
fn creating_rooms_is_rate_limited() {
    let config = RoomsConfig { max_creates: 2, create_window: Duration::from_secs(5), ..Default::default() };
    let mut w = World::new(Conditions::default(), config);
    let i = w.client();
    w.joined(i, create("duel"));
    w.joined(i, create("duel"));
    assert_eq!(w.join(i, create("duel")), Some(RoomEvent::Refused(RoomReason::RateLimit)));
    w.steps(320);
    w.joined(i, create("duel"));
}

#[test]
fn a_panic_closes_only_its_room() {
    let (mut w, a, b) = two_rooms(conditions(30, 10, 0.05), RoomsConfig::default());
    for c in &mut w.clients {
        c.events.clear();
    }
    w.server.engine_mut(a).unwrap().insert_resource(Boom);
    w.steps(100);
    assert!(w.server.engine(a).is_none());
    for i in [0, 1] {
        assert_eq!(w.clients[i].events, [RoomEvent::Closed { room: a, reason: RoomReason::Crashed }]);
        assert!(w.clients[i].healths().is_empty());
    }
    for i in [2, 3] {
        assert!(w.clients[i].events.is_empty());
        assert!(w.playing(i));
    }
    w.clients[2].engine.insert_resource(LocalInput(Move { dir: vec2(1.0, 0.0), fire: false }));
    w.steps(100);
    assert!(w.avatar_position(b, 2).x > 50.0);
    assert_eq!(w.joined(0, JoinTarget::Id(b)), b);
}

#[test]
fn empty_rooms_close_after_the_timeout() {
    let config = RoomsConfig { empty_timeout: Duration::from_secs(2), ..Default::default() };
    let mut w = World::new(Conditions::default(), config);
    let i = w.client();
    let held = w.joined(i, create("duel"));
    let empty = w.server.create_room("duel", "cave").unwrap();
    w.steps(100);
    assert!(w.server.engine(empty).is_some());
    w.steps(40);
    assert!(w.server.engine(empty).is_none());
    assert!(w.server.engine(held).is_some(), "a room with a player stays");
    w.clients[i].engine.resources_mut().get_mut::<RoomClient>().unwrap().leave();
    w.steps(200);
    assert_eq!(w.server.rooms().count(), 0);
}

#[test]
fn closing_a_room_tells_its_players() {
    let mut w = World::new(Conditions::default(), RoomsConfig::default());
    let i = w.client();
    let a = w.joined(i, create("duel"));
    w.steps(30);
    w.clients[i].events.clear();
    w.server.close_room(a);
    w.steps(10);
    assert_eq!(w.clients[i].events, [RoomEvent::Closed { room: a, reason: RoomReason::Closed }]);
    assert_eq!(w.server.peer_count(), 1);
}

#[test]
fn connections_are_bounded_and_idle_ones_dropped() {
    let config = RoomsConfig { max_peers: 1, lobby_timeout: Duration::from_secs(2), ..Default::default() };
    let mut w = World::new(Conditions::default(), config);
    let first = w.client();
    w.steps(5);
    let second = w.client();
    assert_eq!(w.join(second, create("duel")), Some(RoomEvent::Refused(RoomReason::Full)));
    w.steps(150);
    assert_eq!(w.server.peer_count(), 0);
    assert!(w.clients[first].events.contains(&RoomEvent::Lost));
}

#[test]
fn hostile_packets_do_no_harm() {
    let (mut w, a, b) = two_rooms(Conditions::default(), RoomsConfig::default());
    let lobby = |m: &Message| -> Arc<[u8]> { encode(&Header::default(), m).into() };

    // garbage, stale and forged envelopes, messages that make no sense here
    let mut junk = w.net.connect();
    w.steps(2);
    let peer = junk.peer_id();
    for i in 0..200u32 {
        let data: Arc<[u8]> = match i % 5 {
            0 => Arc::from(vec![i as u8; 40]),
            1 => wrap_room(i, &lobby(&Message::Ack)).into(),
            2 => lobby(&Message::RoomLeave { epoch: i }),
            3 => lobby(&Message::Ack),
            _ => Arc::from(&b"EFER"[..]),
        };
        junk.send(SERVER, Channel::Control, data).unwrap();
    }
    w.steps(10);
    assert_eq!(w.server.peer_count(), 4, "the abuser was disconnected");
    assert_eq!(w.server.room_of(peer), None);
    assert_eq!(w.server.players(a).count() + w.server.players(b).count(), 4);

    // a join flood: bounded rooms, and the flooder goes
    let mut flood = w.net.connect();
    w.steps(2);
    for _ in 0..500 {
        flood.send(SERVER, Channel::Control, lobby(&Message::RoomJoin { game: "game".into(), target: create("x") })).unwrap();
    }
    w.steps(5);
    assert!(w.server.rooms().count() <= 2 + RoomsConfig::default().max_creates);
    assert_eq!(w.server.peer_count(), 4);

    // a member sending junk inside its room is dropped by the room's session, not by the others
    let mut member = w.net.connect();
    let peer = member.peer_id();
    member.send(SERVER, Channel::Control, lobby(&Message::RoomJoin { game: "game".into(), target: JoinTarget::Id(a) })).unwrap();
    w.steps(2);
    let mut epoch = None;
    while let Some(event) = member.poll().unwrap() {
        if let TransportEvent::Packet(_, _, data) = event
            && unwrap_room(&data).is_none()
            && let Ok((_, Message::RoomJoined { epoch: e, .. })) = efeengine_multiplayer::protocol::decode(&data, &Limits::default())
        {
            epoch = Some(e);
        }
    }
    let epoch = epoch.expect("joined");
    for _ in 0..100 {
        member.send(SERVER, Channel::Control, wrap_room(epoch, &[0xFF; 20]).into()).unwrap();
    }
    w.steps(10);
    assert_eq!(w.server.room_of(peer), None);
    w.steps(60);
    assert!((0..4).all(|i| w.playing(i)));
    assert_eq!(w.clients[0].healths(), [secret(a); 2]);
}

#[test]
fn a_blocked_transport_delays_room_requests_but_does_not_lose_them() {
    let mut w = World::new(conditions(10, 0, 0.0), RoomsConfig::default());
    let i = w.client();
    w.steps(5);
    w.clients[i].blocked.store(30, Ordering::Relaxed);
    let a = w.joined(i, create("duel"));
    w.steps(60);
    assert!(w.playing(i));
    w.clients[i].blocked.store(10, Ordering::Relaxed);
    w.clients[i].engine.resources_mut().get_mut::<RoomClient>().unwrap().leave();
    w.steps(60);
    assert_eq!(w.clients[i].room(), None);
    assert!(w.server.players(a).next().is_none());
}

#[test]
fn a_request_that_never_leaves_times_out_and_is_not_sent_later() {
    let mut w = World::new(conditions(10, 0, 0.0), RoomsConfig::default());
    let i = w.client();
    w.steps(5);
    w.clients[i].blocked.store(usize::MAX, Ordering::Relaxed);
    w.clients[i].join(create("duel"));
    // the handshake timeout, five seconds by default
    w.steps(360);
    assert!(w.clients[i].events.contains(&RoomEvent::Refused(RoomReason::Timeout)));
    w.clients[i].blocked.store(0, Ordering::Relaxed);
    w.steps(60);
    assert_eq!(w.server.rooms().count(), 0);
    w.joined(i, create("duel"));
}

#[test]
fn reconnecting_does_not_get_around_the_overall_create_limit() {
    let config = RoomsConfig { max_total_creates: 3, create_window: Duration::from_secs(20), ..Default::default() };
    let mut w = World::new(conditions(10, 0, 0.0), config);
    for _ in 0..3 {
        let i = w.client();
        w.joined(i, create("duel"));
    }
    let fresh = w.client();
    assert_eq!(w.join(fresh, create("duel")), Some(RoomEvent::Refused(RoomReason::RateLimit)));
    w.joined(fresh, any_or_create("duel"));
    w.steps(20 * 60);
    w.joined(fresh, create("duel"));
}
