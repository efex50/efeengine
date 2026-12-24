//! TCP transport on [`efeengine_platform::net`]. Nothing blocks, and one drain of
//! [`poll`](Transport::poll) does a bounded amount of socket work.
//!
//! A frame is the payload length (`u32`, little endian), a channel byte (0 control, 1 state,
//! 2 input) and the payload. Every channel arrives reliably and in order; the channel only
//! decides what happens when a peer's outbound queue is full.

use std::collections::{BTreeMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use efeengine_platform::Request;
use efeengine_platform::net::{self, Listener, Stream};
use efeengine_platform::time::Instant;

use super::simulated::SERVER;
use super::{Channel, PeerId, Transport, TransportError, TransportEvent};

const HEADER: usize = 5;
const CHUNK: usize = 16 * 1024;
/// Chunks read from one peer in one pump.
const READ_CHUNKS: usize = 8;
const ACCEPTS_PER_PUMP: u32 = 16;
/// How long a disconnected peer may take to receive what was queued for it.
const LINGER: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct TcpConfig {
    /// Largest payload sent or accepted.
    pub max_packet_len: usize,
    /// State and input packets are dropped when more than this would be queued for a peer.
    pub max_queued: usize,
    /// A peer whose queue would exceed this with a control packet is disconnected. The default
    /// leaves room for one full snapshot on top of `max_queued`.
    pub max_control_queued: usize,
    /// Server: open connections, including ones still being closed.
    pub max_connections: usize,
    /// Server: connections accepted per second (the burst is the same number).
    pub accepts_per_second: u32,
    /// Server: a connection without a complete frame after this long is dropped.
    pub first_frame_timeout: Duration,
    /// Client: the platform also gives up after 10 s.
    pub connect_timeout: Duration,
}

impl Default for TcpConfig {
    fn default() -> Self {
        Self {
            max_packet_len: 64 * 1024,
            max_queued: 256 * 1024,
            max_control_queued: (2048 + 256) * 1024,
            max_connections: 128,
            accepts_per_second: 32,
            first_frame_timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(5),
        }
    }
}

enum ReadState {
    /// Nothing more to read right now.
    Idle,
    /// The budget ran out first.
    More,
    /// Closed, failed or violated the framing.
    End,
}

struct Conn {
    stream: Box<dyn Stream>,
    input: Vec<u8>,
    output: VecDeque<u8>,
    first_frame_by: Option<Instant>,
    /// A write failed. The peer is dropped once what it sent before has been read.
    broken: bool,
}

impl Conn {
    fn new(stream: Box<dyn Stream>, first_frame_by: Option<Instant>) -> Self {
        Self { stream, input: Vec::new(), output: VecDeque::new(), first_frame_by, broken: false }
    }

    fn write(&mut self) {
        while !self.broken && !self.output.is_empty() {
            match self.stream.write(self.output.as_slices().0) {
                Ok(0) => self.broken = true,
                Ok(n) => drop(self.output.drain(..n)),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    log::debug!("tcp write: {e}");
                    self.broken = true;
                }
            }
        }
    }

    fn read(&mut self, id: PeerId, max: usize, chunk: &mut [u8], events: &mut VecDeque<TransportEvent>) -> ReadState {
        for _ in 0..READ_CHUNKS {
            match self.stream.read(chunk) {
                Ok(0) => return ReadState::End,
                Ok(n) => {
                    self.input.extend_from_slice(&chunk[..n]);
                    if let Err(why) = self.parse(id, max, events) {
                        log::debug!("tcp peer {id:?}: {why}");
                        return ReadState::End;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return ReadState::Idle,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    log::debug!("tcp read: {e}");
                    return ReadState::End;
                }
            }
        }
        ReadState::More
    }

    /// Take the complete frames out of `input`. The length is checked as soon as the header is
    /// there, so `input` never grows towards a length that is over the limit.
    fn parse(&mut self, id: PeerId, max: usize, events: &mut VecDeque<TransportEvent>) -> Result<(), &'static str> {
        let mut at = 0;
        while let Some(&[a, b, c, d, channel]) = self.input.get(at..at + HEADER) {
            let len = u32::from_le_bytes([a, b, c, d]) as usize;
            if len > max {
                return Err("frame over the length limit");
            }
            let channel = match channel {
                0 => Channel::Control,
                1 => Channel::State,
                2 => Channel::Input,
                _ => return Err("unknown channel"),
            };
            let Some(data) = self.input.get(at + HEADER..at + HEADER + len) else { break };
            events.push_back(TransportEvent::Packet(id, channel, Arc::from(data)));
            self.first_frame_by = None;
            at += HEADER + len;
        }
        self.input.drain(..at);
        Ok(())
    }

    /// Close after reading what has arrived: closing with unread data resets the connection,
    /// which can lose what was just sent.
    fn close(mut self, chunk: &mut [u8]) {
        for _ in 0..READ_CHUNKS {
            if !matches!(self.stream.read(chunk), Ok(n) if n > 0) {
                break;
            }
        }
        if let Err(e) = self.stream.close() {
            log::debug!("{e}");
        }
    }
}

/// What server and client share.
struct Peers {
    config: TcpConfig,
    open: BTreeMap<PeerId, Conn>,
    /// Disconnected by us, still receiving their queue.
    closing: Vec<(Conn, Instant)>,
    events: VecDeque<TransportEvent>,
    /// The current drain of `poll` has already done its socket work.
    pumped: bool,
    chunk: Vec<u8>,
}

impl Peers {
    fn new(config: TcpConfig) -> Self {
        Self { config, open: BTreeMap::new(), closing: Vec::new(), events: VecDeque::new(), pumped: false, chunk: vec![0; CHUNK] }
    }

    fn pump(&mut self, now: Instant) {
        let max = self.config.max_packet_len;
        let mut dead = Vec::new();
        for (&id, conn) in &mut self.open {
            let state = conn.read(id, max, &mut self.chunk, &mut self.events);
            conn.write();
            let silent = conn.first_frame_by.is_some_and(|by| now >= by);
            if silent || matches!(state, ReadState::End) || (conn.broken && matches!(state, ReadState::Idle)) {
                dead.push(id);
            }
        }
        for id in dead {
            self.drop_peer(id);
        }
        self.close_finished(now);
    }

    /// Drop a peer the owner did not ask to drop, and report it.
    fn drop_peer(&mut self, id: PeerId) {
        if let Some(conn) = self.open.remove(&id) {
            conn.close(&mut self.chunk);
            self.events.push_back(TransportEvent::Disconnected(id));
        }
    }

    fn close_finished(&mut self, now: Instant) {
        let mut i = 0;
        while i < self.closing.len() {
            let (conn, deadline) = &mut self.closing[i];
            conn.write();
            if conn.output.is_empty() || conn.broken || now >= *deadline {
                self.closing.swap_remove(i).0.close(&mut self.chunk);
            } else {
                i += 1;
            }
        }
    }

    fn next(&mut self, pump: impl FnOnce(&mut Self, Instant)) -> Option<TransportEvent> {
        if self.events.is_empty() && !self.pumped {
            pump(self, Instant::now());
            self.pumped = true;
        }
        let event = self.events.pop_front();
        if event.is_none() {
            self.pumped = false;
        }
        event
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: &[u8]) -> Result<(), TransportError> {
        if data.len() > self.config.max_packet_len {
            return Err(TransportError::TooLarge);
        }
        let len = u32::try_from(data.len()).map_err(|_| TransportError::TooLarge)?;
        let Some(conn) = self.open.get_mut(&peer) else { return Err(TransportError::NotConnected) };
        let limit = if channel.reliable() { self.config.max_control_queued } else { self.config.max_queued };
        let fits = |conn: &Conn| conn.output.len() + HEADER + data.len() <= limit;
        if !fits(conn) {
            conn.write();
        }
        if !fits(conn) {
            if !channel.reliable() {
                return Ok(());
            }
            log::warn!("tcp peer {peer:?} is too slow: control queue full");
            self.drop_peer(peer);
            return Err(TransportError::NotConnected);
        }
        conn.output.extend(len.to_le_bytes());
        conn.output.push_back(match channel {
            Channel::Control => 0,
            Channel::State => 1,
            Channel::Input => 2,
        });
        conn.output.extend(data);
        Ok(())
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        let Some(conn) = self.open.remove(&peer) else { return Err(TransportError::NotConnected) };
        self.events.retain(
            |e| !matches!(e, TransportEvent::Connected(p) | TransportEvent::Packet(p, ..) | TransportEvent::Disconnected(p) if *p == peer),
        );
        let now = Instant::now();
        self.closing.push((conn, now + LINGER));
        self.close_finished(now);
        Ok(())
    }

    fn flush(&mut self) {
        self.open.values_mut().for_each(Conn::write);
        self.close_finished(Instant::now());
    }
}

/// Accepts many clients. Peer ids start at 1 and are never reused.
pub struct TcpServer {
    listener: Box<dyn Listener>,
    peers: Peers,
    next_peer: u64,
    accept_tokens: f64,
    refilled: Instant,
}

impl TcpServer {
    pub fn listen(addr: SocketAddr) -> efeengine_platform::Result<Self> {
        Self::listen_with(addr, TcpConfig::default())
    }

    pub fn listen_with(addr: SocketAddr, config: TcpConfig) -> efeengine_platform::Result<Self> {
        Ok(Self {
            listener: net::tcp_listen(addr)?,
            accept_tokens: f64::from(config.accepts_per_second),
            peers: Peers::new(config),
            next_peer: 1,
            refilled: Instant::now(),
        })
    }

    pub fn local_addr(&self) -> efeengine_platform::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Open connections, including ones still being closed.
    pub fn connections(&self) -> usize {
        self.peers.open.len() + self.peers.closing.len()
    }
}

impl Transport for TcpServer {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        let Self { listener, peers, next_peer, accept_tokens, refilled } = self;
        Ok(peers.next(|peers, now| {
            let rate = f64::from(peers.config.accepts_per_second);
            *accept_tokens = (*accept_tokens + now.saturating_duration_since(*refilled).as_secs_f64() * rate).min(rate);
            *refilled = now;
            // what is over the rate waits in the system's backlog
            for _ in 0..ACCEPTS_PER_PUMP {
                if *accept_tokens < 1.0 {
                    break;
                }
                let stream = match listener.accept() {
                    Ok(stream) => stream,
                    Err(e) => {
                        if e.kind != efeengine_platform::ErrorKind::WouldBlock {
                            log::warn!("{e}");
                        }
                        break;
                    }
                };
                *accept_tokens -= 1.0;
                if peers.open.len() + peers.closing.len() >= peers.config.max_connections {
                    continue;
                }
                let id = PeerId(*next_peer);
                *next_peer += 1;
                peers.open.insert(id, Conn::new(stream, Some(now + peers.config.first_frame_timeout)));
                peers.events.push_back(TransportEvent::Connected(id));
            }
            peers.pump(now);
        }))
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        self.peers.send(peer, channel, &data)
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        self.peers.disconnect(peer)
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        self.peers.flush();
        Ok(())
    }

    fn max_packet_len(&self) -> usize {
        self.peers.config.max_packet_len
    }
}

/// One connection to a server, known as peer [`SERVER`]. A failed or timed out connect is
/// reported as [`TransportEvent::Disconnected`]; [`error`](Self::error) says why.
pub struct TcpClient {
    connecting: Option<(Request<Box<dyn Stream>>, Instant)>,
    error: Option<efeengine_platform::Error>,
    peers: Peers,
}

impl TcpClient {
    pub fn connect(addr: SocketAddr) -> efeengine_platform::Result<Self> {
        Self::connect_with(addr, TcpConfig::default())
    }

    pub fn connect_with(addr: SocketAddr, config: TcpConfig) -> efeengine_platform::Result<Self> {
        let deadline = Instant::now() + config.connect_timeout;
        Ok(Self { connecting: Some((net::tcp_connect(addr)?, deadline)), error: None, peers: Peers::new(config) })
    }

    pub fn error(&self) -> Option<&efeengine_platform::Error> {
        self.error.as_ref()
    }
}

impl Transport for TcpClient {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        let Self { connecting, error, peers } = self;
        Ok(peers.next(|peers, now| {
            if let Some((request, deadline)) = connecting {
                let result = if now >= *deadline {
                    let kind = efeengine_platform::ErrorKind::TimedOut;
                    Some(Err(efeengine_platform::Error::new(kind, "net.tcp_connect", "connect timed out")))
                } else {
                    request.try_take()
                };
                if let Some(result) = result {
                    *connecting = None;
                    match result {
                        Ok(stream) => {
                            peers.open.insert(SERVER, Conn::new(stream, None));
                            peers.events.push_back(TransportEvent::Connected(SERVER));
                        }
                        Err(e) => {
                            log::debug!("{e}");
                            *error = Some(e);
                            peers.events.push_back(TransportEvent::Disconnected(SERVER));
                        }
                    }
                }
            }
            peers.pump(now);
        }))
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        self.peers.send(peer, channel, &data)
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        if peer == SERVER && self.connecting.take().is_some() {
            return Ok(());
        }
        self.peers.disconnect(peer)
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        self.peers.flush();
        Ok(())
    }

    fn max_packet_len(&self) -> usize {
        self.peers.config.max_packet_len
    }
}
