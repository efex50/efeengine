//! Several server transports behind one, so that one world serves TCP, UDP and WebSocket players.

use std::sync::Arc;

use efeengine_multiplayer::{Channel, PeerId, Transport, TransportError, TransportEvent};

/// Peer `n` of part `i` of `k` is peer `n * k + i` here, so ids stay unique.
pub struct Mux {
    parts: Vec<Box<dyn Transport>>,
    /// The part being drained by the current run of `poll` calls.
    current: usize,
}

impl Mux {
    pub fn new(parts: Vec<Box<dyn Transport>>) -> Self {
        assert!(!parts.is_empty());
        Self { parts, current: 0 }
    }

    fn route(&mut self, peer: PeerId) -> (&mut Box<dyn Transport>, PeerId) {
        let count = self.parts.len() as u64;
        (&mut self.parts[(peer.0 % count) as usize], PeerId(peer.0 / count))
    }
}

impl Transport for Mux {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        let count = self.parts.len();
        while self.current < count {
            let part = self.current;
            let outer = |p: PeerId| PeerId(p.0 * count as u64 + part as u64);
            if let Some(event) = self.parts[part].poll()? {
                return Ok(Some(match event {
                    TransportEvent::Connected(p) => TransportEvent::Connected(outer(p)),
                    TransportEvent::Packet(p, channel, data) => TransportEvent::Packet(outer(p), channel, data),
                    TransportEvent::Disconnected(p) => TransportEvent::Disconnected(outer(p)),
                }));
            }
            self.current += 1;
        }
        self.current = 0;
        Ok(None)
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        let (part, peer) = self.route(peer);
        part.send(peer, channel, data)
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        let (part, peer) = self.route(peer);
        part.disconnect(peer)
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        self.parts.iter_mut().try_for_each(|p| p.flush())
    }

    /// The session asks once for all peers: with UDP among them everybody gets datagram sizes.
    fn max_packet_len(&self) -> usize {
        self.parts.iter().map(|p| p.max_packet_len()).min().unwrap_or(0)
    }
}
