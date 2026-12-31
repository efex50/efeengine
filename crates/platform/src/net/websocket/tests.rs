use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

use super::*;
use crate::net::ws_connect;

fn server(config: WsConfig) -> (WsListener, String) {
    let listener = ws_listen("127.0.0.1:0".parse().unwrap(), config).unwrap();
    let url = format!("ws://{}/game", listener.local_addr().unwrap());
    (listener, url)
}

fn until<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        match f() {
            Err(e) if e.kind == ErrorKind::WouldBlock && Instant::now() < end => std::thread::sleep(Duration::from_millis(2)),
            other => return other,
        }
    }
}

fn pair(config: WsConfig) -> (Box<dyn WebSocket>, Box<dyn WebSocket>) {
    let (mut listener, url) = server(config);
    let connecting = ws_connect(&url).unwrap();
    let accepted = until(|| listener.accept()).unwrap();
    (connecting.wait().unwrap(), accepted)
}

#[test]
fn echo_and_close() {
    let (mut client, mut server) = pair(WsConfig::default());
    assert_eq!(server.recv().unwrap_err().kind, ErrorKind::WouldBlock);
    let big: Bytes = vec![7; 1 << 20].into();
    client.send(b"hello"[..].into()).unwrap();
    client.send(big.clone()).unwrap();
    assert_eq!(&*until(|| server.recv()).unwrap(), b"hello");
    // The client's queued bytes go out while it polls.
    let got = until(|| {
        let _ = client.recv();
        server.recv()
    })
    .unwrap();
    assert_eq!(got, big);
    assert_eq!(client.buffered_bytes(), 0);

    server.send(got).unwrap();
    let echoed = until(|| {
        let _ = server.recv();
        client.recv()
    });
    assert_eq!(echoed.unwrap(), big);

    client.close().unwrap();
    assert_eq!(until(|| server.recv()).unwrap_err().kind, ErrorKind::Disconnected);
    assert_eq!(client.send(b"x"[..].into()).unwrap_err().kind, ErrorKind::Disconnected);
}

#[test]
fn oversized_message_is_refused() {
    let (mut client, mut server) = pair(WsConfig { max_message: 16, ..WsConfig::default() });
    client.send(vec![0; 64].into()).unwrap();
    assert_eq!(until(|| server.recv()).unwrap_err().kind, ErrorKind::TooLarge);
}

#[test]
fn send_buffer_is_bounded() {
    let (mut listener, url) = server(WsConfig::default());
    let connecting = connect(&url, WsConfig { max_buffered: 1 << 18, ..WsConfig::default() }).unwrap();
    let _server = until(|| listener.accept()).unwrap();
    let mut client = connecting.wait().unwrap();
    // The server never reads, so the kernel buffers fill up and the queue reaches its limit.
    let chunk: Bytes = vec![0; 1 << 18].into();
    let full = (0..1000).find_map(|_| client.send(chunk.clone()).err());
    assert_eq!(full.unwrap().kind, ErrorKind::WouldBlock);
    assert!(client.buffered_bytes() <= 2 << 18);
}

#[test]
fn a_queue_that_drains_only_partly_is_counted_by_what_was_written() {
    const CHUNK: usize = 1 << 20;
    let (mut listener, url) = server(WsConfig::default());
    let connecting = connect(&url, WsConfig { max_buffered: 32 * CHUNK, ..WsConfig::default() }).unwrap();
    let mut server = until(|| listener.accept()).unwrap();
    let mut client = connecting.wait().unwrap();
    // The server is not reading yet: fill the kernel buffers and then the queue to its limit.
    let chunk: Bytes = vec![0; CHUNK].into();
    let full = (0..1000).find_map(|_| client.send(chunk.clone()).err());
    assert_eq!(full.unwrap().kind, ErrorKind::WouldBlock);
    let before = client.buffered_bytes();
    // It now reads a part, far less than what is queued.
    for _ in 0..8 {
        until(|| {
            let _ = client.recv();
            server.recv()
        })
        .unwrap();
    }
    let after = client.buffered_bytes();
    assert!(after + 4 * CHUNK < before, "{before} queued before, {after} after the server read 8 MiB");
    assert!(after > 0, "the queue never emptied");
    client.send(chunk).expect("there is room again");
}

/// The status line the server answers a handshake carrying `origins` headers with.
fn handshake_with_origins(listener: &mut WsListener, origins: &[&str]) -> String {
    let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    // Sent in two parts: the server has to resume the handshake.
    stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let _ = listener.accept();
    write!(stream, "Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n").unwrap();
    for origin in origins {
        write!(stream, "Origin: {origin}\r\n").unwrap();
    }
    write!(stream, "\r\n").unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
    let mut reply = [0; 12];
    until(|| {
        let _ = listener.accept();
        stream.read_exact(&mut reply).map_err(|e| Error::io("test", e))
    })
    .unwrap();
    String::from_utf8_lossy(&reply).into_owned()
}

fn handshake(listener: &mut WsListener, origin: &str) -> String {
    handshake_with_origins(listener, &[origin])
}

#[test]
fn origins_are_checked() {
    let (mut listener, _) = server(WsConfig { allowed_origins: Some(vec!["https://game.example".into()]), ..WsConfig::default() });
    assert_eq!(handshake(&mut listener, "https://game.example"), "HTTP/1.1 101");
    assert_eq!(handshake(&mut listener, "https://evil.example"), "HTTP/1.1 403");
    assert_eq!(handshake_with_origins(&mut listener, &[]), "HTTP/1.1 101");
    assert_eq!(handshake_with_origins(&mut listener, &["https://game.example", "https://evil.example"]), "HTTP/1.1 403");

    let (mut strict, _) =
        server(WsConfig { allowed_origins: Some(vec!["https://game.example".into()]), allow_missing_origin: false, ..WsConfig::default() });
    assert_eq!(handshake(&mut strict, "https://game.example"), "HTTP/1.1 101");
    assert_eq!(handshake(&mut strict, "https://evil.example"), "HTTP/1.1 403");
    assert_eq!(handshake_with_origins(&mut strict, &[]), "HTTP/1.1 403");
    assert_eq!(handshake_with_origins(&mut strict, &["https://game.example", "https://game.example"]), "HTTP/1.1 403");

    let (mut deny_all, _) = server(WsConfig { allowed_origins: Some(vec![]), allow_missing_origin: false, ..WsConfig::default() });
    assert_eq!(handshake(&mut deny_all, "https://game.example"), "HTTP/1.1 403");
    assert_eq!(handshake_with_origins(&mut deny_all, &[]), "HTTP/1.1 403");
}

#[test]
fn bad_urls() {
    #[cfg(not(feature = "websocket-tls"))]
    assert!(matches!(ws_connect("wss://example.com"), Err(e) if e.kind == ErrorKind::Unsupported && e.message.contains("websocket-tls")));
    assert!(matches!(ws_connect("https://example.com"), Err(e) if e.kind == ErrorKind::Unsupported));
    assert!(matches!(ws_connect("ftp://example.com"), Err(e) if e.kind == ErrorKind::Unsupported));
    assert!(matches!(ws_connect("example.com/ws"), Err(e) if e.kind == ErrorKind::InvalidData));
    let refused = ws_connect("ws://127.0.0.1:1/").unwrap().wait();
    assert!(matches!(refused, Err(e) if e.kind == ErrorKind::Disconnected));
}
