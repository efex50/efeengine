//! Load test: a headless server with N bots, reporting server tick time (mean/p50/p95/p99/max),
//! server thread CPU time, application and wire traffic per client, and prediction corrections.
//!
//! Modes: `sim`, `tcp`, `udp`, `renet` (requires `--features renet`), `ws` (requires
//! `--features websocket`). All real-socket modes run bots in a child process and place a loopback
//! wire proxy in front of the server to count exact socket bytes and datagrams/chunks and to inject
//! optional latency, jitter, loss, duplication, reordering (UDP/renet) or ordered stalls (TCP/WS).
//!
//! Options (`--name value`): `bots` (50), `npcs` (100), `seconds` (20), `hz` (60), `budget`,
//! `radius`, `arena` (2000), `latency` (sim only, 40), `loss` (sim only, 0.01), `delay-ms` (0),
//! `jitter-ms` (0), `loss-pct` (0), `dup-pct` (0), `reorder-pct` (0), `reorder-ms` (40),
//! `stall-pct` (0), `stall-ms` (0), `seed` (7), `bot-cpu`, `bot-threads` (4).

#[path = "bot_load/proxy.rs"]
mod proxy;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use efeengine_core::engine::Engine;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::transport::tcp::{TcpClient, TcpConfig, TcpServer};
use efeengine_multiplayer::transport::udp::{UdpConfig, UdpTransport};
use efeengine_multiplayer::*;
use efeengine_platform::time::Instant;

use self::proxy::{Faults, WireCounters, WireProxy, WireSnap};

const SPEED: f32 = 120.0;
const WARMUP: usize = 120;
#[cfg(feature = "renet")]
const RENET_PROTOCOL_ID: u64 = 0xEFE1_B071_0001;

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
    fn dt(&self) -> f64 {
        1.0 / self.or("hz", 60.0)
    }
    fn faults(&self) -> Faults {
        Faults {
            delay: Duration::from_millis(self.or("delay-ms", 0)),
            jitter: Duration::from_millis(self.or("jitter-ms", 0)),
            loss_pct: self.or("loss-pct", 0),
            dup_pct: self.or("dup-pct", 0),
            reorder_pct: self.or("reorder-pct", 0),
            reorder_delay: Duration::from_millis(self.or("reorder-ms", 40)),
            stall_pct: self.or("stall-pct", 0),
            stall_delay: Duration::from_millis(self.or("stall-ms", 0)),
            seed: self.or("seed", 7),
        }
    }
    fn config(&self) -> Config {
        Config {
            max_clients: self.bots(),
            budget: self.get("budget"),
            interest_radius: self.get("radius"),
            idle_timeout: Duration::from_secs(30),
            ..Config::default()
        }
    }
}

#[cfg(target_os = "linux")]
fn thread_cpu() -> Option<(f64, f64)> {
    let stat = std::fs::read_to_string("/proc/thread-self/stat").ok()?;
    let after = stat.rsplit_once(')')?.1;
    let mut fields = after.split_whitespace();
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    // Linux USER_HZ is 100 ticks/s.
    Some((utime as f64 / 100.0, stime as f64 / 100.0))
}

#[cfg(not(target_os = "linux"))]
fn thread_cpu() -> Option<(f64, f64)> {
    None
}

fn headless(dt: f64) -> Engine {
    Engine::with_config(EngineConfig { fixed_dt: dt, ..EngineConfig::headless() }).expect("headless engine")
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

fn point(seed: u64, arena: f32) -> Vec2 {
    let mix = |v: u64| (v.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as f32 / (1u64 << 24) as f32;
    vec2(mix(seed * 2 + 1), mix(seed * 2 + 2)) * arena
}

fn server_engine(transport: impl Transport + 'static, options: &Options) -> Engine {
    let arena = options.arena();
    let mut e = headless(options.dt());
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
        for (t, npc) in &mut cx.world.query::<(&mut Transform, &mut Npc)>() {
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
    dt: f64,
}

impl Bot {
    fn new(transport: impl Transport + 'static, index: u64, options: &Options) -> Self {
        let dt = options.dt();
        let mut engine = headless(dt);
        engine.add_plugin(MultiplayerPlugin::<Move>::client(transport, options.config())).expect("plugin");
        register(&mut engine, options.arena());
        Self { engine, index, dt }
    }
    fn step(&mut self, tick: usize) {
        let turn = (tick as u64 + self.index * 7) / (45 + self.index % 30);
        let dir = (point(self.index * 131 + turn, 2.0) - Vec2::ONE).normalize_or_zero();
        self.engine.insert_resource(LocalInput(Move(dir)));
        self.engine.run_frames(1, self.dt);
    }
    fn session(&self) -> efeengine_core::engine::resources::Res<'_, ClientSession<Move>> {
        self.engine.resources().get::<ClientSession<Move>>().expect("session")
    }
}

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
    fn framing(&self, peer: PeerId) -> Framing {
        self.0.framing(peer)
    }
    fn begin_tick(&mut self, elapsed: Duration) -> Result<(), TransportError> {
        self.0.begin_tick(elapsed)
    }
}

struct Measure {
    bots: usize,
    dt: f64,
    wanted: usize,
    traffic: Arc<Traffic>,
    wire: Option<Arc<WireCounters>>,
    started_at: (u64, u64),
    wire_start: WireSnap,
    cpu_start: Option<(f64, f64)>,
    wall_start: Option<Instant>,
    warm: usize,
    times: Vec<f64>,
}

impl Measure {
    fn new(options: &Options, traffic: Arc<Traffic>, wire: Option<Arc<WireCounters>>) -> Self {
        let dt = options.dt();
        let wanted = (options.or("seconds", 20.0) / dt) as usize;
        Self {
            bots: options.bots(),
            dt,
            wanted,
            traffic,
            wire,
            started_at: (0, 0),
            wire_start: WireSnap::default(),
            cpu_start: None,
            wall_start: None,
            warm: 0,
            times: Vec::with_capacity(wanted),
        }
    }

    fn step(&mut self, server: &mut Engine) -> bool {
        let start = Instant::now();
        server.run_frames(1, self.dt);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let session = server.resources().get::<ServerSession<Move>>().expect("session");
        if session.clients().count() < self.bots && self.times.is_empty() {
            return true;
        }
        if self.warm < WARMUP {
            self.warm += 1;
            self.started_at = self.traffic.take();
            if let Some(w) = &self.wire {
                self.wire_start = w.snap();
            }
            self.cpu_start = thread_cpu();
            self.wall_start = Some(Instant::now());
            return true;
        }
        self.times.push(ms);
        self.times.len() < self.wanted
    }

    fn report(&mut self, server: &Engine, is_stream: bool) {
        let session = server.resources().get::<ServerSession<Move>>().expect("session");
        let n = self.times.len();
        let mean = self.times.iter().sum::<f64>() / n.max(1) as f64;
        self.times.sort_by(f64::total_cmp);
        let at = |q: f64| self.times.get(((n as f64 * q) as usize).min(n.saturating_sub(1))).copied().unwrap_or(0.0);
        let secs = (n as f64 * self.dt).max(f64::EPSILON);
        let per_client = |bytes: u64| bytes as f64 / secs / self.bots.max(1) as f64 / 1024.0;
        let (sent, received) = self.traffic.take();
        println!(
            "measured {n} ticks with {} of {} clients, {} entities",
            session.clients().count(),
            self.bots,
            session.replicated().count()
        );
        println!(
            "server tick ms: mean {mean:.3}, p50 {:.3}, p95 {:.3}, p99 {:.3}, max {:.3} (budget {:.2})",
            at(0.50),
            at(0.95),
            at(0.99),
            at(1.0),
            self.dt * 1000.0
        );
        if let (Some((u0, s0)), Some((u1, s1)), Some(t0)) = (self.cpu_start, thread_cpu(), self.wall_start) {
            let wall = t0.elapsed().as_secs_f64().max(f64::EPSILON);
            let (du, ds) = (u1 - u0, s1 - s0);
            println!(
                "server thread cpu s: total {:.2} (user {:.2}, sys {:.2}), {:.1}% of one core",
                du + ds,
                du,
                ds,
                (du + ds) / wall * 100.0
            );
        }
        println!(
            "app per client KiB/s: down {:.2}, up {:.2}",
            per_client(sent - self.started_at.0),
            per_client(received - self.started_at.1)
        );
        if let Some(w) = &self.wire {
            let end = w.snap();
            let db = end.down_bytes.saturating_sub(self.wire_start.down_bytes);
            let ub = end.up_bytes.saturating_sub(self.wire_start.up_bytes);
            let dp = end.down_pkts.saturating_sub(self.wire_start.down_pkts);
            let up = end.up_pkts.saturating_sub(self.wire_start.up_pkts);
            let unit = if is_stream { "chunks/s" } else { "pkt/s" };
            let rate = |v: u64| v as f64 / secs / self.bots.max(1) as f64;
            let avg = |b: u64, p: u64| if p > 0 { b as f64 / p as f64 } else { 0.0 };
            println!(
                "wire per client KiB/s (payload, ingress): down {:.2} ({:.1} {unit}, avg {:.1} B), up {:.2} ({:.1} {unit}, avg {:.1} B)",
                per_client(db),
                rate(dp),
                avg(db, dp),
                per_client(ub),
                rate(up),
                avg(ub, up)
            );
            if !is_stream {
                println!(
                    "udp datagrams: max down/up {}/{} B, >1200B {}/{}, >1472B {}/{}",
                    end.down_max_pkt,
                    end.up_max_pkt,
                    end.down_over_1200.saturating_sub(self.wire_start.down_over_1200),
                    end.up_over_1200.saturating_sub(self.wire_start.up_over_1200),
                    end.down_over_1472.saturating_sub(self.wire_start.down_over_1472),
                    end.up_over_1472.saturating_sub(self.wire_start.up_over_1472)
                );
            }
            println!(
                "wire proxy: dropped down/up {}/{}, dup {}, reordered {}, stalled {}",
                end.dropped_down.saturating_sub(self.wire_start.dropped_down),
                end.dropped_up.saturating_sub(self.wire_start.dropped_up),
                end.dup.saturating_sub(self.wire_start.dup),
                end.reordered.saturating_sub(self.wire_start.reordered),
                end.stalled.saturating_sub(self.wire_start.stalled)
            );
        }
    }
}

fn corrections(bots: &[Bot]) -> u64 {
    bots.iter().map(|b| b.session().stats().corrections).sum()
}

fn all_playing(bots: &[Bot]) -> bool {
    bots.iter().all(|b| b.session().avatar().is_some())
}

fn per_second(n: u64, ticks: usize, dt: f64, clients: usize) -> f64 {
    n as f64 / (ticks.max(1) as f64 * dt) / clients.max(1) as f64
}

fn pace(next: &mut Instant, dt: f64) {
    *next += Duration::from_secs_f64(dt);
    let now = Instant::now();
    match next.checked_duration_since(now) {
        Some(wait) => std::thread::sleep(wait),
        None => *next = now,
    }
}

fn sim(options: &Options) {
    let dt = options.dt();
    let conditions = Conditions {
        latency: Duration::from_millis(options.or("latency", 40)),
        jitter: Duration::from_millis(5),
        loss: options.or("loss", 0.01),
        ..Conditions::default()
    };
    let net = SimNetwork::new(conditions, options.or("seed", 7));
    let traffic = Arc::new(Traffic::default());
    let mut server = server_engine(Counting(net.server(), traffic.clone()), options);
    let mut bots: Vec<Bot> = (0..options.bots() as u64).map(|i| Bot::new(net.connect(), i, options)).collect();
    let mut measure = Measure::new(options, traffic, None);
    let (mut before, mut bot_time, mut tick) = (None, Duration::ZERO, 0);
    loop {
        net.advance(Duration::from_secs_f64(dt));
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
    println!("transport=sim bots={} npcs={} hz={}", options.bots(), options.or("npcs", 100u64), options.or("hz", 60.0));
    measure.report(&server, false);
    let n = corrections(&bots) - before.unwrap_or(0);
    println!("corrections: {n} ({:.2} per client and second)", per_second(n, measure.times.len(), dt, options.bots()));
    println!("(all {} bots together took {:.2} ms per tick)", options.bots(), bot_time.as_secs_f64() * 1000.0 / measure.times.len() as f64);
}

fn spawn_bots(mode: &str, addr: SocketAddr, options: &Options, args: &[String], stdin_bytes: Option<&[u8]>) -> std::process::Child {
    let exe = std::env::current_exe().expect("own path");
    let mut command = match options.get::<String>("bot-cpu") {
        Some(cpu) => {
            let mut c = Command::new("taskset");
            c.arg("-c").arg(cpu).arg(exe);
            c
        }
        None => Command::new(exe),
    };
    command
        .arg("bots")
        .args(args)
        .arg("--mode")
        .arg(mode)
        .arg("--addr")
        .arg(addr.to_string())
        .stdout(Stdio::piped())
        .stdin(if stdin_bytes.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child = command.spawn().expect("spawn bots");
    if let (Some(bytes), Some(mut stdin)) = (stdin_bytes, child.stdin.take()) {
        stdin.write_all(bytes).expect("write bot tokens to stdin");
    }
    child
}

fn run_real_server(
    mode: &str,
    transport: impl Transport + 'static,
    proxy: WireProxy,
    options: &Options,
    args: &[String],
    stdin: Option<&[u8]>,
) {
    let dt = options.dt();
    let traffic = Arc::new(Traffic::default());
    let mut server = server_engine(Counting(transport, traffic.clone()), options);
    let child = spawn_bots(mode, proxy.addr, options, args, stdin);
    let mut measure = Measure::new(options, traffic, Some(proxy.counters.clone()));
    let mut next = Instant::now();
    let deadline = Instant::now() + Duration::from_secs_f64(options.or("seconds", 20.0) + 60.0);
    let began = Instant::now();
    let mut measured_from = None;
    while measure.step(&mut server) {
        if !measure.times.is_empty() {
            measured_from.get_or_insert_with(Instant::now);
        }
        assert!(Instant::now() < deadline, "gave up: the bots did not all join or the server is far too slow");
        pace(&mut next, dt);
    }
    let f = options.faults();
    println!(
        "transport={mode} bots={} npcs={} hz={} delay_ms={} jitter_ms={} loss_pct={} dup_pct={} reorder_pct={} stall_pct={} stall_ms={}",
        options.bots(),
        options.or("npcs", 100u64),
        options.or("hz", 60.0),
        f.delay.as_millis(),
        f.jitter.as_millis(),
        f.loss_pct,
        f.dup_pct,
        f.reorder_pct,
        f.stall_pct,
        f.stall_delay.as_millis()
    );
    measure.report(&server, proxy.is_stream);
    if let Some(from) = measured_from {
        let rate = measure.times.len() as f64 / from.elapsed().as_secs_f64();
        println!("achieved {rate:.1} ticks per second; joining took {:.1} s", (from - began).as_secs_f64());
    }
    // Gracefully disconnect every peer so UDP/renet bots exit promptly.
    if let Some(mut session) = server.resources_mut().remove::<ServerSession<Move>>() {
        let peers: Vec<PeerId> = session.clients().collect();
        for peer in peers {
            session.disconnect(&mut server, peer);
        }
        server.insert_resource(session);
        for _ in 0..10 {
            server.run_frames(1, dt);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    drop(server);
    let out = child.wait_with_output().expect("wait bots");
    print!("{}", String::from_utf8_lossy(&out.stdout));
    if !out.status.success() {
        eprint!("{}", String::from_utf8_lossy(&out.stderr));
    }
    drop(proxy);
}

fn run_tcp(options: &Options, args: &[String]) {
    let config = TcpConfig { accepts_per_second: 1000, max_connections: options.bots() + 8, ..TcpConfig::default() };
    let listener = TcpServer::listen_with("127.0.0.1:0".parse().expect("address"), config).expect("tcp listen");
    let addr = listener.local_addr().expect("tcp addr");
    let proxy = WireProxy::tcp(addr, options.faults());
    run_real_server("tcp", listener, proxy, options, args, None);
}

fn run_udp(options: &Options, args: &[String]) {
    let n = options.bots() + 16;
    let config = UdpConfig {
        max_peers: n,
        max_peers_per_ip: n,
        max_cookies: (n * 8).max(4096),
        max_cookies_per_ip: (n * 8).max(128),
        idle_timeout: Duration::from_secs(30),
        handshake_timeout: Duration::from_secs(15),
        ..UdpConfig::default()
    };
    let listener = UdpTransport::listen("127.0.0.1:0".parse().expect("address"), config).expect("udp listen");
    let addr = listener.local_addr().expect("udp addr");
    let proxy = WireProxy::udp(addr, options.faults());
    run_real_server("udp", listener, proxy, options, args, None);
}

#[cfg(feature = "websocket")]
fn run_ws(options: &Options, args: &[String]) {
    use efeengine_multiplayer::transport::websocket::{WebSocketConfig, WebSocketServer};
    let config = WebSocketConfig { max_connections: options.bots() + 8, accepts_per_second: 1000, ..WebSocketConfig::default() };
    let listener = WebSocketServer::bind("127.0.0.1:0".parse().expect("address"), config).expect("ws bind");
    let addr = listener.local_addr().expect("ws addr");
    let proxy = WireProxy::tcp(addr, options.faults());
    run_real_server("ws", listener, proxy, options, args, None);
}

#[cfg(feature = "renet")]
fn run_renet(options: &Options, args: &[String]) {
    use efeengine_multiplayer::transport::renet::{
        LocalTokenConfig, RenetLimits, RenetServerConfig, RenetServerTransport, ServerKey, local_connect_token,
    };
    let key = ServerKey::generate().expect("server key");
    let probe = std::net::UdpSocket::bind("127.0.0.1:0").expect("reserve server port");
    let server_addr = probe.local_addr().expect("server addr");
    let proxy = WireProxy::udp(server_addr, options.faults());
    drop(probe);
    let listener = RenetServerTransport::bind(RenetServerConfig {
        bind: server_addr,
        public_addresses: vec![proxy.addr],
        protocol_id: RENET_PROTOCOL_ID,
        max_clients: options.bots().max(1),
        private_key: key.clone(),
        limits: RenetLimits::default(),
    })
    .expect("renet bind");
    // Issue one connect token per bot naming the proxy address; pass tokens over stdin, never key.
    let mut token_buf = Vec::new();
    for i in 0..options.bots() as u64 {
        let tok = local_connect_token(
            &key,
            LocalTokenConfig {
                protocol_id: RENET_PROTOCOL_ID,
                client_id: i + 1,
                expire_seconds: 120,
                timeout_seconds: 30,
                server_addresses: vec![proxy.addr],
                user_data: None,
                current_time: None,
            },
        )
        .expect("token");
        let bytes = tok.as_bytes();
        token_buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        token_buf.extend_from_slice(bytes);
    }
    run_real_server("renet", listener, proxy, options, args, Some(&token_buf));
}

#[derive(Default)]
struct BotReport {
    corrections: u64,
    ticks: usize,
    busy: Duration,
}

#[cfg_attr(not(feature = "renet"), expect(unused_variables, reason = "only renet needs a token"))]
fn connect_bot(mode: &str, addr: SocketAddr, token: Option<Vec<u8>>) -> Box<dyn Transport> {
    match mode {
        "tcp" => Box::new(TcpClient::connect(addr).expect("tcp connect")),
        "udp" => {
            let cfg =
                UdpConfig { idle_timeout: Duration::from_secs(30), handshake_timeout: Duration::from_secs(15), ..UdpConfig::default() };
            Box::new(UdpTransport::connect(addr, cfg).expect("udp connect"))
        }
        #[cfg(feature = "websocket")]
        "ws" => {
            use efeengine_multiplayer::transport::websocket::WebSocketClient;
            Box::new(WebSocketClient::connect(&format!("ws://{addr}/")).expect("ws connect"))
        }
        #[cfg(feature = "renet")]
        "renet" => {
            use efeengine_multiplayer::transport::renet::{ConnectTokenBytes, RenetClientConfig, RenetClientTransport, RenetLimits};
            let bytes = ConnectTokenBytes::from_bytes(token.expect("renet token")).expect("token bytes");
            Box::new(
                RenetClientTransport::connect(RenetClientConfig {
                    bind: "127.0.0.1:0".parse().expect("bind"),
                    token: bytes,
                    limits: RenetLimits::default(),
                })
                .expect("renet connect"),
            )
        }
        other => panic!("unsupported bot mode `{other}`"),
    }
}

struct DynTransport(Box<dyn Transport>);

impl Transport for DynTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        self.0.poll()
    }
    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        self.0.send(peer, channel, data)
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
    fn framing(&self, peer: PeerId) -> Framing {
        self.0.framing(peer)
    }
    fn begin_tick(&mut self, elapsed: Duration) -> Result<(), TransportError> {
        self.0.begin_tick(elapsed)
    }
}

fn run_bots(mode: &str, options: &Options, from: u64, to: u64, tokens: Vec<Vec<u8>>) -> BotReport {
    let dt = options.dt();
    let addr: SocketAddr = options.get("addr").expect("--addr");
    let mut bots: Vec<Bot> =
        (from..to).enumerate().map(|(k, i)| Bot::new(DynTransport(connect_bot(mode, addr, tokens.get(k).cloned())), i, options)).collect();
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
        pace(&mut next, dt);
    }
    report.corrections = last.saturating_sub(before);
    report
}

fn read_tokens(count: usize) -> Vec<Vec<u8>> {
    let mut stdin = std::io::stdin().lock();
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let mut len_buf = [0u8; 4];
        stdin.read_exact(&mut len_buf).expect("read token len");
        let len = u32::from_le_bytes(len_buf) as usize;
        let mut buf = vec![0u8; len];
        stdin.read_exact(&mut buf).expect("read token bytes");
        out.push(buf);
    }
    out
}

fn bots_main(options: &Options) {
    let mode = options.or("mode", "tcp".to_owned());
    let bots = options.bots() as u64;
    let all_tokens = if mode == "renet" { read_tokens(bots as usize) } else { Vec::new() };
    let threads = options.or("bot-threads", 4u64).clamp(1, bots.max(1));
    let reports: Vec<BotReport> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let from = bots * t / threads;
                let to = bots * (t + 1) / threads;
                let slice = if mode == "renet" { all_tokens[from as usize..to as usize].to_vec() } else { Vec::new() };
                let mode = mode.as_str();
                scope.spawn(move || run_bots(mode, options, from, to, slice))
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("bot thread")).collect()
    });
    let n = reports.iter().map(|r| r.corrections).sum();
    let ticks = reports.iter().map(|r| r.ticks).min().unwrap_or(0);
    println!("corrections: {n} ({:.2} per client and second, min bot ticks {ticks})", per_second(n, ticks, options.dt(), options.bots()));
    let slowest = reports.iter().map(|r| r.busy.as_secs_f64() * 1000.0 / r.ticks.max(1) as f64).fold(0.0, f64::max);
    println!("({} bots on {threads} threads; the busiest took {slowest:.2} ms per tick)", options.bots());
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mode, rest) = args.split_first().map_or(("sim", &[][..]), |(m, r)| (m.as_str(), r));
    if !rest.len().is_multiple_of(2) {
        eprintln!("expected `--name value` option pairs");
        std::process::exit(2);
    }
    let options = Options(rest.as_chunks::<2>().0.iter().map(|p| (p[0].trim_start_matches("--").to_owned(), p[1].clone())).collect());
    match mode {
        "sim" => sim(&options),
        "tcp" => run_tcp(&options, rest),
        "udp" => run_udp(&options, rest),
        #[cfg(feature = "websocket")]
        "ws" => run_ws(&options, rest),
        #[cfg(not(feature = "websocket"))]
        "ws" => {
            eprintln!("ws mode requires `--features websocket`");
            std::process::exit(2);
        }
        #[cfg(feature = "renet")]
        "renet" => run_renet(&options, rest),
        #[cfg(not(feature = "renet"))]
        "renet" => {
            eprintln!("renet mode requires `--features renet`");
            std::process::exit(2);
        }
        "bots" => bots_main(&options),
        other => {
            eprintln!("unknown mode `{other}`: sim, tcp, udp, renet or ws");
            std::process::exit(2);
        }
    }
}
