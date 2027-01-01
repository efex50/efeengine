//! Server-side encrypted UDP [`Transport`] backed by `renet` + `renet_netcode`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use efeengine_platform::net::bind_owned_udp;
use efeengine_platform::time::Instant;
use renet::{Bytes, RenetServer, ServerEvent};
use renet_netcode::{NetcodeServerTransport, ServerAuthentication, ServerConfig};

use crate::transport::admission::{AdmissionPolicy, EfadClaims, PeerAuthenticator, PeerIdentity, SharedAdmissionLedger, current_unix_secs};
use crate::transport::{Channel, Framing, PeerId, Transport, TransportError, TransportEvent};

use super::channels::{CONTROL_CHANNEL, POLL_ORDER, channel_id, connection_config};
use super::config::{RenetDisconnectReason, RenetError, RenetLimits, RenetServerConfig, current_unix_time};
use super::events::{EventQueue, ReasonLog, map_renet_reason};

/// Maximum round-robin passes over connected peers in a single `drain_messages` call.
const MAX_DRAIN_ROUNDS: usize = 256;

/// Optional `EFAD` admission verifier attached to a [`RenetServerTransport`].
#[derive(Clone, Debug)]
pub struct RenetAdmission {
    pub ledger: SharedAdmissionLedger,
    pub policy: AdmissionPolicy,
}

#[derive(Clone, Copy)]
enum PeerState {
    Connected,
    Draining { deadline: Duration, reason: RenetDisconnectReason },
}

struct PeerEntry {
    client_id: u64,
    state: PeerState,
    identity: Option<PeerIdentity>,
}

/// Server-side `renet` + `renet_netcode` listener implementing [`Transport`].
pub struct RenetServerTransport {
    server: RenetServer,
    transport: NetcodeServerTransport,
    local_addr: SocketAddr,
    protocol_id: u64,
    max_clients: usize,
    limits: RenetLimits,
    admission: Option<RenetAdmission>,
    /// Identities of closed peers, kept until their `Disconnected` event has been polled, so that
    /// events still queued before it never look unauthenticated.
    leaving: BTreeMap<PeerId, PeerIdentity>,
    peers: BTreeMap<PeerId, PeerEntry>,
    by_client: BTreeMap<u64, PeerId>,
    reasons: ReasonLog,
    events: EventQueue,
    next_peer: u64,
    poll_peer_cursor: usize,
    now: Duration,
    last_pump: Instant,
    explicit_tick: bool,
}

impl std::fmt::Debug for RenetServerTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenetServerTransport")
            .field("local_addr", &self.local_addr)
            .field("protocol_id", &self.protocol_id)
            .field("connected_clients", &self.peers.len())
            .field("max_clients", &self.max_clients)
            .finish_non_exhaustive()
    }
}

impl RenetServerTransport {
    /// Bind a UDP socket and start accepting authenticated, encrypted `renet_netcode` connections.
    ///
    /// Does not enforce `EFAD` admission records or single-use ledger checks; use
    /// [`bind_with_admission`](Self::bind_with_admission) for public servers.
    pub fn bind(config: RenetServerConfig) -> Result<Self, RenetError> {
        Self::bind_inner(config, None)
    }

    /// Bind a UDP socket that validates each client's encrypted `EFAD` user data against `admission`
    /// before exposing [`TransportEvent::Connected`].
    pub fn bind_with_admission(config: RenetServerConfig, admission: RenetAdmission) -> Result<Self, RenetError> {
        Self::bind_inner(config, Some(admission))
    }

    fn bind_inner(config: RenetServerConfig, admission: Option<RenetAdmission>) -> Result<Self, RenetError> {
        config.validate()?;
        let (socket, bound_addr) = bind_owned_udp(config.bind).map_err(|e| RenetError::Io(e.to_string()))?;
        let public_addresses = if config.public_addresses.is_empty() { vec![bound_addr] } else { config.public_addresses };
        let unix_now = current_unix_time()?;
        let server_config = ServerConfig {
            current_time: unix_now,
            max_clients: config.max_clients,
            protocol_id: config.protocol_id,
            public_addresses,
            authentication: ServerAuthentication::Secure { private_key: *config.private_key.as_bytes() },
        };
        let transport = NetcodeServerTransport::new(server_config, socket).map_err(|e| RenetError::Io(e.to_string()))?;
        let conn_config =
            connection_config(config.limits.channel_memory, config.limits.available_bytes_per_tick, config.limits.control_resend);
        Ok(Self {
            server: RenetServer::new(conn_config),
            transport,
            local_addr: bound_addr,
            protocol_id: config.protocol_id,
            max_clients: config.max_clients,
            limits: config.limits,
            admission,
            leaving: BTreeMap::new(),
            peers: BTreeMap::new(),
            by_client: BTreeMap::new(),
            reasons: ReasonLog::default(),
            events: EventQueue::default(),
            next_peer: 1,
            poll_peer_cursor: 0,
            now: Duration::ZERO,
            last_pump: Instant::now(),
            explicit_tick: false,
        })
    }

    /// Actual local UDP address the listener is bound to.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Number of currently connected (non-draining) peers.
    pub fn connected_clients(&self) -> usize {
        self.peers.values().filter(|p| matches!(p.state, PeerState::Connected)).count()
    }

    /// Terminal reason recorded for `peer` when it closed (bounded history).
    pub fn disconnect_reason(&self, peer: PeerId) -> Option<RenetDisconnectReason> {
        self.reasons.get(peer)
    }

    fn alloc_peer(&mut self) -> Result<PeerId, TransportError> {
        let id = self.next_peer;
        self.next_peer = id.checked_add(1).ok_or_else(|| TransportError::Io("peer id space exhausted".into()))?;
        Ok(PeerId(id))
    }

    fn push_disconnected(&mut self, peer: PeerId, identity: Option<PeerIdentity>) {
        if let Some(identity) = identity {
            self.leaving.insert(peer, identity);
        }
        self.events.push_control(TransportEvent::Disconnected(peer));
    }

    fn release_identity(&self, identity: Option<PeerIdentity>) {
        if let (Some(admission), Some(id)) = (&self.admission, identity) {
            let now_secs = current_unix_secs().unwrap_or(0);
            admission.ledger.mark_disconnected(id.admission_id, now_secs);
        }
    }

    fn verify_admission(&self, client_id: u64) -> Option<Option<PeerIdentity>> {
        let Some(admission) = &self.admission else {
            return Some(None);
        };
        let Some(user_data) = self.transport.user_data(client_id) else {
            log::debug!("renet client rejected: missing EFAD user data");
            return None;
        };
        let claims = match EfadClaims::decode(&user_data) {
            Ok(c) => c,
            Err(err) => {
                log::debug!("renet client rejected: {err}");
                return None;
            }
        };
        let Ok(now_secs) = current_unix_secs() else {
            log::debug!("renet client rejected: platform clock unavailable");
            return None;
        };
        match admission.ledger.redeem(&claims, &admission.policy, now_secs) {
            Ok(identity) => Some(Some(identity)),
            Err(err) => {
                log::debug!("renet client rejected: {err}");
                None
            }
        }
    }

    fn drain_server_events(&mut self) -> Result<(), TransportError> {
        let mut rejected_any = false;
        while let Some(event) = self.server.get_event() {
            match event {
                ServerEvent::ClientConnected { client_id } => {
                    let Some(identity) = self.verify_admission(client_id) else {
                        if let Some(old_peer) = self.by_client.remove(&client_id)
                            && let Some(old) = self.peers.remove(&old_peer)
                        {
                            self.release_identity(old.identity);
                            if matches!(old.state, PeerState::Connected) {
                                self.reasons.record(old_peer, RenetDisconnectReason::Transport);
                                self.push_disconnected(old_peer, old.identity);
                            }
                        }
                        self.server.disconnect(client_id);
                        rejected_any = true;
                        continue;
                    };
                    if let Some(old_peer) = self.by_client.remove(&client_id)
                        && let Some(old) = self.peers.remove(&old_peer)
                    {
                        self.release_identity(old.identity);
                        if matches!(old.state, PeerState::Connected) {
                            self.reasons.record(old_peer, RenetDisconnectReason::Transport);
                            self.push_disconnected(old_peer, old.identity);
                        }
                    }
                    let peer = self.alloc_peer()?;
                    self.peers.insert(peer, PeerEntry { client_id, state: PeerState::Connected, identity });
                    self.by_client.insert(client_id, peer);
                    self.events.push_control(TransportEvent::Connected(peer));
                }
                ServerEvent::ClientDisconnected { client_id, reason } => {
                    let Some(peer) = self.by_client.remove(&client_id) else {
                        // Already removed on local disconnect or rejected before Connected; suppress notice.
                        continue;
                    };
                    let Some(entry) = self.peers.remove(&peer) else { continue };
                    self.release_identity(entry.identity);
                    match entry.state {
                        PeerState::Draining { reason: RenetDisconnectReason::LocalClose, .. } => {
                            self.reasons.record(peer, RenetDisconnectReason::LocalClose);
                        }
                        PeerState::Draining { reason: local_reason, .. } => {
                            self.reasons.record(peer, local_reason);
                            self.push_disconnected(peer, entry.identity);
                        }
                        PeerState::Connected => {
                            self.reasons.record(peer, map_renet_reason(reason));
                            self.push_disconnected(peer, entry.identity);
                        }
                    }
                }
            }
        }
        if rejected_any {
            let _ = self.transport.update(Duration::ZERO, &mut self.server);
        }
        Ok(())
    }

    fn drop_violator(&mut self, peer: PeerId, reason: RenetDisconnectReason) {
        let Some(entry) = self.peers.remove(&peer) else { return };
        self.by_client.remove(&entry.client_id);
        self.release_identity(entry.identity);
        self.reasons.record(peer, reason);
        self.server.disconnect(entry.client_id);
        self.push_disconnected(peer, entry.identity);
    }

    fn drain_messages(&mut self) {
        if self.events.bytes() >= self.limits.event_queue_bytes {
            return;
        }
        let peer_ids: Vec<(PeerId, u64)> =
            self.peers.iter().filter_map(|(&peer, e)| matches!(e.state, PeerState::Connected).then_some((peer, e.client_id))).collect();
        if peer_ids.is_empty() {
            return;
        }
        let count = peer_ids.len();
        let start = self.poll_peer_cursor % count;
        let mut violators = Vec::new();
        for _ in 0..MAX_DRAIN_ROUNDS {
            let mut progressed = false;
            for offset in 0..count {
                if self.events.bytes() >= self.limits.event_queue_bytes {
                    self.poll_peer_cursor = (start + offset) % count;
                    break;
                }
                let (peer, client_id) = peer_ids[(start + offset) % count];
                if !self.peers.contains_key(&peer) {
                    continue;
                }
                for (cid, channel) in POLL_ORDER {
                    if self.events.bytes() >= self.limits.event_queue_bytes {
                        break;
                    }
                    let Some(bytes) = self.server.receive_message(client_id, cid) else { continue };
                    progressed = true;
                    let max_in = self.limits.max_len_for(channel);
                    if bytes.len() > max_in {
                        violators.push((peer, RenetDisconnectReason::MessageTooLarge));
                        break;
                    }
                    self.events.push_packet(peer, channel, Arc::from(bytes.as_ref()));
                }
            }
            for (peer, reason) in violators.drain(..) {
                self.drop_violator(peer, reason);
            }
            if !progressed || self.events.bytes() >= self.limits.event_queue_bytes {
                break;
            }
        }
        self.poll_peer_cursor = (start + 1) % count;
    }

    fn finish_draining(&mut self) -> Result<(), TransportError> {
        let ready: Vec<(PeerId, u64)> = self
            .peers
            .iter()
            .filter_map(|(&peer, entry)| {
                let PeerState::Draining { deadline, .. } = entry.state else { return None };
                let drained = self.server.channel_available_memory(entry.client_id, CONTROL_CHANNEL) >= self.limits.channel_memory;
                (drained || self.now >= deadline).then_some((peer, entry.client_id))
            })
            .collect();
        if ready.is_empty() {
            return Ok(());
        }
        for (peer, client_id) in ready {
            if let Some(entry) = self.peers.remove(&peer) {
                self.release_identity(entry.identity);
            }
            self.by_client.remove(&client_id);
            self.server.disconnect(client_id);
        }
        self.transport.update(Duration::ZERO, &mut self.server).map_err(|e| TransportError::Io(e.to_string()))?;
        self.drain_server_events()
    }

    fn step_network(&mut self, dt: Duration) -> Result<(), TransportError> {
        self.now = self.now.saturating_add(dt);
        self.server.update(dt);
        self.transport.update(dt, &mut self.server).map_err(|e| TransportError::Io(e.to_string()))?;
        self.drain_server_events()?;
        self.drain_messages();
        let draining = self.peers.values().any(|p| matches!(p.state, PeerState::Draining { .. }));
        if !self.explicit_tick || draining {
            self.transport.send_packets(&mut self.server);
            self.finish_draining()?;
        }
        Ok(())
    }
}

impl Drop for RenetServerTransport {
    fn drop(&mut self) {
        for entry in self.peers.values() {
            self.release_identity(entry.identity);
        }
    }
}

impl PeerAuthenticator for RenetServerTransport {
    fn identity(&self, peer: PeerId) -> Option<&PeerIdentity> {
        self.peers.get(&peer).and_then(|entry| entry.identity.as_ref()).or_else(|| self.leaving.get(&peer))
    }
}

impl Transport for RenetServerTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        if !self.explicit_tick && self.events.is_empty() {
            let now = Instant::now();
            let dt = now.saturating_duration_since(self.last_pump);
            self.last_pump = now;
            self.step_network(dt)?;
        }
        if self.events.is_empty() {
            self.drain_messages();
        }
        let event = self.events.pop();
        if let Some(TransportEvent::Disconnected(peer)) = &event {
            self.leaving.remove(peer);
        }
        Ok(event)
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        let Some(entry) = self.peers.get(&peer) else {
            return Err(TransportError::NotConnected);
        };
        if !matches!(entry.state, PeerState::Connected) || !self.server.is_connected(entry.client_id) {
            return Err(TransportError::NotConnected);
        }
        let max = self.limits.max_len_for(channel);
        if data.len() > max {
            return Err(TransportError::TooLarge);
        }
        let cid = channel_id(channel);
        if !self.server.can_send_message(entry.client_id, cid, data.len()) {
            return Err(TransportError::WouldBlock);
        }
        self.server.send_message(entry.client_id, cid, Bytes::copy_from_slice(&data));
        Ok(())
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        let Some(entry) = self.peers.get_mut(&peer) else {
            return Err(TransportError::NotConnected);
        };
        if !matches!(entry.state, PeerState::Connected) {
            return Err(TransportError::NotConnected);
        }
        entry.state =
            PeerState::Draining { deadline: self.now.saturating_add(self.limits.close_timeout), reason: RenetDisconnectReason::LocalClose };
        self.reasons.record(peer, RenetDisconnectReason::LocalClose);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        self.transport.send_packets(&mut self.server);
        self.finish_draining()
    }

    fn max_packet_len(&self) -> usize {
        self.limits.max_unreliable
    }

    fn framing(&self, _peer: PeerId) -> Framing {
        Framing::Whole {
            max_message: self.limits.max_message,
            max_state: self.limits.max_state_bytes(),
            max_unreliable: self.limits.max_unreliable,
        }
    }

    fn begin_tick(&mut self, elapsed: Duration) -> Result<(), TransportError> {
        self.explicit_tick = true;
        self.last_pump = Instant::now();
        self.step_network(elapsed)
    }

    fn peer_identity(&self, peer: PeerId) -> Option<PeerIdentity> {
        self.identity(peer).copied()
    }
}
