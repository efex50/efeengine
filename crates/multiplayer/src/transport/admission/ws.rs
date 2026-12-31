//! Authenticated WebSocket wrapper speaking the `EFTK` / `EFAR` admission preamble before EFEN.
//!
//! The server wraps `efeengine_platform::net::WsListener` directly so the very first binary
//! message on the wire is literally `"EFTK" | version:u8 | ticket:[u8; 32]` (no channel byte).
//! Once admitted and replied to with `EFAR(Ok)`, both sides switch to the normal
//! [`websocket`](crate::transport::websocket) channel-byte framing.
//!
//! Because `WsConfig::max_message` is configured per listener, a single first WebSocket
//! frame between `max_first_message + 1` and `websocket.max_packet + 1` is read by `tungstenite`
//! before `AdmittedWebSocketServer` refuses it with [`WsAdmissionReason::TooLarge`] and closes
//! the socket.

use std::sync::Arc;
use std::time::Duration;

use efeengine_platform::net::{self, WebSocket, WsConfig};
use efeengine_platform::time::Instant;
use efeengine_platform::{Bytes, ErrorKind, Request};

use super::{TicketBytes, WsAdmissionReason, check_ws_url_no_secrets, decode_efar, strip_url_query, zero_slice};
use crate::transport::websocket::{Events, SERVER, WebSocketConfig, read_from, send_on};
use crate::transport::{Channel, PeerId, Transport, TransportError, TransportEvent};

/// A client reading its one server's backlog in one go (matches `WebSocketClient`).
const CLIENT_READ_BUDGET: usize = 4096;

enum ClientState {
    Connecting(Request<Box<dyn WebSocket>>),
    Admitting { socket: Box<dyn WebSocket>, deadline: Instant },
    Open(Box<dyn WebSocket>),
    Closed,
}

/// WebSocket client that presents a one-use [`TicketBytes`] in the first `EFTK` binary message and
/// waits for `EFAR(Ok)` before emitting [`TransportEvent::Connected`].
///
/// Works on native (`ws://` and `wss://`) and in the browser. Refuses URLs with userinfo or
/// secret-bearing query/fragment parameters and drops the ticket bytes immediately after sending.
pub struct AdmittedWebSocketClient {
    state: ClientState,
    ticket: Option<TicketBytes>,
    config: WebSocketConfig,
    events: Events,
    rejection_reason: Option<WsAdmissionReason>,
}

impl std::fmt::Debug for AdmittedWebSocketClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = match self.state {
            ClientState::Connecting(_) => "connecting",
            ClientState::Admitting { .. } => "admitting",
            ClientState::Open(_) => "open",
            ClientState::Closed => "closed",
        };
        f.debug_struct("AdmittedWebSocketClient")
            .field("state", &state)
            .field("has_ticket", &self.ticket.is_some())
            .field("rejection_reason", &self.rejection_reason)
            .finish_non_exhaustive()
    }
}

impl AdmittedWebSocketClient {
    /// Connect to `url` and authenticate using `ticket` inside the first `EFTK` binary frame.
    pub fn connect(url: &str, ticket: TicketBytes, config: WebSocketConfig) -> Result<Self, TransportError> {
        check_ws_url_no_secrets(url).map_err(|msg| TransportError::Io(msg.to_owned()))?;
        let socket_config = WsConfig {
            max_message: config.max_queued.max(config.max_packet + 1),
            max_buffered: config.max_queued + 64,
            timeout: config.handshake_timeout,
            allowed_origins: None,
            allow_missing_origin: true,
            binary_only: true,
            extra_root_certs: config.extra_root_certs.clone(),
        };
        let request = net::ws_connect_with(url, socket_config).map_err(|e| {
            let safe_url = strip_url_query(url);
            TransportError::Io(format!("{safe_url}: {}", e.kind_str()))
        })?;
        Ok(Self {
            state: ClientState::Connecting(request),
            ticket: Some(ticket),
            config,
            events: Events::default(),
            rejection_reason: None,
        })
    }

    /// Clear refusal reason sent by the server if admission failed.
    pub fn rejection_reason(&self) -> Option<WsAdmissionReason> {
        self.rejection_reason
    }

    fn close(&mut self) {
        self.ticket.take();
        match &mut self.state {
            ClientState::Admitting { socket, .. } | ClientState::Open(socket) => {
                let _ = socket.close();
            }
            ClientState::Connecting(_) | ClientState::Closed => {}
        }
        self.state = ClientState::Closed;
    }
}

trait ErrorKindStr {
    fn kind_str(&self) -> &'static str;
}

impl ErrorKindStr for efeengine_platform::Error {
    fn kind_str(&self) -> &'static str {
        match self.kind {
            ErrorKind::WouldBlock => "would block",
            ErrorKind::TimedOut => "timed out",
            ErrorKind::InvalidData => "invalid data",
            ErrorKind::TooLarge => "message too large",
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::Disconnected => "disconnected",
            _ => "connection error",
        }
    }
}

impl Transport for AdmittedWebSocketClient {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        let Self { state, ticket, config, events, rejection_reason } = self;
        Ok(events.next(|queue| {
            if let ClientState::Connecting(request) = state {
                match request.try_take() {
                    None => return,
                    Some(Ok(mut socket)) => {
                        let Some(raw_ticket) = ticket.take() else {
                            let _ = socket.close();
                            *state = ClientState::Closed;
                            *rejection_reason = Some(WsAdmissionReason::InvalidTicket);
                            queue.push_back(TransportEvent::Disconnected(SERVER));
                            return;
                        };
                        let mut eftk = raw_ticket.encode_eftk();
                        let send_res = socket.send(Bytes::from(eftk.to_vec()));
                        zero_slice(&mut eftk);
                        drop(raw_ticket);
                        if send_res.is_err() {
                            let _ = socket.close();
                            *state = ClientState::Closed;
                            queue.push_back(TransportEvent::Disconnected(SERVER));
                            return;
                        }
                        let timeout = config.handshake_timeout.max(Duration::from_millis(1));
                        *state = ClientState::Admitting { socket, deadline: Instant::now() + timeout };
                    }
                    Some(Err(e)) => {
                        log::warn!("admitted websocket connect: {}", e.kind_str());
                        ticket.take();
                        *state = ClientState::Closed;
                        queue.push_back(TransportEvent::Disconnected(SERVER));
                        return;
                    }
                }
            }
            if let ClientState::Admitting { socket, deadline } = state {
                if Instant::now() >= *deadline {
                    let _ = socket.close();
                    *state = ClientState::Closed;
                    *rejection_reason = Some(WsAdmissionReason::TimedOut);
                    queue.push_back(TransportEvent::Disconnected(SERVER));
                    return;
                }
                match socket.recv() {
                    Ok(message) => match decode_efar(&message) {
                        Ok(WsAdmissionReason::Ok) => {
                            let ClientState::Admitting { socket, .. } = std::mem::replace(state, ClientState::Closed) else {
                                return;
                            };
                            *state = ClientState::Open(socket);
                            queue.push_back(TransportEvent::Connected(SERVER));
                        }
                        Ok(reason) => {
                            let _ = socket.close();
                            *state = ClientState::Closed;
                            *rejection_reason = Some(reason);
                            queue.push_back(TransportEvent::Disconnected(SERVER));
                        }
                        Err(_) => {
                            let _ = socket.close();
                            *state = ClientState::Closed;
                            *rejection_reason = Some(WsAdmissionReason::Malformed);
                            queue.push_back(TransportEvent::Disconnected(SERVER));
                        }
                    },
                    Err(e) if e.kind == ErrorKind::WouldBlock => return,
                    Err(_) => {
                        let _ = socket.close();
                        *state = ClientState::Closed;
                        queue.push_back(TransportEvent::Disconnected(SERVER));
                        return;
                    }
                }
            }
            if let ClientState::Open(socket) = state
                && !read_from(socket.as_mut(), SERVER, CLIENT_READ_BUDGET, config.max_packet, queue)
            {
                let _ = socket.close();
                *state = ClientState::Closed;
                queue.push_back(TransportEvent::Disconnected(SERVER));
            }
        }))
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        let ClientState::Open(socket) = &mut self.state else { return Err(TransportError::NotConnected) };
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

    fn flush(&mut self) -> Result<(), TransportError> {
        Ok(())
    }

    fn max_packet_len(&self) -> usize {
        self.config.max_packet
    }
}

#[cfg(not(target_family = "wasm"))]
pub use server::{AdmittedWebSocketConfig, AdmittedWebSocketServer};

#[cfg(not(target_family = "wasm"))]
mod server {
    use std::collections::BTreeMap;
    use std::net::SocketAddr;

    use efeengine_platform::net::WsListener;

    use super::*;
    use crate::transport::admission::store::{SharedTicketStore, TicketHash};
    use crate::transport::admission::{
        AdmissionError, AdmissionPolicy, EFTK_LEN, PeerAuthenticator, PeerIdentity, SharedAdmissionLedger, current_unix_secs, encode_efar,
        validate_origin,
    };

    /// Messages read from one admitted peer per poll burst.
    const READ_BUDGET: usize = 64;

    /// Configuration for [`AdmittedWebSocketServer`].
    #[derive(Debug, Clone)]
    pub struct AdmittedWebSocketConfig {
        /// Underlying framing, queue and HTTP handshake settings.
        /// `allowed_origins` and `allow_missing_origin` are taken from this struct instead.
        pub websocket: WebSocketConfig,
        /// Explicit allowlist of exact `Origin` header values (e.g. `https://game.example`).
        pub allowed_origins: Vec<String>,
        /// Accept requests that carry no `Origin` header (non-browser clients). Defaults to `false`.
        pub allow_missing_origin: bool,
        /// Maximum admitted peers connected at once.
        pub max_admitted: usize,
        /// Maximum connections waiting for their first `EFTK` message.
        pub max_pending: usize,
        /// Maximum byte length accepted for the first (`EFTK`) binary message.
        pub max_first_message: usize,
        /// Maximum time a connection may stay unadmitted before being dropped.
        pub admission_timeout: Duration,
        /// Maximum `EFTK` verification attempts processed per second (burst capped at 1 second).
        pub attempts_per_second: u32,
        /// Optional single-room restriction checked before emitting `Connected`.
        pub policy: AdmissionPolicy,
    }

    impl AdmittedWebSocketConfig {
        /// Create a fail-closed browser admission config for the given explicit origins.
        pub fn new(allowed_origins: Vec<String>) -> Self {
            Self {
                websocket: WebSocketConfig::default(),
                allowed_origins,
                allow_missing_origin: false,
                max_admitted: 64,
                max_pending: 64,
                max_first_message: EFTK_LEN,
                admission_timeout: Duration::from_secs(5),
                attempts_per_second: 32,
                policy: AdmissionPolicy::default(),
            }
        }

        pub fn validate(&self) -> Result<(), AdmissionError> {
            if self.max_admitted == 0 {
                return Err(AdmissionError::InvalidConfig("max_admitted must be greater than zero"));
            }
            if self.max_pending == 0 {
                return Err(AdmissionError::InvalidConfig("max_pending must be greater than zero"));
            }
            if self.max_first_message < EFTK_LEN {
                return Err(AdmissionError::InvalidConfig("max_first_message must be at least EFTK_LEN (37)"));
            }
            if self.admission_timeout.is_zero() {
                return Err(AdmissionError::InvalidConfig("admission_timeout must be greater than zero"));
            }
            if self.attempts_per_second == 0 {
                return Err(AdmissionError::InvalidConfig("attempts_per_second must be greater than zero"));
            }
            if self.websocket.accepts_per_second == 0 {
                return Err(AdmissionError::InvalidConfig("accepts_per_second must be greater than zero"));
            }
            if self.allowed_origins.is_empty() && !self.allow_missing_origin {
                return Err(AdmissionError::InvalidConfig("allowed_origins must not be empty when missing origin is refused"));
            }
            for origin in &self.allowed_origins {
                validate_origin(origin)?;
            }
            Ok(())
        }
    }

    struct PendingPeer {
        socket: Box<dyn WebSocket>,
        deadline: Instant,
    }

    struct AdmittedPeer {
        socket: Box<dyn WebSocket>,
        identity: PeerIdentity,
        ticket_hash: TicketHash,
    }

    /// Plain `ws://` server requiring a valid one-use `EFTK` ticket before exposing `Connected`.
    ///
    /// Deploy behind a TLS reverse proxy (`wss://`) for public Internet clients.
    pub struct AdmittedWebSocketServer {
        listener: WsListener,
        tickets: SharedTicketStore,
        ledger: Option<SharedAdmissionLedger>,
        config: AdmittedWebSocketConfig,
        pending: BTreeMap<PeerId, PendingPeer>,
        admitted: BTreeMap<PeerId, AdmittedPeer>,
        /// Identities of closed peers, kept until their `Disconnected` event has been polled, so that
        /// messages still queued before it never look unauthenticated.
        leaving: BTreeMap<PeerId, PeerIdentity>,
        next_pending_id: u64,
        next_peer: u64,
        accepts: f64,
        accepts_refilled: Instant,
        attempts: f64,
        attempts_refilled: Instant,
        events: Events,
    }

    impl std::fmt::Debug for AdmittedWebSocketServer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("AdmittedWebSocketServer")
                .field("pending", &self.pending.len())
                .field("admitted", &self.admitted.len())
                .field("max_pending", &self.config.max_pending)
                .field("max_admitted", &self.config.max_admitted)
                .field("allow_missing_origin", &self.config.allow_missing_origin)
                .finish_non_exhaustive()
        }
    }

    fn reject_socket(mut socket: Box<dyn WebSocket>, reason: WsAdmissionReason) {
        let _ = socket.send(Bytes::from(encode_efar(reason).to_vec()));
        let _ = socket.close();
    }

    impl AdmittedWebSocketServer {
        /// Bind a WebSocket listener requiring hashed one-use tickets from `tickets`.
        pub fn bind(
            addr: SocketAddr,
            config: AdmittedWebSocketConfig,
            tickets: SharedTicketStore,
            ledger: Option<SharedAdmissionLedger>,
        ) -> Result<Self, TransportError> {
            config.validate().map_err(|e| TransportError::Io(e.to_string()))?;
            let socket_config = WsConfig {
                max_message: config.websocket.max_packet + 1,
                max_buffered: config.websocket.max_queued + 64,
                timeout: config.websocket.handshake_timeout,
                allowed_origins: Some(config.allowed_origins.clone()),
                allow_missing_origin: config.allow_missing_origin,
                binary_only: true,
                extra_root_certs: Vec::new(),
            };
            let listener = net::ws_listen(addr, socket_config).map_err(|e| TransportError::Io(e.to_string()))?;
            let now = Instant::now();
            let accepts = f64::from(config.websocket.accepts_per_second);
            let attempts = f64::from(config.attempts_per_second);
            Ok(Self {
                listener,
                tickets,
                ledger,
                config,
                pending: BTreeMap::new(),
                admitted: BTreeMap::new(),
                leaving: BTreeMap::new(),
                next_pending_id: 1,
                next_peer: 1,
                accepts,
                accepts_refilled: now,
                attempts,
                attempts_refilled: now,
                events: Events::default(),
            })
        }

        pub fn local_addr(&self) -> Result<SocketAddr, TransportError> {
            self.listener.local_addr().map_err(|e| TransportError::Io(e.to_string()))
        }

        pub fn peer_count(&self) -> usize {
            self.admitted.len()
        }

        pub fn pending_count(&self) -> usize {
            self.pending.len()
        }

        fn release_entry(&self, ticket_hash: &TicketHash, identity: &PeerIdentity) {
            let now_secs = current_unix_secs().unwrap_or(0);
            self.tickets.mark_disconnected(ticket_hash, now_secs);
            if let Some(ledger) = &self.ledger {
                ledger.mark_disconnected(identity.admission_id, now_secs);
            }
        }

        fn accept(&mut self) {
            let rate = f64::from(self.config.websocket.accepts_per_second);
            let now = Instant::now();
            self.accepts = (self.accepts + now.saturating_duration_since(self.accepts_refilled).as_secs_f64() * rate).min(rate);
            self.accepts_refilled = now;
            while self.accepts >= 1.0 {
                match self.listener.accept() {
                    Ok(socket) => {
                        self.accepts -= 1.0;
                        if self.pending.len() >= self.config.max_pending || self.admitted.len() >= self.config.max_admitted {
                            reject_socket(socket, WsAdmissionReason::ServerBusy);
                            continue;
                        }
                        let id = PeerId(self.next_pending_id);
                        self.next_pending_id = self.next_pending_id.wrapping_add(1).max(1);
                        let deadline = Instant::now() + self.config.admission_timeout;
                        self.pending.insert(id, PendingPeer { socket, deadline });
                    }
                    Err(e) if e.kind == ErrorKind::WouldBlock => break,
                    Err(e) => {
                        log::warn!("admitted websocket accept: {e}");
                        break;
                    }
                }
            }
        }

        fn take_attempt_token(&mut self) -> bool {
            let rate = f64::from(self.config.attempts_per_second);
            let now = Instant::now();
            self.attempts = (self.attempts + now.saturating_duration_since(self.attempts_refilled).as_secs_f64() * rate).min(rate);
            self.attempts_refilled = now;
            if self.attempts < 1.0 {
                return false;
            }
            self.attempts -= 1.0;
            true
        }

        fn poll_pending(&mut self, queue: &mut std::collections::VecDeque<TransportEvent>) {
            let now = Instant::now();
            let pending_ids: Vec<PeerId> = self.pending.keys().copied().collect();
            for pid in pending_ids {
                let expired = self.pending.get(&pid).is_some_and(|p| now >= p.deadline);
                if expired {
                    if let Some(p) = self.pending.remove(&pid) {
                        reject_socket(p.socket, WsAdmissionReason::TimedOut);
                    }
                    continue;
                }
                let recv = match self.pending.get_mut(&pid) {
                    Some(p) => p.socket.recv(),
                    None => continue,
                };
                let message = match recv {
                    Ok(bytes) => bytes,
                    Err(e) if e.kind == ErrorKind::WouldBlock => continue,
                    Err(e) if e.kind == ErrorKind::TooLarge => {
                        if let Some(p) = self.pending.remove(&pid) {
                            reject_socket(p.socket, WsAdmissionReason::TooLarge);
                        }
                        continue;
                    }
                    Err(_) => {
                        self.pending.remove(&pid);
                        continue;
                    }
                };
                let Some(mut pending) = self.pending.remove(&pid) else { continue };
                if message.len() > self.config.max_first_message {
                    reject_socket(pending.socket, WsAdmissionReason::TooLarge);
                    continue;
                }
                if !self.take_attempt_token() {
                    reject_socket(pending.socket, WsAdmissionReason::RateLimited);
                    continue;
                }
                let ticket = match TicketBytes::decode_eftk(&message) {
                    Ok(t) => t,
                    Err(err) => {
                        reject_socket(pending.socket, WsAdmissionReason::from_error(&err));
                        continue;
                    }
                };
                if self.admitted.len() >= self.config.max_admitted {
                    reject_socket(pending.socket, WsAdmissionReason::ServerBusy);
                    continue;
                }
                let Ok(now_secs) = current_unix_secs() else {
                    reject_socket(pending.socket, WsAdmissionReason::ServerBusy);
                    continue;
                };
                let (identity, ticket_hash) =
                    match self.tickets.redeem_with_ledger(&ticket, &self.config.policy, self.ledger.as_ref(), now_secs) {
                        Ok(ok) => ok,
                        Err(err) => {
                            log::debug!("websocket admission refused: {err}");
                            reject_socket(pending.socket, WsAdmissionReason::from_error(&err));
                            continue;
                        }
                    };
                drop(ticket);
                if pending.socket.send(Bytes::from(encode_efar(WsAdmissionReason::Ok).to_vec())).is_err() {
                    self.release_entry(&ticket_hash, &identity);
                    let _ = pending.socket.close();
                    continue;
                }
                let Some(next) = self.next_peer.checked_add(1) else {
                    self.release_entry(&ticket_hash, &identity);
                    let _ = pending.socket.close();
                    continue;
                };
                let id = PeerId(self.next_peer);
                self.next_peer = next;
                self.admitted.insert(id, AdmittedPeer { socket: pending.socket, identity, ticket_hash });
                queue.push_back(TransportEvent::Connected(id));
            }
        }
    }

    impl Drop for AdmittedWebSocketServer {
        fn drop(&mut self) {
            for entry in self.admitted.values() {
                self.release_entry(&entry.ticket_hash, &entry.identity);
            }
        }
    }

    impl PeerAuthenticator for AdmittedWebSocketServer {
        fn identity(&self, peer: PeerId) -> Option<&PeerIdentity> {
            self.admitted.get(&peer).map(|entry| &entry.identity).or_else(|| self.leaving.get(&peer))
        }
    }

    impl Transport for AdmittedWebSocketServer {
        fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
            if self.events.queue.is_empty() && !self.events.pumped {
                self.accept();
            }
            if !self.events.pumped && self.events.queue.is_empty() {
                let mut queue = std::mem::take(&mut self.events.queue);
                self.poll_pending(&mut queue);
                let max_packet = self.config.websocket.max_packet;
                let mut dropped = Vec::new();
                self.admitted.retain(|&id, entry| {
                    let alive = read_from(entry.socket.as_mut(), id, READ_BUDGET, max_packet, &mut queue);
                    if !alive {
                        dropped.push((id, entry.ticket_hash, entry.identity));
                        queue.push_back(TransportEvent::Disconnected(id));
                    }
                    alive
                });
                for (id, hash, identity) in dropped {
                    self.leaving.insert(id, identity);
                    self.release_entry(&hash, &identity);
                }
                self.events.queue = queue;
                self.events.pumped = true;
            }
            let event = self.events.queue.pop_front();
            match &event {
                Some(TransportEvent::Disconnected(peer)) => {
                    self.leaving.remove(peer);
                }
                None => self.events.pumped = false,
                _ => {}
            }
            Ok(event)
        }

        fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
            let entry = self.admitted.get_mut(&peer).ok_or(TransportError::NotConnected)?;
            if send_on(entry.socket.as_mut(), channel, &data, &self.config.websocket)? {
                return Ok(());
            }
            if let Some(removed) = self.admitted.remove(&peer) {
                self.leaving.insert(peer, removed.identity);
                self.release_entry(&removed.ticket_hash, &removed.identity);
            }
            self.events.queue.push_back(TransportEvent::Disconnected(peer));
            Err(TransportError::NotConnected)
        }

        fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
            let mut removed = self.admitted.remove(&peer).ok_or(TransportError::NotConnected)?;
            self.release_entry(&removed.ticket_hash, &removed.identity);
            let _ = removed.socket.close();
            Ok(())
        }

        fn flush(&mut self) -> Result<(), TransportError> {
            Ok(())
        }

        fn max_packet_len(&self) -> usize {
            self.config.websocket.max_packet
        }

        fn peer_identity(&self, peer: PeerId) -> Option<PeerIdentity> {
            self.identity(peer).copied()
        }
    }
}
