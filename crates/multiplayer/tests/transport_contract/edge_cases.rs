//! Additional section 2.9 security and edge-case tests for the encrypted `renet` transport.

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use efeengine_multiplayer::protocol::{Kind, MAGIC};
use efeengine_multiplayer::transport::admission::{ADMISSION_ID_LEN, Admission, AdmissionPolicy, SharedAdmissionLedger, current_unix_secs};
use efeengine_multiplayer::transport::renet::issuer::{IssuerConfig, issue_connect_token};
use efeengine_multiplayer::transport::renet::{
    RenetAdmission, RenetClientConfig, RenetClientTransport, RenetDisconnectReason, RenetLimits, RenetServerConfig, RenetServerTransport,
    SERVER, ServerKey,
};
use efeengine_multiplayer::transport::udp::{SERVER as UDP_SERVER, UdpConfig, UdpTransport};
use efeengine_multiplayer::*;

use crate::renet_fixture::{PROTOCOL_ID, ProxyDriver, assert_rejected, server_and_proxy, token_for};
use crate::suite::{EventLog, SOCKET_DEADLINE, build_session_pair, drain, numbered, session_replicates_world};
use crate::udp_proxy::{CLEAN, LOSSY, Proxy, local_addr};

fn connect_client(token: efeengine_multiplayer::transport::renet::ConnectTokenBytes, limits: RenetLimits) -> RenetClientTransport {
    RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token, limits }).expect("connect renet client")
}

fn issuer_for(key: &ServerKey, addr: SocketAddr) -> IssuerConfig {
    IssuerConfig {
        protocol_id: PROTOCOL_ID,
        server_addresses: vec![addr],
        timeout_seconds: 10,
        token_ttl_secs: 30,
        private_key: key.clone(),
    }
}

fn server_with_proxies(
    proxies: &[SocketAddr],
    limits: RenetLimits,
    key: &ServerKey,
    admission: Option<RenetAdmission>,
    bind: SocketAddr,
) -> RenetServerTransport {
    let cfg = RenetServerConfig {
        bind,
        public_addresses: proxies.to_vec(),
        protocol_id: PROTOCOL_ID,
        max_clients: 8,
        private_key: key.clone(),
        limits,
    };
    match admission {
        Some(adm) => RenetServerTransport::bind_with_admission(cfg, adm).expect("bind admitted renet server"),
        None => RenetServerTransport::bind(cfg).expect("bind renet server"),
    }
}

fn wait_both_connected(
    server: &mut RenetServerTransport,
    client: &mut RenetClientTransport,
    proxies: &mut [&mut Proxy],
    s_log: &mut EventLog,
    c_log: &mut EventLog,
) -> PeerId {
    let before = s_log.connected().len();
    let deadline = Instant::now() + SOCKET_DEADLINE;
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for renet client connection");
        for p in proxies.iter_mut() {
            p.pump();
        }
        drain(server, &mut s_log.0);
        drain(client, &mut c_log.0);
        if s_log.connected().len() > before && !c_log.connected().is_empty() {
            return s_log.connected()[before];
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn assert_never_accepted(
    label: &str,
    server: &mut RenetServerTransport,
    client: &mut RenetClientTransport,
    proxy: &mut Proxy,
    wait: Duration,
) {
    let mut s_log = EventLog::default();
    let mut c_log = EventLog::default();
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        proxy.pump();
        drain(server, &mut s_log.0);
        drain(client, &mut c_log.0);
        assert!(s_log.connected().is_empty(), "{label}: server must not emit Connected");
        assert!(c_log.connected().is_empty(), "{label}: client must not emit Connected");
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub fn missing_efad_user_data_is_rejected() {
    let key = ServerKey::generate().expect("key");
    let ledger = SharedAdmissionLedger::new(4);
    let probe = UdpSocket::bind(local_addr()).expect("reserve server port");
    let server_addr = probe.local_addr().expect("server addr");
    let mut proxy = Proxy::new(server_addr, CLEAN);
    drop(probe);
    let mut server = server_with_proxies(
        &[proxy.addr()],
        RenetLimits::default(),
        &key,
        Some(RenetAdmission { ledger: ledger.clone(), policy: AdmissionPolicy::for_room(42) }),
        server_addr,
    );
    let token = token_for(&key, PROTOCOL_ID, 40, proxy.addr(), 5, 30, None);
    let mut client = connect_client(token, RenetLimits::default());
    assert_never_accepted("missing EFAD user data", &mut server, &mut client, &mut proxy, Duration::from_millis(400));
    assert_eq!(server.connected_clients(), 0);
    assert_eq!(ledger.len(), 0);
}

pub fn token_for_another_server_address_is_rejected() {
    let key = ServerKey::generate().expect("key");
    let probe = UdpSocket::bind(local_addr()).expect("reserve server port");
    let server_addr = probe.local_addr().expect("server addr");
    let mut proxy = Proxy::new(server_addr, CLEAN);
    let other_server: SocketAddr = "198.51.100.10:4000".parse().expect("address");
    drop(probe);
    // Server only accepts tokens issued for `other_server`, while the token names `proxy.addr()`.
    let mut server = server_with_proxies(&[other_server], RenetLimits::default(), &key, None, server_addr);
    let token = token_for(&key, PROTOCOL_ID, 41, proxy.addr(), 1, 10, None);
    let mut client = connect_client(token, RenetLimits::default());
    assert_rejected("token for another server", &mut server, &mut client, &mut proxy, &[]);
    assert_eq!(server.connected_clients(), 0);
}

pub fn duplicate_connection_id_is_handled_cleanly() {
    // 1. Unauthenticated renet server.
    let key = ServerKey::generate().expect("key");
    let (mut server, mut proxy) = server_and_proxy(CLEAN, RenetLimits::default(), &key, PROTOCOL_ID);
    let mut s_log = EventLog::default();
    let mut c1_log = EventLog::default();
    let mut c1 = connect_client(token_for(&key, PROTOCOL_ID, 777, proxy.addr(), 2, 30, None), RenetLimits::default());
    let peer1 = wait_both_connected(&mut server, &mut c1, &mut [&mut proxy], &mut s_log, &mut c1_log);

    let mut c2_log = EventLog::default();
    let mut c2 = connect_client(token_for(&key, PROTOCOL_ID, 777, proxy.addr(), 2, 30, None), RenetLimits::default());
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        proxy.pump();
        drain(&mut server, &mut s_log.0);
        drain(&mut c1, &mut c1_log.0);
        drain(&mut c2, &mut c2_log.0);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(server.connected_clients() <= 1, "at most one peer may hold a duplicate client_id");
    let survivor = if server.connected_clients() == 1 {
        let connected = s_log.connected();
        let last = *connected.last().expect("connected peer");
        if last == peer1 {
            (peer1, &mut c1, &mut c1_log)
        } else {
            assert!(s_log.disconnected().contains(&peer1), "replaced peer must emit Disconnected");
            (last, &mut c2, &mut c2_log)
        }
    } else {
        panic!("expected one surviving peer for duplicate client_id");
    };
    let ping: Arc<[u8]> = Arc::from(&b"still-alive"[..]);
    server.send(survivor.0, Channel::Control, ping.clone()).expect("send to survivor");
    let _ = server.flush();
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while !survivor.2.packets(Channel::Control).contains(&ping) {
        assert!(Instant::now() < deadline, "survivor did not receive control after duplicate client_id");
        proxy.pump();
        drain(&mut server, &mut s_log.0);
        drain(survivor.1, &mut survivor.2.0);
        std::thread::sleep(Duration::from_millis(2));
    }

    // 2. Admitted renet server with distinct admission_ids and identical connection_id.
    let ledger = SharedAdmissionLedger::new(2);
    let probe = UdpSocket::bind(local_addr()).expect("reserve server port");
    let server_addr = probe.local_addr().expect("server addr");
    let mut proxy = Proxy::new(server_addr, CLEAN);
    drop(probe);
    let mut server = server_with_proxies(
        &[proxy.addr()],
        RenetLimits::default(),
        &key,
        Some(RenetAdmission { ledger: ledger.clone(), policy: AdmissionPolicy::for_room(1) }),
        server_addr,
    );
    let issuer = issuer_for(&key, proxy.addr());
    let now_secs = current_unix_secs().expect("unix time");
    let now = Duration::from_secs(now_secs);
    let tok1 = issue_connect_token(
        &issuer,
        &Admission { connection_id: 888, admission_id: [0xA1; ADMISSION_ID_LEN], account_id: 1, room_id: 1, expires_at: now_secs + 30 },
        now,
    )
    .expect("tok1");
    let tok2 = issue_connect_token(
        &issuer,
        &Admission { connection_id: 888, admission_id: [0xA2; ADMISSION_ID_LEN], account_id: 2, room_id: 1, expires_at: now_secs + 30 },
        now,
    )
    .expect("tok2");
    let mut s_log = EventLog::default();
    let mut c1_log = EventLog::default();
    let mut c1 = connect_client(tok1.token, RenetLimits::default());
    let _p1 = wait_both_connected(&mut server, &mut c1, &mut [&mut proxy], &mut s_log, &mut c1_log);
    let mut c2_log = EventLog::default();
    let mut c2 = connect_client(tok2.token, RenetLimits::default());
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline {
        proxy.pump();
        drain(&mut server, &mut s_log.0);
        drain(&mut c1, &mut c1_log.0);
        drain(&mut c2, &mut c2_log.0);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(server.connected_clients(), 1);
    let active_peer = *s_log.connected().last().expect("active peer");
    assert!(server.peer_identity(active_peer).is_some(), "active peer must retain verified identity");
    server.disconnect(active_peer).expect("disconnect active peer");
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while server.connected_clients() > 0 {
        assert!(Instant::now() < deadline, "active peer did not finish draining");
        let _ = server.flush();
        proxy.pump();
        drain(&mut server, &mut s_log.0);
        drain(&mut c1, &mut c1_log.0);
        drain(&mut c2, &mut c2_log.0);
        std::thread::sleep(Duration::from_millis(2));
    }
    // Wait until a brand-new admission succeeds, confirming no stuck server state.
    let tok3 = issue_connect_token(
        &issuer,
        &Admission { connection_id: 889, admission_id: [0xA3; ADMISSION_ID_LEN], account_id: 3, room_id: 1, expires_at: now_secs + 30 },
        now,
    )
    .expect("tok3");
    let _ = ledger;
    let mut c3_log = EventLog::default();
    let mut c3 = connect_client(tok3.token, RenetLimits::default());
    let _p3 = wait_both_connected(&mut server, &mut c3, &mut [&mut proxy], &mut s_log, &mut c3_log);
}

pub fn reconnect_with_fresh_credentials_succeeds() {
    let key = ServerKey::generate().expect("key");
    let ledger = SharedAdmissionLedger::new(4);
    let probe = UdpSocket::bind(local_addr()).expect("reserve server port");
    let server_addr = probe.local_addr().expect("server addr");
    let mut proxy = Proxy::new(server_addr, CLEAN);
    drop(probe);
    let mut server = server_with_proxies(
        &[proxy.addr()],
        RenetLimits::default(),
        &key,
        Some(RenetAdmission { ledger, policy: AdmissionPolicy::for_room(7) }),
        server_addr,
    );
    let issuer = issuer_for(&key, proxy.addr());
    let now_secs = current_unix_secs().expect("unix time");
    let now = Duration::from_secs(now_secs);

    let tok_a = issue_connect_token(
        &issuer,
        &Admission { connection_id: 101, admission_id: [0x11; ADMISSION_ID_LEN], account_id: 500, room_id: 7, expires_at: now_secs + 30 },
        now,
    )
    .expect("token A");
    let mut s_log = EventLog::default();
    let mut c_log = EventLog::default();
    let mut client = connect_client(tok_a.token, RenetLimits::default());
    let peer1 = wait_both_connected(&mut server, &mut client, &mut [&mut proxy], &mut s_log, &mut c_log);
    assert_eq!(server.peer_identity(peer1).expect("id1").account_id, 500);
    client.send(SERVER, Channel::Control, Arc::from(&b"first"[..])).expect("send first");
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while s_log.packets(Channel::Control).is_empty() {
        assert!(Instant::now() < deadline, "first message missing");
        proxy.pump();
        drain(&mut server, &mut s_log.0);
        drain(&mut client, &mut c_log.0);
        std::thread::sleep(Duration::from_millis(1));
    }
    client.disconnect(SERVER).expect("disconnect first");
    while !s_log.disconnected().contains(&peer1) {
        assert!(Instant::now() < deadline, "peer1 disconnect missing");
        let _ = client.flush();
        proxy.pump();
        drain(&mut server, &mut s_log.0);
        drain(&mut client, &mut c_log.0);
        std::thread::sleep(Duration::from_millis(1));
    }

    let tok_b = issue_connect_token(
        &issuer,
        &Admission { connection_id: 102, admission_id: [0x22; ADMISSION_ID_LEN], account_id: 500, room_id: 7, expires_at: now_secs + 30 },
        now,
    )
    .expect("token B");
    let mut c2_log = EventLog::default();
    let mut client2 = connect_client(tok_b.token, RenetLimits::default());
    let peer2 = wait_both_connected(&mut server, &mut client2, &mut [&mut proxy], &mut s_log, &mut c2_log);
    assert_ne!(peer1, peer2);
    assert_eq!(server.peer_identity(peer2).expect("id2").account_id, 500);
    client2.send(SERVER, Channel::Control, Arc::from(&b"second"[..])).expect("send second");
    while s_log.packets(Channel::Control).len() < 2 {
        assert!(Instant::now() < deadline, "second message missing");
        proxy.pump();
        drain(&mut server, &mut s_log.0);
        drain(&mut client2, &mut c2_log.0);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(s_log.packets(Channel::Control)[0].as_ref(), b"first");
    assert_eq!(s_log.packets(Channel::Control)[1].as_ref(), b"second");
}

pub fn plain_udp_client_cannot_connect_to_renet_server() {
    let key = ServerKey::generate().expect("key");
    let mut server = server_with_proxies(&[], RenetLimits::default(), &key, None, local_addr());
    let udp_cfg =
        UdpConfig { handshake_timeout: Duration::from_millis(600), handshake_retry: Duration::from_millis(100), ..UdpConfig::default() };
    let mut udp_client = UdpTransport::connect(server.local_addr(), udp_cfg).expect("plain udp connect");
    let mut s_log = EventLog::default();
    let mut c_log = EventLog::default();
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while c_log.disconnected().is_empty() {
        assert!(Instant::now() < deadline, "plain UDP client should time out against renet server");
        drain(&mut server, &mut s_log.0);
        drain(&mut udp_client, &mut c_log.0);
        let _ = udp_client.flush();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(s_log.connected().is_empty(), "renet server must never accept plain UDP");
    assert!(c_log.connected().is_empty(), "plain UDP client must never connect to renet server");
    assert_eq!(c_log.disconnected(), vec![UDP_SERVER]);
}

#[derive(Clone, Default)]
struct SpyCounts {
    fragments: Arc<AtomicUsize>,
    largest: Arc<AtomicUsize>,
}

struct Spy<T> {
    inner: T,
    counts: SpyCounts,
}

impl<T: Transport> Transport for Spy<T> {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        self.inner.poll()
    }
    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        self.counts.largest.fetch_max(data.len(), Ordering::Relaxed);
        if data.len() >= 7 && data[..4] == MAGIC && data[6] == Kind::Fragment as u8 {
            self.counts.fragments.fetch_add(1, Ordering::Relaxed);
        }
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

pub fn baseline_larger_than_flush_budget_replicates_whole() {
    let key = ServerKey::generate().expect("key");
    let limits = RenetLimits { available_bytes_per_tick: 2400, ..RenetLimits::default() };
    let (server, proxy) = server_and_proxy(LOSSY, limits.clone(), &key, PROTOCOL_ID);
    let token = token_for(&key, PROTOCOL_ID, 301, proxy.addr(), 10, 60, None);
    let client = connect_client(token, limits);
    let s_counts = SpyCounts::default();
    let c_counts = SpyCounts::default();
    let content = (0..45).map(|i| [i; 32]).collect();
    let mut config = Config { content, ..Config::default() };
    config.limits.max_queued_outbound = 1024;
    let pair = build_session_pair(
        Spy { inner: server, counts: s_counts.clone() },
        Spy { inner: client, counts: c_counts.clone() },
        config,
        Replicate::LATEST,
        Box::new(ProxyDriver(proxy)),
    );
    session_replicates_world(pair);
    assert_eq!(s_counts.fragments.load(Ordering::Relaxed), 0, "server must not EFEN-fragment");
    assert_eq!(c_counts.fragments.load(Ordering::Relaxed), 0, "client must not EFEN-fragment");
    assert!(s_counts.largest.load(Ordering::Relaxed) > 2400, "baseline must exceed available_bytes_per_tick");
}

fn exact_payload(tag: u32, len: usize) -> Arc<[u8]> {
    assert!(len >= 4);
    let mut v = vec![(tag & 0xFF) as u8; len];
    v[..4].copy_from_slice(&tag.to_le_bytes());
    v.into()
}

pub fn max_legal_and_illegal_message_lengths() {
    let limits = RenetLimits {
        max_message: 8192,
        max_unreliable: 1200,
        channel_memory: 32 * 1024,
        event_queue_bytes: 32 * 1024,
        available_bytes_per_tick: 60_000,
        control_resend: Duration::from_millis(50),
        close_timeout: Duration::from_secs(1),
    };
    let key = ServerKey::generate().expect("key");
    let (mut server, mut proxy) = server_and_proxy(CLEAN, limits.clone(), &key, PROTOCOL_ID);
    let mut s_log = EventLog::default();
    let mut c_log = EventLog::default();
    let mut client = connect_client(token_for(&key, PROTOCOL_ID, 401, proxy.addr(), 5, 30, None), limits.clone());
    let peer = wait_both_connected(&mut server, &mut client, &mut [&mut proxy], &mut s_log, &mut c_log);

    // Exact limits succeed; +1 returns TooLarge. State stays unreliable up to `max_message` when
    // `available_bytes_per_tick >= max_message`, while Input stays capped at `max_unreliable`.
    let max_ctrl = exact_payload(1, limits.max_message);
    let too_big_ctrl = exact_payload(2, limits.max_message + 1);
    let max_state = exact_payload(3, limits.max_message);
    let too_big_state = exact_payload(4, limits.max_message + 1);
    let max_input = exact_payload(5, limits.max_unreliable);
    let too_big_input = exact_payload(6, limits.max_unreliable + 1);
    assert_eq!(server.send(peer, Channel::Control, too_big_ctrl), Err(TransportError::TooLarge));
    assert_eq!(server.send(peer, Channel::State, too_big_state), Err(TransportError::TooLarge));
    assert_eq!(server.send(peer, Channel::Input, too_big_input), Err(TransportError::TooLarge));
    server.send(peer, Channel::Control, max_ctrl.clone()).expect("max control send");
    server.send(peer, Channel::State, max_state.clone()).expect("max state send");
    server.send(peer, Channel::Input, max_input.clone()).expect("max input send");
    let _ = server.flush();
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while c_log.packets(Channel::Control).is_empty() || c_log.packets(Channel::State).is_empty() || c_log.packets(Channel::Input).is_empty()
    {
        assert!(Instant::now() < deadline, "max-size packets did not arrive");
        proxy.pump();
        drain(&mut server, &mut s_log.0);
        drain(&mut client, &mut c_log.0);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(c_log.packets(Channel::Control)[0], max_ctrl);
    assert_eq!(c_log.packets(Channel::State)[0], max_state);
    assert_eq!(c_log.packets(Channel::Input)[0], max_input);

    // Inbound oversized message from a peer with a higher local limit drops that peer with MessageTooLarge.
    let wide = RenetLimits { max_message: 12 * 1024, channel_memory: 48 * 1024, event_queue_bytes: 48 * 1024, ..limits };
    let mut bad_client = connect_client(token_for(&key, PROTOCOL_ID, 402, proxy.addr(), 5, 30, None), wide);
    let mut bad_log = EventLog::default();
    let bad_peer = wait_both_connected(&mut server, &mut bad_client, &mut [&mut proxy], &mut s_log, &mut bad_log);
    bad_client.send(SERVER, Channel::Control, exact_payload(9, 9000)).expect("wide client sends 9000 B");
    let _ = bad_client.flush();
    while !s_log.disconnected().contains(&bad_peer) {
        assert!(Instant::now() < deadline, "server did not drop peer sending oversized control message");
        proxy.pump();
        drain(&mut server, &mut s_log.0);
        drain(&mut client, &mut c_log.0);
        drain(&mut bad_client, &mut bad_log.0);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(server.disconnect_reason(bad_peer), Some(RenetDisconnectReason::MessageTooLarge));
    assert!(s_log.packets(Channel::Control).iter().all(|p| p.len() <= 8192), "oversized packet must not be delivered");
    assert!(!s_log.disconnected().contains(&peer), "healthy peer must remain connected");
}

pub fn slow_client_full_reliable_queue_does_not_block_healthy_client() {
    let limits = RenetLimits {
        max_message: 4096,
        max_unreliable: 1200,
        channel_memory: 4800,
        event_queue_bytes: 4096,
        available_bytes_per_tick: 60_000,
        control_resend: Duration::from_millis(50),
        close_timeout: Duration::from_secs(1),
    };
    let key = ServerKey::generate().expect("key");
    let probe = UdpSocket::bind(local_addr()).expect("reserve server port");
    let server_addr = probe.local_addr().expect("server addr");
    let mut proxy_slow = Proxy::new(server_addr, CLEAN);
    let mut proxy_fast = Proxy::new(server_addr, CLEAN);
    drop(probe);
    let mut server = server_with_proxies(&[proxy_slow.addr(), proxy_fast.addr()], limits.clone(), &key, None, server_addr);
    let mut s_log = EventLog::default();
    let mut slow_log = EventLog::default();
    let mut fast_log = EventLog::default();
    let mut slow = connect_client(token_for(&key, PROTOCOL_ID, 501, proxy_slow.addr(), 15, 30, None), limits.clone());
    let mut fast = connect_client(token_for(&key, PROTOCOL_ID, 502, proxy_fast.addr(), 15, 30, None), limits);
    let slow_peer = wait_both_connected(&mut server, &mut slow, &mut [&mut proxy_slow, &mut proxy_fast], &mut s_log, &mut slow_log);
    let fast_peer = wait_both_connected(&mut server, &mut fast, &mut [&mut proxy_slow, &mut proxy_fast], &mut s_log, &mut fast_log);

    // Black out `slow` and saturate its reliable Control queue.
    proxy_slow.conditions.loss = 100;
    let mut queued_for_slow = Vec::new();
    let mut saw_would_block = false;
    for i in 0..10u32 {
        let payload = exact_payload(i, 1024);
        match server.send(slow_peer, Channel::Control, payload.clone()) {
            Ok(()) => queued_for_slow.push(payload),
            Err(TransportError::WouldBlock) => {
                saw_would_block = true;
                break;
            }
            Err(e) => panic!("unexpected error filling slow peer queue: {e}"),
        }
    }
    assert!(saw_would_block, "slow peer reliable queue must hit WouldBlock");
    assert!(!queued_for_slow.is_empty());

    // While `slow` remains blacked out and full, `fast` exchanges Control and State freely.
    let expected_down: Vec<Arc<[u8]>> = (100..110).map(|i| numbered(i, 200)).collect();
    let expected_up: Vec<Arc<[u8]>> = (200..210).map(|i| numbered(i, 200)).collect();
    for msg in &expected_down {
        server.send(fast_peer, Channel::Control, msg.clone()).expect("send fast down");
    }
    for msg in &expected_up {
        fast.send(SERVER, Channel::Control, msg.clone()).expect("send fast up");
    }
    for i in 0..5u32 {
        server.send(fast_peer, Channel::State, numbered(300 + i, 128)).expect("send fast state");
    }
    let _ = server.flush();
    let _ = fast.flush();
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while fast_log.packets(Channel::Control).len() < expected_down.len() || s_log.packets(Channel::Control).len() < expected_up.len() {
        assert!(Instant::now() < deadline, "healthy peer blocked by slow peer full queue");
        proxy_slow.pump();
        proxy_fast.pump();
        drain(&mut server, &mut s_log.0);
        drain(&mut fast, &mut fast_log.0);
        drain(&mut slow, &mut slow_log.0);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(fast_log.packets(Channel::Control), expected_down);
    assert_eq!(s_log.packets(Channel::Control), expected_up);
    assert!(!s_log.disconnected().contains(&fast_peer));

    // Restoring `slow` delivers every accepted Control message in order.
    proxy_slow.conditions.loss = 0;
    while slow_log.packets(Channel::Control).len() < queued_for_slow.len() {
        assert!(Instant::now() < deadline, "slow peer did not drain after blackout ended");
        let _ = server.flush();
        proxy_slow.pump();
        proxy_fast.pump();
        drain(&mut server, &mut s_log.0);
        drain(&mut slow, &mut slow_log.0);
        drain(&mut fast, &mut fast_log.0);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(slow_log.packets(Channel::Control), queued_for_slow);
}
