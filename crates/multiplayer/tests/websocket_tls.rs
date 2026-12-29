//! End-to-end `wss://` tests for `WebSocketClient` against a local TLS WebSocket server.
#![cfg(all(feature = "websocket", feature = "client", feature = "server"))]

use std::io::{self, Read};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use efeengine_multiplayer::transport::websocket::{SERVER, WebSocketClient, WebSocketConfig};
use efeengine_multiplayer::{Channel, Transport, TransportError, TransportEvent};
use rcgen::{BasicConstraints, Certificate, CertificateParams, IsCa, KeyPair};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tungstenite::Message;
use tungstenite::handshake::server::{ErrorResponse, Request as HttpRequest, Response};
use tungstenite::protocol::WebSocketConfig as TungsteniteConfig;

struct TestCa {
    cert: Certificate,
    key: KeyPair,
}

impl TestCa {
    fn new() -> Self {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        Self { cert, key }
    }

    fn pem(&self) -> Vec<u8> {
        self.cert.pem().into_bytes()
    }

    fn der(&self) -> Vec<u8> {
        self.cert.der().to_vec()
    }

    fn server_config(&self, names: Vec<String>) -> Arc<ServerConfig> {
        let params = CertificateParams::new(names).unwrap();
        let key = KeyPair::generate().unwrap();
        let leaf = params.signed_by(&key, &self.cert, &self.key).unwrap();
        let certs = vec![CertificateDer::from(leaf.der().to_vec())];
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        Arc::new(
            ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(certs, key_der)
                .unwrap(),
        )
    }
}

struct ServerReport {
    sni: Option<String>,
    request_uri: String,
    saw_close_frame: bool,
    clean_tls_eof: bool,
}

type TlsWs = tungstenite::WebSocket<StreamOwned<ServerConnection, TcpStream>>;

fn spawn_server(
    bind: SocketAddr,
    tls_config: Arc<ServerConfig>,
    handler: impl FnOnce(&mut TlsWs, &mut ServerReport) + Send + 'static,
) -> (SocketAddr, thread::JoinHandle<Option<ServerReport>>) {
    let listener = TcpListener::bind(bind).unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (tcp, _) = listener.accept().ok()?;
        tcp.set_nodelay(true).ok()?;
        tcp.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
        tcp.set_write_timeout(Some(Duration::from_secs(10))).ok()?;
        let conn = ServerConnection::new(tls_config).ok()?;
        let mut tls = StreamOwned::new(conn, tcp);
        while tls.conn.is_handshaking() {
            if tls.conn.complete_io(&mut tls.sock).is_err() {
                return None;
            }
        }
        let sni = tls.conn.server_name().map(str::to_owned);
        let mut request_uri = String::new();
        let ws_cfg = TungsteniteConfig::default().max_message_size(Some(4 << 20)).max_frame_size(Some(4 << 20));
        let mut ws = tungstenite::accept_hdr_with_config(
            tls,
            |req: &HttpRequest, resp: Response| -> Result<Response, ErrorResponse> {
                request_uri = req.uri().to_string();
                Ok(resp)
            },
            Some(ws_cfg),
        )
        .ok()?;
        let mut report = ServerReport { sni, request_uri, saw_close_frame: false, clean_tls_eof: false };
        handler(&mut ws, &mut report);
        Some(report)
    });
    (addr, handle)
}

fn echo_until_close(ws: &mut TlsWs, report: &mut ServerReport) {
    loop {
        match ws.read() {
            Ok(Message::Binary(data)) => ws.send(Message::Binary(data)).unwrap(),
            Ok(Message::Close(_)) => {
                report.saw_close_frame = true;
                let mut buf = [0u8; 64];
                loop {
                    match ws.get_mut().read(&mut buf) {
                        Ok(0) => {
                            report.clean_tls_eof = true;
                            break;
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(_) => break,
                    }
                }
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
}

#[track_caller]
fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = f() {
            return value;
        }
        assert!(Instant::now() < end, "timed out");
        thread::sleep(Duration::from_millis(1));
    }
}

fn next(transport: &mut dyn Transport) -> TransportEvent {
    until(|| transport.poll().unwrap())
}

fn localhost_bind_addr() -> SocketAddr {
    let ip = ("localhost", 0).to_socket_addrs().unwrap().next().unwrap().ip();
    SocketAddr::new(ip, 0)
}

#[test]
fn wss_packets_travel_both_ways_and_close_cleanly() {
    let ca = TestCa::new();
    let (addr, server) = spawn_server(localhost_bind_addr(), ca.server_config(vec!["localhost".into()]), echo_until_close);
    let url = format!("wss://localhost:{}/net_game/ws?room=7", addr.port());
    let config = WebSocketConfig { extra_root_certs: vec![ca.pem()], ..Default::default() };
    let mut client = WebSocketClient::connect_with(&url, config).unwrap();
    assert!(matches!(next(&mut client), TransportEvent::Connected(SERVER)));
    // Non-blocking poll returns None when nothing has arrived.
    assert!(client.poll().unwrap().is_none());

    let large = vec![0x3c; client.max_packet_len()];
    for (channel, data) in [(Channel::Control, vec![1, 2, 3]), (Channel::State, large), (Channel::Input, vec![])] {
        client.send(SERVER, channel, data.clone().into()).unwrap();
        match next(&mut client) {
            TransportEvent::Packet(SERVER, got_channel, got_data) => {
                assert_eq!(got_channel, channel);
                assert_eq!(&*got_data, data.as_slice());
            }
            other => panic!("expected echoed packet, got {other:?}"),
        }
    }

    client.disconnect(SERVER).unwrap();
    assert_eq!(client.send(SERVER, Channel::Control, Arc::from([0])), Err(TransportError::NotConnected));
    let report = server.join().unwrap().unwrap();
    assert_eq!(report.sni.as_deref(), Some("localhost"));
    assert_eq!(report.request_uri, "/net_game/ws?room=7");
    assert!(report.saw_close_frame);
    assert!(report.clean_tls_eof);
}

#[test]
fn wss_refuses_untrusted_certificate() {
    let ca = TestCa::new();
    let (addr, server) = spawn_server(localhost_bind_addr(), ca.server_config(vec!["localhost".into()]), |_, _| {});
    let url = format!("wss://localhost:{}/", addr.port());
    let mut client = WebSocketClient::connect(&url).unwrap();
    assert!(matches!(next(&mut client), TransportEvent::Disconnected(SERVER)));
    let _ = server.join();
}

#[test]
fn wss_refuses_wrong_hostname() {
    let ca = TestCa::new();
    let (addr, server) = spawn_server(localhost_bind_addr(), ca.server_config(vec!["other.example".into()]), |_, _| {});
    let url = format!("wss://localhost:{}/", addr.port());
    let config = WebSocketConfig { extra_root_certs: vec![ca.der()], ..Default::default() };
    let mut client = WebSocketClient::connect_with(&url, config).unwrap();
    assert!(matches!(next(&mut client), TransportEvent::Disconnected(SERVER)));
    let _ = server.join();
}

#[test]
fn wss_ipv6_path_and_query() {
    let ca = TestCa::new();
    let bind = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0);
    let (addr, server) = spawn_server(bind, ca.server_config(vec!["::1".into()]), echo_until_close);
    let url = format!("wss://[::1]:{}/ws/match?id=99&mode=coop", addr.port());
    let config = WebSocketConfig { extra_root_certs: vec![ca.der()], ..Default::default() };
    let mut client = WebSocketClient::connect_with(&url, config).unwrap();
    assert!(matches!(next(&mut client), TransportEvent::Connected(SERVER)));
    client.send(SERVER, Channel::Input, Arc::from(*b"move")).unwrap();
    match next(&mut client) {
        TransportEvent::Packet(SERVER, Channel::Input, data) => assert_eq!(&*data, b"move"),
        other => panic!("expected packet, got {other:?}"),
    }
    client.disconnect(SERVER).unwrap();
    let report = server.join().unwrap().unwrap();
    assert_eq!(report.request_uri, "/ws/match?id=99&mode=coop");
    assert!(report.saw_close_frame);
    assert!(report.clean_tls_eof);
}

#[test]
fn wss_connect_is_nonblocking_and_times_out_during_tls_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_server = Arc::clone(&stop);
    let server = thread::spawn(move || {
        if let Ok((_sock, _)) = listener.accept() {
            let end = Instant::now() + Duration::from_secs(3);
            while !stop_server.load(Ordering::Relaxed) && Instant::now() < end {
                thread::sleep(Duration::from_millis(10));
            }
        }
    });
    let url = format!("wss://127.0.0.1:{}/", addr.port());
    let config = WebSocketConfig { handshake_timeout: Duration::from_millis(250), ..Default::default() };
    let started = Instant::now();
    let mut client = WebSocketClient::connect_with(&url, config).unwrap();
    assert!(started.elapsed() < Duration::from_millis(100), "connect_with must not block");
    assert!(client.poll().unwrap().is_none(), "initial poll must be non-blocking");
    assert!(matches!(next(&mut client), TransportEvent::Disconnected(SERVER)));
    let elapsed = started.elapsed();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert!(elapsed < Duration::from_secs(2), "timeout took {elapsed:?}");
}

#[test]
fn wss_reads_burst_in_one_poll_run() {
    let ca = TestCa::new();
    let (addr, server) = spawn_server("127.0.0.1:0".parse().unwrap(), ca.server_config(vec!["127.0.0.1".into()]), |ws, _| {
        // Wait for the client's go signal so the burst does not race with draining `Connected`.
        let _ = ws.read().unwrap();
        for i in 0..600u16 {
            let mut frame = vec![1u8]; // Channel::State
            frame.extend_from_slice(&i.to_le_bytes());
            ws.send(Message::Binary(frame.into())).unwrap();
        }
        // Keep the socket open until the client finishes reading and disconnects.
        while let Ok(msg) = ws.read() {
            if matches!(msg, Message::Close(_)) {
                break;
            }
        }
    });
    let url = format!("wss://127.0.0.1:{}/", addr.port());
    let config = WebSocketConfig { extra_root_certs: vec![ca.der()], ..Default::default() };
    let mut client = WebSocketClient::connect_with(&url, config).unwrap();
    assert!(matches!(next(&mut client), TransportEvent::Connected(SERVER)));
    // End the poll run `next` left open before triggering the burst.
    while client.poll().unwrap().is_some() {}
    client.send(SERVER, Channel::Control, Arc::from([1])).unwrap();
    thread::sleep(Duration::from_millis(200));
    let got = std::iter::from_fn(|| client.poll().unwrap()).count();
    assert_eq!(got, 600);
    client.disconnect(SERVER).unwrap();
    let _ = server.join();
}

#[test]
fn wss_rejects_unsupported_scheme() {
    let err = WebSocketClient::connect("https://example.com/").err().unwrap();
    assert!(err.to_string().to_lowercase().contains("scheme"), "{err}");
}
