//! Loopback UDP fault proxy shared by transport contract tests (and reusable by other UDP
//! transports such as renet).
#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

pub fn local_addr() -> SocketAddr {
    "127.0.0.1:0".parse().expect("valid loopback address")
}

pub fn raw_socket() -> UdpSocket {
    let socket = UdpSocket::bind(local_addr()).expect("bind loopback udp socket");
    socket.set_nonblocking(true).expect("set nonblocking");
    socket
}

/// Deterministic splitmix64 PRNG for fault injection.
#[derive(Clone, Debug)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// Fault parameters applied to each forwarded datagram in both directions.
#[derive(Clone, Copy, Debug)]
pub struct Conditions {
    pub loss: u64,
    pub duplicate: u64,
    /// Probability that a datagram is held back long enough for later ones to overtake it.
    pub reorder: u64,
    pub delay: Duration,
    pub jitter: Duration,
}

pub const CLEAN: Conditions = Conditions { loss: 0, duplicate: 0, reorder: 0, delay: Duration::ZERO, jitter: Duration::ZERO };

pub const LOSSY: Conditions =
    Conditions { loss: 20, duplicate: 15, reorder: 15, delay: Duration::from_millis(5), jitter: Duration::from_millis(10) };

/// Matches the rough-network scenario: ~150 ms one-way delay (120 ms + 0..=60 ms jitter), 5% loss.
pub const ROUGH: Conditions =
    Conditions { loss: 5, duplicate: 0, reorder: 0, delay: Duration::from_millis(120), jitter: Duration::from_millis(60) };

/// Forwards UDP datagrams between clients and a server while injecting loss, duplication,
/// reordering, delay and jitter.
pub struct Proxy {
    front: UdpSocket,
    server: SocketAddr,
    /// One upstream socket towards the server per client address.
    upstream: BTreeMap<SocketAddr, UdpSocket>,
    queue: VecDeque<(Instant, Option<SocketAddr>, SocketAddr, Vec<u8>)>,
    pub conditions: Conditions,
    max_datagram: Option<usize>,
    rng: Rng,
    pub dropped: usize,
    pub forwarded: usize,
    /// Datagrams received from clients entering the proxy (before drops).
    pub up_in: usize,
    /// Datagrams received from the server entering the proxy (before drops).
    pub down_in: usize,
    /// Payload bytes received from clients entering the proxy (before drops).
    pub up_bytes: usize,
    /// Payload bytes received from the server entering the proxy (before drops).
    pub down_bytes: usize,
}

impl Proxy {
    pub fn new(server: SocketAddr, conditions: Conditions) -> Self {
        Self::with_limit(server, conditions, None)
    }

    pub fn with_limit(server: SocketAddr, conditions: Conditions, max_datagram: Option<usize>) -> Self {
        Self {
            front: raw_socket(),
            server,
            upstream: BTreeMap::new(),
            queue: VecDeque::new(),
            conditions,
            max_datagram,
            rng: Rng(7),
            dropped: 0,
            forwarded: 0,
            up_in: 0,
            down_in: 0,
            up_bytes: 0,
            down_bytes: 0,
        }
    }

    pub fn reset_counters(&mut self) {
        self.dropped = 0;
        self.forwarded = 0;
        self.up_in = 0;
        self.down_in = 0;
        self.up_bytes = 0;
        self.down_bytes = 0;
    }

    pub fn addr(&self) -> SocketAddr {
        self.front.local_addr().expect("proxy local addr")
    }

    /// `via` is the client whose upstream socket sends, `None` for the front socket.
    fn take(&mut self, via: Option<SocketAddr>, to: SocketAddr, data: &[u8]) {
        if via.is_some() {
            self.up_in += 1;
            self.up_bytes += data.len();
        } else {
            self.down_in += 1;
            self.down_bytes += data.len();
        }
        if let Some(limit) = self.max_datagram {
            assert!(data.len() <= limit, "datagram of {} bytes exceeds {limit}", data.len());
        }
        let c = self.conditions;
        if self.rng.chance(c.loss) {
            self.dropped += 1;
            return;
        }
        for _ in 0..=u64::from(self.rng.chance(c.duplicate)) {
            let jitter = c.jitter.as_micros() as u64;
            let delay = c.delay + Duration::from_micros(self.rng.next() % (jitter + 1));
            let delay = if self.rng.chance(c.reorder) { delay + Duration::from_millis(20) } else { delay };
            self.queue.push_back((Instant::now() + delay, via, to, data.to_vec()));
        }
    }

    pub fn pump(&mut self) {
        let mut buf = [0u8; 4096];
        while let Ok((n, client)) = self.front.recv_from(&mut buf) {
            self.upstream.entry(client).or_insert_with(raw_socket);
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
            let (_, via, to, data) = self.queue.remove(i).expect("index in bounds");
            let socket = via.map_or(&self.front, |client| &self.upstream[&client]);
            if socket.send_to(&data, to).is_ok() {
                self.forwarded += 1;
            }
        }
    }
}
