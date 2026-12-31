//! Real-process integration tests for `net_game` public mode: encrypted UDP (`renet`) and
//! admitted WebSocket (`admitted-ws`) sharing one `TransportMux`, admission ledger and ticket
//! store via the embedded development issuer.

#![allow(clippy::disallowed_methods, clippy::disallowed_types)] // integration test runs real processes, sockets and timers
#![cfg(all(feature = "client", feature = "server", not(target_family = "wasm")))]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use efeengine_core::engine::Engine;
use efeengine_core::prelude::EngineConfig;
use efeengine_multiplayer::transport::admission::ws::AdmittedWebSocketClient;
use efeengine_multiplayer::transport::admission::{TICKET_LEN, TicketBytes, WsAdmissionReason, decode_efar};
use efeengine_multiplayer::transport::renet::{
    LocalTokenConfig, RenetClientConfig, RenetClientTransport, RenetLimits, SERVER as RENET_SERVER, ServerKey, local_connect_token,
};
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::transport::websocket::{SERVER as WS_SERVER, WebSocketConfig};
use efeengine_multiplayer::{ClientSession, ClientStatus, Config, MultiplayerPlugin, Transport, TransportEvent};
use efeengine_platform::Bytes;
use efeengine_platform::net::{self, WsConfig};
use net_game::Player;
use net_game_issuer::DEFAULT_PROTOCOL_ID;

const SERVER: &str = env!("CARGO_BIN_EXE_net_game_server");
const CLIENT: &str = env!("CARGO_BIN_EXE_net_game_client");
const DEADLINE: Duration = Duration::from_secs(60);

struct Process {
    child: Child,
    lines: Receiver<String>,
    stderr: Arc<Mutex<String>>,
}

impl Process {
    fn start(program: &str, args: &[&str], env_vars: &[(&str, &str)]) -> Self {
        let mut cmd = Command::new(program);
        cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
        for &(k, v) in env_vars {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("start process");
        let stdout = child.stdout.take().expect("stdout");
        let stderr_pipe = child.stderr.take().expect("stderr");
        let (send, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = Arc::new(Mutex::new(String::new()));
        let stderr_sink = Arc::clone(&stderr);
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = BufReader::new(stderr_pipe).read_to_string(&mut text);
            *stderr_sink.lock().unwrap() = text;
        });
        Self { child, lines, stderr }
    }

    fn line_starting(&mut self, prefix: &str) -> String {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).unwrap_or_else(|e| panic!("no line {prefix:?}: {e}; stderr={}", self.stderr_text()));
            if line.starts_with(prefix) {
                return line;
            }
        }
    }

    fn stderr_text(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }

    fn finish(mut self) -> (bool, Vec<String>, String) {
        let deadline = Instant::now() + DEADLINE;
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                break status;
            }
            assert!(Instant::now() < deadline, "a process hung");
            std::thread::sleep(Duration::from_millis(20));
        };
        std::thread::sleep(Duration::from_millis(30));
        let stderr = self.stderr_text();
        (status.success(), self.lines.iter().collect(), stderr)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn hex_key(key: &ServerKey) -> String {
    key.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

fn start_public_server(extra: &[&str], key_hex: &str) -> (Process, String, String, String) {
    let mut args = vec![
        "--public",
        "--renet-listen",
        "127.0.0.1:0",
        "--ws-listen",
        "127.0.0.1:0",
        "--issuer-listen",
        "127.0.0.1:0",
        "--key-env",
        "NET_GAME_TEST_KEY",
        "--origin",
        "http://localhost:8080",
        "--allow-missing-origin",
        "--room-id",
        "1",
        "--seconds",
        "90",
    ];
    args.extend_from_slice(extra);
    let mut srv = Process::start(SERVER, &args, &[("NET_GAME_TEST_KEY", key_hex)]);
    let renet_line = srv.line_starting("listening ");
    let ws_line = srv.line_starting("listening ");
    let issuer_line = srv.line_starting("listening ");
    let parse = |line: &str, expected: &str| {
        let mut parts = line.split_whitespace().skip(1);
        let addr = parts.next().expect("addr").to_owned();
        assert_eq!(parts.next(), Some(expected), "{line}");
        addr
    };
    let renet = parse(&renet_line, "renet");
    let ws = parse(&ws_line, "admitted-ws");
    let issuer = parse(&issuer_line, "issuer");
    (srv, renet, ws, issuer)
}

fn field<'a>(line: &'a str, key: &str) -> &'a str {
    line.split_whitespace().find_map(|w| w.strip_prefix(key)?.strip_prefix('=')).unwrap_or_else(|| panic!("no {key} in {line:?}"))
}

fn players(output: &[String]) -> std::collections::BTreeMap<String, (u32, u32)> {
    output
        .iter()
        .filter(|l| l.starts_with("player "))
        .map(|l| (field(l, "name").to_string(), (field(l, "score").parse().unwrap(), field(l, "walked").parse().unwrap())))
        .collect()
}

fn fetch_ws_ticket(issuer_addr: &str, account: &str, room_id: u64) -> TicketBytes {
    let body = format!(r#"{{"account":"{account}","room_id":{room_id},"kind":"ws"}}"#);
    let req = format!(
        "POST /issue HTTP/1.1\r\nHost: {issuer_addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(issuer_addr).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).unwrap();
    let (head, json_body) = resp.split_once("\r\n\r\n").expect("http response");
    assert!(head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200"), "{head}");
    let value: serde_json::Value = serde_json::from_str(json_body).unwrap();
    let b64 = value["ticket_b64"].as_str().unwrap();
    let raw: [u8; TICKET_LEN] = STANDARD.decode(b64).unwrap().try_into().unwrap();
    TicketBytes::from_bytes(raw)
}

fn drive_ws(client: &mut AdmittedWebSocketClient, timeout: Duration) -> Result<(), WsAdmissionReason> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        while let Some(ev) = client.poll().unwrap() {
            match ev {
                TransportEvent::Connected(p) if p == WS_SERVER => return Ok(()),
                TransportEvent::Disconnected(p) if p == WS_SERVER => {
                    return Err(client.rejection_reason().expect("expected EFAR rejection reason"));
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("ws admission timed out");
}

#[test]
fn desktop_renet_and_ws_clients_play_in_same_room_and_key_is_never_logged() {
    let key = ServerKey::generate().unwrap();
    let key_hex = hex_key(&key);
    let (mut server, _renet_addr, ws_addr, issuer_addr) = start_public_server(&["--coins", "14"], &key_hex);
    let issuer_url = format!("http://{issuer_addr}");
    let ws_url = format!("ws://{ws_addr}/");

    let desktop = Process::start(
        CLIENT,
        &[
            "--headless",
            "--transport",
            "renet",
            "--issuer",
            &issuer_url,
            "--room-id",
            "1",
            "--name",
            "desktop",
            "--bot",
            "--until-coins",
            "14",
            "--seconds",
            "45",
        ],
        &[],
    );
    let ws_client = Process::start(
        CLIENT,
        &[
            "--headless",
            "--transport",
            "admitted-ws",
            "--connect",
            &ws_url,
            "--issuer",
            &issuer_url,
            "--room-id",
            "1",
            "--name",
            "browser",
            "--bot",
            "--until-coins",
            "14",
            "--seconds",
            "45",
        ],
        &[],
    );

    let (ok_d, out_d, err_d) = desktop.finish();
    let (ok_w, out_w, err_w) = ws_client.finish();
    assert!(ok_d, "desktop failed: out={out_d:?} err={err_d}");
    assert!(ok_w, "ws client failed: out={out_w:?} err={err_w}");

    let view_d = players(&out_d);
    let view_w = players(&out_w);
    let names = ["browser", "desktop"];
    for view in [&view_d, &view_w] {
        assert_eq!(view.keys().map(String::as_str).collect::<Vec<_>>(), names);
        for (name, &(score, walked)) in view {
            assert!(score > 0, "{name} collected nothing: {view:?}");
            assert!(walked > 50, "{name} did not move: {view:?}");
        }
        assert_eq!(view.values().map(|p| p.0).sum::<u32>(), 14);
    }
    let scores_d: Vec<_> = view_d.iter().map(|(n, p)| (n.clone(), p.0)).collect();
    let scores_w: Vec<_> = view_w.iter().map(|(n, p)| (n.clone(), p.0)).collect();
    assert_eq!(scores_d, scores_w);

    let mut counted: std::collections::BTreeMap<String, u32> = names.iter().map(|n| ((*n).to_string(), 0)).collect();
    let mut server_out = Vec::new();
    for _ in 0..14 {
        let line = server.line_starting("coin ");
        counted.insert(field(&line, "name").to_string(), field(&line, "score").parse().unwrap());
        server_out.push(line);
    }
    assert_eq!(counted.into_iter().collect::<Vec<_>>(), scores_d);

    let server_stderr = server.stderr_text();
    assert!(!server_stderr.contains(&key_hex), "server stderr leaked key");
    assert!(!server_out.join("\n").contains(&key_hex), "server stdout leaked key");
    assert!(!err_d.contains(&key_hex) && !err_w.contains(&key_hex), "client leaked key");
}

#[test]
fn wrong_used_room_origin_malformed_and_bad_renet_clients_are_refused_and_server_continues() {
    let key = ServerKey::generate().unwrap();
    let key_hex = hex_key(&key);
    let (_server, renet_addr, ws_addr, issuer_addr) = start_public_server(&[], &key_hex);
    let ws_url = format!("ws://{ws_addr}/");
    let issuer_url = format!("http://{issuer_addr}");

    // 1. Unknown / wrong ticket.
    let mut wrong = AdmittedWebSocketClient::connect(&ws_url, TicketBytes::generate().unwrap(), WebSocketConfig::default()).unwrap();
    assert_eq!(drive_ws(&mut wrong, Duration::from_secs(5)), Err(WsAdmissionReason::InvalidTicket));

    // 2. Wrong room ticket.
    let wrong_room_ticket = fetch_ws_ticket(&issuer_addr, "wrongroom", 99);
    let mut wrong_room = AdmittedWebSocketClient::connect(&ws_url, wrong_room_ticket, WebSocketConfig::default()).unwrap();
    assert_eq!(drive_ws(&mut wrong_room, Duration::from_secs(5)), Err(WsAdmissionReason::WrongRoom));

    // 3. Concurrent reuse and post-disconnect replay of one ticket.
    let once = fetch_ws_ticket(&issuer_addr, "replayer", 1);
    let mut first = AdmittedWebSocketClient::connect(&ws_url, once.clone(), WebSocketConfig::default()).unwrap();
    assert_eq!(drive_ws(&mut first, Duration::from_secs(5)), Ok(()));
    let mut concurrent = AdmittedWebSocketClient::connect(&ws_url, once.clone(), WebSocketConfig::default()).unwrap();
    assert_eq!(drive_ws(&mut concurrent, Duration::from_secs(5)), Err(WsAdmissionReason::ConcurrentUse));
    drop(first);
    std::thread::sleep(Duration::from_millis(150));
    let mut replay = AdmittedWebSocketClient::connect(&ws_url, once, WebSocketConfig::default()).unwrap();
    assert_eq!(drive_ws(&mut replay, Duration::from_secs(5)), Err(WsAdmissionReason::Replayed));

    // 4. Disallowed Origin rejected at HTTP upgrade.
    let mut tcp = TcpStream::connect(&ws_addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let upgrade = format!(
        "GET / HTTP/1.1\r\nHost: {ws_addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nOrigin: https://evil.example\r\n\r\n"
    );
    tcp.write_all(upgrade.as_bytes()).unwrap();
    let mut status_buf = [0u8; 64];
    let n = tcp.read(&mut status_buf).unwrap();
    let head = String::from_utf8_lossy(&status_buf[..n]);
    assert!(head.contains("403"), "expected HTTP 403 for bad Origin, got: {head}");

    // 5. Malformed EFTK frame rejected with EFAR(Malformed).
    let raw_req = net::ws_connect_with(
        &ws_url,
        WsConfig {
            max_message: 1024,
            max_buffered: 4096,
            timeout: Duration::from_secs(3),
            allowed_origins: None,
            allow_missing_origin: true,
            binary_only: true,
            extra_root_certs: Vec::new(),
        },
    )
    .unwrap();
    let mut raw_ws = raw_req.wait().unwrap();
    raw_ws.send(Bytes::from(b"NOT-EFTK".to_vec())).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let reply = loop {
        match raw_ws.recv() {
            Ok(bytes) => break bytes,
            Err(e) if e.kind == efeengine_platform::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "no EFAR reply for malformed frame");
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("unexpected recv error: {e}"),
        }
    };
    assert_eq!(decode_efar(&reply), Ok(WsAdmissionReason::Malformed));

    // 6. Wrong-key renet connect token is rejected.
    let bad_key = ServerKey::generate().unwrap();
    let bad_token = local_connect_token(
        &bad_key,
        LocalTokenConfig {
            protocol_id: DEFAULT_PROTOCOL_ID,
            client_id: 99,
            expire_seconds: 15,
            timeout_seconds: 2,
            server_addresses: vec![renet_addr.parse().unwrap()],
            user_data: None,
            current_time: None,
        },
    )
    .unwrap();
    let mut bad_renet = RenetClientTransport::connect(RenetClientConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        token: bad_token,
        limits: RenetLimits::default(),
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut connected = false;
    let mut disconnected = false;
    while Instant::now() < deadline && !disconnected {
        while let Some(ev) = bad_renet.poll().unwrap() {
            match ev {
                TransportEvent::Connected(p) if p == RENET_SERVER => connected = true,
                TransportEvent::Disconnected(p) if p == RENET_SERVER => disconnected = true,
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!connected && disconnected, "wrong-key renet token should be refused");

    // 7. Client CLI prints readable error when issuer is unreachable.
    let (ok_bad, out_bad, _) = Process::start(
        CLIENT,
        &[
            "--headless",
            "--transport",
            "admitted-ws",
            "--connect",
            &ws_url,
            "--issuer",
            "http://127.0.0.1:1",
            "--room-id",
            "1",
            "--seconds",
            "5",
        ],
        &[],
    )
    .finish();
    assert!(!ok_bad, "{out_bad:?}");
    assert!(out_bad.iter().any(|l| l.starts_with("error: Cannot reach ticket server")), "{out_bad:?}");

    // 8. Server continues serving legitimate desktop + WS clients after all bad clients.
    let mut good_d = Process::start(
        CLIENT,
        &["--headless", "--transport", "renet", "--issuer", &issuer_url, "--room-id", "1", "--name", "goodd", "--seconds", "2"],
        &[],
    );
    let mut good_w = Process::start(
        CLIENT,
        &[
            "--headless",
            "--transport",
            "admitted-ws",
            "--connect",
            &ws_url,
            "--issuer",
            &issuer_url,
            "--room-id",
            "1",
            "--name",
            "goodw",
            "--seconds",
            "2",
        ],
        &[],
    );
    good_d.line_starting("playing ");
    good_w.line_starting("playing ");
    assert!(good_d.finish().0);
    assert!(good_w.finish().0);
}

#[test]
fn expired_ticket_is_refused_and_fresh_ticket_works() {
    let key = ServerKey::generate().unwrap();
    let key_hex = hex_key(&key);
    // Use 2 s TTL because `expires_at` uses whole floored Unix seconds (a 1 s TTL can expire in < 10 ms across a boundary).
    let (_server, _renet_addr, ws_addr, issuer_addr) = start_public_server(&["--token-ttl", "2"], &key_hex);
    let ws_url = format!("ws://{ws_addr}/");

    let expired = fetch_ws_ticket(&issuer_addr, "late", 1);
    std::thread::sleep(Duration::from_millis(3100));
    let mut ws_expired = AdmittedWebSocketClient::connect(&ws_url, expired, WebSocketConfig::default()).unwrap();
    let err = drive_ws(&mut ws_expired, Duration::from_secs(5)).unwrap_err();
    // `TicketStore::prune` drops expired entries before lookup, so refusal is `InvalidTicket` or `Expired`.
    assert!(matches!(err, WsAdmissionReason::InvalidTicket | WsAdmissionReason::Expired), "unexpected reason: {err:?}");

    let fresh = fetch_ws_ticket(&issuer_addr, "ontime", 1);
    let mut ws_fresh = AdmittedWebSocketClient::connect(&ws_url, fresh, WebSocketConfig::default()).unwrap();
    assert_eq!(drive_ws(&mut ws_fresh, Duration::from_secs(5)), Ok(()));
}

#[test]
fn public_cli_validates_config_refuses_key_arg_and_supports_key_file() {
    let key = ServerKey::generate().unwrap();
    let key_hex = hex_key(&key);

    let (ok, _, err) = Process::start(SERVER, &["--public", "--origin", "http://localhost:8080"], &[]).finish();
    assert!(!ok && err.contains("--key-env"), "{err}");

    let (ok, _, err) = Process::start(SERVER, &["--public", "--key", &key_hex], &[]).finish();
    assert!(!ok && !err.contains(&key_hex) && err.contains("--key-env"), "{err}");

    let (ok, _, err) = Process::start(
        SERVER,
        &["--public", "--key-env", "NET_GAME_TEST_KEY", "--renet-listen", "0.0.0.0:0", "--origin", "http://localhost:8080"],
        &[("NET_GAME_TEST_KEY", &key_hex)],
    )
    .finish();
    assert!(!ok && err.contains("--public-udp-addr"), "{err}");

    let (ok, _, err) = Process::start(
        SERVER,
        &["--public", "--key-env", "NET_GAME_TEST_KEY", "--issuer-listen", "0.0.0.0:0", "--origin", "http://localhost:8080"],
        &[("NET_GAME_TEST_KEY", &key_hex)],
    )
    .finish();
    assert!(!ok && err.contains("--issuer-allow-non-loopback"), "{err}");

    let key_path = std::env::temp_dir().join(format!("net_game_pub_{}.key", std::process::id()));
    std::fs::write(&key_path, format!("{key_hex}\n")).unwrap();
    let key_path_str = key_path.to_str().unwrap();
    let (ok, out, err) = Process::start(
        SERVER,
        &[
            "--public",
            "--key-file",
            key_path_str,
            "--renet-listen",
            "127.0.0.1:0",
            "--ws-listen",
            "127.0.0.1:0",
            "--issuer-listen",
            "127.0.0.1:0",
            "--allow-missing-origin",
            "--seconds",
            "0.2",
        ],
        &[],
    )
    .finish();
    let _ = std::fs::remove_file(&key_path);
    assert!(ok, "out={out:?} err={err}");
    assert!(out.iter().any(|l| l.ends_with(" renet")));
    assert!(out.iter().any(|l| l.ends_with(" admitted-ws")));
    assert!(out.iter().any(|l| l.ends_with(" issuer")));
    assert!(!out.join("\n").contains(&key_hex) && !err.contains(&key_hex), "key leaked");
}

#[test]
fn require_admission_rejects_unauthenticated_transport_peer() {
    let net = SimNetwork::new(Conditions::default(), 7);
    let mut server = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).unwrap();
    let options = net_game::server::Options { listen: Vec::new(), max_players: 4, coins: 0, seed: 1, seconds: 0.0 };
    net_game::server::setup_public_with(&mut server, net.server(), &options, 1).unwrap();

    let mut client = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).unwrap();
    client
        .add_plugin(MultiplayerPlugin::<net_game::Input>::client(
            net.connect(),
            Config { game: "net_game".into(), scene: "arena".into(), ..Config::default() },
        ))
        .unwrap();
    net_game::register(&mut client).unwrap();

    let mut disconnected = false;
    for _ in 0..120 {
        server.run_frames(1, 1.0 / 60.0);
        client.run_frames(1, 1.0 / 60.0);
        if server.world().query::<&Player>().iter().count() > 0 {
            panic!("unauthenticated peer must never receive a Player avatar");
        }
        if let Some(s) = client.resources().get::<ClientSession<net_game::Input>>()
            && matches!(s.status(), ClientStatus::Disconnected(_) | ClientStatus::Rejected(_))
        {
            disconnected = true;
            break;
        }
    }
    assert!(disconnected, "unauthenticated peer should be disconnected by require_admission");
}
