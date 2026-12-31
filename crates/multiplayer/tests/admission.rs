//! Real-socket integration tests for `transport::admission` (B4 & B5):
//! native `renet` `EFAD` admission, browser `EFTK`/`EFAR` WebSocket admission, shared ledger
//! across both transports, `TransportMux`, `RoomServer` isolation, origin checks, unadmitted
//! flood/timeout/rate bounds, and secret redaction.
#![cfg(all(feature = "renet", feature = "websocket", feature = "server", feature = "client", not(target_arch = "wasm32")))]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use efeengine_core::prelude::{Engine, EngineConfig};
use efeengine_multiplayer::rooms::{JoinTarget, RoomClient, RoomEvent, RoomReason, RoomServer, RoomsConfig, SceneCatalogue};
use efeengine_multiplayer::transport::admission::issuer::issue_browser_ticket_shared;
use efeengine_multiplayer::transport::admission::ws::{AdmittedWebSocketClient, AdmittedWebSocketConfig, AdmittedWebSocketServer};
use efeengine_multiplayer::transport::admission::{
    ADMISSION_ID_LEN, Admission, AdmissionPolicy, EFAD_LEN, EFTK_LEN, EFTK_MAGIC, EFTK_VERSION, EfadClaims, PeerAuthenticator,
    PeerIdentities, SharedAdmissionLedger, SharedTicketStore, TICKET_LEN, TicketBytes, WsAdmissionReason, current_unix_secs, decode_efar,
};
use efeengine_multiplayer::transport::mux::TransportMux;
use efeengine_multiplayer::transport::renet::issuer::{IssuerConfig, issue_connect_token};
use efeengine_multiplayer::transport::renet::{
    LocalTokenConfig, RenetAdmission, RenetClientConfig, RenetClientTransport, RenetLimits, RenetServerConfig, RenetServerTransport,
    SERVER as RENET_SERVER, ServerKey, local_connect_token,
};
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::transport::websocket::{SERVER as WS_SERVER, WebSocketConfig};
use efeengine_multiplayer::*;

const PROTOCOL_ID: u64 = 0x5445_5354_4144_4D4E;
const TEST_ORIGIN: &str = "https://game.example";
const DT: f64 = 1.0 / 60.0;

#[derive(Clone, Default, PartialEq)]
struct DummyInput(u8);

impl NetInput for DummyInput {
    fn encode(&self, w: &mut Writer) {
        w.u8(self.0);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        r.u8().map(DummyInput)
    }
}

fn loop_addr() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

fn issuer_cfg(key: &ServerKey, server_addr: SocketAddr) -> IssuerConfig {
    IssuerConfig {
        protocol_id: PROTOCOL_ID,
        server_addresses: vec![server_addr],
        timeout_seconds: 5,
        token_ttl_secs: 30,
        private_key: key.clone(),
    }
}

fn renet_server_cfg(key: &ServerKey) -> RenetServerConfig {
    RenetServerConfig {
        bind: loop_addr(),
        public_addresses: Vec::new(),
        protocol_id: PROTOCOL_ID,
        max_clients: 16,
        private_key: key.clone(),
        limits: RenetLimits::default(),
    }
}

fn renet_client(token: efeengine_multiplayer::transport::renet::ConnectTokenBytes) -> RenetClientTransport {
    RenetClientTransport::connect(RenetClientConfig { bind: loop_addr(), token, limits: RenetLimits::default() }).unwrap()
}

fn wait_until<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn pump_renet_pair(server: &mut dyn Transport, client: &mut dyn Transport) -> (Vec<TransportEvent>, Vec<TransportEvent>) {
    let mut se = Vec::new();
    let mut ce = Vec::new();
    while let Some(ev) = server.poll().unwrap() {
        se.push(ev);
    }
    while let Some(ev) = client.poll().unwrap() {
        ce.push(ev);
    }
    let _ = server.flush();
    let _ = client.flush();
    (se, ce)
}

fn connect_renet_expect_peer(server: &mut RenetServerTransport, client: &mut RenetClientTransport) -> PeerId {
    let mut server_peer = None;
    let mut client_connected = false;
    wait_until(Duration::from_secs(5), || {
        let (se, ce) = pump_renet_pair(server, client);
        for ev in se {
            if let TransportEvent::Connected(p) = ev {
                server_peer = Some(p);
            }
        }
        for ev in ce {
            if matches!(ev, TransportEvent::Connected(RENET_SERVER)) {
                client_connected = true;
            }
        }
        if client_connected && server_peer.is_some() { server_peer } else { None }
    })
}

fn assert_renet_never_connected(server: &mut RenetServerTransport, client: &mut RenetClientTransport, duration: Duration) {
    let deadline = Instant::now() + duration;
    let mut saw_server_connected = false;
    while Instant::now() < deadline {
        let (se, _ce) = pump_renet_pair(server, client);
        for ev in se {
            if matches!(ev, TransportEvent::Connected(_)) {
                saw_server_connected = true;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!saw_server_connected, "rejected renet client must never emit Connected");
}

fn raw_ws_upgrade(addr: SocketAddr, origin: Option<&str>) -> (TcpStream, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    let origin_hdr = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{origin_hdr}\r\n"
    )
    .unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    (stream, String::new())
}

fn finish_raw_upgrade(server: &mut AdmittedWebSocketServer, stream: &mut TcpStream) -> String {
    let mut reply = Vec::new();
    wait_until(Duration::from_secs(5), || {
        let _ = server.poll().unwrap();
        let mut b = [0u8; 1];
        while !reply.ends_with(b"\r\n\r\n") && stream.read_exact(&mut b).is_ok() {
            reply.push(b[0]);
        }
        reply.ends_with(b"\r\n\r\n").then_some(())
    });
    String::from_utf8_lossy(&reply[..12]).into_owned()
}

fn send_ws_binary_frame(stream: &mut TcpStream, payload: &[u8]) {
    let mut head = vec![0x82];
    match payload.len() {
        n @ ..126 => head.push(0x80 | n as u8),
        n @ 126..=0xffff => {
            head.push(0x80 | 0x7e);
            head.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            head.push(0x80 | 127);
            head.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    head.extend_from_slice(&[0; 4]);
    stream.write_all(&head).unwrap();
    let _ = stream.write_all(payload);
}

fn read_ws_binary_frame(server: &mut AdmittedWebSocketServer, stream: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    wait_until(Duration::from_secs(5), || {
        let _ = server.poll().unwrap();
        let mut tmp = [0u8; 64];
        if let Ok(n) = stream.read(&mut tmp)
            && n > 0
        {
            buf.extend_from_slice(&tmp[..n]);
        }
        if buf.len() >= 2 {
            let len = (buf[1] & 0x7f) as usize;
            if buf.len() >= 2 + len {
                return Some(buf[2..2 + len].to_vec());
            }
        }
        None
    })
}

fn connect_ws_expect_reason(server: &mut AdmittedWebSocketServer, client: &mut AdmittedWebSocketClient) -> WsAdmissionReason {
    wait_until(Duration::from_secs(5), || {
        let _ = server.poll().unwrap();
        while let Some(ev) = client.poll().unwrap() {
            if matches!(ev, TransportEvent::Disconnected(WS_SERVER)) {
                return client.rejection_reason();
            }
        }
        None
    })
}

fn connect_ws_expect_peer(server: &mut AdmittedWebSocketServer, client: &mut AdmittedWebSocketClient) -> PeerId {
    let mut server_peer = None;
    let mut client_ok = false;
    wait_until(Duration::from_secs(5), || {
        while let Some(ev) = server.poll().unwrap() {
            if let TransportEvent::Connected(p) = ev {
                server_peer = Some(p);
            }
        }
        while let Some(ev) = client.poll().unwrap() {
            if matches!(ev, TransportEvent::Connected(WS_SERVER)) {
                client_ok = true;
            }
        }
        if client_ok && server_peer.is_some() { server_peer } else { None }
    })
}

#[test]
fn renet_admission_valid_expired_replayed_concurrent_forged_wrong_room_and_full() {
    let key = ServerKey::generate().unwrap();
    let other_key = ServerKey::generate().unwrap();
    let ledger = SharedAdmissionLedger::new(2);
    let mut server = RenetServerTransport::bind_with_admission(
        renet_server_cfg(&key),
        RenetAdmission { ledger: ledger.clone(), policy: AdmissionPolicy::for_room(42) },
    )
    .unwrap();
    let addr = server.local_addr();
    let issuer = issuer_cfg(&key, addr);
    let now_secs = current_unix_secs().unwrap();
    let now = Duration::from_secs(now_secs);

    // Valid token connects and exposes PeerIdentity immediately.
    let adm1 =
        Admission { connection_id: 1, admission_id: [1; ADMISSION_ID_LEN], account_id: 1001, room_id: 42, expires_at: now_secs + 30 };
    let tok1 = issue_connect_token(&issuer, &adm1, now).unwrap();
    let mut c1 = renet_client(tok1.token.clone());
    let p1 = connect_renet_expect_peer(&mut server, &mut c1);
    let id1 = server.identity(p1).expect("identity must be populated before Connected");
    assert_eq!(id1.account_id, 1001);
    assert_eq!(id1.authorized_room, Some(42));
    assert_eq!(server.peer_identity(p1), Some(*id1));

    // Concurrent use of the same admission_id (different connection_id) is refused while p1 stays up.
    let adm1_dup =
        Admission { connection_id: 2, admission_id: [1; ADMISSION_ID_LEN], account_id: 1001, room_id: 42, expires_at: now_secs + 30 };
    let tok1_dup = issue_connect_token(&issuer, &adm1_dup, now).unwrap();
    let mut c_dup = renet_client(tok1_dup.token);
    assert_renet_never_connected(&mut server, &mut c_dup, Duration::from_millis(250));
    assert_eq!(server.connected_clients(), 1);

    // Forged token (wrong signing key) is refused.
    let forged_tok = issue_connect_token(
        &issuer_cfg(&other_key, addr),
        &Admission { connection_id: 3, admission_id: [3; ADMISSION_ID_LEN], account_id: 999, room_id: 42, expires_at: now_secs + 30 },
        now,
    )
    .unwrap();
    let mut c_forged = renet_client(forged_tok.token);
    assert_renet_never_connected(&mut server, &mut c_forged, Duration::from_millis(200));

    // Malformed EFAD (signed by the real key, non-zero reserved byte) is refused before Connected.
    let mut bad_efad =
        EfadClaims { admission_id: [4; ADMISSION_ID_LEN], account_id: 44, room_id: 42, expires_at: now_secs + 30 }.encode().unwrap();
    bad_efad[EFAD_LEN - 1] = 0x55;
    let bad_tok = local_connect_token(
        &key,
        LocalTokenConfig {
            protocol_id: PROTOCOL_ID,
            client_id: 4,
            expire_seconds: 30,
            timeout_seconds: 5,
            server_addresses: vec![addr],
            user_data: Some(bad_efad),
            current_time: Some(now),
        },
    )
    .unwrap();
    let mut c_bad = renet_client(bad_tok);
    assert_renet_never_connected(&mut server, &mut c_bad, Duration::from_millis(250));

    // Expired netcode token is rejected by netcode client/server before Connected.
    let netcode_expired_adm =
        Admission { connection_id: 50, admission_id: [50; ADMISSION_ID_LEN], account_id: 50, room_id: 42, expires_at: now_secs - 10 };
    let netcode_expired_tok = issue_connect_token(&issuer, &netcode_expired_adm, Duration::from_secs(now_secs - 20)).unwrap();
    let mut c_netcode_exp = renet_client(netcode_expired_tok.token);
    assert_renet_never_connected(&mut server, &mut c_netcode_exp, Duration::from_millis(200));

    // Expired EFAD inside an otherwise live netcode token is refused before Connected.
    let expired_efad =
        EfadClaims { admission_id: [5; ADMISSION_ID_LEN], account_id: 55, room_id: 42, expires_at: now_secs - 1 }.encode().unwrap();
    let exp_tok = local_connect_token(
        &key,
        LocalTokenConfig {
            protocol_id: PROTOCOL_ID,
            client_id: 5,
            expire_seconds: 30,
            timeout_seconds: 5,
            server_addresses: vec![addr],
            user_data: Some(expired_efad),
            current_time: Some(now),
        },
    )
    .unwrap();
    let mut c_exp = renet_client(exp_tok);
    assert_renet_never_connected(&mut server, &mut c_exp, Duration::from_millis(250));

    // Wrong room is refused before Connected and does not consume a ledger slot.
    let wrong_room =
        Admission { connection_id: 6, admission_id: [6; ADMISSION_ID_LEN], account_id: 66, room_id: 7, expires_at: now_secs + 30 };
    let wrong_tok = issue_connect_token(&issuer, &wrong_room, now).unwrap();
    let mut c_wrong = renet_client(wrong_tok.token);
    assert_renet_never_connected(&mut server, &mut c_wrong, Duration::from_millis(250));
    assert_eq!(ledger.len(), 1);

    // Fill the ledger (capacity 2), then verify the 3rd valid client is refused as LedgerFull.
    let adm2 =
        Admission { connection_id: 7, admission_id: [7; ADMISSION_ID_LEN], account_id: 1002, room_id: 42, expires_at: now_secs + 30 };
    let tok2 = issue_connect_token(&issuer, &adm2, now).unwrap();
    let mut c2 = renet_client(tok2.token);
    let _p2 = connect_renet_expect_peer(&mut server, &mut c2);
    assert_eq!(ledger.len(), 2);

    let adm3 =
        Admission { connection_id: 8, admission_id: [8; ADMISSION_ID_LEN], account_id: 1003, room_id: 42, expires_at: now_secs + 30 };
    let tok3 = issue_connect_token(&issuer, &adm3, now).unwrap();
    let mut c3 = renet_client(tok3.token);
    assert_renet_never_connected(&mut server, &mut c3, Duration::from_millis(250));

    // Disconnect c1 and confirm replay of tok1 is refused before Connected.
    c1.disconnect(RENET_SERVER).unwrap();
    wait_until(Duration::from_secs(5), || {
        let (se, _) = pump_renet_pair(&mut server, &mut c1);
        se.into_iter().find(|ev| matches!(ev, TransportEvent::Disconnected(id) if *id == p1))
    });
    let mut c1_replay = renet_client(tok1.token);
    assert_renet_never_connected(&mut server, &mut c1_replay, Duration::from_millis(250));
}

#[test]
fn websocket_admission_ticket_checks_origins_and_raw_eftk_reasons() {
    let tickets = SharedTicketStore::new(16);
    let ledger = SharedAdmissionLedger::new(1);
    let mut cfg = AdmittedWebSocketConfig::new(vec![TEST_ORIGIN.into()]);
    cfg.allow_missing_origin = true;
    cfg.policy = AdmissionPolicy::for_room(10);
    let mut server = AdmittedWebSocketServer::bind(loop_addr(), cfg, tickets.clone(), Some(ledger.clone())).unwrap();
    let addr = server.local_addr().unwrap();
    let url = format!("ws://{addr}/");
    let now_secs = current_unix_secs().unwrap();

    // Valid ticket connects, exposes PeerIdentity, and passes data both ways.
    let issued = issue_browser_ticket_shared(&tickets, 77, 10, 30, now_secs).unwrap();
    let mut client = AdmittedWebSocketClient::connect(&url, issued.ticket.clone(), WebSocketConfig::default()).unwrap();
    let peer = connect_ws_expect_peer(&mut server, &mut client);
    assert_eq!(server.identity(peer).unwrap().account_id, 77);
    assert_eq!(server.identity(peer).unwrap().authorized_room, Some(10));
    client.send(WS_SERVER, Channel::Control, Arc::from(&b"hello"[..])).unwrap();
    let got = wait_until(Duration::from_secs(5), || {
        let _ = client.poll().unwrap();
        match server.poll().unwrap() {
            Some(TransportEvent::Packet(p, Channel::Control, data)) if p == peer => Some(data.to_vec()),
            _ => None,
        }
    });
    assert_eq!(got, b"hello");

    // Concurrent use fails with ConcurrentUse.
    let mut dup = AdmittedWebSocketClient::connect(&url, issued.ticket.clone(), WebSocketConfig::default()).unwrap();
    assert_eq!(connect_ws_expect_reason(&mut server, &mut dup), WsAdmissionReason::ConcurrentUse);

    // Forged ticket fails with InvalidTicket.
    let mut forged =
        AdmittedWebSocketClient::connect(&url, TicketBytes::from_bytes([0xFE; TICKET_LEN]), WebSocketConfig::default()).unwrap();
    assert_eq!(connect_ws_expect_reason(&mut server, &mut forged), WsAdmissionReason::InvalidTicket);

    // Expired ticket (1s TTL) is pruned once past expiry and refused without emitting Connected.
    let short_lived = issue_browser_ticket_shared(&tickets, 123, 10, 1, now_secs).unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let mut expired_ws = AdmittedWebSocketClient::connect(&url, short_lived.ticket, WebSocketConfig::default()).unwrap();
    assert_eq!(connect_ws_expect_reason(&mut server, &mut expired_ws), WsAdmissionReason::InvalidTicket);

    // Wrong room fails with WrongRoom.
    let wrong = issue_browser_ticket_shared(&tickets, 88, 99, 30, now_secs).unwrap();
    let mut wrong_client = AdmittedWebSocketClient::connect(&url, wrong.ticket, WebSocketConfig::default()).unwrap();
    assert_eq!(connect_ws_expect_reason(&mut server, &mut wrong_client), WsAdmissionReason::WrongRoom);

    // Shared ledger full (capacity 1 already held by `peer`).
    let second = issue_browser_ticket_shared(&tickets, 99, 10, 30, now_secs).unwrap();
    let mut full_client = AdmittedWebSocketClient::connect(&url, second.ticket, WebSocketConfig::default()).unwrap();
    assert_eq!(connect_ws_expect_reason(&mut server, &mut full_client), WsAdmissionReason::LedgerFull);

    // After disconnect, replay of the same ticket fails with Replayed.
    client.disconnect(WS_SERVER).unwrap();
    wait_until(Duration::from_secs(5), || match server.poll().unwrap() {
        Some(TransportEvent::Disconnected(p)) if p == peer => Some(()),
        _ => None,
    });
    let mut replay = AdmittedWebSocketClient::connect(&url, issued.ticket, WebSocketConfig::default()).unwrap();
    assert_eq!(connect_ws_expect_reason(&mut server, &mut replay), WsAdmissionReason::Replayed);

    // Raw EFTK edge cases: bad magic, unsupported version, oversized first message.
    let (mut s1, _) = raw_ws_upgrade(addr, Some(TEST_ORIGIN));
    assert_eq!(finish_raw_upgrade(&mut server, &mut s1), "HTTP/1.1 101");
    send_ws_binary_frame(&mut s1, b"NOPE");
    assert_eq!(decode_efar(&read_ws_binary_frame(&mut server, &mut s1)), Ok(WsAdmissionReason::Malformed));

    let (mut s2, _) = raw_ws_upgrade(addr, Some(TEST_ORIGIN));
    assert_eq!(finish_raw_upgrade(&mut server, &mut s2), "HTTP/1.1 101");
    let mut bad_ver = [0u8; EFTK_LEN];
    bad_ver[0..4].copy_from_slice(&EFTK_MAGIC);
    bad_ver[4] = EFTK_VERSION + 1;
    send_ws_binary_frame(&mut s2, &bad_ver);
    assert_eq!(decode_efar(&read_ws_binary_frame(&mut server, &mut s2)), Ok(WsAdmissionReason::UnsupportedVersion));

    let (mut s3, _) = raw_ws_upgrade(addr, Some(TEST_ORIGIN));
    assert_eq!(finish_raw_upgrade(&mut server, &mut s3), "HTTP/1.1 101");
    send_ws_binary_frame(&mut s3, &[0x42; EFTK_LEN + 10]);
    assert_eq!(decode_efar(&read_ws_binary_frame(&mut server, &mut s3)), Ok(WsAdmissionReason::TooLarge));

    // Strict origin enforcement (missing origin rejected by default).
    let mut strict_cfg = AdmittedWebSocketConfig::new(vec![TEST_ORIGIN.into()]);
    assert!(!strict_cfg.allow_missing_origin);
    strict_cfg.websocket.accepts_per_second = 32;
    let mut strict = AdmittedWebSocketServer::bind(loop_addr(), strict_cfg, tickets, None).unwrap();
    let strict_addr = strict.local_addr().unwrap();

    let (mut ok_s, _) = raw_ws_upgrade(strict_addr, Some(TEST_ORIGIN));
    assert_eq!(finish_raw_upgrade(&mut strict, &mut ok_s), "HTTP/1.1 101");
    let (mut bad_s, _) = raw_ws_upgrade(strict_addr, Some("https://evil.example"));
    assert_eq!(finish_raw_upgrade(&mut strict, &mut bad_s), "HTTP/1.1 403");
    let (mut missing_s, _) = raw_ws_upgrade(strict_addr, None);
    assert_eq!(finish_raw_upgrade(&mut strict, &mut missing_s), "HTTP/1.1 403");
}

#[test]
fn websocket_unadmitted_flood_timeout_and_rate_limit() {
    let tickets = SharedTicketStore::new(16);
    let mut cfg = AdmittedWebSocketConfig::new(vec![TEST_ORIGIN.into()]);
    cfg.allow_missing_origin = true;
    cfg.max_admitted = 4;
    cfg.max_pending = 2;
    cfg.admission_timeout = Duration::from_millis(120);
    cfg.attempts_per_second = 2;
    let mut server = AdmittedWebSocketServer::bind(loop_addr(), cfg, tickets.clone(), None).unwrap();
    let addr = server.local_addr().unwrap();
    let url = format!("ws://{addr}/");
    let now_secs = current_unix_secs().unwrap();

    // Keep one admitted peer alive through the flood.
    let valid = issue_browser_ticket_shared(&tickets, 1, 1, 30, now_secs).unwrap();
    let mut legit = AdmittedWebSocketClient::connect(&url, valid.ticket, WebSocketConfig::default()).unwrap();
    let legit_peer = connect_ws_expect_peer(&mut server, &mut legit);

    // Open max_pending + 2 silent unadmitted connections: first 2 wait, extra 2 get ServerBusy.
    let mut holders = Vec::new();
    for _ in 0..2 {
        let (mut s, _) = raw_ws_upgrade(addr, Some(TEST_ORIGIN));
        assert_eq!(finish_raw_upgrade(&mut server, &mut s), "HTTP/1.1 101");
        holders.push(s);
    }
    assert_eq!(server.pending_count(), 2);

    let (mut overflow, _) = raw_ws_upgrade(addr, Some(TEST_ORIGIN));
    assert_eq!(finish_raw_upgrade(&mut server, &mut overflow), "HTTP/1.1 101");
    assert_eq!(decode_efar(&read_ws_binary_frame(&mut server, &mut overflow)), Ok(WsAdmissionReason::ServerBusy));
    assert_eq!(server.pending_count(), 2);

    // Admitted peer still works undisturbed.
    legit.send(WS_SERVER, Channel::Input, Arc::from(&b"ping"[..])).unwrap();
    let echoed = wait_until(Duration::from_secs(5), || {
        let _ = legit.poll().unwrap();
        match server.poll().unwrap() {
            Some(TransportEvent::Packet(p, Channel::Input, data)) if p == legit_peer => Some(data.to_vec()),
            _ => None,
        }
    });
    assert_eq!(echoed, b"ping");

    // Idle unadmitted sockets time out with TimedOut and free their slots.
    for holder in &mut holders {
        assert_eq!(decode_efar(&read_ws_binary_frame(&mut server, holder)), Ok(WsAdmissionReason::TimedOut));
    }
    assert_eq!(server.pending_count(), 0);

    // Rate limit: attempts_per_second = 2 allows two immediate checks, refuses the third.
    let mut reasons = Vec::new();
    for _ in 0..3 {
        let mut c =
            AdmittedWebSocketClient::connect(&url, TicketBytes::from_bytes([0x5A; TICKET_LEN]), WebSocketConfig::default()).unwrap();
        reasons.push(connect_ws_expect_reason(&mut server, &mut c));
    }
    assert!(reasons.contains(&WsAdmissionReason::RateLimited), "expected RateLimited in {reasons:?}");
}

/// A client that is admitted, sends and closes within one server poll must keep its identity until
/// its last event was read; otherwise its room restriction would not apply to those messages.
#[test]
fn identity_outlives_a_peer_that_sends_and_closes_at_once() {
    let tickets = SharedTicketStore::new(4);
    let now_secs = current_unix_secs().unwrap();
    let config = AdmittedWebSocketConfig::new(vec![TEST_ORIGIN.into()]);
    let mut server = AdmittedWebSocketServer::bind(loop_addr(), config, tickets.clone(), None).unwrap();
    let issued = issue_browser_ticket_shared(&tickets, 7, 5, 30, now_secs).unwrap();

    let (mut stream, _) = raw_ws_upgrade(server.local_addr().unwrap(), Some(TEST_ORIGIN));
    assert!(finish_raw_upgrade(&mut server, &mut stream).contains("101"));
    send_ws_binary_frame(&mut stream, &issued.ticket.encode_eftk());
    send_ws_binary_frame(&mut stream, &[0, 1, 2, 3]);
    stream.write_all(&[0x88, 0x80, 0, 0, 0, 0]).unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let mut kinds = Vec::new();
    let peer = wait_until(Duration::from_secs(5), || {
        while let Some(event) = server.poll().unwrap() {
            let (kind, peer) = match event {
                TransportEvent::Connected(p) => ("connected", p),
                TransportEvent::Disconnected(p) => return Some(p),
                TransportEvent::Packet(p, ..) => ("packet", p),
            };
            assert_eq!(server.peer_identity(peer).and_then(|id| id.authorized_room), Some(5), "{kind}");
            kinds.push(kind);
        }
        None
    });
    assert_eq!(kinds, ["connected", "packet"]);
    assert_eq!(server.peer_identity(peer), None);
}

#[test]
fn mux_rooms_and_server_session_share_identity_and_block_wrong_room() {
    let key = ServerKey::generate().unwrap();
    let ledger = SharedAdmissionLedger::new(16);
    let tickets = SharedTicketStore::new(16);
    let now_secs = current_unix_secs().unwrap();
    let now = Duration::from_secs(now_secs);

    let renet_srv = RenetServerTransport::bind_with_admission(
        renet_server_cfg(&key),
        RenetAdmission { ledger: ledger.clone(), policy: AdmissionPolicy::default() },
    )
    .unwrap();
    let renet_addr = renet_srv.local_addr();

    let mut ws_cfg = AdmittedWebSocketConfig::new(vec![TEST_ORIGIN.into()]);
    ws_cfg.allow_missing_origin = true;
    let ws_srv = AdmittedWebSocketServer::bind(loop_addr(), ws_cfg, tickets.clone(), Some(ledger.clone())).unwrap();
    let ws_url = format!("ws://{}/", ws_srv.local_addr().unwrap());

    let mut mux = TransportMux::new();
    mux.add(Box::new(renet_srv));
    mux.add(Box::new(ws_srv));

    let seen_identities = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_identities);
    let mut rooms_cfg = RoomsConfig { require_admission: true, ..RoomsConfig::default() };
    rooms_cfg.session.game = "adm_game".into();
    let catalogue = SceneCatalogue::new().with("arena", |_| Ok(()));
    let mut server: RoomServer<DummyInput> = RoomServer::new(mux, rooms_cfg, catalogue, move |spec| {
        let mut engine = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).map_err(|e| e.to_string())?;
        engine.add_plugin(spec.plugin::<DummyInput>()).map_err(|e| e.to_string())?;
        let seen = Arc::clone(&seen_clone);
        engine
            .on_join::<DummyInput>(move |engine, peer| {
                let id = *engine.resources().get::<PeerIdentities>().unwrap().identity(peer).expect("identity must exist in on_join");
                seen.lock().unwrap().push(id);
                engine.world_mut().spawn(())
            })
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(engine)
    });
    let room_a = server.create_room("duel", "arena").unwrap();
    let room_b = server.create_room("duel", "arena").unwrap();

    // Native renet player admitted for room_a.
    let issuer = issuer_cfg(&key, renet_addr);
    let native_adm = Admission {
        connection_id: 11,
        admission_id: [0x11; ADMISSION_ID_LEN],
        account_id: 2001,
        room_id: room_a,
        expires_at: now_secs + 30,
    };
    let native_tok = issue_connect_token(&issuer, &native_adm, now).unwrap();
    let mut native_engine = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).unwrap();
    RoomClient::install::<DummyInput>(
        &mut native_engine,
        renet_client(native_tok.token),
        Config { game: "adm_game".into(), ..Config::default() },
        SceneCatalogue::new().with("arena", |_| Ok(())),
    )
    .unwrap();

    // Browser WS player admitted for room_a.
    let ws_ticket = issue_browser_ticket_shared(&tickets, 2002, room_a, 30, now_secs).unwrap();
    let mut ws_engine = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).unwrap();
    RoomClient::install::<DummyInput>(
        &mut ws_engine,
        AdmittedWebSocketClient::connect(&ws_url, ws_ticket.ticket, WebSocketConfig::default()).unwrap(),
        Config { game: "adm_game".into(), ..Config::default() },
        SceneCatalogue::new().with("arena", |_| Ok(())),
    )
    .unwrap();

    // Cross-transport replay of native_adm's admission_id over WebSocket is refused.
    let dup_ticket = TicketBytes::generate().unwrap();
    tickets.register(&dup_ticket, native_adm.claims(), now_secs).unwrap();
    let mut cross_replay = AdmittedWebSocketClient::connect(&ws_url, dup_ticket, WebSocketConfig::default()).unwrap();

    // Wait for both legitimate clients to connect to the room server first.
    wait_until(Duration::from_secs(5), || {
        server.update(DT);
        native_engine.run_frames(1, DT);
        ws_engine.run_frames(1, DT);
        (server.peer_count() == 2).then_some(())
    });

    // Now confirm cross-transport replay fails with ConcurrentUse.
    wait_until(Duration::from_secs(5), || {
        server.update(DT);
        while let Some(ev) = cross_replay.poll().unwrap() {
            if matches!(ev, TransportEvent::Disconnected(WS_SERVER)) {
                assert_eq!(cross_replay.rejection_reason(), Some(WsAdmissionReason::ConcurrentUse));
                return Some(());
            }
        }
        None
    });

    // Trying to join room_b or create a room is refused with Unauthorized.
    native_engine.resources_mut().get_mut::<RoomClient>().unwrap().join(JoinTarget::Id(room_b)).unwrap();
    ws_engine
        .resources_mut()
        .get_mut::<RoomClient>()
        .unwrap()
        .join(JoinTarget::Create { kind: "duel".into(), scene: "arena".into() })
        .unwrap();
    let mut native_refused = false;
    let mut ws_refused = false;
    wait_until(Duration::from_secs(5), || {
        server.update(DT);
        native_engine.run_frames(1, DT);
        ws_engine.run_frames(1, DT);
        for ev in native_engine.resources_mut().get_mut::<RoomClient>().unwrap().take_events() {
            if ev == RoomEvent::Refused(RoomReason::Unauthorized) {
                native_refused = true;
            }
        }
        for ev in ws_engine.resources_mut().get_mut::<RoomClient>().unwrap().take_events() {
            if ev == RoomEvent::Refused(RoomReason::Unauthorized) {
                ws_refused = true;
            }
        }
        (native_refused && ws_refused).then_some(())
    });

    // Joining the authorized room_a succeeds for both native and browser players, with identities visible in on_join.
    native_engine.resources_mut().get_mut::<RoomClient>().unwrap().join(JoinTarget::Id(room_a)).unwrap();
    ws_engine.resources_mut().get_mut::<RoomClient>().unwrap().join(JoinTarget::Id(room_a)).unwrap();
    wait_until(Duration::from_secs(5), || {
        server.update(DT);
        native_engine.run_frames(1, DT);
        ws_engine.run_frames(1, DT);
        (seen_identities.lock().unwrap().len() == 2).then_some(())
    });
    let ids = seen_identities.lock().unwrap().clone();
    assert!(ids.iter().any(|i| i.account_id == 2001 && i.authorized_room == Some(room_a)));
    assert!(ids.iter().any(|i| i.account_id == 2002 && i.authorized_room == Some(room_a)));

    // RoomServer with require_admission refuses unauthenticated peers.
    let net = SimNetwork::new(Conditions::default(), 1);
    let mut unauth_cfg = RoomsConfig { require_admission: true, ..RoomsConfig::default() };
    unauth_cfg.session.game = "adm_game".into();
    let mut strict_rooms: RoomServer<DummyInput> =
        RoomServer::new(net.server(), unauth_cfg, SceneCatalogue::new().with("arena", |_| Ok(())), |spec| {
            let mut engine = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).map_err(|e| e.to_string())?;
            engine.add_plugin(spec.plugin::<DummyInput>()).map_err(|e| e.to_string())?;
            Ok::<_, String>(engine)
        });
    let mut sim_client = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).unwrap();
    RoomClient::install::<DummyInput>(
        &mut sim_client,
        net.connect(),
        Config { game: "adm_game".into(), ..Config::default() },
        SceneCatalogue::new().with("arena", |_| Ok(())),
    )
    .unwrap();
    let mut saw_unauth = false;
    wait_until(Duration::from_secs(5), || {
        strict_rooms.update(DT);
        sim_client.run_frames(1, DT);
        for ev in sim_client.resources_mut().get_mut::<RoomClient>().unwrap().take_events() {
            if ev == RoomEvent::Refused(RoomReason::Unauthorized) {
                saw_unauth = true;
            }
        }
        saw_unauth.then_some(())
    });
    assert_eq!(strict_rooms.peer_count(), 0);
}

#[test]
fn secrets_never_appear_in_debug_or_urls() {
    let key = ServerKey::from_bytes([0xAB; 32]);
    let issuer = issuer_cfg(&key, "127.0.0.1:4000".parse().unwrap());
    let adm = Admission { connection_id: 1, admission_id: [0xCD; ADMISSION_ID_LEN], account_id: 1, room_id: 1, expires_at: 2_000_000_000 };
    let tok = issue_connect_token(&issuer, &adm, Duration::from_secs(2_000_000_000 - 10)).unwrap();
    let ticket = TicketBytes::from_bytes([0xEF; TICKET_LEN]);
    let store = SharedTicketStore::default();
    let hash = store.register(&ticket, adm.claims(), 2_000_000_000 - 10).unwrap();

    for dump in [format!("{key:?}"), format!("{issuer:?}"), format!("{tok:?}"), format!("{ticket:?}"), format!("{hash:?}")] {
        let lower = dump.to_ascii_lowercase();
        assert!(!lower.contains("ababab"), "key leaked: {dump}");
        assert!(!lower.contains("efefef"), "ticket leaked: {dump}");
    }

    let err = AdmittedWebSocketClient::connect("ws://127.0.0.1:9/?ticket=TOPSECRET123", ticket, WebSocketConfig::default()).unwrap_err();
    assert!(!err.to_string().contains("TOPSECRET123"), "URL secret leaked: {err}");
}
