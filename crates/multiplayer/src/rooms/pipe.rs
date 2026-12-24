//! The virtual transport a room's server session sees: the room server moves packets between it
//! and the real transport.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::transport::{Channel, PeerId, Transport, TransportError, TransportEvent};

#[derive(Default)]
pub(super) struct PipeState {
    pub inbox: VecDeque<TransportEvent>,
    pub outbox: Vec<(PeerId, Channel, Arc<[u8]>)>,
    /// Peers the session dropped on its own.
    pub kicks: Vec<PeerId>,
    /// Peers whose real transport is not taking more right now.
    pub blocked: BTreeSet<PeerId>,
    pub max_packet: usize,
    /// The peer of the `Disconnected` event handed out last.
    leaving: Option<PeerId>,
}

#[derive(Clone, Default)]
pub(super) struct Pipe(Arc<Mutex<PipeState>>);

impl Pipe {
    pub fn lock(&self) -> MutexGuard<'_, PipeState> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Transport for Pipe {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        let mut s = self.lock();
        let event = s.inbox.pop_front();
        s.leaving = match event {
            Some(TransportEvent::Disconnected(id)) => Some(id),
            _ => None,
        };
        Ok(event)
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        let mut s = self.lock();
        if s.blocked.contains(&peer) {
            return Err(TransportError::WouldBlock);
        }
        s.outbox.push((peer, channel, data));
        Ok(())
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        let mut s = self.lock();
        // the session answering the room server's own `Disconnected` is not a kick: the peer
        // may already be back in this room
        if s.leaving != Some(peer) {
            s.kicks.push(peer);
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        Ok(())
    }

    fn max_packet_len(&self) -> usize {
        self.lock().max_packet
    }
}
