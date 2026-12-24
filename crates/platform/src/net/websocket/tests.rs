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
    let mut connecting = ws_connect(&url).unwrap();
    let accepted = until(|| listener.accept()).unwrap();
    let client = until(|| connecting.try_take().unwrap_or_else(|| Err(Error::new(ErrorKind::WouldBlock, "test", "")))).unwrap();
    (client, accepted)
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
    let mut connecting = ws_connect_small(&url);
    let _server = until(|| listener.accept()).unwrap();
    let mut client = loop {
        if let Some(c) = connecting.try_take() {
            break c.unwrap();
        }
    };
    // The server never reads, so the kernel buffers fill up and the queue reaches its limit.
    let chunk: Bytes = vec![0; 1 << 18].into();
    let full = (0..1000).find_map(|_| client.send(chunk.clone()).err());
    assert_eq!(full.unwrap().kind, ErrorKind::WouldBlock);
    assert!(client.buffered_bytes() <= 2 << 18);
}

fn ws_connect_small(url: &str) -> Request<Box<dyn WebSocket>> {
    connect(url, WsConfig { max_buffered: 1 << 18, ..WsConfig::default() }).unwrap()
}

/// The status line the server answers a handshake carrying `origin` with.
fn handshake(listener: &mut WsListener, origin: &str) -> String {
    let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    // Sent in two parts: the server has to resume the handshake.
    stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let _ = listener.accept();
    write!(stream, "Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nOrigin: {origin}\r\n\r\n").unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
    let mut reply = [0; 12];
    until(|| {
        let _ = listener.accept();
        stream.read_exact(&mut reply).map_err(|e| Error::io("test", e))
    })
    .unwrap();
    String::from_utf8_lossy(&reply).into_owned()
}

#[test]
fn origins_are_checked() {
    let (mut listener, _) = server(WsConfig { allowed_origins: Some(vec!["https://game.example".into()]), ..WsConfig::default() });
    assert_eq!(handshake(&mut listener, "https://game.example"), "HTTP/1.1 101");
    assert_eq!(handshake(&mut listener, "https://evil.example"), "HTTP/1.1 403");
}

#[test]
fn bad_urls() {
    assert!(matches!(ws_connect("wss://example.com"), Err(e) if e.kind == ErrorKind::Unsupported));
    let refused = ws_connect("ws://127.0.0.1:1/").unwrap().wait();
    assert!(matches!(refused, Err(e) if e.kind == ErrorKind::Disconnected));
}
