//! B2 integration tests: per-peer framing & limits through rooms and `TransportMux`,
//! room envelope counted once, bounded room backlogs/inboxes, and `begin_tick` lifecycle.

mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use efeengine_core::engine::Engine;
use efeengine_core::prelude::Transform;
use efeengine_multiplayer::protocol::{Header, Kind, MAGIC, Message, ROOM_ENVELOPE_LEN, encode, wrap_room};
use efeengine_multiplayer::rooms::*;
use efeengine_multiplayer::transport::mux::TransportMux;
use efeengine_multiplayer::transport::simulated::{Conditions, SERVER, SimNetwork, SimTransport};
use efeengine_multiplayer::*;

fn catalogue() -> SceneCatalogue {
    SceneCatalogue::new().with("arena", |_| Ok(()))
}

fn factory(spec: &RoomSpec) -> Result<Engine, String> {
    let mut e = headless();
    e.add_plugin(spec.plugin::<Move>()).map_err(|e| e.to_string())?;
    register(&mut e, Replicate::PREDICTED);
    e.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(), Health { hp: 1, ..Default::default() })))
        .map_err(|e| e.to_string())?;
    Ok(e)
}

struct FramingWrapper {
    inner: SimTransport,
    framing: Framing,
    fragments_sent: Arc<AtomicUsize>,
    max_sent: Arc<AtomicUsize>,
    begin_ticks: Arc<AtomicUsize>,
    block_sends: Arc<AtomicBool>,
}

impl FramingWrapper {
    fn new(inner: SimTransport, framing: Framing) -> (Self, Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<AtomicBool>) {
        let mut inner = inner;
        inner.max_packet = match framing {
            Framing::LinkFragments { max_packet } => max_packet,
            Framing::Whole { max_message, .. } => max_message,
        };
        let frags = Arc::new(AtomicUsize::new(0));
        let max_sent = Arc::new(AtomicUsize::new(0));
        let begin_ticks = Arc::new(AtomicUsize::new(0));
        let block_sends = Arc::new(AtomicBool::new(false));
        (
            Self {
                inner,
                framing,
                fragments_sent: frags.clone(),
                max_sent: max_sent.clone(),
                begin_ticks: begin_ticks.clone(),
                block_sends: block_sends.clone(),
            },
            frags,
            max_sent,
            begin_ticks,
            block_sends,
        )
    }
}

impl Transport for FramingWrapper {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        self.inner.poll()
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        if self.block_sends.load(Ordering::Relaxed) {
            return Err(TransportError::WouldBlock);
        }
        // Check payload limits strictly (mirrors real transports).
        let max = match self.framing {
            Framing::LinkFragments { max_packet } => max_packet,
            Framing::Whole { max_message, max_state, max_unreliable } => match channel {
                Channel::Control => max_message,
                Channel::State => max_state,
                Channel::Input => max_unreliable,
            },
        };
        if data.len() > max {
            return Err(TransportError::TooLarge);
        }
        // Check inside the room envelope when present.
        let inner = data.strip_prefix(b"EFER").and_then(|r| r.get(4..)).unwrap_or(&data);
        if inner.len() >= 7 && inner[..4] == MAGIC && inner[6] == Kind::Fragment as u8 {
            self.fragments_sent.fetch_add(1, Ordering::Relaxed);
        }
        self.max_sent.fetch_max(data.len(), Ordering::Relaxed);
        self.inner.send(peer, channel, data)
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        self.inner.disconnect(peer)
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        self.inner.flush()
    }

    fn max_packet_len(&self) -> usize {
        match self.framing {
            Framing::LinkFragments { max_packet } => max_packet,
            Framing::Whole { max_unreliable, .. } => max_unreliable,
        }
    }

    fn framing(&self, _peer: PeerId) -> Framing {
        self.framing
    }

    fn begin_tick(&mut self, _elapsed: Duration) -> Result<(), TransportError> {
        self.begin_ticks.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[test]
fn mixed_framing_in_same_room_preserves_each_peers_mode_and_envelope() {
    let net_frag = SimNetwork::new(Conditions::default(), 1);
    let net_whole = SimNetwork::new(Conditions::default(), 2);

    let f_frag = Framing::LinkFragments { max_packet: 1171 };
    let f_whole = Framing::Whole { max_message: 64 * 1024, max_state: 60_000, max_unreliable: 1200 };

    let (srv_frag, frag_frags, frag_max, frag_ticks, _) = FramingWrapper::new(net_frag.server(), f_frag);
    let (srv_whole, whole_frags, whole_max, whole_ticks, _) = FramingWrapper::new(net_whole.server(), f_whole);

    let mut mux = TransportMux::new();
    mux.add(Box::new(srv_frag));
    mux.add(Box::new(srv_whole));

    // Include enough content hashes so Welcome exceeds 1,171 bytes (forcing fragments on UDP-like
    // peer while staying one unfragmented whole message on the Whole peer).
    let content = (0..50).map(|i| [i; 32]).collect();
    let cfg = Config { content, ..Config::default() };
    let rooms_cfg = RoomsConfig { session: cfg.clone(), ..RoomsConfig::default() };

    let mut server: RoomServer<Move> = RoomServer::new(mux, rooms_cfg, catalogue(), factory);

    let (cli_frag, _, _, cli_frag_ticks, _) = FramingWrapper::new(net_frag.connect(), f_frag);
    let (cli_whole, _, _, cli_whole_ticks, _) = FramingWrapper::new(net_whole.connect(), f_whole);

    let mut e_frag = headless();
    RoomClient::install::<Move>(&mut e_frag, cli_frag, cfg.clone(), catalogue()).unwrap();
    register(&mut e_frag, Replicate::PREDICTED);

    let mut e_whole = headless();
    RoomClient::install::<Move>(&mut e_whole, cli_whole, cfg, catalogue()).unwrap();
    register(&mut e_whole, Replicate::PREDICTED);

    // Step in lobby: begin_tick must fire once per frame even before joining a room.
    for _ in 0..3 {
        net_frag.advance(Duration::from_secs_f64(DT));
        net_whole.advance(Duration::from_secs_f64(DT));
        server.update(DT);
        e_frag.run_frames(1, DT);
        e_whole.run_frames(1, DT);
    }
    assert_eq!(cli_frag_ticks.load(Ordering::Relaxed), 3);
    assert_eq!(cli_whole_ticks.load(Ordering::Relaxed), 3);
    assert_eq!(frag_ticks.load(Ordering::Relaxed), 3);
    assert_eq!(whole_ticks.load(Ordering::Relaxed), 3);

    e_frag.resources_mut().get_mut::<RoomClient>().unwrap().join(JoinTarget::Create { kind: "k".into(), scene: "arena".into() }).unwrap();
    let mut room_id = None;
    for _ in 0..100 {
        net_frag.advance(Duration::from_secs_f64(DT));
        net_whole.advance(Duration::from_secs_f64(DT));
        server.update(DT);
        e_frag.run_frames(1, DT);
        e_whole.run_frames(1, DT);
        if let Some(id) = e_frag.resources().get::<RoomClient>().unwrap().room().map(|r| r.id) {
            room_id = Some(id);
            break;
        }
    }
    let room_id = room_id.expect("frag client joined");
    e_whole.resources_mut().get_mut::<RoomClient>().unwrap().join(JoinTarget::Id(room_id)).unwrap();

    for _ in 0..150 {
        net_frag.advance(Duration::from_secs_f64(DT));
        net_whole.advance(Duration::from_secs_f64(DT));
        server.update(DT);
        e_frag.run_frames(1, DT);
        e_whole.run_frames(1, DT);
        if e_frag.resources().get::<ClientSession<Move>>().unwrap().status() == ClientStatus::Playing
            && e_whole.resources().get::<ClientSession<Move>>().unwrap().status() == ClientStatus::Playing
        {
            break;
        }
    }
    assert_eq!(e_frag.resources().get::<ClientSession<Move>>().unwrap().status(), ClientStatus::Playing);
    assert_eq!(e_whole.resources().get::<ClientSession<Move>>().unwrap().status(), ClientStatus::Playing);

    // Fragmenting peer received EFEN fragments <= 1171 bytes (including the 8-byte room envelope).
    assert!(frag_frags.load(Ordering::Relaxed) > 0, "LinkFragments peer must receive fragments for large Welcome");
    assert!(frag_max.load(Ordering::Relaxed) <= 1171);

    // Whole peer received zero EFEN fragments and got the full Welcome > 1171 bytes in one message.
    assert_eq!(whole_frags.load(Ordering::Relaxed), 0, "Whole peer must not receive EFEN fragments");
    assert!(whole_max.load(Ordering::Relaxed) > 1171);
}

#[test]
fn room_envelope_overhead_is_counted_exactly_once() {
    let f_whole = Framing::Whole { max_message: 4096, max_state: 512, max_unreliable: 512 };
    let net = SimNetwork::new(Conditions::default(), 3);
    let (srv, _, _, _, _) = FramingWrapper::new(net.server(), f_whole);
    let mut server: RoomServer<Move> = RoomServer::new(srv, RoomsConfig::default(), catalogue(), factory);
    let mut raw = net.connect();
    raw.max_packet = 4096;

    net.advance(Duration::from_millis(10));
    server.update(DT);
    let join = encode(
        &Header::default(),
        &Message::RoomJoin { game: "game".into(), target: JoinTarget::Create { kind: "k".into(), scene: "arena".into() } },
    );
    raw.send(SERVER, Channel::Control, join.into()).unwrap();
    net.advance(Duration::from_millis(10));
    server.update(DT);
    net.advance(Duration::from_millis(10));
    let mut epoch = None;
    while let Some(ev) = raw.poll().unwrap() {
        if let TransportEvent::Packet(_, _, d) = ev
            && let Ok((_, Message::RoomJoined { epoch: e, .. })) = efeengine_multiplayer::protocol::decode(&d, &Limits::default())
        {
            epoch = Some(e);
        }
    }
    let epoch = epoch.expect("joined");

    // Verify RoomServer's inner pipe framing subtracted ROOM_ENVELOPE_LEN (8) exactly once.
    let room_id = server.rooms().next().unwrap().id;
    let peer = server.players(room_id).next().unwrap();

    // Unwrapped payload of exactly (max_message - 8) = 4088 bytes must be accepted into the pipe
    // without striking/disconnecting the peer; (max_message - 7) = 4089 exceeds the wire limit.
    let exact = wrap_room(epoch, &vec![0u8; 4096 - ROOM_ENVELOPE_LEN]);
    assert_eq!(exact.len(), 4096);
    raw.send(SERVER, Channel::Control, exact.into()).unwrap();
    net.advance(Duration::from_millis(10));
    server.update(DT);
    assert_eq!(server.room_of(peer), Some(room_id));

    // Also verify `max_unreliable - 8` = 504 bytes is accepted while `505` is rejected on State.
    let exact_unrel = wrap_room(epoch, &vec![0u8; 512 - ROOM_ENVELOPE_LEN]);
    assert_eq!(exact_unrel.len(), 512);
    raw.send(SERVER, Channel::State, exact_unrel.into()).unwrap();
    net.advance(Duration::from_millis(10));
    server.update(DT);
    assert_eq!(server.room_of(peer), Some(room_id));

    // Repeat oversized unreliable packets past strike threshold -> server drops the peer.
    let one_too_big = vec![0u8; 512 - ROOM_ENVELOPE_LEN + 1];
    // Send with ROOM_MAGIC wrapped manually (raw transport allows up to 4096).
    let wrapped_big = wrap_room(epoch, &one_too_big);
    for _ in 0..70 {
        raw.send(SERVER, Channel::State, wrapped_big.clone().into()).unwrap();
    }
    net.advance(Duration::from_millis(10));
    server.update(DT);
    assert_eq!(server.room_of(peer), None, "packets above max_unreliable - ROOM_ENVELOPE_LEN must be struck");
}

#[derive(Default)]
struct BacklogStub {
    events: VecDeque<TransportEvent>,
    disconnected: Arc<Mutex<Vec<PeerId>>>,
    block: bool,
}

impl Transport for BacklogStub {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        Ok(self.events.pop_front())
    }
    fn send(&mut self, _peer: PeerId, _channel: Channel, _data: Arc<[u8]>) -> Result<(), TransportError> {
        if self.block { Err(TransportError::WouldBlock) } else { Ok(()) }
    }
    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        self.disconnected.lock().unwrap().push(peer);
        Ok(())
    }
    fn flush(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
    fn framing(&self, _peer: PeerId) -> Framing {
        Framing::Whole { max_message: 64 * 1024, max_state: 60_000, max_unreliable: 1200 }
    }
}

#[test]
fn room_server_backlog_is_bounded_in_bytes() {
    let mut cfg = RoomsConfig::default();
    // Small byte budget so a few reliable room replies exceed it even though count << MAX_BACKLOG.
    cfg.session.limits.max_reassembled = 128;
    cfg.session.limits.max_queued_outbound = 128;
    let disconnected = Arc::new(Mutex::new(Vec::new()));
    let mut stub = BacklogStub { events: VecDeque::new(), disconnected: disconnected.clone(), block: true };
    stub.events.push_back(TransportEvent::Connected(PeerId(1)));
    let bad = encode(&Header::default(), &Message::RoomJoin { game: "other".into(), target: JoinTarget::Id(99) });
    for _ in 0..40 {
        stub.events.push_back(TransportEvent::Packet(PeerId(1), Channel::Control, bad.clone().into()));
    }
    let mut server: RoomServer<Move> = RoomServer::new(stub, cfg, catalogue(), factory);
    server.update(DT);
    assert_eq!(*disconnected.lock().unwrap(), vec![PeerId(1)], "peer whose backlog exceeds byte bound must be disconnected");
    assert_eq!(server.peer_count(), 0);
}

#[test]
fn room_pipe_inbox_byte_bound_isolates_flooder_from_roommate() {
    let net = SimNetwork::new(Conditions::default(), 9);
    let mut server_t = net.server();
    server_t.max_packet = 4096;
    let mut cfg = RoomsConfig::default();
    cfg.session.limits.max_reassembled = 1024;
    cfg.session.limits.max_queued_outbound = 512;
    let mut server: RoomServer<Move> = RoomServer::new(server_t, cfg.clone(), catalogue(), factory);

    let mut good_e = headless();
    let mut good_t = net.connect();
    good_t.max_packet = 4096;
    RoomClient::install::<Move>(&mut good_e, good_t, cfg.session.clone(), catalogue()).unwrap();
    register(&mut good_e, Replicate::PREDICTED);

    let mut bad_t = net.connect();
    bad_t.max_packet = 4096;
    let bad_peer = bad_t.peer_id();

    good_e.resources_mut().get_mut::<RoomClient>().unwrap().join(JoinTarget::Create { kind: "k".into(), scene: "arena".into() }).unwrap();
    for _ in 0..80 {
        net.advance(Duration::from_secs_f64(DT));
        server.update(DT);
        good_e.run_frames(1, DT);
        if good_e.resources().get::<ClientSession<Move>>().unwrap().status() == ClientStatus::Playing {
            break;
        }
    }
    let room_id = good_e.resources().get::<RoomClient>().unwrap().room().expect("joined").id;

    // Bad client joins the same room and floods wrapped reliable packets past its inbox byte cap.
    let join = encode(&Header::default(), &Message::RoomJoin { game: "game".into(), target: JoinTarget::Id(room_id) });
    bad_t.send(SERVER, Channel::Control, join.into()).unwrap();
    net.advance(Duration::from_millis(10));
    server.update(DT);
    net.advance(Duration::from_millis(10));
    let mut epoch = None;
    while let Some(ev) = bad_t.poll().unwrap() {
        if let TransportEvent::Packet(_, _, d) = ev
            && let Ok((_, Message::RoomJoined { epoch: e, .. })) = efeengine_multiplayer::protocol::decode(&d, &Limits::default())
        {
            epoch = Some(e);
        }
    }
    let epoch = epoch.expect("bad joined");
    let big = wrap_room(epoch, &vec![0u8; 1000]);
    for _ in 0..4 {
        bad_t.send(SERVER, Channel::Control, big.clone().into()).unwrap();
    }
    net.advance(Duration::from_millis(10));
    server.update(DT);
    assert_eq!(server.room_of(bad_peer), None, "flooder exceeding peer inbox byte cap must be disconnected");
    assert_eq!(good_e.resources().get::<ClientSession<Move>>().unwrap().status(), ClientStatus::Playing);
}

#[cfg(all(not(target_family = "wasm"), feature = "renet"))]
#[test]
fn renet_and_tcp_share_one_room_behind_mux() {
    use efeengine_multiplayer::transport::renet::{
        LocalTokenConfig, RenetClientConfig, RenetClientTransport, RenetLimits, RenetServerConfig, RenetServerTransport, ServerKey,
        local_connect_token,
    };
    use efeengine_multiplayer::transport::tcp::{TcpClient, TcpServer};
    use std::time::Instant;

    let key = ServerKey::generate().unwrap();
    let proto = 0xEFE2_0001;
    let limits = RenetLimits::default();
    let renet_srv = RenetServerTransport::bind(RenetServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_addresses: vec![],
        protocol_id: proto,
        max_clients: 8,
        private_key: key.clone(),
        limits: limits.clone(),
    })
    .unwrap();
    let renet_addr = renet_srv.local_addr();
    let tcp_srv = TcpServer::listen("127.0.0.1:0".parse().unwrap()).unwrap();
    let tcp_addr = tcp_srv.local_addr().unwrap();

    let mut mux = TransportMux::new();
    mux.add(Box::new(renet_srv));
    mux.add(Box::new(tcp_srv));
    let mut server: RoomServer<Move> = RoomServer::new(mux, RoomsConfig::default(), catalogue(), factory);

    let token = local_connect_token(
        &key,
        LocalTokenConfig {
            protocol_id: proto,
            client_id: 1,
            expire_seconds: 30,
            timeout_seconds: 5,
            server_addresses: vec![renet_addr],
            user_data: None,
            current_time: None,
        },
    )
    .unwrap();
    let renet_cli = RenetClientTransport::connect(RenetClientConfig { bind: "127.0.0.1:0".parse().unwrap(), token, limits }).unwrap();
    let tcp_cli = TcpClient::connect(tcp_addr).unwrap();

    let mut e_renet = headless();
    RoomClient::install::<Move>(&mut e_renet, renet_cli, Config::default(), catalogue()).unwrap();
    register(&mut e_renet, Replicate::PREDICTED);

    let mut e_tcp = headless();
    RoomClient::install::<Move>(&mut e_tcp, tcp_cli, Config::default(), catalogue()).unwrap();
    register(&mut e_tcp, Replicate::PREDICTED);

    let deadline = Instant::now() + Duration::from_secs(20);
    e_renet.resources_mut().get_mut::<RoomClient>().unwrap().join(JoinTarget::Create { kind: "k".into(), scene: "arena".into() }).unwrap();
    let mut room_id = None;
    while room_id.is_none() {
        assert!(Instant::now() < deadline, "timed out: renet create room");
        server.update(DT);
        e_renet.run_frames(1, DT);
        e_tcp.run_frames(1, DT);
        room_id = e_renet.resources().get::<RoomClient>().unwrap().room().map(|r| r.id);
        std::thread::sleep(Duration::from_millis(2));
    }
    e_tcp.resources_mut().get_mut::<RoomClient>().unwrap().join(JoinTarget::Id(room_id.unwrap())).unwrap();
    while e_renet.world().query::<&Health>().iter().count() < 2 || e_tcp.world().query::<&Health>().iter().count() < 2 {
        assert!(Instant::now() < deadline, "timed out: both clients in room");
        server.update(DT);
        e_renet.run_frames(1, DT);
        e_tcp.run_frames(1, DT);
        std::thread::sleep(Duration::from_millis(2));
    }
}
