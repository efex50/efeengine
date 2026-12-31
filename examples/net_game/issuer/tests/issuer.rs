//! Loopback HTTP integration tests for the `net_game` development issuer.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use efeengine_multiplayer::transport::admission::ws::{AdmittedWebSocketClient, AdmittedWebSocketConfig, AdmittedWebSocketServer};
use efeengine_multiplayer::transport::admission::{
    AdmissionPolicy, PeerAuthenticator, SharedAdmissionLedger, SharedTicketStore, TICKET_LEN, TicketBytes,
};
use efeengine_multiplayer::transport::renet::{
    ConnectTokenBytes, RenetAdmission, RenetClientConfig, RenetClientTransport, RenetLimits, RenetServerConfig, RenetServerTransport,
    SERVER as RENET_SERVER, ServerKey,
};
use efeengine_multiplayer::transport::websocket::{SERVER as WS_SERVER, WebSocketConfig};
use efeengine_multiplayer::{Transport, TransportEvent};
use net_game_issuer::{DevIssuer, DevIssuerConfig, MAX_BODY_BYTES};

fn http_request(addr: SocketAddr, raw: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    stream.write_all(raw.as_bytes()).unwrap();
    let mut buf = String::new();
    stream.read_to_string(&mut buf).unwrap();
    let (head, body) = buf.split_once("\r\n\r\n").unwrap_or((&buf, ""));
    let status = head.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse::<u16>().unwrap();
    (status, head.to_owned(), body.to_owned())
}

fn post_issue(addr: SocketAddr, origin: Option<&str>, content_type: &str, body: &str) -> (u16, String, String) {
    let origin_hdr = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
    let req = format!(
        "POST /issue HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{origin_hdr}Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    http_request(addr, &req)
}

#[test]
fn issuer_mints_working_renet_token_and_ws_ticket_and_enforces_http_guards() {
    let key = ServerKey::generate().unwrap();
    let ledger = SharedAdmissionLedger::new(16);
    let tickets = SharedTicketStore::new(16);

    let mut renet_srv = RenetServerTransport::bind_with_admission(
        RenetServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            public_addresses: Vec::new(),
            protocol_id: 0x4546_454E_4741_4D45,
            max_clients: 8,
            private_key: key.clone(),
            limits: RenetLimits::default(),
        },
        RenetAdmission { ledger: ledger.clone(), policy: AdmissionPolicy::for_room(7) },
    )
    .unwrap();

    let mut ws_cfg = AdmittedWebSocketConfig::new(vec!["https://game.example".into()]);
    ws_cfg.allow_missing_origin = true;
    ws_cfg.policy = AdmissionPolicy::for_room(7);
    let mut ws_srv = AdmittedWebSocketServer::bind("127.0.0.1:0".parse().unwrap(), ws_cfg, tickets.clone(), Some(ledger.clone())).unwrap();
    let ws_url = format!("ws://{}/", ws_srv.local_addr().unwrap());

    let mut issuer_cfg = DevIssuerConfig::loopback_default(key.clone(), renet_srv.local_addr(), vec!["https://game.example".into()]);
    issuer_cfg.bind = "127.0.0.1:0".parse().unwrap();
    issuer_cfg.ticket_store = tickets.clone();
    assert!(!format!("{issuer_cfg:?}").contains(&format!("{:02x}", key.as_bytes()[0]).repeat(4)));
    let issuer = DevIssuer::start(issuer_cfg).unwrap();
    let addr = issuer.local_addr();

    // Health endpoint reports dev placeholder mode.
    let (status, _, body) = http_request(addr, "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    assert_eq!(status, 200);
    assert!(body.contains("dev-placeholder-login"));

    // Preflight and origin enforcement.
    let (status, head, _) =
        http_request(addr, "OPTIONS /issue HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://game.example\r\nConnection: close\r\n\r\n");
    assert_eq!(status, 204);
    assert!(head.contains("Access-Control-Allow-Origin: https://game.example"));
    assert!(head.contains("Cache-Control: no-store"));

    let (status, _, _) =
        post_issue(addr, Some("https://evil.example"), "application/json", r#"{"account":"alice","room_id":7,"kind":"ws"}"#);
    assert_eq!(status, 403);

    // Reject query strings, bad content-type, unknown fields, and oversized bodies.
    let (status, _, body) = http_request(
        addr,
        "POST /issue?ticket=SECRETVALUE HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
    );
    assert_eq!(status, 400);
    assert!(!body.contains("SECRETVALUE"));

    let (status, _, _) = post_issue(addr, None, "text/plain", r#"{"account":"alice","room_id":7,"kind":"ws"}"#);
    assert_eq!(status, 415);

    let (status, _, _) = post_issue(addr, None, "application/json", r#"{"account":"alice","password":"pw","room_id":7,"kind":"ws"}"#);
    assert_eq!(status, 400);

    let big = "a".repeat(MAX_BODY_BYTES + 16);
    let (status, _, _) = post_issue(addr, None, "application/json", &big);
    assert_eq!(status, 413);

    // Issue and use a real renet connect token.
    let (status, head, body) =
        post_issue(addr, Some("https://game.example"), "application/json", r#"{"account":"alice","room_id":7,"kind":"renet"}"#);
    assert_eq!(status, 200);
    assert!(head.contains("Cache-Control: no-store"));
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    let expected_account = json["account_id"].as_u64().unwrap();
    let token_bytes = STANDARD.decode(json["token_b64"].as_str().unwrap()).unwrap();
    let mut renet_client = RenetClientTransport::connect(RenetClientConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        token: ConnectTokenBytes::from_bytes(token_bytes).unwrap(),
        limits: RenetLimits::default(),
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut renet_peer = None;
    let mut renet_ok = false;
    while Instant::now() < deadline && !(renet_ok && renet_peer.is_some()) {
        while let Some(ev) = renet_srv.poll().unwrap() {
            if let TransportEvent::Connected(p) = ev {
                renet_peer = Some(p);
            }
        }
        while let Some(ev) = renet_client.poll().unwrap() {
            if matches!(ev, TransportEvent::Connected(RENET_SERVER)) {
                renet_ok = true;
            }
        }
        let _ = renet_srv.flush();
        let _ = renet_client.flush();
        std::thread::sleep(Duration::from_millis(2));
    }
    let id = renet_srv.identity(renet_peer.expect("renet peer connected")).unwrap();
    assert_eq!(id.account_id, expected_account);
    assert_eq!(id.authorized_room, Some(7));

    // Issue and use a real WebSocket ticket.
    let (status, _, body) =
        post_issue(addr, Some("https://game.example"), "application/json", r#"{"account":"bob","room_id":7,"kind":"ws"}"#);
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    let expected_ws_account = json["account_id"].as_u64().unwrap();
    let raw_ticket: [u8; TICKET_LEN] = STANDARD.decode(json["ticket_b64"].as_str().unwrap()).unwrap().try_into().unwrap();
    let mut ws_client = AdmittedWebSocketClient::connect(&ws_url, TicketBytes::from_bytes(raw_ticket), WebSocketConfig::default()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ws_peer = None;
    let mut ws_ok = false;
    while Instant::now() < deadline && !(ws_ok && ws_peer.is_some()) {
        while let Some(ev) = ws_srv.poll().unwrap() {
            if let TransportEvent::Connected(p) = ev {
                ws_peer = Some(p);
            }
        }
        while let Some(ev) = ws_client.poll().unwrap() {
            if matches!(ev, TransportEvent::Connected(WS_SERVER)) {
                ws_ok = true;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let ws_id = ws_srv.identity(ws_peer.expect("ws peer connected")).unwrap();
    assert_eq!(ws_id.account_id, expected_ws_account);
    assert_eq!(ws_id.authorized_room, Some(7));
}

#[test]
fn issuer_refuses_non_loopback_bind_by_default() {
    let key = ServerKey::generate().unwrap();
    let mut cfg = DevIssuerConfig::loopback_default(key, "127.0.0.1:4000".parse().unwrap(), vec!["https://game.example".into()]);
    cfg.bind = "0.0.0.0:8788".parse().unwrap();
    assert!(DevIssuer::start(cfg).is_err());
}
