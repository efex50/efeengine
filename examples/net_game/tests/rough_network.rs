//! A server and two clients in one process, over UDP through a proxy that delays every datagram
//! by 150 ms each way (300 ms round trip) with jitter and drops 5% of them.

#![allow(clippy::disallowed_methods, clippy::disallowed_types)] // a test drives real processes, threads and clocks
#![cfg(all(feature = "client", feature = "server", not(target_family = "wasm")))]

use std::collections::BTreeMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use efeengine_core::prelude::*;
use efeengine_multiplayer::{ClientSession, ClientStats, ClientStatus};
use net_game::client::{self, Steer};
use net_game::server::{self, Endpoint, Kind};
use net_game::{Input, Player, SPEED};

const DT: f64 = 1.0 / 60.0;
const DELAY: Duration = Duration::from_millis(150);
/// Added to or taken from the delay, evenly spread, so datagrams also overtake each other.
const JITTER: Duration = Duration::from_millis(30);
const LOSS_PERCENT: u64 = 5;

#[derive(Default)]
struct Counters {
    stop: AtomicBool,
    forwarded: AtomicUsize,
    dropped: AtomicUsize,
}

struct Proxy {
    addr: SocketAddr,
    counters: Arc<Counters>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn socket() -> UdpSocket {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    s.set_nonblocking(true).unwrap();
    s
}

impl Proxy {
    fn start(server: SocketAddr) -> Self {
        let front = socket();
        let addr = front.local_addr().unwrap();
        let counters = Arc::new(Counters::default());
        let shared = counters.clone();
        let thread = std::thread::spawn(move || run_proxy(front, server, &shared));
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

fn run_proxy(front: UdpSocket, server: SocketAddr, counters: &Counters) {
    // one socket towards the server per client
    let mut upstream: BTreeMap<SocketAddr, UdpSocket> = BTreeMap::new();
    // (due, client, towards the server, datagram)
    let mut queue: Vec<(Instant, SocketAddr, bool, Vec<u8>)> = Vec::new();
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut random = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut buf = [0; 2048];
    while !counters.stop.load(Ordering::Relaxed) {
        let mut arrived = Vec::new();
        while let Ok((len, client)) = front.recv_from(&mut buf) {
            upstream.entry(client).or_insert_with(socket);
            arrived.push((client, true, buf[..len].to_vec()));
        }
        for (&client, s) in &upstream {
            while let Ok((len, _)) = s.recv_from(&mut buf) {
                arrived.push((client, false, buf[..len].to_vec()));
            }
        }
        for (client, up, data) in arrived {
            if random(100) < LOSS_PERCENT {
                counters.dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let jitter = Duration::from_micros(random(2 * JITTER.as_micros() as u64));
            queue.push((Instant::now() + DELAY - JITTER + jitter, client, up, data));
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

fn headless() -> Engine {
    Engine::with_config(EngineConfig { headless: true, ..EngineConfig::default() }).unwrap()
}

fn connect(addr: SocketAddr, name: &str) -> Engine {
    let mut engine = headless();
    let options = client::Options {
        transport: "udp".into(),
        connect: addr.to_string(),
        name: name.into(),
        bot: false,
        until_coins: 0,
        seconds: 0.0,
        issuer: None,
        room_id: 1,
    };
    client::setup(&mut engine, &options, true).unwrap();
    engine.insert_resource(Steer(Vec2::ZERO));
    engine
}

struct World {
    server: Engine,
    clients: [Engine; 2],
    next: Instant,
}

impl World {
    /// One 60 Hz frame of everybody, in real time.
    fn frame(&mut self) {
        self.server.run_frames(1, DT);
        for c in &mut self.clients {
            c.run_frames(1, DT);
        }
        self.next += Duration::from_secs_f64(DT);
        std::thread::sleep(self.next.saturating_duration_since(Instant::now()));
    }

    fn steer(&mut self, directions: [Vec2; 2]) {
        for (c, dir) in self.clients.iter_mut().zip(directions) {
            c.insert_resource(Steer(dir));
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

#[test]
fn at_150_ms_latency_and_5_percent_loss_the_own_player_reacts_at_once_and_all_converge() {
    let mut server = headless();
    let options = server::Options {
        listen: vec![Endpoint { kind: Kind::Udp, addr: "127.0.0.1:0".parse().unwrap() }],
        max_players: 2,
        coins: 0,
        seed: 1,
        seconds: 0.0,
    };
    let bound = server::setup(&mut server, &options).unwrap();
    let proxy = Proxy::start(bound[0].addr);
    let clients = [connect(proxy.addr, "ann"), connect(proxy.addr, "ben")];
    let mut world = World { server, clients, next: Instant::now() };

    let deadline = Instant::now() + Duration::from_secs(20);
    while !world.clients.iter().all(|c| {
        let (status, own, _) = session(c);
        status == ClientStatus::Playing && own.is_some() && positions(c).len() == 2
    }) {
        world.frame();
        assert!(Instant::now() < deadline, "no join: {:?}", world.clients.each_ref().map(|c| session(c).0));
    }
    for _ in 0..90 {
        world.frame();
    }
    let joined = world.clients.each_ref().map(|c| session(c).2);

    // Reaction: nothing about this input can reach the server and come back within a few frames.
    let before = session(&world.clients[0]).1.unwrap();
    let on_server = positions(&world.server)["ann"];
    world.steer([Vec2::Y, -Vec2::Y]);
    let mut reaction = 0;
    while session(&world.clients[0]).1.unwrap() == before {
        world.frame();
        reaction += 1;
        assert!(reaction <= 3, "no predicted movement");
    }
    assert_eq!(positions(&world.server)["ann"], on_server, "the server cannot know yet");

    // Eight seconds of turning; a jump longer than a few steps would be a visible correction.
    let mut last = session(&world.clients[0]).1.unwrap();
    let mut largest_step = 0.0_f32;
    let turns = [Vec2::X, -Vec2::Y, -Vec2::X, Vec2::Y];
    for i in 0..480 {
        let dir = turns[(i / 40) % turns.len()];
        world.steer([dir, -dir]);
        world.frame();
        let now = session(&world.clients[0]).1.unwrap();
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
    println!(
        "proxy: {} datagrams forwarded, {} dropped",
        proxy.counters.forwarded.load(Ordering::Relaxed),
        proxy.counters.dropped.load(Ordering::Relaxed)
    );
    println!("own player moved after {reaction} frame(s); largest step {largest_step:.2} units (a normal one is {step:.2})");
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
            assert!(view[name].distance(*at) < 0.5, "{name}: {} != {at}", view[name]);
        }
    }
    assert!(proxy.counters.dropped.load(Ordering::Relaxed) > 0);
    for c in &world.clients {
        assert_eq!(session(c).0, ClientStatus::Playing);
    }
}
