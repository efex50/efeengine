//! A server and two clients in one process over own UDP, encrypted `renet`, and WebSocket through
//! fault proxies that delay every packet by 150 ms each way (300 ms round trip) with jitter,
//! loss (for UDP/renet), optional duplication and reordering, and ordered retransmit stalls (for
//! WebSocket/TCP).

#![allow(clippy::disallowed_methods, clippy::disallowed_types)] // a test drives real sockets, threads and clocks
#![cfg(all(feature = "client", feature = "server", not(target_family = "wasm")))]

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::renet::{
    LocalTokenConfig, RenetClientConfig, RenetClientTransport, RenetLimits, RenetServerConfig, RenetServerTransport, ServerKey,
    local_connect_token,
};
use efeengine_multiplayer::{ClientSession, ClientStats, ClientStatus, MultiplayerPlugin};
use net_game::client::{self, Steer};
use net_game::server::{self, Endpoint, Kind};
use net_game::{Input, Player, SPEED};

const DT: f64 = 1.0 / 60.0;
const DELAY: Duration = Duration::from_millis(150);
/// Added to or taken from the delay, evenly spread, so datagrams also overtake each other.
const JITTER: Duration = Duration::from_millis(30);
const LOSS_PERCENT: u64 = 5;
const PROTOCOL_ID: u64 = 0xEFE1_2027_0001;
const JOIN_TIMEOUT: Duration = Duration::from_secs(40);

/// Deterministic splitmix64 PRNG for fault injection.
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
        percent > 0 && self.next() % 100 < percent
    }
}

/// Fault parameters applied to each forwarded UDP datagram in both directions.
#[derive(Clone, Copy, Debug)]
struct FaultConfig {
    delay: Duration,
    jitter: Duration,
    loss: u64,
    duplicate: u64,
    /// Probability that a datagram is held back by `reorder_delay` so later ones overtake it.
    reorder: u64,
    reorder_delay: Duration,
    seed: u64,
}

const ROUGH_UDP: FaultConfig = FaultConfig {
    delay: DELAY,
    jitter: JITTER,
    loss: LOSS_PERCENT,
    duplicate: 0,
    reorder: 0,
    reorder_delay: Duration::ZERO,
    seed: 0x9E37_79B9_7F4A_7C15,
};

const ROUGH_UDP_FULL: FaultConfig = FaultConfig {
    delay: DELAY,
    jitter: JITTER,
    loss: LOSS_PERCENT,
    duplicate: 5,
    reorder: 10,
    reorder_delay: Duration::from_millis(40),
    seed: 0xD1B5_4A32_D192_ED03,
};

#[derive(Default)]
struct Counters {
    stop: AtomicBool,
    forwarded: AtomicUsize,
    dropped: AtomicUsize,
    duplicated: AtomicUsize,
    reordered: AtomicUsize,
}

struct Proxy {
    addr: SocketAddr,
    counters: Arc<Counters>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn udp_socket() -> UdpSocket {
    let s = UdpSocket::bind("127.0.0.1:0").expect("bind udp");
    s.set_nonblocking(true).expect("nonblocking");
    s
}

impl Proxy {
    fn start(server: SocketAddr, faults: FaultConfig) -> Self {
        let front = udp_socket();
        let addr = front.local_addr().expect("proxy addr");
        let counters = Arc::new(Counters::default());
        let shared = counters.clone();
        let thread = std::thread::spawn(move || run_udp_proxy(front, server, faults, &shared));
        Self { addr, counters, thread: Some(thread) }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.counters.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run_udp_proxy(front: UdpSocket, server: SocketAddr, faults: FaultConfig, counters: &Counters) {
    let mut upstream: BTreeMap<SocketAddr, UdpSocket> = BTreeMap::new();
    let mut queue: Vec<(Instant, SocketAddr, bool, Vec<u8>)> = Vec::new();
    let mut rng = Rng(faults.seed);
    let mut buf = [0u8; 4096];
    let jitter_span = (2 * faults.jitter.as_micros() as u64).saturating_add(1);
    while !counters.stop.load(Ordering::Relaxed) {
        let mut arrived = Vec::new();
        while let Ok((len, client)) = front.recv_from(&mut buf) {
            upstream.entry(client).or_insert_with(udp_socket);
            arrived.push((client, true, buf[..len].to_vec()));
        }
        for (&client, s) in &upstream {
            while let Ok((len, _)) = s.recv_from(&mut buf) {
                arrived.push((client, false, buf[..len].to_vec()));
            }
        }
        let now = Instant::now();
        for (client, up, data) in arrived {
            if rng.chance(faults.loss) {
                counters.dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let dup = rng.chance(faults.duplicate);
            if dup {
                counters.duplicated.fetch_add(1, Ordering::Relaxed);
            }
            for _ in 0..=u8::from(dup) {
                let jitter = Duration::from_micros(rng.next() % jitter_span);
                let mut delay = faults.delay.saturating_sub(faults.jitter) + jitter;
                if rng.chance(faults.reorder) {
                    delay += faults.reorder_delay;
                    counters.reordered.fetch_add(1, Ordering::Relaxed);
                }
                queue.push((now + delay, client, up, data.clone()));
            }
        }
        let now = Instant::now();
        queue.sort_by_key(|q| q.0);
        let due = queue.iter().take_while(|q| q.0 <= now).count();
        for (_, client, up, data) in queue.drain(..due) {
            let _ = if up { upstream[&client].send_to(&data, server) } else { front.send_to(&data, client) };
            counters.forwarded.fetch_add(1, Ordering::Relaxed);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Ordered TCP fault proxy for WebSocket: applies delay + jitter monotonically (preserving stream
/// order) and injects occasional extra head-of-line stalls to model TCP retransmission.
#[derive(Default)]
struct TcpCounters {
    stop: AtomicBool,
    forwarded_bytes: AtomicUsize,
    stalled_chunks: AtomicUsize,
}

struct TcpProxy {
    addr: SocketAddr,
    counters: Arc<TcpCounters>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct TcpPipe {
    client: TcpStream,
    upstream: TcpStream,
    to_upstream: VecDeque<(Instant, Vec<u8>)>,
    to_client: VecDeque<(Instant, Vec<u8>)>,
    out_upstream: VecDeque<u8>,
    out_client: VecDeque<u8>,
    last_up: Instant,
    last_down: Instant,
}

#[derive(Clone, Copy)]
struct TcpFaults {
    delay: Duration,
    jitter: Duration,
    stall_pct: u64,
    stall_delay: Duration,
    seed: u64,
}

impl TcpProxy {
    fn start(server: SocketAddr, faults: TcpFaults) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind tcp proxy");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("tcp proxy addr");
        let counters = Arc::new(TcpCounters::default());
        let shared = counters.clone();
        let thread = std::thread::spawn(move || run_tcp_proxy(listener, server, faults, &shared));
        Self { addr, counters, thread: Some(thread) }
    }
}

impl Drop for TcpProxy {
    fn drop(&mut self) {
        self.counters.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn flush_bytes(stream: &mut TcpStream, pending: &mut VecDeque<u8>, counters: &TcpCounters) -> bool {
    while !pending.is_empty() {
        let (a, b) = pending.as_slices();
        let chunk = if a.is_empty() { b } else { a };
        match stream.write(chunk) {
            Ok(0) => return false,
            Ok(n) => {
                pending.drain(..n);
                counters.forwarded_bytes.fetch_add(n, Ordering::Relaxed);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(_) => return false,
        }
    }
    true
}

fn run_tcp_proxy(listener: TcpListener, server: SocketAddr, faults: TcpFaults, counters: &TcpCounters) {
    let mut pipes: Vec<TcpPipe> = Vec::new();
    let mut rng = Rng(faults.seed);
    let mut buf = [0u8; 8192];
    let jitter_span = (2 * faults.jitter.as_micros() as u64).saturating_add(1);
    while !counters.stop.load(Ordering::Relaxed) {
        while let Ok((client, _)) = listener.accept() {
            let _ = client.set_nonblocking(true);
            let _ = client.set_nodelay(true);
            if let Ok(upstream) = TcpStream::connect(server) {
                let _ = upstream.set_nonblocking(true);
                let _ = upstream.set_nodelay(true);
                let now = Instant::now();
                pipes.push(TcpPipe {
                    client,
                    upstream,
                    to_upstream: VecDeque::new(),
                    to_client: VecDeque::new(),
                    out_upstream: VecDeque::new(),
                    out_client: VecDeque::new(),
                    last_up: now,
                    last_down: now,
                });
            }
        }
        let now = Instant::now();
        pipes.retain_mut(|pipe| {
            let mut alive = true;
            loop {
                match pipe.client.read(&mut buf) {
                    Ok(0) => {
                        alive = false;
                        break;
                    }
                    Ok(n) => {
                        let jit = Duration::from_micros(rng.next() % jitter_span);
                        let mut due = now + faults.delay.saturating_sub(faults.jitter) + jit;
                        if rng.chance(faults.stall_pct) {
                            due += faults.stall_delay;
                            counters.stalled_chunks.fetch_add(1, Ordering::Relaxed);
                        }
                        due = due.max(pipe.last_up);
                        pipe.last_up = due;
                        pipe.to_upstream.push_back((due, buf[..n].to_vec()));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        alive = false;
                        break;
                    }
                }
            }
            loop {
                match pipe.upstream.read(&mut buf) {
                    Ok(0) => {
                        alive = false;
                        break;
                    }
                    Ok(n) => {
                        let jit = Duration::from_micros(rng.next() % jitter_span);
                        let mut due = now + faults.delay.saturating_sub(faults.jitter) + jit;
                        if rng.chance(faults.stall_pct) {
                            due += faults.stall_delay;
                            counters.stalled_chunks.fetch_add(1, Ordering::Relaxed);
                        }
                        due = due.max(pipe.last_down);
                        pipe.last_down = due;
                        pipe.to_client.push_back((due, buf[..n].to_vec()));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        alive = false;
                        break;
                    }
                }
            }
            while pipe.to_upstream.front().is_some_and(|(due, _)| *due <= now) {
                if let Some((_, data)) = pipe.to_upstream.pop_front() {
                    pipe.out_upstream.extend(data);
                }
            }
            while pipe.to_client.front().is_some_and(|(due, _)| *due <= now) {
                if let Some((_, data)) = pipe.to_client.pop_front() {
                    pipe.out_client.extend(data);
                }
            }
            alive &= flush_bytes(&mut pipe.upstream, &mut pipe.out_upstream, counters);
            alive &= flush_bytes(&mut pipe.client, &mut pipe.out_client, counters);
            alive
        });
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn headless() -> Engine {
    Engine::with_config(EngineConfig { headless: true, ..EngineConfig::default() }).expect("headless")
}

fn connect_standard(transport: &str, addr: SocketAddr, name: &str) -> Engine {
    let mut engine = headless();
    let options = client::Options {
        transport: transport.into(),
        connect: addr.to_string(),
        name: name.into(),
        bot: false,
        until_coins: 0,
        seconds: 0.0,
        issuer: None,
        room_id: 1,
    };
    client::setup(&mut engine, &options, true).expect("client setup");
    engine.insert_resource(Steer(Vec2::ZERO));
    engine
}

fn connect_renet(key: &ServerKey, client_id: u64, proxy_addr: SocketAddr) -> Engine {
    let token = local_connect_token(
        key,
        LocalTokenConfig {
            protocol_id: PROTOCOL_ID,
            client_id,
            expire_seconds: 60,
            timeout_seconds: 30,
            server_addresses: vec![proxy_addr],
            user_data: None,
            current_time: None,
        },
    )
    .expect("token");
    let transport = RenetClientTransport::connect(RenetClientConfig {
        bind: "127.0.0.1:0".parse().expect("bind"),
        token,
        limits: RenetLimits::default(),
    })
    .expect("renet client");
    let mut engine = headless();
    engine.add_plugin(MultiplayerPlugin::<Input>::client(transport, net_game::config(1))).expect("plugin");
    net_game::register(&mut engine).expect("register");
    engine.insert_resource(Steer(Vec2::ZERO));
    engine
}

fn server_options() -> server::Options {
    server::Options { listen: Vec::new(), max_players: 2, coins: 0, seed: 1, seconds: 0.0 }
}

fn setup_renet_world(faults: FaultConfig) -> (World, Proxy) {
    let key = ServerKey::generate().expect("key");
    let probe = UdpSocket::bind("127.0.0.1:0").expect("reserve server port");
    let server_addr = probe.local_addr().expect("server addr");
    let proxy = Proxy::start(server_addr, faults);
    drop(probe);
    let server_transport = RenetServerTransport::bind(RenetServerConfig {
        bind: server_addr,
        public_addresses: vec![proxy.addr],
        protocol_id: PROTOCOL_ID,
        max_clients: 2,
        private_key: key.clone(),
        limits: RenetLimits::default(),
    })
    .expect("renet server");
    let mut server = headless();
    server::setup_with(&mut server, server_transport, &server_options()).expect("server setup");
    // Attach the LocalInput writer used by `Steer` in `rough_network`.
    let clients = [connect_renet(&key, 1, proxy.addr), connect_renet(&key, 2, proxy.addr)];
    (World { server, clients, next: Instant::now(), renet_steer: true }, proxy)
}

struct World {
    server: Engine,
    clients: [Engine; 2],
    next: Instant,
    renet_steer: bool,
}

impl World {
    /// One 60 Hz frame of everybody, paced in real time without burst catch-up after pauses.
    fn frame(&mut self) {
        self.server.run_frames(1, DT);
        for c in &mut self.clients {
            c.run_frames(1, DT);
        }
        self.next += Duration::from_secs_f64(DT);
        let now = Instant::now();
        match self.next.checked_duration_since(now) {
            Some(wait) => std::thread::sleep(wait),
            None => self.next = now,
        }
    }

    fn steer(&mut self, directions: [Vec2; 2]) {
        for ((i, c), dir) in self.clients.iter_mut().enumerate().zip(directions) {
            if self.renet_steer {
                let name = if i == 0 { "ann" } else { "ben" };
                c.insert_resource(efeengine_multiplayer::LocalInput(Input { dir, buttons: 0, name: net_game::name_bytes(name) }));
            } else {
                c.insert_resource(Steer(dir));
            }
        }
    }
}

fn positions(engine: &Engine) -> BTreeMap<String, Vec2> {
    engine.world().query::<(&Player, &Transform)>().iter().map(|(p, t)| (p.display_name(), t.position)).collect()
}

fn session(engine: &Engine) -> (ClientStatus, Option<Vec2>, ClientStats) {
    let s = engine.resources().get::<ClientSession<Input>>().expect("session");
    let own = s.avatar().and_then(|e| engine.world().get::<&Transform>(e).ok().map(|t| t.position));
    (s.status(), own, s.stats())
}

fn client_tick(engine: &Engine) -> u32 {
    engine.resources().get::<ClientSession<Input>>().expect("session").tick()
}

fn run_scenario(label: &str, mut world: World, proxy_summary: impl FnOnce()) {
    world.steer([Vec2::ZERO; 2]);
    let deadline = Instant::now() + JOIN_TIMEOUT;
    while !world.clients.iter().all(|c| {
        let (status, own, _) = session(c);
        status == ClientStatus::Playing && own.is_some() && positions(c).len() == 2
    }) {
        world.frame();
        assert!(Instant::now() < deadline, "{label}: no join: {:?}", world.clients.each_ref().map(|c| session(c).0));
    }
    for _ in 0..90 {
        world.frame();
    }
    let joined = world.clients.each_ref().map(|c| session(c).2);

    // Reaction: nothing about this input can reach the server and come back within a few frames.
    let before = session(&world.clients[0]).1.expect("ann position");
    let on_server = positions(&world.server)["ann"];
    world.steer([Vec2::Y, -Vec2::Y]);
    // Counted in the client's own ticks: a frame in which its clock waits for the server has none.
    let first_tick = client_tick(&world.clients[0]);
    let mut frames = 0;
    while session(&world.clients[0]).1.expect("ann position") == before {
        world.frame();
        frames += 1;
        let ticks = client_tick(&world.clients[0]).wrapping_sub(first_tick);
        let stats = session(&world.clients[0]).2;
        assert!(ticks <= 3 && frames <= 20, "{label}: no predicted movement after {ticks} ticks, {frames} frames: {stats:?}");
    }
    if frames > 3 {
        println!("{label}: moved after {frames} frames, {:?}", session(&world.clients[0]).2);
    }
    assert_eq!(positions(&world.server)["ann"], on_server, "{label}: the server cannot know yet");

    // Eight seconds of turning; a jump longer than a few steps would be a visible correction.
    let mut last = session(&world.clients[0]).1.expect("ann position");
    let mut largest_step = 0.0_f32;
    let turns = [Vec2::X, -Vec2::Y, -Vec2::X, Vec2::Y];
    for i in 0..480 {
        let dir = turns[(i / 40) % turns.len()];
        world.steer([dir, -dir]);
        world.frame();
        let now = session(&world.clients[0]).1.expect("ann position");
        largest_step = largest_step.max(now.distance(last));
        last = now;
    }
    world.steer([Vec2::ZERO; 2]);
    for _ in 0..150 {
        world.frame();
    }

    let server_view = positions(&world.server);
    let views = world.clients.each_ref().map(positions);
    let step = SPEED * DT as f32;
    println!("=== {label} ===");
    proxy_summary();
    println!("own player moved after {frames} frame(s); largest step {largest_step:.2} units (a normal one is {step:.2})");
    for (name, (c, at_join)) in ["ann", "ben"].iter().zip(world.clients.iter().zip(joined)) {
        let stats = session(c).2;
        println!(
            "{name}: {} snapshots, {} corrections ({} of them after joining)",
            stats.snapshots,
            stats.corrections,
            stats.corrections - at_join.corrections
        );
    }
    for (name, at) in &server_view {
        println!("{name}: server {at}, ann sees {}, ben sees {}", views[0][name], views[1][name]);
        for view in &views {
            assert!(view[name].distance(*at) < 0.5, "{label}: {name}: {} != {at}", view[name]);
        }
    }
    for c in &world.clients {
        assert_eq!(session(c).0, ClientStatus::Playing, "{label}: client disconnected");
    }
}

fn print_udp_counters(proxy: &Proxy) {
    println!(
        "udp proxy: {} forwarded, {} dropped, {} duplicated, {} reordered",
        proxy.counters.forwarded.load(Ordering::Relaxed),
        proxy.counters.dropped.load(Ordering::Relaxed),
        proxy.counters.duplicated.load(Ordering::Relaxed),
        proxy.counters.reordered.load(Ordering::Relaxed)
    );
}

#[test]
fn at_150_ms_latency_and_5_percent_loss_the_own_player_reacts_at_once_and_all_converge() {
    let mut server = headless();
    let options =
        server::Options { listen: vec![Endpoint { kind: Kind::Udp, addr: "127.0.0.1:0".parse().expect("addr") }], ..server_options() };
    let bound = server::setup(&mut server, &options).expect("server setup");
    let proxy = Proxy::start(bound[0].addr, ROUGH_UDP);
    let clients = [connect_standard("udp", proxy.addr, "ann"), connect_standard("udp", proxy.addr, "ben")];
    let world = World { server, clients, next: Instant::now(), renet_steer: false };
    run_scenario("udp 150ms +-30ms 5% loss", world, || print_udp_counters(&proxy));
    assert!(proxy.counters.dropped.load(Ordering::Relaxed) > 0);
}

#[test]
fn udp_with_loss_duplication_and_reordering_converges() {
    let mut server = headless();
    let options =
        server::Options { listen: vec![Endpoint { kind: Kind::Udp, addr: "127.0.0.1:0".parse().expect("addr") }], ..server_options() };
    let bound = server::setup(&mut server, &options).expect("server setup");
    let proxy = Proxy::start(bound[0].addr, ROUGH_UDP_FULL);
    let clients = [connect_standard("udp", proxy.addr, "ann"), connect_standard("udp", proxy.addr, "ben")];
    let world = World { server, clients, next: Instant::now(), renet_steer: false };
    run_scenario("udp 150ms +-30ms 5% loss 5% dup 10% reorder", world, || print_udp_counters(&proxy));
    assert!(proxy.counters.dropped.load(Ordering::Relaxed) > 0);
    assert!(proxy.counters.duplicated.load(Ordering::Relaxed) > 0);
    assert!(proxy.counters.reordered.load(Ordering::Relaxed) > 0);
}

#[test]
fn renet_at_150_ms_latency_and_5_percent_loss_reacts_at_once_and_converges() {
    let (world, proxy) = setup_renet_world(ROUGH_UDP);
    run_scenario("renet 150ms +-30ms 5% loss", world, || print_udp_counters(&proxy));
    assert!(proxy.counters.dropped.load(Ordering::Relaxed) > 0);
}

#[test]
fn renet_with_loss_duplication_and_reordering_converges() {
    let (world, proxy) = setup_renet_world(ROUGH_UDP_FULL);
    run_scenario("renet 150ms +-30ms 5% loss 5% dup 10% reorder", world, || print_udp_counters(&proxy));
    assert!(proxy.counters.dropped.load(Ordering::Relaxed) > 0);
    assert!(proxy.counters.duplicated.load(Ordering::Relaxed) > 0);
    assert!(proxy.counters.reordered.load(Ordering::Relaxed) > 0);
}

#[test]
fn websocket_at_150_ms_latency_jitter_and_retransmit_stalls_converges() {
    let mut server = headless();
    let options =
        server::Options { listen: vec![Endpoint { kind: Kind::Ws, addr: "127.0.0.1:0".parse().expect("addr") }], ..server_options() };
    let bound = server::setup(&mut server, &options).expect("server setup");
    let proxy = TcpProxy::start(
        bound[0].addr,
        TcpFaults { delay: DELAY, jitter: JITTER, stall_pct: LOSS_PERCENT, stall_delay: DELAY, seed: 0x9E37_79B9_7F4A_7C15 },
    );
    let clients = [connect_standard("ws", proxy.addr, "ann"), connect_standard("ws", proxy.addr, "ben")];
    let world = World { server, clients, next: Instant::now(), renet_steer: false };
    run_scenario("websocket 150ms +-30ms ordered + 5% 150ms stall", world, || {
        println!(
            "tcp proxy: {} bytes forwarded, {} stalled chunks",
            proxy.counters.forwarded_bytes.load(Ordering::Relaxed),
            proxy.counters.stalled_chunks.load(Ordering::Relaxed)
        );
    });
    assert!(proxy.counters.forwarded_bytes.load(Ordering::Relaxed) > 0);
    assert!(proxy.counters.stalled_chunks.load(Ordering::Relaxed) > 0);
}
