//! Client-side encrypted UDP [`Transport`] backed by `renet` + `renet_netcode`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use efeengine_platform::net::bind_owned_udp;
use efeengine_platform::time::Instant;
use renet::{Bytes, RenetClient};
use renet_netcode::{ClientAuthentication, NetcodeClientTransport, NetcodeTransportError};

use crate::transport::{Channel, Framing, PeerId, Transport, TransportError, TransportEvent};

use super::SERVER;
use super::channels::{CONTROL_CHANNEL, POLL_ORDER, channel_id, connection_config};
use super::config::{RenetClientConfig, RenetDisconnectReason, RenetError, RenetLimits, current_unix_time};
use super::events::{EventQueue, map_netcode_reason, map_renet_reason};

/// Maximum round-robin passes across channels in a single `drain_messages` call.
const MAX_DRAIN_ROUNDS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClientState {
    Connecting,
    Connected,
    Draining { deadline: Duration },
    Disconnected,
}

/// Client-side `renet` + `renet_netcode` connection implementing [`Transport`].
pub struct RenetClientTransport {
    client: RenetClient,
    transport: NetcodeClientTransport,
    local_addr: SocketAddr,
    limits: RenetLimits,
    state: ClientState,
    disconnect_reason: Option<RenetDisconnectReason>,
    events: EventQueue,
    now: Duration,
    last_pump: Instant,
    explicit_tick: bool,
}

impl std::fmt::Debug for RenetClientTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = match self.state {
            ClientState::Connecting => "connecting",
            ClientState::Connected => "connected",
            ClientState::Draining { .. } => "draining",
            ClientState::Disconnected => "disconnected",
        };
        f.debug_struct("RenetClientTransport")
            .field("local_addr", &self.local_addr)
            .field("state", &state)
            .field("disconnect_reason", &self.disconnect_reason)
            .finish_non_exhaustive()
    }
}

impl RenetClientTransport {
    /// Bind a local UDP socket and begin connecting with the supplied [`ConnectTokenBytes`](super::ConnectTokenBytes).
    pub fn connect(config: RenetClientConfig) -> Result<Self, RenetError> {
        config.validate()?;
        let connect_token = config.token.decode()?;
        let (socket, bound_addr) = bind_owned_udp(config.bind).map_err(|e| RenetError::Io(e.to_string()))?;
        let unix_now = current_unix_time()?;
        let auth = ClientAuthentication::Secure { connect_token };
        let transport =
            NetcodeClientTransport::new(unix_now, auth, socket).map_err(|_| RenetError::InvalidToken("cannot initialize client"))?;
        let conn_config =
            connection_config(config.limits.channel_memory, config.limits.available_bytes_per_tick, config.limits.control_resend);
        Ok(Self {
            client: RenetClient::new(conn_config),
            transport,
            local_addr: bound_addr,
            limits: config.limits,
            state: ClientState::Connecting,
            disconnect_reason: None,
            events: EventQueue::default(),
            now: Duration::ZERO,
            last_pump: Instant::now(),
            explicit_tick: false,
        })
    }

    /// Actual local UDP address bound by this client socket.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Why this connection ended, if closed or failed.
    pub fn disconnect_reason(&self) -> Option<RenetDisconnectReason> {
        self.disconnect_reason
    }

    fn finish_remote_close(&mut self, reason: RenetDisconnectReason) {
        if self.state == ClientState::Disconnected {
            return;
        }
        let was_local = matches!(self.state, ClientState::Draining { .. });
        self.state = ClientState::Disconnected;
        self.client.disconnect_due_to_transport();
        if was_local {
            self.disconnect_reason = Some(RenetDisconnectReason::LocalClose);
        } else {
            self.disconnect_reason = Some(reason);
            self.events.push_control(TransportEvent::Disconnected(SERVER));
        }
    }

    fn reason_from_error(&self, err: &NetcodeTransportError) -> RenetDisconnectReason {
        if let Some(reason) = self.transport.disconnect_reason() {
            return map_netcode_reason(reason);
        }
        if let Some(reason) = self.client.disconnect_reason() {
            return map_renet_reason(reason);
        }
        match err {
            NetcodeTransportError::Netcode(renet_netcode::NetcodeError::Expired) => RenetDisconnectReason::TokenExpired,
            NetcodeTransportError::Netcode(renet_netcode::NetcodeError::Disconnected(r)) => map_netcode_reason(*r),
            NetcodeTransportError::Renet(r) => map_renet_reason(*r),
            _ => RenetDisconnectReason::Transport,
        }
    }

    fn drain_messages(&mut self) {
        if self.events.bytes() >= self.limits.event_queue_bytes {
            return;
        }
        for _ in 0..MAX_DRAIN_ROUNDS {
            let mut progressed = false;
            for (cid, channel) in POLL_ORDER {
                if self.events.bytes() >= self.limits.event_queue_bytes {
                    return;
                }
                let Some(bytes) = self.client.receive_message(cid) else { continue };
                progressed = true;
                let max_in = self.limits.max_len_for(channel);
                if bytes.len() > max_in {
                    self.transport.disconnect();
                    self.finish_remote_close(RenetDisconnectReason::MessageTooLarge);
                    return;
                }
                self.events.push_packet(SERVER, channel, Arc::from(bytes.as_ref()));
            }
            if !progressed {
                return;
            }
        }
    }

    fn finish_draining(&mut self) {
        let ClientState::Draining { deadline } = self.state else { return };
        let drained = self.client.channel_available_memory(CONTROL_CHANNEL) >= self.limits.channel_memory;
        if drained || self.now >= deadline {
            self.transport.disconnect();
            self.client.disconnect();
            self.state = ClientState::Disconnected;
        }
    }

    fn step_network(&mut self, dt: Duration) {
        if self.state == ClientState::Disconnected {
            return;
        }
        self.now = self.now.saturating_add(dt);
        self.client.update(dt);
        let update_res = self.transport.update(dt, &mut self.client);
        // Drain messages first so any final Control message received in the same burst as a
        // server Disconnect is delivered before `TransportEvent::Disconnected`.
        self.drain_messages();
        if self.state == ClientState::Disconnected {
            return;
        }
        if let Err(err) = update_res {
            let reason = self.reason_from_error(&err);
            self.finish_remote_close(reason);
            return;
        }
        if let Some(reason) = self.transport.disconnect_reason() {
            self.finish_remote_close(map_netcode_reason(reason));
            return;
        }
        if let Some(reason) = self.client.disconnect_reason() {
            self.transport.disconnect();
            self.finish_remote_close(map_renet_reason(reason));
            return;
        }
        if self.state == ClientState::Connecting && self.client.is_connected() {
            self.state = ClientState::Connected;
            self.events.push_control(TransportEvent::Connected(SERVER));
        }
        let draining = matches!(self.state, ClientState::Draining { .. });
        if matches!(self.state, ClientState::Connected | ClientState::Draining { .. }) && (!self.explicit_tick || draining) {
            if let Err(err) = self.transport.send_packets(&mut self.client) {
                let reason = self.reason_from_error(&err);
                self.finish_remote_close(reason);
                return;
            }
            self.finish_draining();
        }
    }
}

impl Transport for RenetClientTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        if !self.explicit_tick && self.events.is_empty() {
            let now = Instant::now();
            let dt = now.saturating_duration_since(self.last_pump);
            self.last_pump = now;
            self.step_network(dt);
        }
        if self.events.is_empty() {
            self.drain_messages();
        }
        Ok(self.events.pop())
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        if peer != SERVER || self.state != ClientState::Connected || !self.client.is_connected() {
            return Err(TransportError::NotConnected);
        }
        let max = self.limits.max_len_for(channel);
        if data.len() > max {
            return Err(TransportError::TooLarge);
        }
        let cid = channel_id(channel);
        if !self.client.can_send_message(cid, data.len()) {
            return Err(TransportError::WouldBlock);
        }
        self.client.send_message(cid, Bytes::copy_from_slice(&data));
        Ok(())
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        if peer != SERVER {
            return Err(TransportError::NotConnected);
        }
        match self.state {
            ClientState::Connecting => {
                self.disconnect_reason = Some(RenetDisconnectReason::LocalClose);
                self.transport.disconnect();
                self.client.disconnect();
                self.state = ClientState::Disconnected;
                Ok(())
            }
            ClientState::Connected => {
                self.disconnect_reason = Some(RenetDisconnectReason::LocalClose);
                self.state = ClientState::Draining { deadline: self.now.saturating_add(self.limits.close_timeout) };
                Ok(())
            }
            ClientState::Draining { .. } | ClientState::Disconnected => Err(TransportError::NotConnected),
        }
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        if matches!(self.state, ClientState::Connected | ClientState::Draining { .. }) {
            if let Err(err) = self.transport.send_packets(&mut self.client) {
                let reason = self.reason_from_error(&err);
                self.finish_remote_close(reason);
                return Err(TransportError::NotConnected);
            }
            self.finish_draining();
        }
        Ok(())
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
        self.step_network(elapsed);
        Ok(())
    }
}
