//! The WebSocket transport over loopback. The browser side is `tests/web/run.mjs`.
#![cfg(all(feature = "websocket", feature = "client", feature = "server"))]

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use efeengine_core::engine::Engine;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::websocket::{SERVER, WebSocketClient, WebSocketConfig, WebSocketServer};
use efeengine_multiplayer::*;

const OPCODE_TEXT: u8 = 1;
const OPCODE_BINARY: u8 = 2;

#[track_caller]
fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = f() {
            return value;
        }
        assert!(Instant::now() < end, "timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn bind(config: WebSocketConfig) -> (WebSocketServer, String) {
    let server = WebSocketServer::bind("127.0.0.1:0".parse().unwrap(), config).unwrap();
    let url = format!("ws://{}/", server.local_addr().unwrap());
    (server, url)
}

fn next(transport: &mut dyn Transport) -> TransportEvent {
    until(|| transport.poll().unwrap())
}

fn packet(transport: &mut dyn Transport) -> (Channel, Vec<u8>) {
    match next(transport) {
        TransportEvent::Packet(_, channel, data) => (channel, data.to_vec()),
        other => panic!("expected a packet, got {other:?}"),
    }
}

/// A connected client and the server's id for it.
fn join(server: &mut WebSocketServer, url: &str) -> (WebSocketClient, PeerId) {
    let mut client = WebSocketClient::connect(url).unwrap();
    let mut peer = None;
    let mut connected = false;
    until(|| {
        if let Some(TransportEvent::Connected(id)) = server.poll().unwrap() {
            peer = Some(id);
        }
        connected |= matches!(client.poll().unwrap(), Some(TransportEvent::Connected(SERVER)));
        (connected && peer.is_some()).then_some(())
    });
    (client, peer.unwrap())
}

#[test]
fn packets_travel_both_ways_and_disconnects_are_reported() {
    let (mut server, url) = bind(WebSocketConfig::default());
    let (mut client, peer) = join(&mut server, &url);
    let big = vec![3; server.max_packet_len()];
    for (channel, data) in [(Channel::Control, vec![1]), (Channel::State, big), (Channel::Input, vec![])] {
        client.send(SERVER, channel, data.clone().into()).unwrap();
        assert_eq!(packet(&mut server), (channel, data.clone()));
        server.send(peer, channel, data.clone().into()).unwrap();
        assert_eq!(packet(&mut client), (channel, data));
    }
    let long: Arc<[u8]> = vec![0; server.max_packet_len() + 1].into();
    assert_eq!(client.send(SERVER, Channel::State, long.clone()), Err(TransportError::TooLarge));
    assert_eq!(server.send(peer, Channel::State, long), Err(TransportError::TooLarge));

    client.disconnect(SERVER).unwrap();
    assert!(matches!(next(&mut server), TransportEvent::Disconnected(id) if id == peer));
    assert_eq!(server.send(peer, Channel::Control, Arc::from([0])), Err(TransportError::NotConnected));

    let (mut client, peer) = join(&mut server, &url);
    server.disconnect(peer).unwrap();
    assert!(matches!(next(&mut client), TransportEvent::Disconnected(SERVER)));
    assert_eq!(client.send(SERVER, Channel::Control, Arc::from([0])), Err(TransportError::NotConnected));
}

#[test]
fn a_client_reads_everything_that_waits_at_once() {
    let (mut server, url) = bind(WebSocketConfig::default());
    let (mut client, peer) = join(&mut server, &url);
    // ends the run of polls `join` left open
    while client.poll().unwrap().is_some() {}
    for i in 0..600u16 {
        server.send(peer, Channel::State, i.to_le_bytes().to_vec().into()).unwrap();
        server.flush().unwrap();
    }
    std::thread::sleep(Duration::from_millis(200));
    // one run of polls, which is what a frame does
    let got = std::iter::from_fn(|| client.poll().unwrap()).count();
    assert_eq!(got, 600);
}

#[test]
fn a_refused_connection_is_reported() {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut client = WebSocketClient::connect(&format!("ws://127.0.0.1:{port}/")).unwrap();
    assert!(matches!(next(&mut client), TransportEvent::Disconnected(SERVER)));
}

/// A client speaking the protocol by hand, to send what [`WebSocketClient`] cannot. Returns the
/// status line of the handshake and the server's id for the peer, if it took it.
fn raw(server: &mut WebSocketServer, origin: Option<&str>) -> (TcpStream, String, Option<PeerId>) {
    let mut stream = TcpStream::connect(server.local_addr().unwrap()).unwrap();
    let origin = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{origin}\r\n"
    )
    .unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(1))).unwrap();
    let mut reply = Vec::new();
    let mut peer = None;
    until(|| {
        if let Some(TransportEvent::Connected(id)) = server.poll().unwrap() {
            peer = Some(id);
        }
        let mut byte = [0];
        while !reply.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
            reply.push(byte[0]);
        }
        reply.ends_with(b"\r\n\r\n").then_some(())
    });
    (stream, String::from_utf8_lossy(&reply[..12]).into_owned(), peer)
}

/// One masked frame, with an all-zero mask.
fn frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
    let mut head = vec![0x80 | opcode];
    match payload.len() {
        n @ ..126 => head.push(0x80 | n as u8),
        n => {
            head.push(0x80 | 127);
            head.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    head.extend_from_slice(&[0; 4]);
    stream.write_all(&head).unwrap();
    // The server may hang up as soon as it saw the length.
    let _ = stream.write_all(payload);
}

#[test]
fn only_allowed_origins_connect() {
    let (mut server, _) = bind(WebSocketConfig { allowed_origins: Some(vec!["https://game.example".into()]), ..Default::default() });
    let (_stream, status, peer) = raw(&mut server, Some("https://evil.example"));
    assert_eq!((status.as_str(), peer), ("HTTP/1.1 403", None));
    assert_eq!(server.peer_count(), 0);
    let (_stream, status, peer) = raw(&mut server, Some("https://game.example"));
    assert_eq!(status, "HTTP/1.1 101");
    assert!(peer.is_some());
}

#[test]
fn anything_but_a_channel_byte_and_a_packet_drops_the_peer() {
    let (mut server, _) = bind(WebSocketConfig { max_packet: 1024, ..Default::default() });
    let oversize = vec![1; 1026];
    let cases: [(&str, u8, &[u8]); 4] = [
        ("text", OPCODE_TEXT, b"\x00hello"),
        ("empty", OPCODE_BINARY, b""),
        ("unknown channel", OPCODE_BINARY, b"\x03hello"),
        ("oversize", OPCODE_BINARY, &oversize),
    ];
    for (what, opcode, payload) in cases {
        let (mut stream, _, peer) = raw(&mut server, None);
        let peer = peer.unwrap();
        frame(&mut stream, OPCODE_BINARY, b"\x02ok");
        assert_eq!(packet(&mut server), (Channel::Input, b"ok".to_vec()), "{what}");
        frame(&mut stream, opcode, payload);
        match next(&mut server) {
            TransportEvent::Disconnected(id) => assert_eq!(id, peer, "{what}"),
            other => panic!("{what}: {other:?}"),
        }
        assert_eq!(server.peer_count(), 0, "{what}");
    }
}

#[test]
fn a_slow_reader_loses_state_and_then_the_connection() {
    let config = WebSocketConfig { max_state_queued: 64 * 1024, max_queued: 256 * 1024, ..Default::default() };
    let (mut server, _) = bind(config);
    let (_stream, _, peer) = raw(&mut server, None);
    let peer = peer.unwrap();
    let data: Arc<[u8]> = vec![0; 32 * 1024].into();
    // Far more than the kernel buffers: the peer never reads.
    for _ in 0..2000 {
        server.send(peer, Channel::State, data.clone()).unwrap();
    }
    assert_eq!(server.peer_count(), 1);
    let full = (0..2000).find_map(|_| server.send(peer, Channel::Control, data.clone()).err());
    assert_eq!(full, Some(TransportError::NotConnected));
    assert!(matches!(next(&mut server), TransportEvent::Disconnected(id) if id == peer));
    assert_eq!(server.peer_count(), 0);
}

#[test]
fn connections_are_limited() {
    let (mut server, url) = bind(WebSocketConfig { max_connections: 1, ..Default::default() });
    let (_first, _) = join(&mut server, &url);
    let mut second = WebSocketClient::connect(&url).unwrap();
    until(|| {
        assert!(server.poll().unwrap().is_none(), "the second client is not reported");
        matches!(second.poll().unwrap(), Some(TransportEvent::Disconnected(_))).then_some(())
    });
    assert_eq!(server.peer_count(), 1);
}

#[test]
fn handshakes_are_rate_limited() {
    let (mut server, url) = bind(WebSocketConfig { accepts_per_second: 2, ..Default::default() });
    let started = Instant::now();
    let mut clients: Vec<_> = (0..4).map(|_| WebSocketClient::connect(&url).unwrap()).collect();
    let mut accepted = 0;
    until(|| {
        accepted += usize::from(matches!(server.poll().unwrap(), Some(TransportEvent::Connected(_))));
        for c in &mut clients {
            let _ = c.poll().unwrap();
        }
        (accepted == 4).then_some(())
    });
    // two at once, then one every half second
    assert!(started.elapsed() >= Duration::from_millis(900), "{:?}", started.elapsed());
}

#[test]
fn sessions_replicate_a_world() {
    let (transport, url) = bind(WebSocketConfig::default());
    let config = Config::default();
    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Move>::server(transport, config.clone())).unwrap();
    register(&mut server, Replicate::PREDICTED);
    server
        .on_join::<Move>(|e, _| {
            e.world_mut().spawn((Transform::default(), Health { hp: 100, armor: 1, alive: true.into(), ..Default::default() }))
        })
        .unwrap();
    for hp in 0..20 {
        server.world_mut().spawn((Transform::default(), Health { hp, ..Default::default() }, Replicated));
    }
    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<Move>::client(WebSocketClient::connect(&url).unwrap(), config)).unwrap();
    register(&mut client, Replicate::PREDICTED);

    let avatar = |c: &Engine| c.resources().get::<ClientSession<Move>>().unwrap().avatar();

    run(&mut server, &mut client, "join", |s, c| avatar(c).is_some() && picture(s) == picture(c));
    assert_eq!(picture(&client).len(), 21);

    client.insert_resource(LocalInput(Move { dir: vec2(1.0, 0.0), fire: false }));
    run(&mut server, &mut client, "movement", |_, c| position(c, avatar(c).unwrap()).x > 60.0);
    client.insert_resource(LocalInput(Move::default()));
    let changed = server.world().query::<(Entity, &Health)>().iter().find(|(_, h)| h.hp == 7).unwrap().0;
    server.world_mut().get::<&mut Health>(changed).unwrap().armor = 9;
    run(&mut server, &mut client, "convergence", |s, c| {
        picture(s) == picture(c) && picture(c).values().any(|v| v.1.is_some_and(|h| h.1 == 9))
    });

    client.resources_mut().get_mut::<ClientSession<Move>>().unwrap().disconnect();
    run(&mut server, &mut client, "leave", |s, _| picture(s).len() == 20);
}

/// Step both engines in real time until `done`.
#[track_caller]
fn run(server: &mut Engine, client: &mut Engine, what: &str, done: impl Fn(&Engine, &Engine) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done(server, client) {
        assert!(Instant::now() < end, "{what}");
        let next = Instant::now() + Duration::from_secs_f64(DT);
        server.run_frames(1, DT);
        client.run_frames(1, DT);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}
