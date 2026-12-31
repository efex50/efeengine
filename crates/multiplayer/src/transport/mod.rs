//! What the session layer needs from a network. Real transports (TCP, UDP, WebSocket) sit on
//! top of the platform library; [`simulated`] is the deterministic one for tests.

use std::sync::Arc;
use std::time::Duration;

pub mod admission;
pub mod framing;
pub mod mux;
#[cfg(all(feature = "renet", not(target_arch = "wasm32")))]
pub mod renet;
pub mod simulated;
#[cfg(not(target_family = "wasm"))]
pub mod tcp;
pub mod udp;
#[cfg(feature = "websocket")]
pub mod websocket;

pub use framing::Framing;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PeerId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Reliable and ordered: handshake, full snapshots, disconnect.
    Control,
    /// May be lost, duplicated or reordered: delta snapshots.
    State,
    /// May be lost, duplicated or reordered: inputs.
    Input,
}

impl Channel {
    pub fn reliable(self) -> bool {
        matches!(self, Self::Control)
    }
}

#[derive(Debug, Clone)]
pub enum TransportEvent {
    Connected(PeerId),
    Packet(PeerId, Channel, Arc<[u8]>),
    Disconnected(PeerId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// Try again later; the packet was not taken.
    WouldBlock,
    NotConnected,
    TooLarge,
    Io(String),
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WouldBlock => f.write_str("would block"),
            Self::NotConnected => f.write_str("not connected"),
            Self::TooLarge => f.write_str("packet too large"),
            Self::Io(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for TransportError {}

/// Nonblocking packet transport. A server sees one peer per client; a client sees its server as
/// its only peer.
pub trait Transport: Send {
    /// The next event, or `None` when there is nothing right now.
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError>;
    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError>;
    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError>;
    fn flush(&mut self) -> Result<(), TransportError>;
    /// Largest packet [`send`](Self::send) takes; larger messages are fragmented. UDP
    /// transports return the datagram limit.
    fn max_packet_len(&self) -> usize {
        64 * 1024
    }
    /// How messages are framed for `peer`. Defaults to [`Framing::LinkFragments`] with
    /// [`max_packet_len`](Self::max_packet_len).
    fn framing(&self, _peer: PeerId) -> Framing {
        Framing::LinkFragments { max_packet: self.max_packet_len() }
    }
    /// Called once per logical network update before polling or flushing.
    fn begin_tick(&mut self, _elapsed: Duration) -> Result<(), TransportError> {
        Ok(())
    }
    /// Verified admission identity for `peer`, when this transport requires admission.
    ///
    /// Populated before [`TransportEvent::Connected`] is emitted for `peer`. Returns `None` for
    /// unauthenticated transports.
    fn peer_identity(&self, _peer: PeerId) -> Option<admission::PeerIdentity> {
        None
    }
}
