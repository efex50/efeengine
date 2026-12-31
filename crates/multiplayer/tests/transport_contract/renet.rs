//! Encrypted `renet` + `renet_netcode` fixture running over real loopback UDP sockets and the
//! shared UDP fault proxy, plus renet-specific security, reason and backpressure checks.

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use efeengine_core::prelude::*;
use efeengine_multiplayer::protocol::{Kind, MAGIC, Reason};
use efeengine_multiplayer::transport::mux::TransportMux;
use efeengine_multiplayer::transport::renet::{
    ConnectTokenBytes, LocalTokenConfig, RenetClientConfig, RenetClientTransport, RenetDisconnectReason, RenetError, RenetLimits,
    RenetServerConfig, RenetServerTransport, SERVER, ServerKey, local_connect_token,
};
use efeengine_multiplayer::transport::tcp::{TcpClient, TcpServer};
use efeengine_multiplayer::*;

use crate::common::{DT, Health, Move, headless, position, register};
use crate::suite::{
    Capabilities, EventLog, SOCKET_DEADLINE, SessionDriver, SessionPair, TransportFixture, build_session_pair, drain, numbered,
    session_replicates_world,
};
use crate::udp_proxy::{CLEAN, Conditions, LOSSY, Proxy, local_addr};

pub(super) const PROTOCOL_ID: u64 = 0xEFE1_2026_0001;

pub(super) fn token_for(
    key: &ServerKey,
    protocol_id: u64,
    client_id: u64,
    server_addr: SocketAddr,
    timeout_seconds: i32,
    expire_seconds: u64,
    current_time: Option<Duration>,
) -> ConnectTokenBytes {
    local_connect_token(
        key,
        LocalTokenConfig {
            protocol_id,
            client_id,
            expire_seconds,
            timeout_seconds,
            server_addresses: vec![server_addr],
            user_data: None,
            current_time,
        },
    )
    .expect("generate local connect token")
}

pub(super) fn server_and_proxy(
    conditions: Conditions,
    limits: RenetLimits,
    key: &ServerKey,
    protocol_id: u64,
) -> (RenetServerTransport, Proxy) {
    // Reserve the server port first so the proxy targets it, then bind the server at that exact
    // address with `public_addresses: [proxy.addr()]`.
    let server_probe = UdpSocket::bind(local_addr()).expect("reserve server port");
    let server_addr = server_probe.local_addr().expect("server addr");
    let proxy = Proxy::new(server_addr, conditions);
    let proxy_addr = proxy.addr();
    drop(server_probe);
    let server = RenetServerTransport::bind(RenetServerConfig {
        bind: server_addr,
        public_addresses: vec![proxy_addr],
        protocol_id,
        max_clients: 8,
        private_key: key.clone(),
        limits,
    })
    .expect("renet server bind");
    (server, proxy)
}

pub struct RenetFixture {
    server: RenetServerTransport,
    client: RenetClientTransport,
    proxy: Proxy,
    server_log: EventLog,
    client_log: EventLog,
    client_peer: PeerId,
    lossy: bool,
}

impl RenetFixture {
    pub fn new(conditions: Conditions, limits: RenetLimits, timeout_seconds: i32) -> Self {
        let key = ServerKey::generate().expect("server key");
        let (server, proxy) = server_and_proxy(conditions, limits.clone(), &key, PROTOCOL_ID);
        let token = token_for(&key, PROTOCOL_ID, 42, proxy.addr(), timeout_seconds, 30, None);
        let client = RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token, limits }).expect("renet client connect");
        let mut fixture = Self {
            server,
            client,
            proxy,
            server_log: EventLog::default(),
            client_log: EventLog::default(),
            client_peer: PeerId(0),
            lossy: conditions.loss > 0,
        };
        let deadline = Instant::now() + SOCKET_DEADLINE;
        while fixture.server_log.connected().is_empty() || fixture.client_log.connected().is_empty() {
            assert!(Instant::now() < deadline, "timed out: renet connect");
            fixture.pump(Duration::from_millis(1));
            std::thread::sleep(Duration::from_millis(1));
        }
        fixture.client_peer = fixture.server_log.connected()[0];
        fixture
    }
}

impl TransportFixture for RenetFixture {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            keepalive_and_timeout: true,
            reliable_under_disruption: self.lossy,
            unreliable_channels: true,
            ordered_all_channels: false,
            disconnect_flushes_control: true,
            empty_payload: true,
            enforces_disconnect_state: true,
        }
    }

    fn pump(&mut self, _dt: Duration) {
        self.proxy.pump();
        drain(&mut self.server, &mut self.server_log.0);
        drain(&mut self.client, &mut self.client_log.0);
    }

    fn real_time(&self) -> bool {
        true
    }

    fn server(&mut self) -> &mut dyn Transport {
        &mut self.server
    }

    fn client(&mut self) -> &mut dyn Transport {
        &mut self.client
    }

    fn server_peer(&self) -> PeerId {
        SERVER
    }

    fn client_peer(&self) -> PeerId {
        self.client_peer
    }

    fn server_log(&self) -> &EventLog {
        &self.server_log
    }

    fn client_log(&self) -> &EventLog {
        &self.client_log
    }

    fn max_packet(&self) -> usize {
        self.server.max_packet_len()
    }

    fn set_blackout(&mut self, blackout: bool) {
        self.proxy.conditions.loss = if blackout { 100 } else { 0 };
    }

    fn clear_disruption(&mut self) {
        self.proxy.conditions = CLEAN;
    }

    fn dropped(&self) -> Option<usize> {
        Some(self.proxy.dropped)
    }
}

pub(super) struct ProxyDriver(pub(super) Proxy);

impl SessionDriver for ProxyDriver {
    fn step(&mut self, _dt: Duration) {
        self.0.pump();
    }

    fn real_time(&self) -> bool {
        true
    }

    fn dropped(&self) -> Option<usize> {
        Some(self.0.dropped)
    }
}

#[derive(Clone, Default)]
struct WireSpyCounts {
    fragments: Arc<AtomicUsize>,
    largest: Arc<AtomicUsize>,
}

struct WireSpy<T> {
    inner: T,
    counts: WireSpyCounts,
}

impl<T: Transport> Transport for WireSpy<T> {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        self.inner.poll()
    }
    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        if data.len() >= 7 && data[..4] == MAGIC && data[6] == Kind::Fragment as u8 {
            self.counts.fragments.fetch_add(1, Ordering::Relaxed);
        }
        self.counts.largest.fetch_max(data.len(), Ordering::Relaxed);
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
    fn framing(&self, peer: PeerId) -> Framing {
        self.inner.framing(peer)
    }
    fn begin_tick(&mut self, elapsed: Duration) -> Result<(), TransportError> {
        self.inner.begin_tick(elapsed)
    }
}

pub fn session_pair(conditions: Conditions, config: Config, transform: Replicate) -> SessionPair {
    let (pair, _, _) = session_pair_spied(conditions, config, transform);
    pair
}

fn session_pair_spied(conditions: Conditions, config: Config, transform: Replicate) -> (SessionPair, WireSpyCounts, WireSpyCounts) {
    let key = ServerKey::generate().expect("server key");
    let limits = RenetLimits::default();
    let (server, proxy) = server_and_proxy(conditions, limits.clone(), &key, PROTOCOL_ID);
    let token = token_for(&key, PROTOCOL_ID, 7, proxy.addr(), 5, 30, None);
    let client = RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token, limits }).expect("renet client connect");
    let s_counts = WireSpyCounts::default();
    let c_counts = WireSpyCounts::default();
    let pair = build_session_pair(
        WireSpy { inner: server, counts: s_counts.clone() },
        WireSpy { inner: client, counts: c_counts.clone() },
        config,
        transform,
        Box::new(ProxyDriver(proxy)),
    );
    (pair, s_counts, c_counts)
}

pub fn oversized_baseline_uses_no_efen_fragmentation() {
    let content = (0..45).map(|i| [i; 32]).collect();
    let mut config = Config { content, ..Config::default() };
    config.limits.max_queued_outbound = 1024;
    let (pair, s_counts, c_counts) = session_pair_spied(LOSSY, config, Replicate::LATEST);
    session_replicates_world(pair);
    assert_eq!(s_counts.fragments.load(Ordering::Relaxed), 0, "renet server must not EFEN-fragment");
    assert_eq!(c_counts.fragments.load(Ordering::Relaxed), 0, "renet client must not EFEN-fragment");
    assert!(s_counts.largest.load(Ordering::Relaxed) > 1200, "full snapshot must exceed one packet");
}

pub fn backpressure_returns_would_block_without_dropping_control() {
    let limits = RenetLimits {
        max_message: 4096,
        max_unreliable: 1200,
        channel_memory: 4800,
        event_queue_bytes: 4096,
        available_bytes_per_tick: 60_000,
        control_resend: Duration::from_millis(50),
        close_timeout: Duration::from_secs(1),
    };
    let mut f = RenetFixture::new(CLEAN, limits, 5);
    let peer = f.client_peer();
    f.set_blackout(true);
    let mut sent = Vec::new();
    let mut saw_would_block = false;
    for i in 0..10u32 {
        let mut bytes = vec![i as u8; 1024];
        bytes[..4].copy_from_slice(&i.to_le_bytes());
        let payload: Arc<[u8]> = bytes.into();
        match f.server().send(peer, Channel::Control, payload.clone()) {
            Ok(()) => sent.push(payload),
            Err(TransportError::WouldBlock) => {
                saw_would_block = true;
                break;
            }
            Err(e) => panic!("unexpected error under backpressure: {e}"),
        }
    }
    assert!(saw_would_block, "full reliable channel must report WouldBlock");
    assert!(!sent.is_empty());
    f.pump(Duration::from_millis(10));
    assert!(f.client_log().disconnected().is_empty(), "backpressure must not kill the peer");

    f.set_blackout(false);
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while f.client_log().packets(Channel::Control).len() < sent.len() {
        assert!(Instant::now() < deadline, "timed out waiting for queued control after blackout");
        let _ = f.server().flush();
        f.pump(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(f.client_log().packets(Channel::Control), sent, "no accepted control message may be dropped");
    // Channel memory is free again after acks arrive.
    let extra = numbered(99, 1024);
    f.server().send(peer, Channel::Control, extra.clone()).expect("send succeeds after drain");
    let _ = f.server().flush();
    while f.client_log().packets(Channel::Control).len() < sent.len() + 1 {
        assert!(Instant::now() < deadline, "timed out waiting for post-backpressure message");
        f.pump(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(f.client_log().packets(Channel::Control).last(), Some(&extra));
}

pub fn close_with_reason_and_timeout_reason() {
    // 1. Transport-level close reasons.
    let mut f = RenetFixture::new(CLEAN, RenetLimits::default(), 1);
    let peer = f.client_peer();
    f.server().disconnect(peer).expect("server disconnect");
    assert_eq!(f.server.disconnect_reason(peer), Some(RenetDisconnectReason::LocalClose));
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while f.client_log().disconnected().is_empty() {
        assert!(Instant::now() < deadline, "timed out waiting for server close");
        let _ = f.server().flush();
        f.pump(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(f.client.disconnect_reason(), Some(RenetDisconnectReason::RemoteClose));

    // 2. Silence timeout records `TimedOut` on the client.
    let mut f2 = RenetFixture::new(CLEAN, RenetLimits::default(), 1);
    f2.set_blackout(true);
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while f2.client_log().disconnected().is_empty() {
        assert!(Instant::now() < deadline, "timed out waiting for silence timeout");
        f2.pump(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(f2.client.disconnect_reason(), Some(RenetDisconnectReason::TimedOut));

    // 3. Session-level reject reason arrives reliably before disconnect.
    let key = ServerKey::generate().expect("key");
    let limits = RenetLimits::default();
    let (server, proxy) = server_and_proxy(CLEAN, limits.clone(), &key, PROTOCOL_ID);
    let token = token_for(&key, PROTOCOL_ID, 12, proxy.addr(), 5, 30, None);
    let client = RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token, limits }).expect("client");
    let mut server_cfg = Config { game: "alpha".into(), ..Config::default() };
    server_cfg.limits.handshake_timeout = Duration::from_secs(5);
    let client_cfg = Config { game: "beta".into(), ..Config::default() };
    let mut server_e = headless();
    server_e.add_plugin(MultiplayerPlugin::<Move>::server(server, server_cfg)).expect("server plugin");
    register(&mut server_e, Replicate::LATEST);
    let mut client_e = headless();
    client_e.add_plugin(MultiplayerPlugin::<Move>::client(client, client_cfg)).expect("client plugin");
    register(&mut client_e, Replicate::LATEST);
    let mut driver = ProxyDriver(proxy);
    let deadline = Instant::now() + SOCKET_DEADLINE;
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for Reject(Schema)");
        driver.step(Duration::from_secs_f64(DT));
        server_e.run_frames(1, DT);
        client_e.run_frames(1, DT);
        let status = client_e.resources().get::<ClientSession<Move>>().expect("session").status();
        if status == ClientStatus::Rejected(Reason::Schema) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub fn wrong_key_wrong_protocol_and_expired_token_are_rejected() {
    let server_key = ServerKey::from_bytes([0xA5; ServerKey::LEN]);
    let wrong_key = ServerKey::from_bytes([0x5A; ServerKey::LEN]);
    let secret_hex = "a5a5a5a5";
    let wrong_hex = "5a5a5a5a";

    // Wrong key.
    let (mut server, mut proxy) = server_and_proxy(CLEAN, RenetLimits::default(), &server_key, PROTOCOL_ID);
    let bad_token = token_for(&wrong_key, PROTOCOL_ID, 1, proxy.addr(), 1, 10, None);
    let mut client =
        RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token: bad_token, limits: RenetLimits::default() })
            .expect("client");
    assert_rejected("wrong key", &mut server, &mut client, &mut proxy, &[secret_hex, wrong_hex]);

    // Wrong protocol id.
    let (mut server, mut proxy) = server_and_proxy(CLEAN, RenetLimits::default(), &server_key, PROTOCOL_ID);
    let bad_proto = token_for(&server_key, PROTOCOL_ID + 1, 2, proxy.addr(), 1, 10, None);
    let mut client =
        RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token: bad_proto, limits: RenetLimits::default() })
            .expect("client");
    assert_rejected("wrong protocol id", &mut server, &mut client, &mut proxy, &[secret_hex]);

    // Expired token (created 60 s ago with 10 s validity).
    let (mut server, mut proxy) = server_and_proxy(CLEAN, RenetLimits::default(), &server_key, PROTOCOL_ID);
    let unix_now = Duration::from_millis(efeengine_platform::time::unix_millis().expect("unix time"));
    let expired = token_for(&server_key, PROTOCOL_ID, 3, proxy.addr(), 1, 10, Some(unix_now.saturating_sub(Duration::from_secs(60))));
    let mut client =
        RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token: expired, limits: RenetLimits::default() })
            .expect("client");
    assert_rejected("expired token", &mut server, &mut client, &mut proxy, &[secret_hex]);
}

pub(super) fn assert_rejected(
    label: &str,
    server: &mut RenetServerTransport,
    client: &mut RenetClientTransport,
    proxy: &mut Proxy,
    forbidden: &[&str],
) {
    let mut s_log = EventLog::default();
    let mut c_log = EventLog::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while c_log.disconnected().is_empty() {
        assert!(Instant::now() < deadline, "timed out waiting for {label} rejection");
        proxy.pump();
        drain(server, &mut s_log.0);
        drain(client, &mut c_log.0);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(s_log.connected().is_empty(), "{label}: server must never accept client");
    assert!(c_log.connected().is_empty(), "{label}: client must never connect");
    assert!(client.disconnect_reason().is_some(), "{label}: client should record a disconnect reason");
    let debug = format!("{server:?} {client:?} {:?}", client.disconnect_reason());
    for needle in forbidden {
        assert!(!debug.to_ascii_lowercase().contains(needle), "{label}: secret leaked in debug output: {debug}");
    }
}

pub fn modified_encrypted_datagram_is_dropped() {
    let key = ServerKey::generate().expect("key");
    let mut server_log = EventLog::default();
    let mut client_log = EventLog::default();

    let forward = UdpSocket::bind(local_addr()).expect("forward bind");
    forward.set_nonblocking(true).expect("nonblocking");
    let upstream = UdpSocket::bind(local_addr()).expect("upstream bind");
    upstream.set_nonblocking(true).expect("nonblocking");
    let forward_addr = forward.local_addr().expect("forward addr");
    let mut server = RenetServerTransport::bind(RenetServerConfig {
        bind: local_addr(),
        public_addresses: vec![forward_addr],
        protocol_id: PROTOCOL_ID,
        max_clients: 4,
        private_key: key.clone(),
        limits: RenetLimits::default(),
    })
    .expect("server");
    let server_addr = server.local_addr();
    let token = token_for(&key, PROTOCOL_ID, 55, forward_addr, 5, 30, None);
    let mut client =
        RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token, limits: RenetLimits::default() }).expect("client");

    let mut client_addr = None;
    let mut tampered = false;
    let mut buf = [0u8; 4096];
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while server_log.connected().is_empty() || client_log.connected().is_empty() {
        assert!(Instant::now() < deadline, "timed out connecting tamper proxy");
        while let Ok((n, from)) = forward.recv_from(&mut buf) {
            client_addr = Some(from);
            let _ = upstream.send_to(&buf[..n], server_addr);
        }
        while let Ok((n, _)) = upstream.recv_from(&mut buf) {
            if let Some(addr) = client_addr {
                let _ = forward.send_to(&buf[..n], addr);
            }
        }
        drain(&mut server, &mut server_log.0);
        drain(&mut client, &mut client_log.0);
        std::thread::sleep(Duration::from_millis(1));
    }

    client.send(SERVER, Channel::Control, Arc::from(&b"authentic"[..])).expect("send");
    let _ = client.flush();
    while !tampered {
        assert!(Instant::now() < deadline, "timed out waiting for payload datagram");
        while let Ok((n, _)) = forward.recv_from(&mut buf) {
            let mut copy = buf[..n].to_vec();
            if n > 20 {
                copy[n - 1] ^= 0xFF;
                let _ = upstream.send_to(&copy, server_addr);
                tampered = true;
                break;
            }
            let _ = upstream.send_to(&copy, server_addr);
        }
        drain(&mut server, &mut server_log.0);
        drain(&mut client, &mut client_log.0);
        std::thread::sleep(Duration::from_millis(1));
    }
    // Give the tampered packet time to reach the server; it must not yield any payload.
    for _ in 0..20 {
        drain(&mut server, &mut server_log.0);
        drain(&mut client, &mut client_log.0);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(server_log.packets(Channel::Control).is_empty(), "tampered datagram must be rejected");
}

pub fn config_validation_and_redaction() {
    let key = ServerKey::from_bytes([0xAB; ServerKey::LEN]);
    let token = token_for(&key, PROTOCOL_ID, 9, local_addr(), 5, 30, None);
    let server_cfg = RenetServerConfig {
        bind: local_addr(),
        public_addresses: vec![],
        protocol_id: PROTOCOL_ID,
        max_clients: 4,
        private_key: key.clone(),
        limits: RenetLimits::default(),
    };
    let client_cfg = RenetClientConfig { bind: local_addr(), token: token.clone(), limits: RenetLimits::default() };
    let token_cfg = LocalTokenConfig {
        protocol_id: PROTOCOL_ID,
        client_id: 9,
        expire_seconds: 30,
        timeout_seconds: 5,
        server_addresses: vec![local_addr()],
        user_data: Some([0xCD; 256]),
        current_time: None,
    };

    let dump = format!("{key:?} {token:?} {server_cfg:?} {client_cfg:?} {token_cfg:?}");
    assert!(!dump.to_ascii_lowercase().contains("ababab"), "key leaked: {dump}");
    assert!(!dump.to_ascii_lowercase().contains("cdcdcd"), "user_data leaked: {dump}");
    // A derived `Debug` would print the bytes in decimal.
    assert!(!dump.contains("171, 171") && !dump.contains("205, 205"), "secret bytes leaked: {dump}");
    assert!(dump.contains("[REDACTED]"));

    // Invalid limits.
    let mut bad = RenetLimits::default();
    bad.max_unreliable = bad.max_message + 1;
    assert!(matches!(bad.validate(), Err(RenetError::InvalidConfig(_))));
    let bad = RenetLimits { available_bytes_per_tick: 100, ..RenetLimits::default() };
    assert!(matches!(bad.validate(), Err(RenetError::InvalidConfig(_))));
    let bad = RenetLimits { channel_memory: 1024, ..RenetLimits::default() };
    assert!(matches!(bad.validate(), Err(RenetError::InvalidConfig(_))));
    let bad = RenetLimits { event_queue_bytes: 1024, ..RenetLimits::default() };
    assert!(matches!(bad.validate(), Err(RenetError::InvalidConfig(_))));

    // Invalid client count (upstream panics above 1024).
    assert!(RenetServerConfig { max_clients: 0, ..server_cfg.clone() }.validate().is_err());
    assert!(RenetServerConfig { max_clients: 1025, ..server_cfg.clone() }.validate().is_err());

    // No token can match a wildcard address, so the public one has to be given.
    let any: SocketAddr = "0.0.0.0:0".parse().unwrap();
    assert!(RenetServerConfig { bind: any, ..server_cfg.clone() }.validate().is_err());
    assert!(RenetServerConfig { bind: any, public_addresses: vec!["192.0.2.1:4000".parse().unwrap()], ..server_cfg }.validate().is_ok());

    // Malformed tokens: empty, oversized, trailing bytes, zero server addresses, inverted timestamps.
    assert!(ConnectTokenBytes::from_bytes(vec![]).is_err());
    assert!(ConnectTokenBytes::from_bytes(vec![0; 2049]).is_err());
    let mut trailing = token.as_bytes().to_vec();
    trailing.push(0);
    let err = RenetClientTransport::connect(RenetClientConfig {
        bind: local_addr(),
        token: ConnectTokenBytes::from_bytes(trailing).expect("within bound"),
        limits: RenetLimits::default(),
    })
    .unwrap_err();
    assert!(matches!(err, RenetError::InvalidToken(_)));

    // Zero server addresses (would panic in upstream `NetcodeClient::new` without our guard).
    let mut no_addrs = vec![0u8; 8 + 13 + 8 + 8 + 8 + 24 + 1024 + 4 + 4 + 32 + 32];
    no_addrs[8..21].copy_from_slice(b"NETCODE 1.02\0");
    let err = RenetClientTransport::connect(RenetClientConfig {
        bind: local_addr(),
        token: ConnectTokenBytes::from_bytes(no_addrs).expect("within bound"),
        limits: RenetLimits::default(),
    })
    .unwrap_err();
    assert!(matches!(err, RenetError::InvalidToken(_)));

    // Inverted timestamps (expire < create).
    let mut inverted = token.as_bytes().to_vec();
    inverted[29..37].copy_from_slice(&100u64.to_le_bytes());
    inverted[37..45].copy_from_slice(&50u64.to_le_bytes());
    let err = RenetClientTransport::connect(RenetClientConfig {
        bind: local_addr(),
        token: ConnectTokenBytes::from_bytes(inverted).expect("within bound"),
        limits: RenetLimits::default(),
    })
    .unwrap_err();
    assert!(matches!(err, RenetError::InvalidToken(_)));
}

pub fn mux_serves_renet_and_tcp_clients_together() {
    let key = ServerKey::generate().expect("key");
    let limits = RenetLimits::default();
    let renet_server = RenetServerTransport::bind(RenetServerConfig {
        bind: local_addr(),
        public_addresses: vec![],
        protocol_id: PROTOCOL_ID,
        max_clients: 8,
        private_key: key.clone(),
        limits: limits.clone(),
    })
    .expect("renet bind");
    let renet_addr = renet_server.local_addr();
    let tcp_server = TcpServer::listen(local_addr()).expect("tcp bind");
    let tcp_addr = tcp_server.local_addr().expect("tcp addr");

    let mut mux = TransportMux::new();
    mux.add(Box::new(renet_server));
    mux.add(Box::new(tcp_server));

    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Move>::server(mux, Config::default())).expect("server plugin");
    register(&mut server, Replicate::PREDICTED);
    server.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(), Health { hp: 100, ..Default::default() }))).expect("on_join");

    let token = token_for(&key, PROTOCOL_ID, 200, renet_addr, 5, 30, None);
    let renet_client = RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token, limits }).expect("renet client");
    let tcp_client = TcpClient::connect(tcp_addr).expect("tcp client");

    let mut c_renet = headless();
    c_renet.add_plugin(MultiplayerPlugin::<Move>::client(renet_client, Config::default())).expect("renet plugin");
    register(&mut c_renet, Replicate::PREDICTED);
    let mut c_tcp = headless();
    c_tcp.add_plugin(MultiplayerPlugin::<Move>::client(tcp_client, Config::default())).expect("tcp plugin");
    register(&mut c_tcp, Replicate::PREDICTED);

    let deadline = Instant::now() + SOCKET_DEADLINE;
    while c_renet.world().query::<&Health>().iter().count() < 2 || c_tcp.world().query::<&Health>().iter().count() < 2 {
        assert!(Instant::now() < deadline, "timed out waiting for mixed mux clients");
        server.run_frames(1, DT);
        c_renet.run_frames(1, DT);
        c_tcp.run_frames(1, DT);
        std::thread::sleep(Duration::from_millis(2));
    }

    c_renet.insert_resource(LocalInput(Move { dir: vec2(1.0, 0.0), fire: false }));
    let renet_avatar = c_renet.resources().get::<ClientSession<Move>>().expect("session").avatar().expect("avatar");
    let start_x = position(&c_renet, renet_avatar).x;
    while c_tcp.world().query::<&Transform>().iter().all(|t| t.position.x <= start_x + 5.0) {
        assert!(Instant::now() < deadline, "timed out waiting for renet move seen by tcp client");
        server.run_frames(1, DT);
        c_renet.run_frames(1, DT);
        c_tcp.run_frames(1, DT);
        std::thread::sleep(Duration::from_millis(2));
    }
}
