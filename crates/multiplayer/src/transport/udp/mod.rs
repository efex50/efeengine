//! [`Transport`] over UDP, on `efeengine_platform::net`. Native only.
//!
//! [`Channel::Control`] is reliable and ordered. [`Channel::State`] and [`Channel::Input`] are
//! single datagrams that may be lost, duplicated or reordered. No datagram is longer than 1,200
//! bytes, so [`max_packet_len`](Transport::max_packet_len) is that minus the header.
//!
//! Before a server keeps anything about an address it has the client return a cookie (a keyed
//! hash of address, port, client nonce and time), so the address is not spoofed. Handshake
//! replies are never larger than the request, so the server cannot be used to amplify traffic.
//! Each connection then has a random id; datagrams with another id or from another address are
//! ignored.
//!
//! What a server keeps is bounded per address (IPv4 address or IPv6 /64) and in total. When the
//! total is reached, a newcomer takes a place from the address holding the most, so one address
//! cannot shut the others out. Someone with many addresses still can.
//!
//! **This is neither encryption nor authentication.** Everything travels in the clear, and whoever
//! can see the traffic can read, forge or end a connection. The cookie only shows that a client
//! receives at the address it claims; it says nothing about who the client is. Do not send
//! credentials, and do not treat a peer or connection id as proof of identity.
//!
//! Nothing runs in the background: [`poll`](Transport::poll) and [`flush`](Transport::flush) do
//! the receiving, resending, keepalives and timeouts, so call them every frame.

#![cfg(not(target_arch = "wasm32"))]

mod admission;
mod reliable;
mod wire;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use efeengine_platform::net::{Datagram, udp_bind};
use efeengine_platform::time::Instant;
use efeengine_platform::{ErrorKind, random_bytes};

use self::admission::{Cookies, Room, Source};
use self::reliable::Reliable;
use self::wire::{Cookie, Packet};
use super::{Channel, PeerId, Transport, TransportError, TransportEvent};

/// The only peer a client transport knows.
pub const SERVER: PeerId = PeerId(0);

/// How long a disconnected peer may take to acknowledge what was sent before the disconnect.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy)]
pub struct UdpConfig {
    /// Connections a server holds, closing ones included. When full, only a client from an
    /// address with fewer connections than the largest holder gets in, and takes its newest.
    pub max_peers: usize,
    /// Connections from one IPv4 address or IPv6 /64.
    pub max_peers_per_ip: usize,
    /// Accepted handshakes a server remembers, against replay, until their cookies expire.
    pub max_cookies: usize,
    /// Of those, the ones from one IPv4 address or IPv6 /64: its handshakes per `cookie_lifetime`.
    pub max_cookies_per_ip: usize,
    /// A client gives up connecting after this.
    pub handshake_timeout: Duration,
    /// Time between a client's handshake attempts.
    pub handshake_retry: Duration,
    /// A connection that delivers nothing for this long is gone.
    pub idle_timeout: Duration,
    /// Something is sent at least this often.
    pub keepalive: Duration,
    /// Reliable packets per peer waiting for the send window before `send` returns `WouldBlock`.
    pub max_pending: usize,
    /// Datagrams read until `poll` returns `None` (and starts over).
    pub datagrams_per_poll: usize,
    /// How long after its Hello a client's cookie is accepted.
    pub cookie_lifetime: Duration,
}

impl Default for UdpConfig {
    fn default() -> Self {
        Self {
            max_peers: 64,
            max_peers_per_ip: 16,
            max_cookies: 4096,
            max_cookies_per_ip: 32,
            handshake_timeout: Duration::from_secs(5),
            handshake_retry: Duration::from_millis(200),
            idle_timeout: Duration::from_secs(10),
            keepalive: Duration::from_secs(1),
            max_pending: 512,
            datagrams_per_poll: 512,
            cookie_lifetime: Duration::from_secs(10),
        }
    }
}

struct Conn {
    addr: SocketAddr,
    id: u64,
    /// The client's handshake nonce, to repeat a lost accept.
    nonce: u64,
    reliable: Reliable,
    heard: Instant,
    sent: Instant,
    /// Disconnected locally: deliver what is queued until then, report nothing.
    closing: Option<Instant>,
}

impl Conn {
    fn new(addr: SocketAddr, id: u64, nonce: u64, rtt: Option<Duration>, now: Instant) -> Self {
        Self { addr, id, nonce, reliable: Reliable::new(rtt), heard: now, sent: now, closing: None }
    }

    fn data(&mut self, socket: &dyn Datagram, channel: u8, seq: u32, payload: &[u8], now: Instant) -> Result<(), TransportError> {
        let packet = wire::data(self.id, channel, self.reliable.ack(), seq, payload);
        socket.send_to(&packet, self.addr).map_err(io)?;
        self.reliable.ack_due = false;
        self.sent = now;
        Ok(())
    }

    /// Send what is due. `false` once the peer has stopped answering.
    fn pump(&mut self, socket: &dyn Datagram, now: Instant) -> bool {
        let Some(segments) = self.reliable.due(now) else { return false };
        for (seq, payload) in segments {
            // a datagram the socket refuses counts as lost and is resent later
            let _ = self.data(socket, Channel::Control as u8, seq, &payload, now);
        }
        true
    }

    /// A last attempt at what is unacknowledged, then goodbye, without waiting for either.
    fn farewell(&mut self, socket: &dyn Datagram, now: Instant) {
        let unacked: Vec<(u32, Vec<u8>)> = self.reliable.unacked().map(|(seq, data)| (seq, data.to_vec())).collect();
        for (seq, payload) in unacked {
            let _ = self.data(socket, Channel::Control as u8, seq, &payload, now);
        }
        self.bye(socket);
    }

    /// Tell the peer it is over; repeated because there is no answer to wait for.
    fn bye(&self, socket: &dyn Datagram) {
        let packet = wire::bye(self.id);
        for _ in 0..3 {
            let _ = socket.send_to(&packet, self.addr);
        }
    }
}

struct Server {
    cookies: Cookies,
    next_peer: u64,
}

struct Connecting {
    server: SocketAddr,
    nonce: u64,
    cookie: Option<(u64, Cookie)>,
    started: Instant,
    sent: Instant,
    responses: u32,
}

enum Role {
    Server(Server),
    Connecting(Connecting),
    Client,
}

pub struct UdpTransport {
    socket: Box<dyn Datagram>,
    config: UdpConfig,
    role: Role,
    peers: BTreeMap<PeerId, Conn>,
    addresses: HashMap<SocketAddr, PeerId>,
    events: VecDeque<TransportEvent>,
    reads: usize,
}

fn io(e: efeengine_platform::Error) -> TransportError {
    match e.kind {
        ErrorKind::WouldBlock => TransportError::WouldBlock,
        _ => TransportError::Io(e.to_string()),
    }
}

fn random_u64() -> Result<u64, TransportError> {
    let mut bytes = [0; 8];
    random_bytes(&mut bytes).map_err(io)?;
    Ok(u64::from_le_bytes(bytes))
}

impl UdpTransport {
    fn new(socket: Box<dyn Datagram>, config: UdpConfig, role: Role) -> Self {
        Self { socket, config, role, peers: BTreeMap::new(), addresses: HashMap::new(), events: VecDeque::new(), reads: 0 }
    }

    /// A server on `addr`.
    pub fn listen(addr: SocketAddr, config: UdpConfig) -> Result<Self, TransportError> {
        let mut secret = [0; 32];
        random_bytes(&mut secret).map_err(io)?;
        let server = Server { cookies: Cookies::new(secret), next_peer: 1 };
        Ok(Self::new(udp_bind(addr).map_err(io)?, config, Role::Server(server)))
    }

    /// A client of the server at `server`. [`TransportEvent::Connected`] follows once the
    /// handshake is done, [`TransportEvent::Disconnected`] if it times out.
    pub fn connect(server: SocketAddr, config: UdpConfig) -> Result<Self, TransportError> {
        let any: SocketAddr = match server {
            SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
            SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
        };
        let socket = udp_bind(any).map_err(io)?;
        let now = Instant::now();
        let connecting = Connecting { server, nonce: random_u64()?, cookie: None, started: now, sent: now, responses: 0 };
        let _ = socket.send_to(&wire::hello(connecting.nonce), server);
        Ok(Self::new(socket, config, Role::Connecting(connecting)))
    }

    pub fn local_addr(&self) -> Result<SocketAddr, TransportError> {
        self.socket.local_addr().map_err(io)
    }

    fn remove(&mut self, peer: PeerId) -> Option<Conn> {
        let conn = self.peers.remove(&peer)?;
        self.addresses.remove(&conn.addr);
        Some(conn)
    }

    /// Remove a connection the other side or a timeout ended.
    fn lost(&mut self, peer: PeerId) {
        if let Some(conn) = self.remove(peer)
            && conn.closing.is_none()
        {
            self.events.push_back(TransportEvent::Disconnected(peer));
        }
    }

    fn add(&mut self, peer: PeerId, conn: Conn) {
        self.addresses.insert(conn.addr, peer);
        self.peers.insert(peer, conn);
        self.events.push_back(TransportEvent::Connected(peer));
    }

    fn datagram(&mut self, data: &[u8], from: SocketAddr, now: Instant) {
        let Some(packet) = wire::parse(data) else { return };
        match packet {
            Packet::Hello { nonce } => {
                let Role::Server(server) = &self.role else { return };
                let issued = server.cookies.time(now);
                let cookie = server.cookies.cookie(from, nonce, issued);
                let _ = self.socket.send_to(&wire::challenge(nonce, issued, &cookie), from);
            }
            Packet::Response { nonce, issued, cookie } => self.validate(from, nonce, issued, cookie, now),
            Packet::Challenge { nonce, issued, cookie } => {
                let Role::Connecting(c) = &mut self.role else { return };
                if from != c.server || nonce != c.nonce || c.cookie.is_some() {
                    return;
                }
                c.cookie = Some((issued, cookie));
                c.sent = now;
                c.responses = 0;
                let _ = self.socket.send_to(&wire::response(nonce, issued, &cookie), from);
            }
            Packet::Accept { id, nonce } => {
                let Role::Connecting(c) = &self.role else { return };
                if from != c.server || nonce != c.nonce || id == 0 {
                    return;
                }
                // only an accept of a response sent once says how long the round trip takes
                let rtt = (c.cookie.is_some() && c.responses == 0).then(|| now - c.sent);
                self.role = Role::Client;
                self.add(SERVER, Conn::new(from, id, nonce, rtt, now));
            }
            Packet::Data { id, channel, ack, bits, seq, payload } => {
                let Some(&peer) = self.addresses.get(&from) else { return };
                let Some(conn) = self.peers.get_mut(&peer).filter(|c| c.id == id) else { return };
                let channel = match channel {
                    0 => Some(Channel::Control),
                    1 => Some(Channel::State),
                    2 => Some(Channel::Input),
                    wire::ACK_ONLY => None,
                    _ => return,
                };
                conn.heard = now;
                conn.reliable.on_ack(ack, bits, now);
                let mut delivered = Vec::new();
                match channel {
                    Some(Channel::Control) => conn.reliable.on_data(seq, payload, &mut delivered),
                    Some(_) => delivered.push(Arc::from(payload)),
                    None => {}
                }
                if conn.closing.is_none() {
                    let channel = channel.unwrap_or(Channel::Control);
                    self.events.extend(delivered.into_iter().map(|d| TransportEvent::Packet(peer, channel, d)));
                }
            }
            Packet::Bye { id } => {
                let Some(&peer) = self.addresses.get(&from) else { return };
                if self.peers.get(&peer).is_some_and(|c| c.id == id) {
                    self.lost(peer);
                }
            }
        }
    }

    /// A cookie came back: accept the connection if it is ours, current and unused.
    fn validate(&mut self, from: SocketAddr, nonce: u64, issued: u64, cookie: Cookie, now: Instant) {
        let Role::Server(server) = &mut self.role else { return };
        let config = &self.config;
        let Some(age) = server.cookies.age(from, nonce, issued, cookie, now, config.cookie_lifetime) else { return };
        let old = self.addresses.get(&from).copied();
        if let Some(conn) = old.and_then(|p| self.peers.get(&p))
            && conn.nonce == nonce
        {
            if conn.closing.is_none() {
                let _ = self.socket.send_to(&wire::accept(conn.id, nonce), from);
            }
            return;
        }
        let source = Source::of(from);
        // the connection to drop to make room for this one
        let mut evicted = None;
        if old.is_none() {
            let mut held = BTreeMap::new();
            for conn in self.peers.values() {
                *held.entry(Source::of(conn.addr)).or_insert(0) += 1;
            }
            let own = held.get(&source).copied().unwrap_or(0);
            if own >= config.max_peers_per_ip {
                return;
            }
            if self.peers.len() >= config.max_peers {
                let Some(from) = admission::yielding(held, own) else { return };
                // one that is closing anyway, else the newest: the established ones stay
                evicted = self
                    .peers
                    .iter()
                    .filter(|(_, c)| Source::of(c.addr) == from)
                    .max_by_key(|&(&peer, c)| (c.closing.is_some(), peer))
                    .map(|(&peer, _)| peer);
            }
        }
        let Ok(id) = random_u64() else { return };
        let id = id.max(1);
        let room = Room { lifetime: config.cookie_lifetime, per_source: config.max_cookies_per_ip, total: config.max_cookies };
        if !server.cookies.spend(source, issued, cookie, now, room) {
            return;
        }
        let peer = PeerId(server.next_peer);
        server.next_peer += 1;
        // the same address starting over replaces its old connection
        for gone in old.into_iter().chain(evicted) {
            if let Some(conn) = self.peers.get(&gone)
                && evicted == Some(gone)
            {
                conn.bye(&*self.socket);
            }
            self.lost(gone);
        }
        let _ = self.socket.send_to(&wire::accept(id, nonce), from);
        // the cookie left with the challenge: unless the client had to repeat its response,
        // its age is a round trip
        let rtt = (age < self.config.handshake_retry).then_some(age);
        self.add(peer, Conn::new(from, id, nonce, rtt, now));
    }

    /// Handshake attempts, resends, acknowledgements, keepalives and timeouts.
    fn service(&mut self, now: Instant) {
        if let Role::Connecting(c) = &mut self.role {
            if now - c.started > self.config.handshake_timeout {
                self.role = Role::Client;
                self.events.push_back(TransportEvent::Disconnected(SERVER));
            } else if now - c.sent >= self.config.handshake_retry {
                c.sent = now;
                c.responses += 1;
                // start over if the cookie is not answered: it may have expired
                if c.responses > 3 {
                    c.cookie = None;
                }
                let packet = match &c.cookie {
                    Some((issued, cookie)) => wire::response(c.nonce, *issued, cookie),
                    None => wire::hello(c.nonce),
                };
                let _ = self.socket.send_to(&packet, c.server);
            }
        }
        let mut gone = Vec::new();
        for (&peer, conn) in &mut self.peers {
            let alive = now - conn.heard <= self.config.idle_timeout && conn.pump(&*self.socket, now);
            if let Some(deadline) = conn.closing
                && (!alive || conn.reliable.idle() || now >= deadline)
            {
                conn.bye(&*self.socket);
                gone.push(peer);
            } else if !alive {
                gone.push(peer);
            } else if conn.reliable.ack_due || now - conn.sent >= self.config.keepalive {
                let _ = conn.data(&*self.socket, wire::ACK_ONLY, 0, &[], now);
            }
        }
        for peer in gone {
            self.lost(peer);
        }
    }
}

impl Transport for UdpTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        // one byte more than allowed, to tell a too long datagram from a full one
        let mut buf = [0; wire::MAX_DATAGRAM + 1];
        let now = Instant::now();
        while self.events.is_empty() && self.reads < self.config.datagrams_per_poll {
            match self.socket.recv_from(&mut buf) {
                Ok((n, from)) => {
                    self.reads += 1;
                    self.datagram(&buf[..n], from, now);
                }
                Err(e) if e.kind == ErrorKind::WouldBlock => break,
                // an ICMP error for an earlier send, which some systems report here
                Err(e) if e.kind == ErrorKind::Disconnected => self.reads += 1,
                Err(e) => return Err(io(e)),
            }
        }
        if self.events.is_empty() {
            self.service(now);
        }
        let event = self.events.pop_front();
        if event.is_none() {
            self.reads = 0;
        }
        Ok(event)
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        if data.len() > wire::MAX_PAYLOAD {
            return Err(TransportError::TooLarge);
        }
        let now = Instant::now();
        let conn = self.peers.get_mut(&peer).filter(|c| c.closing.is_none()).ok_or(TransportError::NotConnected)?;
        if !channel.reliable() {
            return conn.data(&*self.socket, channel as u8, 0, &data, now);
        }
        if !conn.reliable.queue(data, self.config.max_pending) {
            return Err(TransportError::WouldBlock);
        }
        // a peer that stopped answering is reported by the next `poll`
        conn.pump(&*self.socket, now);
        Ok(())
    }

    /// A server goes on delivering what was sent before, for up to a second. A client says goodbye
    /// at once, since nothing may poll it afterwards: unacknowledged data is sent one more time.
    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        if peer == SERVER && matches!(self.role, Role::Connecting(_)) {
            self.role = Role::Client;
            return Ok(());
        }
        let now = Instant::now();
        let conn = self.peers.get_mut(&peer).filter(|c| c.closing.is_none()).ok_or(TransportError::NotConnected)?;
        if matches!(self.role, Role::Server(_)) {
            conn.closing = Some(now + CLOSE_TIMEOUT);
        } else {
            conn.farewell(&*self.socket, now);
            self.remove(peer);
        }
        self.events.retain(
            |e| !matches!(e, TransportEvent::Connected(p) | TransportEvent::Packet(p, ..) | TransportEvent::Disconnected(p) if *p == peer),
        );
        self.service(now);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        self.service(Instant::now());
        Ok(())
    }

    fn max_packet_len(&self) -> usize {
        wire::MAX_PAYLOAD
    }
}

impl Drop for UdpTransport {
    fn drop(&mut self) {
        let now = Instant::now();
        for conn in self.peers.values_mut() {
            conn.farewell(&*self.socket, now);
        }
    }
}
