#![cfg(not(target_arch = "wasm32"))]

mod common;

use std::collections::{BTreeMap, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::{DT, Health, Move, headless, picture, register};
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::udp::{SERVER, UdpConfig, UdpTransport};
use efeengine_multiplayer::*;

const LIMIT: Duration = Duration::from_secs(60);

fn local() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

fn raw() -> UdpSocket {
    let s = UdpSocket::bind(local()).unwrap();
    s.set_nonblocking(true).unwrap();
    s
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

#[derive(Clone, Copy)]
struct Conditions {
    loss: u64,
    duplicate: u64,
    /// Held back long enough for later ones to overtake.
    reorder: u64,
    delay: Duration,
    jitter: Duration,
}

const CLEAN: Conditions = Conditions { loss: 0, duplicate: 0, reorder: 0, delay: Duration::ZERO, jitter: Duration::ZERO };
const LOSSY: Conditions =
    Conditions { loss: 20, duplicate: 15, reorder: 15, delay: Duration::from_millis(5), jitter: Duration::from_millis(10) };

/// Forwards datagrams between clients and a server, badly.
struct Proxy {
    front: UdpSocket,
    server: SocketAddr,
    /// One socket towards the server per client address.
    upstream: BTreeMap<SocketAddr, UdpSocket>,
    queue: VecDeque<(Instant, Option<SocketAddr>, SocketAddr, Vec<u8>)>,
    conditions: Conditions,
    rng: Rng,
    dropped: usize,
}

impl Proxy {
    fn new(server: SocketAddr, conditions: Conditions) -> Self {
        Self { front: raw(), server, upstream: BTreeMap::new(), queue: VecDeque::new(), conditions, rng: Rng(7), dropped: 0 }
    }

    fn addr(&self) -> SocketAddr {
        self.front.local_addr().unwrap()
    }

    /// `via` is the client whose upstream socket sends, `None` for the front socket.
    fn take(&mut self, via: Option<SocketAddr>, to: SocketAddr, data: &[u8]) {
        assert!(data.len() <= 1200, "datagram of {} bytes", data.len());
        let c = self.conditions;
        if self.rng.chance(c.loss) {
            self.dropped += 1;
            return;
        }
        for _ in 0..1 + u64::from(self.rng.chance(c.duplicate)) {
            let mut delay = c.delay + Duration::from_micros(self.rng.next() % (c.jitter.as_micros() as u64 + 1));
            if self.rng.chance(c.reorder) {
                delay += Duration::from_millis(20);
            }
            self.queue.push_back((Instant::now() + delay, via, to, data.to_vec()));
        }
    }

    fn pump(&mut self) {
        let mut buf = [0; 2048];
        while let Ok((n, client)) = self.front.recv_from(&mut buf) {
            self.upstream.entry(client).or_insert_with(raw);
            self.take(Some(client), self.server, &buf[..n]);
        }
        let clients: Vec<SocketAddr> = self.upstream.keys().copied().collect();
        for client in clients {
            while let Ok((n, _)) = self.upstream[&client].recv_from(&mut buf) {
                self.take(None, client, &buf[..n]);
            }
        }
        let now = Instant::now();
        let mut i = 0;
        while i < self.queue.len() {
            if self.queue[i].0 > now {
                i += 1;
                continue;
            }
            let (_, via, to, data) = self.queue.remove(i).unwrap();
            let socket = via.map_or(&self.front, |client| &self.upstream[&client]);
            let _ = socket.send_to(&data, to);
        }
    }
}

/// Call `step` until it says it is done.
fn until(what: &str, mut step: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !step() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        thread::sleep(Duration::from_micros(200));
    }
}

fn drain(t: &mut UdpTransport, into: &mut Vec<TransportEvent>) {
    while let Some(e) = t.poll().expect("poll") {
        into.push(e);
    }
}

#[derive(Default)]
struct Log(Vec<TransportEvent>);

impl Log {
    fn connected(&self) -> Vec<PeerId> {
        self.0.iter().filter_map(|e| if let TransportEvent::Connected(p) = e { Some(*p) } else { None }).collect()
    }
    fn disconnected(&self) -> Vec<PeerId> {
        self.0.iter().filter_map(|e| if let TransportEvent::Disconnected(p) = e { Some(*p) } else { None }).collect()
    }
    fn packets(&self, channel: Channel) -> Vec<Arc<[u8]>> {
        self.0
            .iter()
            .filter_map(|e| match e {
                TransportEvent::Packet(_, c, d) if *c == channel => Some(d.clone()),
                _ => None,
            })
            .collect()
    }
}

struct Pair {
    server: UdpTransport,
    client: UdpTransport,
    proxy: Proxy,
    at_server: Log,
    at_client: Log,
    peer: PeerId,
}

impl Pair {
    fn new(conditions: Conditions, config: UdpConfig) -> Self {
        let server = UdpTransport::listen(local(), config).unwrap();
        let proxy = Proxy::new(server.local_addr().unwrap(), conditions);
        let client = UdpTransport::connect(proxy.addr(), config).unwrap();
        let mut pair = Self { server, client, proxy, at_server: Log::default(), at_client: Log::default(), peer: PeerId(0) };
        until("connect", || {
            pair.pump();
            !pair.at_server.connected().is_empty() && !pair.at_client.connected().is_empty()
        });
        pair.peer = pair.at_server.connected()[0];
        pair
    }

    fn pump(&mut self) {
        self.proxy.pump();
        drain(&mut self.server, &mut self.at_server.0);
        drain(&mut self.client, &mut self.at_client.0);
    }
}

fn numbered(i: u32, max: usize) -> Arc<[u8]> {
    let len = 4 + (i as usize * 97) % (max - 3);
    let mut v = vec![i as u8; len];
    v[..4].copy_from_slice(&i.to_le_bytes());
    v.into()
}

#[test]
fn control_is_complete_and_ordered_over_a_bad_link() {
    let mut p = Pair::new(LOSSY, UdpConfig::default());
    let max = p.client.max_packet_len();
    const N: u32 = 600;
    let sent: Vec<Arc<[u8]>> = (0..N).map(|i| numbered(i, max)).collect();
    let (mut up, mut down) = (0, 0);
    let mut unreliable = 0;
    until("delivery", || {
        // as much as the transport takes
        while up < sent.len() && p.client.send(SERVER, Channel::Control, sent[up].clone()).is_ok() {
            up += 1;
        }
        while down < sent.len() && p.server.send(p.peer, Channel::Control, sent[down].clone()).is_ok() {
            down += 1;
        }
        if unreliable < 200 {
            p.client.send(SERVER, Channel::Input, numbered(unreliable, 100)).unwrap();
            p.server.send(p.peer, Channel::State, numbered(unreliable, 100)).unwrap();
            unreliable += 1;
        }
        p.pump();
        p.at_server.packets(Channel::Control).len() >= sent.len() && p.at_client.packets(Channel::Control).len() >= sent.len()
    });
    assert_eq!(p.at_server.packets(Channel::Control), sent);
    assert_eq!(p.at_client.packets(Channel::Control), sent);
    assert!(p.proxy.dropped > 100);
    for (log, channel) in [(&p.at_server, Channel::Input), (&p.at_client, Channel::State)] {
        let got = log.packets(channel);
        assert!(!got.is_empty());
        for d in got {
            let i = u32::from_le_bytes(d[..4].try_into().unwrap());
            assert_eq!(d, numbered(i, 100));
        }
    }
    assert!(p.at_server.disconnected().is_empty() && p.at_client.disconnected().is_empty());
}

#[test]
fn sizes_and_unknown_peers() {
    let mut p = Pair::new(CLEAN, UdpConfig::default());
    let max = p.server.max_packet_len();
    let fits: Arc<[u8]> = vec![1; max].into();
    for channel in [Channel::Control, Channel::State, Channel::Input] {
        p.client.send(SERVER, channel, fits.clone()).unwrap();
        assert_eq!(p.client.send(SERVER, channel, vec![0; max + 1].into()), Err(TransportError::TooLarge));
    }
    // the proxy asserts that the full one is at most 1200 bytes on the wire
    until("full size", || {
        p.pump();
        p.at_server.packets(Channel::Input).len() == 1 && p.at_server.packets(Channel::Control).len() == 1
    });
    assert_eq!(p.server.send(PeerId(99), Channel::State, fits.clone()), Err(TransportError::NotConnected));
    assert_eq!(p.server.disconnect(PeerId(99)), Err(TransportError::NotConnected));
}

#[test]
fn a_disconnect_comes_after_what_was_sent_before_it() {
    let mut p = Pair::new(LOSSY, UdpConfig::default());
    for i in 0..20 {
        p.server.send(p.peer, Channel::Control, numbered(i, 100)).unwrap();
    }
    p.server.disconnect(p.peer).unwrap();
    assert_eq!(p.server.send(p.peer, Channel::State, numbered(0, 100)), Err(TransportError::NotConnected));
    p.proxy.conditions.loss = 0;
    until("goodbye", || {
        p.pump();
        !p.at_client.disconnected().is_empty()
    });
    assert_eq!(p.at_client.packets(Channel::Control).len(), 20);
    assert!(matches!(p.at_client.0.last(), Some(TransportEvent::Disconnected(SERVER))));
    assert!(p.at_server.disconnected().is_empty(), "a local disconnect is not reported");
}

#[test]
fn keepalives_hold_an_idle_connection_and_silence_ends_it() {
    let config = UdpConfig { idle_timeout: Duration::from_millis(400), keepalive: Duration::from_millis(50), ..Default::default() };
    let mut p = Pair::new(CLEAN, config);
    let quiet = Instant::now();
    until("several timeouts", || {
        p.pump();
        quiet.elapsed() > Duration::from_millis(1200)
    });
    assert!(p.at_server.disconnected().is_empty() && p.at_client.disconnected().is_empty());
    p.proxy.conditions.loss = 100;
    until("timeout", || {
        p.pump();
        !p.at_server.disconnected().is_empty() && !p.at_client.disconnected().is_empty()
    });
}

#[test]
fn connecting_to_nothing_times_out() {
    let silent = raw();
    let config =
        UdpConfig { handshake_timeout: Duration::from_millis(200), handshake_retry: Duration::from_millis(30), ..Default::default() };
    let mut client = UdpTransport::connect(silent.local_addr().unwrap(), config).unwrap();
    let mut log = Log::default();
    until("give up", || {
        drain(&mut client, &mut log.0);
        !log.0.is_empty()
    });
    assert_eq!(log.disconnected(), [SERVER]);
    let mut buf = [0; 2048];
    let mut hellos = 0;
    while silent.recv_from(&mut buf).is_ok() {
        hellos += 1;
    }
    assert!(hellos > 1, "lost requests are repeated");
}

// What follows talks the wire format by hand, as an attacker would.

fn packet(kind: u8, id: u64, body: &[u8], len: usize) -> Vec<u8> {
    let mut v = vec![b'E', b'U', 1, kind];
    v.extend_from_slice(&id.to_le_bytes());
    v.extend_from_slice(body);
    v.resize(len.max(v.len()), 0);
    v
}

struct Attacker {
    socket: UdpSocket,
    server: SocketAddr,
    sent: usize,
    received: usize,
    log: Log,
}

impl Attacker {
    fn new(server: &UdpTransport) -> Self {
        Self { socket: raw(), server: server.local_addr().unwrap(), sent: 0, received: 0, log: Log::default() }
    }

    fn send(&mut self, data: &[u8]) {
        self.sent += data.len();
        self.socket.send_to(data, self.server).unwrap();
    }

    /// Send and let the server answer. A marker Hello after `data` shows when it got that far.
    fn exchange(&mut self, server: &mut UdpTransport, data: &[u8]) -> Vec<Vec<u8>> {
        self.send(data);
        let marker = u64::MAX - self.sent as u64;
        self.send(&packet(1, 0, &marker.to_le_bytes(), 64));
        let mut replies = Vec::new();
        let mut buf = [0; 2048];
        until("reply", || {
            drain(server, &mut self.log.0);
            while let Ok((n, _)) = self.socket.recv_from(&mut buf) {
                self.received += n;
                if buf[3] == 2 && buf[12..20] == marker.to_le_bytes() {
                    return true;
                }
                replies.push(buf[..n].to_vec());
            }
            false
        });
        replies
    }

    /// The Response this address may send.
    fn response(&mut self, server: &mut UdpTransport, nonce: u64) -> Vec<u8> {
        let replies = self.exchange(server, &packet(1, 0, &nonce.to_le_bytes(), 64));
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0][3], 2);
        packet(3, 0, &replies[0][12..], 64)
    }
}

#[test]
fn only_a_fresh_cookie_from_its_own_address_connects() {
    let config = UdpConfig { cookie_lifetime: Duration::from_secs(1), ..Default::default() };
    let mut server = UdpTransport::listen(local(), config).unwrap();
    let mut a = Attacker::new(&server);
    let mut other = Attacker::new(&server);
    let good = a.response(&mut server, 1);

    // every part of the cookie, its slot and its nonce are covered
    for byte in 12..44 {
        let mut bad = good.clone();
        bad[byte] ^= 1;
        assert!(a.exchange(&mut server, &bad).is_empty(), "byte {byte}");
    }
    assert!(other.exchange(&mut server, &good).is_empty(), "another address");
    assert!(a.log.0.is_empty() && other.log.0.is_empty());

    let accept = a.exchange(&mut server, &good);
    assert_eq!(accept.len(), 1);
    assert_eq!(accept[0][3], 4);
    let id = u64::from_le_bytes(accept[0][4..12].try_into().unwrap());
    assert_eq!(a.log.connected().len(), 1);
    // a repeat means the accept was lost: same answer, no second connection
    assert_eq!(a.exchange(&mut server, &good), accept);
    assert_eq!(a.log.connected().len(), 1);

    // a goodbye with another id, or from elsewhere, is ignored
    a.exchange(&mut server, &packet(6, id ^ 1, &[], 12));
    other.exchange(&mut server, &packet(6, id, &[], 12));
    assert!(a.log.disconnected().is_empty() && other.log.disconnected().is_empty());
    a.exchange(&mut server, &packet(6, id, &[], 12));
    assert_eq!(a.log.disconnected().len(), 1);

    assert!(a.exchange(&mut server, &good).is_empty(), "replayed after the connection ended");
    assert_eq!(a.log.connected().len(), 1);

    let stale = a.response(&mut server, 2);
    let made = Instant::now();
    until("cookie expiry", || made.elapsed() > Duration::from_millis(1100));
    assert!(a.exchange(&mut server, &stale).is_empty(), "expired");
    assert_eq!(a.log.connected().len(), 1);
}

#[test]
fn nothing_is_amplified_before_validation() {
    let mut server = UdpTransport::listen(local(), UdpConfig::default()).unwrap();
    let mut a = Attacker::new(&server);
    let mut log = Log::default();
    let mut rng = Rng(3);
    // every kind at every length, then a marker so that all of it has been handled
    for len in [0, 1, 4, 11, 12, 20, 29, 44, 63, 64, 65, 200, 1200, 1201, 2000] {
        for kind in 0..8 {
            let mut data = packet(kind, rng.next(), &rng.next().to_le_bytes(), 12);
            data.resize(len, 0);
            let (sent, received) = (a.sent, a.received);
            let replies = a.exchange(&mut server, &data);
            assert!(replies.len() <= 1);
            assert!(a.received - received <= a.sent - sent, "kind {kind}, {len} bytes");
            assert!(replies.is_empty() || (kind == 1 && len == 64), "kind {kind}, {len} bytes got {replies:?}");
        }
    }
    drain(&mut server, &mut log.0);
    assert!(log.0.is_empty() && a.log.0.is_empty());
    assert!(a.received < a.sent);
}

#[test]
fn garbage_is_ignored() {
    let mut p = Pair::new(CLEAN, UdpConfig::default());
    let server_addr = p.server.local_addr().unwrap();
    let mut a = Attacker::new(&p.server);
    let good = a.response(&mut p.server, 5);
    let accept = a.exchange(&mut p.server, &good);
    let id = u64::from_le_bytes(accept[0][4..12].try_into().unwrap());

    // strangers at the server's and, through the proxy, at the client's door; a validated client
    // with nonsense under its own id
    let stranger = raw();
    let client_addr = *p.proxy.upstream.keys().next().unwrap();
    let mut rng = Rng(11);
    for i in 0..3000u32 {
        let len = (rng.next() % 1300) as usize;
        let mut data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if i % 2 == 0 && len >= 4 {
            data[..3].copy_from_slice(b"EU\x01");
            data[3] %= 8;
        }
        stranger.send_to(&data, server_addr).unwrap();
        stranger.send_to(&data, client_addr).unwrap();
        if len >= 13 {
            data[..3].copy_from_slice(b"EU\x01");
            data[3] = 5;
            data[4..12].copy_from_slice(&id.to_le_bytes());
            data[12] %= 5;
            a.socket.send_to(&data, server_addr).unwrap();
        }
        if i % 16 == 0 {
            p.pump();
            drain(&mut p.server, &mut a.log.0);
        }
    }
    p.client.send(SERVER, Channel::Control, numbered(1, 100)).unwrap();
    until("still works", || {
        p.pump();
        p.at_server
            .0
            .iter()
            .any(|e| matches!(e, TransportEvent::Packet(peer, Channel::Control, d) if *peer == p.peer && *d == numbered(1, 100)))
    });
    assert!(p.at_client.disconnected().is_empty() && p.at_server.disconnected().is_empty());
}

#[test]
fn peers_are_bounded() {
    // all from one address, which takes nothing from itself
    let config = UdpConfig { max_peers: 2, ..Default::default() };
    let mut server = UdpTransport::listen(local(), config).unwrap();
    let mut attackers: Vec<Attacker> = (0..3).map(|_| Attacker::new(&server)).collect();
    let accepted: Vec<usize> = attackers
        .iter_mut()
        .enumerate()
        .map(|(i, a)| {
            let response = a.response(&mut server, i as u64);
            a.exchange(&mut server, &response).len()
        })
        .collect();
    assert_eq!(accepted, [1, 1, 0]);
}

/// An address of its own on the loopback network, which Linux routes as a whole.
#[cfg(target_os = "linux")]
fn flooder(server: &UdpTransport) -> Attacker {
    let socket = UdpSocket::bind("127.0.0.2:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    Attacker { socket, ..Attacker::new(server) }
}

/// Handshakes from one address, each from a new port. Returns those that got in.
#[cfg(target_os = "linux")]
fn flood(server: &mut UdpTransport, n: u64) -> Vec<(Attacker, Vec<u8>)> {
    (0..n)
        .filter_map(|i| {
            let mut a = flooder(server);
            let response = a.response(server, i);
            (!a.exchange(server, &response).is_empty()).then_some((a, response))
        })
        .collect()
}

/// An honest client from 127.0.0.1 gets in; returns what the server saw meanwhile.
#[cfg(target_os = "linux")]
fn connect_one(server: &mut UdpTransport) -> Log {
    let mut client = UdpTransport::connect(server.local_addr().unwrap(), UdpConfig::default()).unwrap();
    let (mut at_server, mut at_client) = (Log::default(), Log::default());
    until("the other client connects", || {
        drain(server, &mut at_server.0);
        drain(&mut client, &mut at_client.0);
        !at_client.connected().is_empty()
    });
    at_server
}

#[cfg(target_os = "linux")]
#[test]
fn one_address_cannot_use_up_the_handshakes() {
    // its own share is all it gets
    let config = UdpConfig { max_cookies: 8, max_cookies_per_ip: 4, ..Default::default() };
    let mut server = UdpTransport::listen(local(), config).unwrap();
    assert_eq!(flood(&mut server, 20).len(), 4);
    connect_one(&mut server);

    // and where it got everything, it gives one up; that one cannot be replayed
    let config = UdpConfig { max_cookies: 4, max_cookies_per_ip: 100, ..Default::default() };
    let mut server = UdpTransport::listen(local(), config).unwrap();
    let mut got_in = flood(&mut server, 20);
    assert_eq!(got_in.len(), 4);
    connect_one(&mut server);
    let (first, response) = &mut got_in[0];
    let id_of = |replies: &[Vec<u8>]| replies.first().map(|r| r[4..12].to_vec());
    let accept = first.exchange(&mut server, response);
    let id: u64 = u64::from_le_bytes(id_of(&accept).expect("still connected").try_into().unwrap());
    first.exchange(&mut server, &packet(6, id, &[], 12));
    assert!(first.exchange(&mut server, response).is_empty(), "replayed after its cookie was forgotten");
}

#[cfg(target_os = "linux")]
#[test]
fn one_address_cannot_take_every_connection() {
    let config = UdpConfig { max_peers: 6, max_peers_per_ip: 4, ..Default::default() };
    let mut server = UdpTransport::listen(local(), config).unwrap();
    assert_eq!(flood(&mut server, 10).len(), 4);

    let config = UdpConfig { max_peers: 3, ..Default::default() };
    let mut server = UdpTransport::listen(local(), config).unwrap();
    assert_eq!(flood(&mut server, 10).len(), 3);
    let log = connect_one(&mut server);
    assert_eq!(log.disconnected(), [PeerId(3)], "the newest of the address holding the most");
    assert_eq!(log.connected().len(), 1);
}

fn until_frame(start: Instant, frame: u32, proxy: &mut Proxy) {
    let at = start + Duration::from_secs_f64(DT) * frame;
    until("frame", || {
        proxy.pump();
        Instant::now() >= at
    });
}

#[test]
fn a_session_replicates_a_world_over_a_bad_link() {
    let transport = UdpTransport::listen(local(), UdpConfig::default()).unwrap();
    let mut proxy = Proxy::new(transport.local_addr().unwrap(), LOSSY);

    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Move>::server(transport, Config::default())).unwrap();
    register(&mut server, Replicate::LATEST);
    server.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(), Health { hp: 100, ..Default::default() }))).unwrap();
    // enough that the full snapshot is many datagrams
    let entities: Vec<Entity> = (0..400)
        .map(|i| {
            server.world_mut().spawn((Replicated, Transform::from_position(vec2(i as f32, 0.0)), Health { hp: i, ..Default::default() }))
        })
        .collect();

    let mut client = headless();
    let transport = UdpTransport::connect(proxy.addr(), UdpConfig::default()).unwrap();
    client.add_plugin(MultiplayerPlugin::<Move>::client(transport, Config::default())).unwrap();
    register(&mut client, Replicate::LATEST);

    let start = Instant::now();
    let mut frame = 0;
    let mut step = |server: &mut Engine, client: &mut Engine, proxy: &mut Proxy| {
        frame += 1;
        assert!(start.elapsed() < LIMIT, "session timed out");
        server.run_frames(1, DT);
        client.run_frames(1, DT);
        until_frame(start, frame, proxy);
    };
    let session = |client: &Engine| {
        let s = client.resources().get::<ClientSession<Move>>().unwrap();
        (s.status(), s.avatar())
    };
    let same = |server: &Engine, client: &Engine| {
        let want = picture(server);
        want.len() == 401 && picture(client) == want
    };
    while !same(&server, &client) {
        step(&mut server, &mut client, &mut proxy);
    }
    assert_eq!(session(&client).0, ClientStatus::Playing);
    assert!(session(&client).1.is_some());

    for &e in entities.iter().step_by(3) {
        server.world_mut().despawn(e).unwrap();
    }
    for &e in entities.iter().skip(1).step_by(3) {
        server.world_mut().get::<&mut Health>(e).unwrap().hp += 1000;
    }
    let want = picture(&server);
    assert!(want.len() < 401);
    while picture(&client) != want {
        step(&mut server, &mut client, &mut proxy);
    }
    assert!(proxy.dropped > 0);

    // the client is not polled again, and the server must not need its idle timeout to notice
    client.resources_mut().get_mut::<ClientSession<Move>>().unwrap().disconnect();
    let left = Instant::now();
    while server.resources().get::<ServerSession<Move>>().unwrap().clients().next().is_some() {
        step(&mut server, &mut client, &mut proxy);
    }
    assert!(left.elapsed() < Config::default().idle_timeout / 2, "{:?}", left.elapsed());
}
