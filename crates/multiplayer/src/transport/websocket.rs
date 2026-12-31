//! [`Transport`] over WebSocket, on `efeengine_platform::net`. One binary message is one channel
//! byte followed by the packet; any other message drops the peer.
//!
//! The server is native only and speaks plain `ws://`: no TLS, no compression. The client works
//! natively and in the browser and speaks both `ws://` and `wss://` (natively via `rustls` and
//! `webpki-roots` when `websocket-tls` is enabled, which `websocket` turns on). A page served over
//! `https:` may only open `wss://` URLs (mixed content rules), so such a deployment needs an
//! external TLS proxy in front of the server, which both browser and native clients can connect to.
//!
//! Nothing here blocks. Each peer has a bounded outbound queue: when more than
//! [`WebSocketConfig::max_state_queued`] bytes wait, State and Input packets are dropped; when a
//! Control packet would exceed [`WebSocketConfig::max_queued`], the peer is disconnected.
//!
//! Plain `ws://` is neither encrypted nor authenticated; use `wss://` in production and do not
//! treat a `PeerId` as identity.

use std::collections::VecDeque;
use std::sync::Arc;

use efeengine_platform::net::{self, WebSocket, WsConfig};
use efeengine_platform::{Bytes, ErrorKind, Request};

use super::{Channel, PeerId, Transport, TransportError, TransportEvent};

/// The only peer a [`WebSocketClient`] knows.
pub const SERVER: PeerId = PeerId(0);

/// A client reads its one server's backlog in one go: after a pause (a hidden browser tab) a few
/// seconds of snapshots wait, and applying them over many frames would replay the past.
const CLIENT_READ_BUDGET: usize = 4096;

#[derive(Debug, Clone)]
pub struct WebSocketConfig {
    /// Largest packet sent or accepted.
    pub max_packet: usize,
    /// Queued outbound bytes beyond which unreliable packets are dropped.
    pub max_state_queued: usize,
    /// Queued outbound bytes beyond which a Control packet disconnects. The default leaves room
    /// for a fragmented full snapshot.
    pub max_queued: usize,
    /// Server: connected peers; further ones are closed at once.
    pub max_connections: usize,
    /// Server: completed handshakes taken per second.
    pub accepts_per_second: u32,
    /// Limit for connecting and for the handshake (native).
    pub handshake_timeout: std::time::Duration,
    /// Server: accepted `Origin` headers, such as `https://game.example`; `None` accepts any.
    pub allowed_origins: Option<Vec<String>>,
    /// Server: accept requests without an `Origin` header (non-browser clients). Defaults to
    /// `true` so existing non-browser callers keep working; browser admission sets this to `false`.
    pub allow_missing_origin: bool,
    /// Client (native `wss://`): extra root CA certificates (DER or PEM encoded) trusted in
    /// addition to Mozilla's roots (`webpki-roots`), e.g. for self-hosted servers and tests.
    /// Ignored on `ws://` and in the browser. Certificate and host name verification stay on.
    pub extra_root_certs: Vec<Vec<u8>>,
}

impl Default for WebSocketConfig {
    fn default() -> Self {
        Self {
            max_packet: 64 * 1024,
            max_state_queued: 256 * 1024,
            max_queued: (2 * 1024 + 256) * 1024,
            max_connections: 64,
            accepts_per_second: 32,
            handshake_timeout: std::time::Duration::from_secs(5),
            allowed_origins: None,
            allow_missing_origin: true,
            extra_root_certs: Vec::new(),
        }
    }
}

fn channel_byte(channel: Channel) -> u8 {
    match channel {
        Channel::Control => 0,
        Channel::State => 1,
        Channel::Input => 2,
    }
}

fn parse(message: &[u8], max_packet: usize) -> Option<(Channel, Arc<[u8]>)> {
    let (&first, packet) = message.split_first()?;
    let channel = match first {
        0 => Channel::Control,
        1 => Channel::State,
        2 => Channel::Input,
        _ => return None,
    };
    (packet.len() <= max_packet).then(|| (channel, Arc::from(packet)))
}

/// Queue a packet. `Ok(false)`: the connection has to be dropped.
pub(super) fn send_on(socket: &mut dyn WebSocket, channel: Channel, data: &[u8], config: &WebSocketConfig) -> Result<bool, TransportError> {
    if data.len() > config.max_packet {
        return Err(TransportError::TooLarge);
    }
    let limit = if channel.reliable() { config.max_queued } else { config.max_state_queued };
    if socket.buffered_bytes() + data.len() + 1 > limit {
        return Ok(!channel.reliable());
    }
    let mut message = Vec::with_capacity(data.len() + 1);
    message.push(channel_byte(channel));
    message.extend_from_slice(data);
    match socket.send(Bytes::from(message)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind == ErrorKind::WouldBlock => Ok(!channel.reliable()),
        Err(e) => {
            log::debug!("websocket send: {e}");
            Ok(false)
        }
    }
}

/// Move waiting messages of `peer` into `events`. `false`: the connection is over.
pub(super) fn read_from(
    socket: &mut dyn WebSocket,
    peer: PeerId,
    budget: usize,
    max_packet: usize,
    events: &mut VecDeque<TransportEvent>,
) -> bool {
    for _ in 0..budget {
        match socket.recv() {
            Ok(message) => match parse(&message, max_packet) {
                Some((channel, data)) => events.push_back(TransportEvent::Packet(peer, channel, data)),
                None => {
                    log::debug!("websocket {peer:?}: malformed message");
                    return false;
                }
            },
            Err(e) if e.kind == ErrorKind::WouldBlock => break,
            Err(e) => {
                log::debug!("websocket {peer:?}: {e}");
                return false;
            }
        }
    }
    true
}

/// Events waiting to be handed out; the sockets are read once per run of `poll` calls.
#[derive(Default)]
pub(super) struct Events {
    pub queue: VecDeque<TransportEvent>,
    pub pumped: bool,
}

impl Events {
    pub fn next(&mut self, pump: impl FnOnce(&mut VecDeque<TransportEvent>)) -> Option<TransportEvent> {
        if self.queue.is_empty() && !self.pumped {
            pump(&mut self.queue);
            self.pumped = true;
        }
        let event = self.queue.pop_front();
        if event.is_none() {
            self.pumped = false;
        }
        event
    }
}

enum State {
    Connecting(Request<Box<dyn WebSocket>>),
    Open(Box<dyn WebSocket>),
    Closed,
}

/// A connection to a [`WebSocketServer`]. `Connected` is reported once the handshake is done and
/// `Disconnected` if it fails or the connection ends.
pub struct WebSocketClient {
    state: State,
    config: WebSocketConfig,
    events: Events,
}

impl WebSocketClient {
    pub fn connect(url: &str) -> Result<Self, TransportError> {
        Self::connect_with(url, WebSocketConfig::default())
    }

    pub fn connect_with(url: &str, config: WebSocketConfig) -> Result<Self, TransportError> {
        let socket_config = WsConfig {
            // The browser drops the connection when its unread backlog is a few times this, and a
            // fragmented snapshot arrives faster than frames read it. `parse` enforces the limit.
            max_message: config.max_queued.max(config.max_packet + 1),
            max_buffered: config.max_queued + 64,
            timeout: config.handshake_timeout,
            allowed_origins: None,
            allow_missing_origin: true,
            binary_only: true,
            extra_root_certs: config.extra_root_certs.clone(),
        };
        let request = net::ws_connect_with(url, socket_config).map_err(|e| TransportError::Io(e.to_string()))?;
        Ok(Self { state: State::Connecting(request), config, events: Events::default() })
    }

    fn close(&mut self) {
        if let State::Open(socket) = &mut self.state {
            let _ = socket.close();
        }
        self.state = State::Closed;
    }
}

impl Transport for WebSocketClient {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        let Self { state, config, events } = self;
        Ok(events.next(|queue| {
            if let State::Connecting(request) = state {
                match request.try_take() {
                    None => return,
                    Some(Ok(socket)) => {
                        *state = State::Open(socket);
                        queue.push_back(TransportEvent::Connected(SERVER));
                    }
                    Some(Err(e)) => {
                        log::warn!("websocket connect: {e}");
                        *state = State::Closed;
                        queue.push_back(TransportEvent::Disconnected(SERVER));
                    }
                }
            }
            if let State::Open(socket) = state
                && !read_from(socket.as_mut(), SERVER, CLIENT_READ_BUDGET, config.max_packet, queue)
            {
                let _ = socket.close();
                *state = State::Closed;
                queue.push_back(TransportEvent::Disconnected(SERVER));
            }
        }))
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        let State::Open(socket) = &mut self.state else { return Err(TransportError::NotConnected) };
        if peer != SERVER {
            return Err(TransportError::NotConnected);
        }
        if send_on(socket.as_mut(), channel, &data, &self.config)? {
            return Ok(());
        }
        self.close();
        self.events.queue.push_back(TransportEvent::Disconnected(SERVER));
        Err(TransportError::NotConnected)
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        if peer != SERVER {
            return Err(TransportError::NotConnected);
        }
        self.close();
        Ok(())
    }

    /// Sends go out at once; queued remainders are pushed by `poll`.
    fn flush(&mut self) -> Result<(), TransportError> {
        Ok(())
    }

    fn max_packet_len(&self) -> usize {
        self.config.max_packet
    }
}

#[cfg(not(target_family = "wasm"))]
pub use server::WebSocketServer;

#[cfg(not(target_family = "wasm"))]
mod server {
    use std::collections::BTreeMap;
    use std::net::SocketAddr;

    use efeengine_platform::net::WsListener;
    use efeengine_platform::time::Instant;

    use super::*;

    /// Messages read from one peer between two `None`s of `poll`, so a flood cannot hold it.
    const READ_BUDGET: usize = 64;

    type Peers = BTreeMap<PeerId, Box<dyn WebSocket>>;

    /// A plain `ws://` server. Call [`poll`](Transport::poll) regularly: handshakes advance there.
    pub struct WebSocketServer {
        listener: WsListener,
        config: WebSocketConfig,
        peers: Peers,
        next_peer: u64,
        /// Handshakes that may be taken now, at most one second's worth.
        accepts: f64,
        refilled: Instant,
        events: Events,
    }

    impl WebSocketServer {
        pub fn bind(addr: SocketAddr, config: WebSocketConfig) -> Result<Self, TransportError> {
            let socket_config = WsConfig {
                max_message: config.max_packet + 1,
                max_buffered: config.max_queued + 64,
                timeout: config.handshake_timeout,
                allowed_origins: config.allowed_origins.clone(),
                allow_missing_origin: config.allow_missing_origin,
                binary_only: true,
                extra_root_certs: Vec::new(),
            };
            let listener = net::ws_listen(addr, socket_config).map_err(|e| TransportError::Io(e.to_string()))?;
            let accepts = f64::from(config.accepts_per_second);
            Ok(Self { listener, config, peers: Peers::new(), next_peer: 1, accepts, refilled: Instant::now(), events: Events::default() })
        }

        pub fn local_addr(&self) -> Result<SocketAddr, TransportError> {
            self.listener.local_addr().map_err(|e| TransportError::Io(e.to_string()))
        }

        pub fn peer_count(&self) -> usize {
            self.peers.len()
        }

        fn accept(&mut self) {
            let rate = f64::from(self.config.accepts_per_second);
            self.accepts = (self.accepts + self.refilled.elapsed().as_secs_f64() * rate).min(rate);
            self.refilled = Instant::now();
            while self.accepts >= 1.0 {
                match self.listener.accept() {
                    Ok(socket) => {
                        self.accepts -= 1.0;
                        // Dropping the socket closes it.
                        if self.peers.len() < self.config.max_connections {
                            let id = PeerId(self.next_peer);
                            self.next_peer += 1;
                            self.peers.insert(id, socket);
                            self.events.queue.push_back(TransportEvent::Connected(id));
                        }
                    }
                    Err(e) => {
                        if e.kind != ErrorKind::WouldBlock {
                            log::warn!("websocket accept: {e}");
                        }
                        break;
                    }
                }
            }
        }
    }

    impl Transport for WebSocketServer {
        fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
            if self.events.queue.is_empty() && !self.events.pumped {
                self.accept();
            }
            let Self { peers, config, events, .. } = self;
            Ok(events.next(|queue| {
                peers.retain(|&id, socket| {
                    let alive = read_from(socket.as_mut(), id, READ_BUDGET, config.max_packet, queue);
                    if !alive {
                        queue.push_back(TransportEvent::Disconnected(id));
                    }
                    alive
                });
            }))
        }

        fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
            let socket = self.peers.get_mut(&peer).ok_or(TransportError::NotConnected)?;
            if send_on(socket.as_mut(), channel, &data, &self.config)? {
                return Ok(());
            }
            self.peers.remove(&peer);
            self.events.queue.push_back(TransportEvent::Disconnected(peer));
            Err(TransportError::NotConnected)
        }

        fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
            let mut socket = self.peers.remove(&peer).ok_or(TransportError::NotConnected)?;
            let _ = socket.close();
            Ok(())
        }

        fn flush(&mut self) -> Result<(), TransportError> {
            Ok(())
        }

        fn max_packet_len(&self) -> usize {
            self.config.max_packet
        }
    }
}
