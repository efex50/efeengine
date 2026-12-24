#![cfg(not(target_family = "wasm"))]

mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::tcp::{TcpClient, TcpConfig, TcpServer};
use efeengine_multiplayer::*;

const SERVER: PeerId = PeerId(0);
const CHANNELS: [Channel; 3] = [Channel::Control, Channel::State, Channel::Input];

fn any_port() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

fn server(config: TcpConfig) -> (TcpServer, SocketAddr) {
    let server = TcpServer::listen_with(any_port(), config).unwrap();
    let addr = server.local_addr().unwrap();
    (server, addr)
}

/// Call `f` until it is true, failing after a generous deadline.
fn until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::yield_now();
    }
}

fn drain(t: &mut dyn Transport, into: &mut Vec<TransportEvent>) {
    while let Some(e) = t.poll().unwrap() {
        into.push(e);
    }
}

fn next(t: &mut dyn Transport) -> TransportEvent {
    let mut event = None;
    until("an event", || {
        event = t.poll().unwrap();
        event.is_some()
    });
    event.unwrap()
}

fn connected(t: &mut dyn Transport) -> PeerId {
    match next(t) {
        TransportEvent::Connected(p) => p,
        e => panic!("expected Connected, got {e:?}"),
    }
}

fn pair(config: TcpConfig) -> (TcpServer, TcpClient, PeerId) {
    let (mut server, addr) = server(config.clone());
    let mut client = TcpClient::connect_with(addr, config).unwrap();
    assert_eq!(connected(&mut client), SERVER);
    let peer = connected(&mut server);
    (server, client, peer)
}

fn frame(channel: u8, data: &[u8]) -> Vec<u8> {
    let mut f = (data.len() as u32).to_le_bytes().to_vec();
    f.push(channel);
    f.extend_from_slice(data);
    f
}

fn message(i: usize) -> Arc<[u8]> {
    const SIZES: [usize; 12] = [0, 1, 4, 5, 6, 1199, 4096, 16383, 16384, 16385, 65535, 65536];
    (0..SIZES[i % SIZES.len()]).map(|b| (b * 7 + i) as u8).collect()
}

fn packets(events: &[TransportEvent]) -> Vec<(Channel, Arc<[u8]>)> {
    events
        .iter()
        .filter_map(|e| match e {
            TransportEvent::Packet(_, c, d) => Some((*c, d.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn many_messages_in_both_directions() {
    let (mut server, mut client, peer) = pair(TcpConfig { max_queued: 8 << 20, max_control_queued: 8 << 20, ..TcpConfig::default() });
    let sent: Vec<_> = (0..240).map(|i| (CHANNELS[i % 3], message(i))).collect();
    let (mut at_server, mut at_client) = (Vec::new(), Vec::new());
    for chunk in sent.chunks(12) {
        for (channel, data) in chunk {
            client.send(SERVER, *channel, data.clone()).unwrap();
            server.send(peer, *channel, data.clone()).unwrap();
        }
        client.flush().unwrap();
        server.flush().unwrap();
        drain(&mut server, &mut at_server);
        drain(&mut client, &mut at_client);
    }
    until("all messages", || {
        drain(&mut server, &mut at_server);
        drain(&mut client, &mut at_client);
        at_server.len() >= sent.len() && at_client.len() >= sent.len()
    });
    assert_eq!(packets(&at_server), sent);
    assert_eq!(packets(&at_client), sent);
}

#[test]
fn frames_split_anywhere() {
    let (mut server, addr) = server(TcpConfig::default());
    let mut raw = TcpStream::connect(addr).unwrap();
    raw.set_nodelay(true).unwrap();
    let peer = connected(&mut server);
    let sent: Vec<_> = (0..11).map(|i| (CHANNELS[i % 3], message(i))).collect();
    let bytes: Vec<u8> = sent.iter().flat_map(|(c, d)| frame(CHANNELS.iter().position(|x| x == c).unwrap() as u8, d)).collect();
    let mut events = Vec::new();
    let mut rest = &bytes[..];
    let mut step = 1;
    while !rest.is_empty() {
        let n = step.min(rest.len());
        raw.write_all(&rest[..n]).unwrap();
        rest = &rest[n..];
        step = step * 2 % 8191 + 1;
        drain(&mut server, &mut events);
    }
    until("all frames", || {
        drain(&mut server, &mut events);
        events.len() >= sent.len()
    });
    assert_eq!(packets(&events), sent);
    assert!(events.iter().all(|e| matches!(e, TransportEvent::Packet(p, ..) if *p == peer)));
}

#[test]
fn a_slow_reader_loses_state_and_then_the_connection() {
    let config = TcpConfig { max_queued: 100_000, max_control_queued: 200_000, ..TcpConfig::default() };
    let (mut server, addr) = server(config);
    let mut raw = TcpStream::connect(addr).unwrap();
    let peer = connected(&mut server);
    let data: Arc<[u8]> = vec![7; 60_000].into();

    // Far more than the socket buffers and the queue hold: the excess is dropped, the peer stays.
    for _ in 0..2000 {
        server.send(peer, Channel::State, data.clone()).unwrap();
    }
    server.flush().unwrap();
    assert_eq!(server.connections(), 1);

    let mut queued = 0;
    while server.send(peer, Channel::Control, data.clone()).is_ok() {
        queued += 1;
        assert!(queued < 2000, "the control queue is bounded");
    }
    assert!(matches!(next(&mut server), TransportEvent::Disconnected(p) if p == peer));
    assert_eq!(server.connections(), 0);
    assert_eq!(server.send(peer, Channel::State, data), Err(TransportError::NotConnected));

    let mut got = Vec::new();
    let _ = raw.read_to_end(&mut got);
    assert!(got.len() < 2000 * 60_000, "state packets were dropped");
}

#[test]
fn oversize_and_garbage_drop_the_peer() {
    let (mut server, addr) = server(TcpConfig { max_packet_len: 1000, ..TcpConfig::default() });
    assert_eq!(server.max_packet_len(), 1000);
    let mut header = u32::MAX.to_le_bytes().to_vec();
    header.push(0);
    let cases = [header, frame(0, &[0; 1001]), frame(3, b"hi"), vec![0xff; 4096]];
    let mut last = 0;
    for bytes in cases {
        let mut raw = TcpStream::connect(addr).unwrap();
        let peer = connected(&mut server);
        assert!(peer.0 > last, "ids are not reused");
        last = peer.0;
        raw.write_all(&frame(2, &[1; 1000])).unwrap();
        raw.write_all(&bytes).unwrap();
        assert!(matches!(next(&mut server), TransportEvent::Packet(_, Channel::Input, d) if d.len() == 1000));
        assert!(matches!(next(&mut server), TransportEvent::Disconnected(p) if p == peer));
        assert_eq!(server.connections(), 0);
        assert_eq!(server.send(peer, Channel::Control, Arc::from([0])), Err(TransportError::NotConnected));
    }
    let (mut server, mut client, peer) = pair(TcpConfig { max_packet_len: 1000, ..TcpConfig::default() });
    assert_eq!(client.send(SERVER, Channel::Control, vec![0; 1001].into()), Err(TransportError::TooLarge));
    assert_eq!(server.send(peer, Channel::State, vec![0; 1001].into()), Err(TransportError::TooLarge));
}

#[test]
fn disconnect_delivers_what_was_queued() {
    // The server rejects: queue, disconnect at once, while the client keeps sending.
    let (mut server, mut client, peer) = pair(TcpConfig::default());
    client.send(SERVER, Channel::Input, message(6)).unwrap();
    client.flush().unwrap();
    server.send(peer, Channel::Control, message(10)).unwrap();
    server.disconnect(peer).unwrap();
    let mut events = Vec::new();
    until("disconnect", || {
        drain(&mut server, &mut events);
        drain(&mut client, &mut events);
        events.iter().any(|e| matches!(e, TransportEvent::Disconnected(SERVER)))
    });
    assert_eq!(packets(&events), [(Channel::Control, message(10))]);
    assert_eq!(events.len(), 2, "no event on the side that disconnected: {events:?}");
    assert_eq!(server.connections(), 0);

    // And the other way round.
    let (mut server, mut client, peer) = pair(TcpConfig::default());
    client.send(SERVER, Channel::Control, message(11)).unwrap();
    client.disconnect(SERVER).unwrap();
    assert!(matches!(next(&mut server), TransportEvent::Packet(p, Channel::Control, d) if p == peer && d == message(11)));
    assert!(matches!(next(&mut server), TransportEvent::Disconnected(p) if p == peer));
    assert_eq!(client.send(SERVER, Channel::Control, message(1)), Err(TransportError::NotConnected));
}

#[test]
fn connect_refused_and_timed_out() {
    let closed = TcpListener::bind(any_port()).unwrap().local_addr().unwrap();
    let mut client = TcpClient::connect(closed).unwrap();
    assert!(matches!(next(&mut client), TransportEvent::Disconnected(SERVER)));
    assert_eq!(client.error().map(|e| e.kind), Some(efeengine_platform::ErrorKind::Disconnected));
    assert_eq!(client.send(SERVER, Channel::Control, message(1)), Err(TransportError::NotConnected));

    let (_server, addr) = server(TcpConfig::default());
    let mut client = TcpClient::connect_with(addr, TcpConfig { connect_timeout: Duration::ZERO, ..TcpConfig::default() }).unwrap();
    assert!(matches!(next(&mut client), TransportEvent::Disconnected(SERVER)));
    assert_eq!(client.error().map(|e| e.kind), Some(efeengine_platform::ErrorKind::TimedOut));
    assert!(client.poll().unwrap().is_none());
}

#[test]
fn silent_connections_are_dropped() {
    let timeout = Duration::from_millis(100);
    let (mut server, addr) = server(TcpConfig { first_frame_timeout: timeout, ..TcpConfig::default() });
    let start = Instant::now();
    let mut silent = TcpStream::connect(addr).unwrap();
    let mut partial = TcpStream::connect(addr).unwrap();
    partial.write_all(&frame(0, b"hello")[..7]).unwrap();
    let mut talking = TcpStream::connect(addr).unwrap();
    talking.write_all(&frame(0, b"hello")).unwrap();
    let mut events = Vec::new();
    until("two timeouts", || {
        drain(&mut server, &mut events);
        events.iter().filter(|e| matches!(e, TransportEvent::Disconnected(_))).count() == 2
    });
    assert!(start.elapsed() >= timeout);
    assert_eq!(server.connections(), 1);
    assert!(!matches!(silent.read(&mut [0; 1]), Ok(n) if n > 0));
}

#[test]
fn connections_and_accept_rate_are_limited() {
    let (mut server, addr) = server(TcpConfig { max_connections: 2, ..TcpConfig::default() });
    let _kept: Vec<_> = (0..2).map(|_| TcpStream::connect(addr).unwrap()).collect();
    let mut over = TcpStream::connect(addr).unwrap();
    over.set_nonblocking(true).unwrap();
    let mut events = Vec::new();
    until("the third is closed", || {
        drain(&mut server, &mut events);
        match over.read(&mut [0; 1]) {
            Ok(n) => n == 0,
            Err(e) => e.kind() != std::io::ErrorKind::WouldBlock,
        }
    });
    assert_eq!((events.len(), server.connections()), (2, 2));

    let (mut server, addr) = self::server(TcpConfig { accepts_per_second: 5, ..TcpConfig::default() });
    let _many: Vec<_> = (0..7).map(|_| TcpStream::connect(addr).unwrap()).collect();
    let start = Instant::now();
    let mut events = Vec::new();
    until("all accepted", || {
        drain(&mut server, &mut events);
        events.len() == 7
    });
    // five at once, the other two at 5 per second
    assert!(start.elapsed() >= Duration::from_millis(350), "{:?}", start.elapsed());
}

#[test]
fn a_world_is_replicated_over_tcp() {
    let mut config = Config::default();
    config.limits.handshake_timeout = Duration::from_secs(600);
    config.idle_timeout = Duration::from_secs(600);
    // small packets, so that the full snapshot has to be fragmented
    let tcp = TcpConfig { max_packet_len: 1200, ..TcpConfig::default() };
    let (transport, addr) = server(tcp.clone());

    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Move>::server(transport, config.clone())).unwrap();
    register(&mut server, Replicate::INTERPOLATED);
    server.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(), Health { hp: 100, ..Default::default() }))).unwrap();
    let spawned: Vec<Entity> = (0..1500)
        .map(|i| {
            let health = Health { hp: i, ..Default::default() };
            server.world_mut().spawn((Replicated, Transform::from_position(vec2(i as f32, 1.0)), health))
        })
        .collect();

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<Move>::client(TcpClient::connect_with(addr, tcp).unwrap(), config)).unwrap();
    register(&mut client, Replicate::INTERPOLATED);

    let replicated = |server: &mut Engine, client: &mut Engine| {
        server.run_frames(1, DT);
        client.run_frames(1, DT);
        std::thread::yield_now();
        picture(client) == picture(server)
    };
    until("the world", || replicated(&mut server, &mut client) && picture(&client).len() == 1501);

    for &e in &spawned[..100] {
        server.world_mut().despawn(e).unwrap();
    }
    for &e in &spawned[100..200] {
        server.world().get::<&mut Health>(e).unwrap().hp += 1;
    }
    until("the changes", || replicated(&mut server, &mut client) && picture(&client).len() == 1401);
}
