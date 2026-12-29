use std::{
    io::{self, Read},
    net::{IpAddr, Ipv6Addr, SocketAddr, TcpListener, ToSocketAddrs},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use rcgen::{BasicConstraints, Certificate, CertificateParams, IsCa, KeyPair};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tungstenite::{
    Message,
    handshake::server::{ErrorResponse, Request as HttpRequest, Response},
    protocol::WebSocketConfig,
};

use super::*;
use crate::net::ws_connect_with;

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

    fn der(&self) -> Vec<u8> {
        self.cert.der().to_vec()
    }

    fn pem(&self) -> Vec<u8> {
        self.cert.pem().into_bytes()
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

struct ServerInfo {
    sni: Option<String>,
    request_uri: String,
    saw_close_frame: bool,
    clean_tls_eof: bool,
}

fn spawn_tls_server(
    bind: SocketAddr,
    tls_config: Arc<ServerConfig>,
    handler: impl FnOnce(&mut tungstenite::WebSocket<StreamOwned<ServerConnection, TcpStream>>, &mut ServerInfo) + Send + 'static,
) -> (SocketAddr, thread::JoinHandle<Option<ServerInfo>>) {
    let listener = TcpListener::bind(bind).unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (tcp, _) = listener.accept().ok()?;
        tcp.set_nodelay(true).ok()?;
        tcp.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
        tcp.set_write_timeout(Some(Duration::from_secs(10))).ok()?;
        let conn = ServerConnection::new(tls_config).ok()?;
        let mut tls = StreamOwned::new(conn, tcp);
        // Complete the TLS handshake so we can inspect SNI before WebSocket upgrade.
        while tls.conn.is_handshaking() {
            if tls.conn.complete_io(&mut tls.sock).is_err() {
                return None;
            }
        }
        let sni = tls.conn.server_name().map(str::to_owned);
        let mut request_uri = String::new();
        let ws_config = WebSocketConfig::default().max_message_size(Some(16 << 20)).max_frame_size(Some(16 << 20));
        let mut ws = tungstenite::accept_hdr_with_config(
            tls,
            |req: &HttpRequest, resp: Response| -> std::result::Result<Response, ErrorResponse> {
                request_uri = req.uri().to_string();
                Ok(resp)
            },
            Some(ws_config),
        )
        .ok()?;
        let mut info = ServerInfo { sni, request_uri, saw_close_frame: false, clean_tls_eof: false };
        handler(&mut ws, &mut info);
        Some(info)
    });
    (addr, handle)
}

fn until<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        match f() {
            Err(e) if e.kind == ErrorKind::WouldBlock && Instant::now() < end => thread::sleep(Duration::from_millis(2)),
            other => return other,
        }
    }
}

fn localhost_bind_addr() -> SocketAddr {
    let ip = ("localhost", 0).to_socket_addrs().unwrap().next().unwrap().ip();
    SocketAddr::new(ip, 0)
}

fn echo_and_check_clean_close(ws: &mut tungstenite::WebSocket<StreamOwned<ServerConnection, TcpStream>>, info: &mut ServerInfo) {
    loop {
        match ws.read() {
            Ok(msg @ (Message::Binary(_) | Message::Text(_))) => ws.send(msg).unwrap(),
            Ok(Message::Close(_)) => {
                info.saw_close_frame = true;
                // Read raw TLS after close frame to distinguish clean `close_notify` from EOF truncation.
                let mut buf = [0u8; 64];
                loop {
                    match ws.get_mut().read(&mut buf) {
                        Ok(0) => {
                            info.clean_tls_eof = true;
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
            Err(WsError::ConnectionClosed) => break,
            Err(_) => break,
        }
    }
}

#[test]
fn wss_connect_with_trusted_ca_der_and_pem_sni_large_messages_and_clean_close() {
    let ca = TestCa::new();
    for (label, extra_cert) in [("der", ca.der()), ("pem", ca.pem())] {
        let server_cfg = ca.server_config(vec!["localhost".into()]);
        let (addr, server) = spawn_tls_server(localhost_bind_addr(), server_cfg, echo_and_check_clean_close);
        let url = format!("wss://localhost:{}/game/ws?room=42&fmt={label}", addr.port());
        let config = WsConfig { extra_root_certs: vec![extra_cert], ..WsConfig::default() };
        let mut client = ws_connect_with(&url, config).unwrap().wait().unwrap();

        // Non-blocking read reports WouldBlock when idle.
        assert_eq!(client.recv().unwrap_err().kind, ErrorKind::WouldBlock, "{label}");

        let small: Bytes = b"hello over wss"[..].into();
        let large: Bytes = vec![0x5a; 1 << 20].into();
        client.send(small.clone()).unwrap();
        assert_eq!(until(|| client.recv()).unwrap(), small, "{label}");

        client.send(large.clone()).unwrap();
        assert_eq!(until(|| client.recv()).unwrap(), large, "{label}");
        assert_eq!(client.buffered_bytes(), 0, "{label}");

        client.close().unwrap();
        let info = server.join().unwrap().unwrap();
        assert_eq!(info.sni.as_deref(), Some("localhost"), "{label}: SNI must be sent for DNS names");
        assert_eq!(info.request_uri, format!("/game/ws?room=42&fmt={label}"), "{label}");
        assert!(info.saw_close_frame, "{label}: server must see WebSocket Close frame");
        assert!(info.clean_tls_eof, "{label}: server must see TLS close_notify");
    }
}

#[test]
fn wss_refuses_untrusted_certificate() {
    let ca = TestCa::new();
    let (addr, server) = spawn_tls_server(localhost_bind_addr(), ca.server_config(vec!["localhost".into()]), |_, _| {});
    let url = format!("wss://localhost:{}/", addr.port());
    let err = ws_connect_with(&url, WsConfig::default()).unwrap().wait().err().unwrap();
    assert_eq!(err.kind, ErrorKind::InvalidData, "{err}");
    assert!(err.message.to_lowercase().contains("certificate"), "{err}");
    let _ = server.join();
}

#[test]
fn wss_refuses_wrong_hostname() {
    let ca = TestCa::new();
    let (addr, server) = spawn_tls_server(localhost_bind_addr(), ca.server_config(vec!["wrong.example".into()]), |_, _| {});
    let url = format!("wss://localhost:{}/", addr.port());
    let config = WsConfig { extra_root_certs: vec![ca.der()], ..WsConfig::default() };
    let err = ws_connect_with(&url, config).unwrap().wait().err().unwrap();
    assert_eq!(err.kind, ErrorKind::InvalidData, "{err}");
    assert!(err.message.to_lowercase().contains("name"), "{err}");
    let _ = server.join();
}

#[test]
fn wss_rejects_malformed_extra_root_cert() {
    for bad in [
        b"not a der cert".to_vec(),
        b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n".to_vec(),
        b"-----BEGIN CERTIFICATE-----\nnot-base64!!!\n-----END CERTIFICATE-----\n".to_vec(),
        Vec::new(),
    ] {
        let err = tls::build_client_config(&[bad]).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidData, "{err}");
    }
}

#[test]
fn wss_ipv6_loopback_path_and_query() {
    let ca = TestCa::new();
    let bind = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0);
    let (addr, server) = spawn_tls_server(bind, ca.server_config(vec!["::1".into()]), echo_and_check_clean_close);
    let url = format!("wss://[::1]:{}/v1/ws?region=eu&v=2", addr.port());
    let config = WsConfig { extra_root_certs: vec![ca.pem()], ..WsConfig::default() };
    let mut client = ws_connect_with(&url, config).unwrap().wait().unwrap();
    let payload: Bytes = b"ipv6-ok"[..].into();
    client.send(payload.clone()).unwrap();
    assert_eq!(until(|| client.recv()).unwrap(), payload);
    client.close().unwrap();
    let info = server.join().unwrap().unwrap();
    assert_eq!(info.sni, None, "SNI is omitted for IP literals per RFC 6066");
    assert_eq!(info.request_uri, "/v1/ws?region=eu&v=2");
    assert!(info.saw_close_frame);
    assert!(info.clean_tls_eof);
}

#[test]
fn wss_handshake_timeout_covers_tls() {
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
    let started = Instant::now();
    let url = format!("wss://127.0.0.1:{}/", addr.port());
    let config = WsConfig { timeout: Duration::from_millis(200), ..WsConfig::default() };
    let err = ws_connect_with(&url, config).unwrap().wait().err().unwrap();
    let elapsed = started.elapsed();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert_eq!(err.kind, ErrorKind::TimedOut, "{err}");
    assert!(elapsed < Duration::from_secs(2), "handshake timeout took {elapsed:?}");
}

#[test]
fn wss_send_buffer_is_bounded_for_many_small_messages() {
    let ca = TestCa::new();
    let (addr, server) = spawn_tls_server("127.0.0.1:0".parse().unwrap(), ca.server_config(vec!["127.0.0.1".into()]), |_, _| {
        // Never read so the kernel buffer fills up and TLS ciphertext queues in `TlsStream::out`.
        thread::sleep(Duration::from_millis(500));
    });
    let url = format!("wss://127.0.0.1:{}/", addr.port());
    let config = WsConfig { max_buffered: 64 * 1024, extra_root_certs: vec![ca.der()], ..WsConfig::default() };
    let mut client = ws_connect_with(&url, config).unwrap().wait().unwrap();
    let chunk: Bytes = vec![0x42; 32].into();
    let full = (0..500_000).find_map(|_| client.send(chunk.clone()).err());
    assert_eq!(full.unwrap().kind, ErrorKind::WouldBlock);
    assert!(client.buffered_bytes() > 0);
    assert!(client.buffered_bytes() <= 128 * 1024, "buffered_bytes={}", client.buffered_bytes());
    drop(client);
    let _ = server.join();
}

#[test]
fn parse_url_defaults_ports_and_handles_ipv6_and_queries() {
    assert_eq!(parse_url("wss://example.com/game?a=1").unwrap(), (true, "example.com".into(), 443));
    assert_eq!(parse_url("WSS://example.com").unwrap(), (true, "example.com".into(), 443));
    assert_eq!(parse_url("wss://[::1]/ws?x=2").unwrap(), (true, "::1".into(), 443));
    assert_eq!(parse_url("wss://[::1]:8443/ws?x=2").unwrap(), (true, "::1".into(), 8443));
    assert_eq!(parse_url("ws://example.com/ws").unwrap(), (false, "example.com".into(), 80));
    assert_eq!(parse_url("https://example.com/").unwrap_err().kind, ErrorKind::Unsupported);
    assert_eq!(parse_url("no-scheme").unwrap_err().kind, ErrorKind::InvalidData);
}
