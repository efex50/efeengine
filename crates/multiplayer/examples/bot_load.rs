//! Load test: a headless server with N bots, reporting the server's tick time, the traffic
//! per client and the prediction corrections.
//!
//! `bot_load sim` steps server and bots in lockstep over the simulated network (the same
//! numbers of packets and corrections on every run); `bot_load tcp` runs the server in this
//! process and the bots in a child process over loopback TCP, at the real tick rate.
//!
//! Options, as `--name value`: `bots` (50), `npcs` (100), `seconds` (20), `budget` (bytes per
//! client and tick), `radius` (interest radius), `arena` (side length, 2000), `latency` (ms,
//! sim only, 40), `loss` (sim only, 0.01); tcp only: `bot-cpu` (`taskset` the bots to this CPU list)
//! and `bot-threads` (4: fifty client engines do not keep the rate on one core).
//!
//! `EFE_THREADS=1 taskset -c 2 cargo run --release -p efeengine-multiplayer --example bot_load -- tcp --bot-cpu 3-6`

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use efeengine_core::engine::Engine;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::transport::tcp::{TcpClient, TcpConfig, TcpServer};
use efeengine_multiplayer::*;
use efeengine_platform::time::Instant;

const DT: f64 = 1.0 / 60.0;
const SPEED: f32 = 120.0;
/// Ticks after the last bot joined that are not measured.
const WARMUP: usize = 120;

#[derive(Debug, Clone, Default, PartialEq)]
struct Move(Vec2);

impl NetInput for Move {
    fn encode(&self, w: &mut Writer) {
        w.f32(self.0.x);
        w.f32(self.0.y);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self(vec2(r.f32()?, r.f32()?)))
    }
}

#[script_component]
#[derive(Debug, Default, PartialEq)]
struct Health {
    hp: i32,
}

/// A server-driven entity.
struct Npc(Vec2);

struct Options(HashMap<String, String>);

impl Options {
    fn get<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.0.get(name).map(|v| v.parse().unwrap_or_else(|_| panic!("bad value for --{name}: {v}")))
    }
    fn or<T: std::str::FromStr>(&self, name: &str, default: T) -> T {
        self.get(name).unwrap_or(default)
    }
    fn bots(&self) -> usize {
        self.or("bots", 50)
    }
    fn arena(&self) -> f32 {
        self.or("arena", 2000.0)
    }
    fn config(&self) -> Config {
        Config {
            max_clients: self.bots(),
            budget: self.get("budget"),
            interest_radius: self.get("radius"),
            // bots connect all at once and the first frames are slow
            idle_timeout: Duration::from_secs(30),
            ..Config::default()
        }
    }
}

fn headless() -> Engine {
    Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).expect("headless engine")
}

fn register(engine: &mut Engine, arena: f32) {
    engine.replicate::<Transform>(Replicate::PREDICTED.smoothed().interpolated()).expect("transform");
    engine.replicate::<Health>(Replicate::LATEST).expect("health");
    engine
        .set_simulation::<Move>(move |step| {
            if let Ok(mut t) = step.world.get::<&mut Transform>(step.entity) {
                let dir = step.input.0.clamp_length_max(1.0);
                t.position = (t.position + dir * SPEED * step.dt).clamp(Vec2::ZERO, Vec2::splat(arena));
            }
        })
        .expect("simulation");
}

/// A fixed pseudo-random point of the arena.
fn point(seed: u64, arena: f32) -> Vec2 {
    let mix = |v: u64| (v.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as f32 / (1u64 << 24) as f32;
    vec2(mix(seed * 2 + 1), mix(seed * 2 + 2)) * arena
}

fn server_engine(transport: impl Transport + 'static, options: &Options) -> Engine {
    let arena = options.arena();
    let mut e = headless();
    e.add_plugin(MultiplayerPlugin::<Move>::server(transport, options.config())).expect("plugin");
    register(&mut e, arena);
    let mut joined = 0;
    e.on_join::<Move>(move |e, _| {
        joined += 1;
        e.world_mut().spawn((Transform::from_position(point(joined, arena)), Health { hp: 100 }))
    })
    .expect("join");
    for i in 0..options.or("npcs", 100u64) {
        let dir = (point(i + 1000, 2.0) - Vec2::ONE).normalize_or_zero();
        e.world_mut().spawn((Replicated, Transform::from_position(point(i + 500, arena)), Health { hp: 50 }, Npc(dir * 40.0)));
    }
    e.add_system(Stage::FixedUpdate, move |cx: &mut Ctx<'_>| {
        let dt = cx.time.fixed_delta();
        for (t, npc) in cx.world.query::<(&mut Transform, &mut Npc)>().iter() {
            t.position += npc.0 * dt;
            if t.position.x < 0.0 || t.position.x > arena {
                npc.0.x = -npc.0.x;
            }
            if t.position.y < 0.0 || t.position.y > arena {
                npc.0.y = -npc.0.y;
            }
        }
    });
    e
}

struct Bot {
    engine: Engine,
    index: u64,
}

impl Bot {
    fn new(transport: impl Transport + 'static, index: u64, options: &Options) -> Self {
        let mut engine = headless();
        engine.add_plugin(MultiplayerPlugin::<Move>::client(transport, options.config())).expect("plugin");
        register(&mut engine, options.arena());
        Self { engine, index }
    }

    /// One fixed step, with a direction that changes every second or so.
    fn step(&mut self, tick: usize) {
        let turn = (tick as u64 + self.index * 7) / (45 + self.index % 30);
        let dir = (point(self.index * 131 + turn, 2.0) - Vec2::ONE).normalize_or_zero();
        self.engine.insert_resource(LocalInput(Move(dir)));
        self.engine.run_frames(1, DT);
    }

    fn session(&self) -> efeengine_core::engine::resources::Res<'_, ClientSession<Move>> {
        self.engine.resources().get::<ClientSession<Move>>().expect("session")
    }
}

/// Counts the packet bytes of the server's side.
struct Counting<T>(T, Arc<Traffic>);

#[derive(Default)]
struct Traffic {
    sent: AtomicU64,
    received: AtomicU64,
}

impl Traffic {
    fn take(&self) -> (u64, u64) {
        (self.sent.load(Ordering::Relaxed), self.received.load(Ordering::Relaxed))
    }
}

impl<T: Transport> Transport for Counting<T> {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        let event = self.0.poll()?;
        if let Some(TransportEvent::Packet(_, _, data)) = &event {
            self.1.received.fetch_add(data.len() as u64, Ordering::Relaxed);
        }
        Ok(event)
    }
    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        let len = data.len() as u64;
        self.0.send(peer, channel, data)?;
        self.1.sent.fetch_add(len, Ordering::Relaxed);
        Ok(())
    }
    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        self.0.disconnect(peer)
    }
    fn flush(&mut self) -> Result<(), TransportError> {
        self.0.flush()
    }
    fn max_packet_len(&self) -> usize {
        self.0.max_packet_len()
    }
}

/// The server's tick times and traffic once every bot is in.
struct Measure {
    bots: usize,
    wanted: usize,
    traffic: Arc<Traffic>,
    started_at: (u64, u64),
    warm: usize,
    times: Vec<f64>,
}

impl Measure {
    fn new(options: &Options, traffic: Arc<Traffic>) -> Self {
        let wanted = (options.or("seconds", 20.0) / DT) as usize;
        Self { bots: options.bots(), wanted, traffic, started_at: (0, 0), warm: 0, times: Vec::with_capacity(wanted) }
    }

    /// Run one server tick; `false` once enough were measured.
    fn step(&mut self, server: &mut Engine) -> bool {
        let start = Instant::now();
        server.run_frames(1, DT);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let session = server.resources().get::<ServerSession<Move>>().expect("session");
        if session.clients().count() < self.bots && self.times.is_empty() {
            return true;
        }
        if self.warm < WARMUP {
            self.warm += 1;
            self.started_at = self.traffic.take();
            return true;
        }
        self.times.push(ms);
        self.times.len() < self.wanted
    }

    fn report(&mut self, server: &Engine) {
        let session = server.resources().get::<ServerSession<Move>>().expect("session");
        let n = self.times.len();
        let mean = self.times.iter().sum::<f64>() / n.max(1) as f64;
        self.times.sort_by(f64::total_cmp);
        let at = |q: f64| self.times.get(((n as f64 * q) as usize).min(n.saturating_sub(1))).copied().unwrap_or(0.0);
        let (sent, received) = self.traffic.take();
        let per_client = |bytes: u64| bytes as f64 / (n as f64 * DT) / self.bots as f64 / 1024.0;
        println!(
            "measured {n} ticks with {} of {} clients, {} entities",
            session.clients().count(),
            self.bots,
            session.replicated().count()
        );
        println!("server tick ms: mean {mean:.2}, p99 {:.2}, max {:.2} (the rate allows {:.2})", at(0.99), at(1.0), DT * 1000.0);
        println!("per client KiB/s: down {:.1}, up {:.1}", per_client(sent - self.started_at.0), per_client(received - self.started_at.1));
    }
}

fn corrections(bots: &[Bot]) -> u64 {
    bots.iter().map(|b| b.session().stats().corrections).sum()
}

fn all_playing(bots: &[Bot]) -> bool {
    bots.iter().all(|b| b.session().avatar().is_some())
}

fn sim(options: &Options) {
    let conditions = Conditions {
        latency: Duration::from_millis(options.or("latency", 40)),
        jitter: Duration::from_millis(5),
        loss: options.or("loss", 0.01),
        ..Conditions::default()
    };
    let net = SimNetwork::new(conditions, 7);
    let traffic = Arc::new(Traffic::default());
    let mut server = server_engine(Counting(net.server(), traffic.clone()), options);
    let mut bots: Vec<Bot> = (0..options.bots() as u64).map(|i| Bot::new(net.connect(), i, options)).collect();
    let mut measure = Measure::new(options, traffic);
    let (mut before, mut bot_time, mut tick) = (None, Duration::ZERO, 0);
    loop {
        net.advance(Duration::from_secs_f64(DT));
        let more = measure.step(&mut server);
        let start = Instant::now();
        bots.iter_mut().for_each(|b| b.step(tick));
        if !measure.times.is_empty() {
            bot_time += start.elapsed();
            before.get_or_insert_with(|| corrections(&bots));
        }
        tick += 1;
        if !more {
            break;
        }
        assert!(tick < measure.wanted + 3600, "the bots did not all join");
    }
    measure.report(&server);
    let n = corrections(&bots) - before.unwrap_or(0);
    println!("corrections: {n} ({:.2} per client and second)", per_second(n, measure.times.len(), options.bots()));
    println!("(all {} bots together took {:.2} ms per tick)", options.bots(), bot_time.as_secs_f64() * 1000.0 / measure.times.len() as f64);
}

fn per_second(n: u64, ticks: usize, clients: usize) -> f64 {
    n as f64 / (ticks as f64 * DT) / clients as f64
}

/// Sleep until the next tick is due; a late one is not made up for.
fn pace(next: &mut Instant) {
    *next += Duration::from_secs_f64(DT);
    let now = Instant::now();
    match next.checked_duration_since(now) {
        Some(wait) => std::thread::sleep(wait),
        None => *next = now,
    }
}

fn tcp(options: &Options, args: &[String]) {
    let config = TcpConfig { accepts_per_second: 1000, max_connections: options.bots() + 8, ..TcpConfig::default() };
    let listener = TcpServer::listen_with("127.0.0.1:0".parse().expect("address"), config).expect("listen");
    let addr = listener.local_addr().expect("address");
    let traffic = Arc::new(Traffic::default());
    let mut server = server_engine(Counting(listener, traffic.clone()), options);
    let exe = std::env::current_exe().expect("own path");
    let mut command = match options.get::<String>("bot-cpu") {
        Some(cpu) => {
            let mut c = Command::new("taskset");
            c.arg("-c").arg(cpu).arg(exe);
            c
        }
        None => Command::new(exe),
    };
    let child = command.arg("bots").args(args).arg("--addr").arg(addr.to_string()).stdout(Stdio::piped()).spawn().expect("bots");
    let mut measure = Measure::new(options, traffic);
    let mut next = Instant::now();
    let deadline = Instant::now() + Duration::from_secs_f64(options.or("seconds", 20.0) + 40.0);
    let began = Instant::now();
    let mut measured_from = None;
    while measure.step(&mut server) {
        if !measure.times.is_empty() {
            measured_from.get_or_insert_with(Instant::now);
        }
        assert!(Instant::now() < deadline, "gave up: the bots did not all join or the server is far too slow");
        pace(&mut next);
    }
    measure.report(&server);
    if let Some(from) = measured_from {
        let rate = measure.times.len() as f64 / from.elapsed().as_secs_f64();
        println!("achieved {rate:.1} ticks per second; joining took {:.1} s", (from - began).as_secs_f64());
    }
    // closes the connections, which ends the bots
    drop(server);
    let out = child.wait_with_output().expect("bots");
    print!("{}", String::from_utf8_lossy(&out.stdout));
}

#[derive(Default)]
struct BotReport {
    corrections: u64,
    ticks: usize,
    busy: Duration,
}

/// Run the bots `from..to` at the tick rate until the server closes.
fn run_bots(options: &Options, from: u64, to: u64) -> BotReport {
    let addr = options.get("addr").expect("--addr");
    let mut bots: Vec<Bot> = (from..to).map(|i| Bot::new(TcpClient::connect(addr).expect("connect"), i, options)).collect();
    let mut report = BotReport::default();
    let mut next = Instant::now();
    let (mut tick, mut warm, mut before, mut last) = (0, 0, 0, 0);
    let deadline = Instant::now() + Duration::from_secs_f64(options.or("seconds", 20.0) + 60.0);
    loop {
        let start = Instant::now();
        bots.iter_mut().for_each(|b| b.step(tick));
        tick += 1;
        if bots.iter().any(|b| matches!(b.session().status(), ClientStatus::Disconnected(_) | ClientStatus::Rejected(_)))
            || Instant::now() > deadline
        {
            break;
        }
        if warm >= WARMUP {
            report.busy += start.elapsed();
            report.ticks += 1;
            last = corrections(&bots);
        } else if all_playing(&bots) {
            warm += 1;
            before = corrections(&bots);
        }
        pace(&mut next);
    }
    report.corrections = last.saturating_sub(before);
    report
}

/// The child process of [`tcp`].
fn tcp_bots(options: &Options) {
    let bots = options.bots() as u64;
    let threads = options.or("bot-threads", 4u64).clamp(1, bots.max(1));
    let reports: Vec<BotReport> = std::thread::scope(|scope| {
        let handles: Vec<_> =
            (0..threads).map(|t| scope.spawn(move || run_bots(options, bots * t / threads, bots * (t + 1) / threads))).collect();
        handles.into_iter().map(|h| h.join().expect("bot thread")).collect()
    });
    let n = reports.iter().map(|r| r.corrections).sum();
    let ticks = reports.iter().map(|r| r.ticks).min().unwrap_or(0);
    println!("corrections: {n} ({:.2} per client and second)", per_second(n, ticks, options.bots()));
    let slowest = reports.iter().map(|r| r.busy.as_secs_f64() * 1000.0 / r.ticks.max(1) as f64).fold(0.0, f64::max);
    println!("({} bots on {threads} threads; the busiest took {slowest:.2} ms per tick)", options.bots());
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mode, rest) = args.split_first().map_or(("sim", &[][..]), |(m, r)| (m.as_str(), r));
    let options = Options(rest.as_chunks::<2>().0.iter().map(|p| (p[0].trim_start_matches("--").to_owned(), p[1].clone())).collect());
    match mode {
        "sim" => sim(&options),
        "tcp" => tcp(&options, rest),
        "bots" => tcp_bots(&options),
        other => eprintln!("unknown mode `{other}`: sim or tcp"),
    }
}
