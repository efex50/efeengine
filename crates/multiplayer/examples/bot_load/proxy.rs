//! Loopback UDP and TCP fault/wire-counting proxies for `bot_load`.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use efeengine_platform::time::Instant;

/// Fault parameters applied to packets forwarded through the loopback proxy.
#[derive(Clone, Copy)]
pub(crate) struct Faults {
    pub(crate) delay: Duration,
    pub(crate) jitter: Duration,
    pub(crate) loss_pct: u64,
    pub(crate) dup_pct: u64,
    pub(crate) reorder_pct: u64,
    pub(crate) reorder_delay: Duration,
    pub(crate) stall_pct: u64,
    pub(crate) stall_delay: Duration,
    pub(crate) seed: u64,
}

impl Faults {
    fn is_clean_udp(self) -> bool {
        self.delay.is_zero() && self.jitter.is_zero() && self.loss_pct == 0 && self.dup_pct == 0 && self.reorder_pct == 0
    }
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

    fn chance(&mut self, pct: u64) -> bool {
        pct > 0 && self.next() % 100 < pct
    }
}

/// Wire counters recorded as packets or stream chunks enter the proxy from each endpoint.
///
/// Counting on ingress (before packet drops) captures exact endpoint-transmitted payload bytes,
/// including lost packets that trigger retransmits.
#[derive(Default)]
pub(crate) struct WireCounters {
    stop: AtomicBool,
    down_bytes: AtomicU64,
    up_bytes: AtomicU64,
    down_pkts: AtomicU64,
    up_pkts: AtomicU64,
    down_over_1200: AtomicU64,
    up_over_1200: AtomicU64,
    down_over_1472: AtomicU64,
    up_over_1472: AtomicU64,
    down_max_pkt: AtomicU64,
    up_max_pkt: AtomicU64,
    dropped_down: AtomicU64,
    dropped_up: AtomicU64,
    dup: AtomicU64,
    reordered: AtomicU64,
    stalled: AtomicU64,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct WireSnap {
    pub(crate) down_bytes: u64,
    pub(crate) up_bytes: u64,
    pub(crate) down_pkts: u64,
    pub(crate) up_pkts: u64,
    pub(crate) down_over_1200: u64,
    pub(crate) up_over_1200: u64,
    pub(crate) down_over_1472: u64,
    pub(crate) up_over_1472: u64,
    pub(crate) down_max_pkt: u64,
    pub(crate) up_max_pkt: u64,
    pub(crate) dropped_down: u64,
    pub(crate) dropped_up: u64,
    pub(crate) dup: u64,
    pub(crate) reordered: u64,
    pub(crate) stalled: u64,
}

impl WireCounters {
    pub(crate) fn snap(&self) -> WireSnap {
        let r = |a: &AtomicU64| a.load(Ordering::Relaxed);
        WireSnap {
            down_bytes: r(&self.down_bytes),
            up_bytes: r(&self.up_bytes),
            down_pkts: r(&self.down_pkts),
            up_pkts: r(&self.up_pkts),
            down_over_1200: r(&self.down_over_1200),
            up_over_1200: r(&self.up_over_1200),
            down_over_1472: r(&self.down_over_1472),
            up_over_1472: r(&self.up_over_1472),
            down_max_pkt: r(&self.down_max_pkt),
            up_max_pkt: r(&self.up_max_pkt),
            dropped_down: r(&self.dropped_down),
            dropped_up: r(&self.dropped_up),
            dup: r(&self.dup),
            reordered: r(&self.reordered),
            stalled: r(&self.stalled),
        }
    }

    fn record_udp(&self, up: bool, len: usize) {
        let n = len as u64;
        if up {
            self.up_bytes.fetch_add(n, Ordering::Relaxed);
            self.up_pkts.fetch_add(1, Ordering::Relaxed);
            self.up_max_pkt.fetch_max(n, Ordering::Relaxed);
            if len > 1200 {
                self.up_over_1200.fetch_add(1, Ordering::Relaxed);
            }
            if len > 1472 {
                self.up_over_1472.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            self.down_bytes.fetch_add(n, Ordering::Relaxed);
            self.down_pkts.fetch_add(1, Ordering::Relaxed);
            self.down_max_pkt.fetch_max(n, Ordering::Relaxed);
            if len > 1200 {
                self.down_over_1200.fetch_add(1, Ordering::Relaxed);
            }
            if len > 1472 {
                self.down_over_1472.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn record_stream(&self, up: bool, len: usize) {
        let n = len as u64;
        if up {
            self.up_bytes.fetch_add(n, Ordering::Relaxed);
            self.up_pkts.fetch_add(1, Ordering::Relaxed);
        } else {
            self.down_bytes.fetch_add(n, Ordering::Relaxed);
            self.down_pkts.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub(crate) struct WireProxy {
    pub(crate) addr: SocketAddr,
    pub(crate) counters: Arc<WireCounters>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub(crate) is_stream: bool,
}

impl WireProxy {
    pub(crate) fn udp(server: SocketAddr, faults: Faults) -> Self {
        let front = bind_udp();
        let addr = front.local_addr().expect("udp proxy addr");
        let counters = Arc::new(WireCounters::default());
        let shared = counters.clone();
        let thread = std::thread::spawn(move || run_udp_proxy(front, server, faults, &shared));
        Self { addr, counters, thread: Some(thread), is_stream: false }
    }

    pub(crate) fn tcp(server: SocketAddr, faults: Faults) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("tcp proxy bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("tcp proxy addr");
        let counters = Arc::new(WireCounters::default());
        let shared = counters.clone();
        let thread = std::thread::spawn(move || run_tcp_proxy(listener, server, faults, &shared));
        Self { addr, counters, thread: Some(thread), is_stream: true }
    }
}

impl Drop for WireProxy {
    fn drop(&mut self) {
        self.counters.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn bind_udp() -> UdpSocket {
    let s = UdpSocket::bind("127.0.0.1:0").expect("bind udp");
    s.set_nonblocking(true).expect("nonblocking");
    s
}

fn run_udp_proxy(front: UdpSocket, server: SocketAddr, faults: Faults, c: &WireCounters) {
    let mut upstream: BTreeMap<SocketAddr, UdpSocket> = BTreeMap::new();
    let mut queue: Vec<(Instant, SocketAddr, bool, Vec<u8>)> = Vec::new();
    let mut rng = Rng(faults.seed);
    let mut buf = [0u8; 8192];
    let jitter_span = (2 * faults.jitter.as_micros() as u64).saturating_add(1);
    let fast = faults.is_clean_udp();
    while !c.stop.load(Ordering::Relaxed) {
        let mut active = false;
        while let Ok((len, client)) = front.recv_from(&mut buf) {
            active = true;
            c.record_udp(true, len);
            let sock = upstream.entry(client).or_insert_with(bind_udp);
            if fast {
                let _ = sock.send_to(&buf[..len], server);
            } else {
                enqueue_udp(&mut queue, &mut rng, faults, jitter_span, client, true, &buf[..len], c);
            }
        }
        for (&client, s) in &upstream {
            while let Ok((len, _)) = s.recv_from(&mut buf) {
                active = true;
                c.record_udp(false, len);
                if fast {
                    let _ = front.send_to(&buf[..len], client);
                } else {
                    enqueue_udp(&mut queue, &mut rng, faults, jitter_span, client, false, &buf[..len], c);
                }
            }
        }
        if !queue.is_empty() {
            let now = Instant::now();
            queue.sort_by_key(|q| q.0);
            let due = queue.iter().take_while(|q| q.0 <= now).count();
            for (_, client, up, data) in queue.drain(..due) {
                active = true;
                let _ = if up { upstream[&client].send_to(&data, server) } else { front.send_to(&data, client) };
            }
        }
        if !active {
            std::thread::sleep(Duration::from_micros(250));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn enqueue_udp(
    queue: &mut Vec<(Instant, SocketAddr, bool, Vec<u8>)>,
    rng: &mut Rng,
    faults: Faults,
    jitter_span: u64,
    client: SocketAddr,
    up: bool,
    data: &[u8],
    c: &WireCounters,
) {
    if rng.chance(faults.loss_pct) {
        let drop_counter = if up { &c.dropped_up } else { &c.dropped_down };
        drop_counter.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let now = Instant::now();
    let dup = rng.chance(faults.dup_pct);
    if dup {
        c.dup.fetch_add(1, Ordering::Relaxed);
    }
    for _ in 0..=u8::from(dup) {
        let jit = Duration::from_micros(rng.next() % jitter_span);
        let mut delay = faults.delay.saturating_sub(faults.jitter) + jit;
        if rng.chance(faults.reorder_pct) {
            delay += faults.reorder_delay;
            c.reordered.fetch_add(1, Ordering::Relaxed);
        }
        queue.push((now + delay, client, up, data.to_vec()));
    }
}

struct TcpPipe {
    client: TcpStream,
    upstream: TcpStream,
    to_up: VecDeque<(Instant, Vec<u8>)>,
    to_down: VecDeque<(Instant, Vec<u8>)>,
    out_up: VecDeque<u8>,
    out_down: VecDeque<u8>,
    last_up: Instant,
    last_down: Instant,
}

fn write_tcp(stream: &mut TcpStream, pending: &mut VecDeque<u8>) -> (bool, bool) {
    let mut active = false;
    while !pending.is_empty() {
        let (a, b) = pending.as_slices();
        let chunk = if a.is_empty() { b } else { a };
        match stream.write(chunk) {
            Ok(0) => return (false, active),
            Ok(n) => {
                pending.drain(..n);
                active = true;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(_) => return (false, active),
        }
    }
    (true, active)
}

#[allow(clippy::too_many_arguments)]
fn read_tcp(
    stream: &mut TcpStream,
    up: bool,
    buf: &mut [u8],
    delayed: &mut VecDeque<(Instant, Vec<u8>)>,
    out: &mut VecDeque<u8>,
    last: &mut Instant,
    rng: &mut Rng,
    faults: Faults,
    jitter_span: u64,
    c: &WireCounters,
) -> (bool, bool) {
    let fast = faults.delay.is_zero() && faults.jitter.is_zero() && faults.stall_pct == 0;
    let mut active = false;
    loop {
        match stream.read(buf) {
            Ok(0) => return (false, active),
            Ok(n) => {
                active = true;
                c.record_stream(up, n);
                if fast {
                    out.extend(&buf[..n]);
                } else {
                    let now = Instant::now();
                    let jit = Duration::from_micros(rng.next() % jitter_span);
                    let mut due = now + faults.delay.saturating_sub(faults.jitter) + jit;
                    if rng.chance(faults.stall_pct) {
                        due += faults.stall_delay;
                        c.stalled.fetch_add(1, Ordering::Relaxed);
                    }
                    due = due.max(*last);
                    *last = due;
                    delayed.push_back((due, buf[..n].to_vec()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(_) => return (false, active),
        }
    }
    (true, active)
}

fn run_tcp_proxy(listener: TcpListener, server: SocketAddr, faults: Faults, c: &WireCounters) {
    let mut pipes: Vec<TcpPipe> = Vec::new();
    let mut rng = Rng(faults.seed);
    let mut buf = [0u8; 8192];
    let jitter_span = (2 * faults.jitter.as_micros() as u64).saturating_add(1);
    while !c.stop.load(Ordering::Relaxed) {
        let mut active = false;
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
                    to_up: VecDeque::new(),
                    to_down: VecDeque::new(),
                    out_up: VecDeque::new(),
                    out_down: VecDeque::new(),
                    last_up: now,
                    last_down: now,
                });
                active = true;
            }
        }
        let now = Instant::now();
        pipes.retain_mut(|p| {
            let (mut ok, a1) =
                read_tcp(&mut p.client, true, &mut buf, &mut p.to_up, &mut p.out_up, &mut p.last_up, &mut rng, faults, jitter_span, c);
            let (ok2, a2) = read_tcp(
                &mut p.upstream,
                false,
                &mut buf,
                &mut p.to_down,
                &mut p.out_down,
                &mut p.last_down,
                &mut rng,
                faults,
                jitter_span,
                c,
            );
            ok &= ok2;
            active |= a1 || a2;
            while p.to_up.front().is_some_and(|(due, _)| *due <= now) {
                if let Some((_, d)) = p.to_up.pop_front() {
                    p.out_up.extend(d);
                }
            }
            while p.to_down.front().is_some_and(|(due, _)| *due <= now) {
                if let Some((_, d)) = p.to_down.pop_front() {
                    p.out_down.extend(d);
                }
            }
            let (w1, a3) = write_tcp(&mut p.upstream, &mut p.out_up);
            let (w2, a4) = write_tcp(&mut p.client, &mut p.out_down);
            active |= a3 || a4;
            ok && w1 && w2
        });
        if !active {
            std::thread::sleep(Duration::from_micros(250));
        }
    }
}
