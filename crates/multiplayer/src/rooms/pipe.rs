//! The virtual transport a room's server session sees: the room server moves packets between it
//! and the real transport.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::transport::admission::PeerIdentity;
use crate::transport::{Channel, Framing, PeerId, Transport, TransportError, TransportEvent};

#[derive(Default)]
pub(super) struct PipeState {
    pub inbox: VecDeque<TransportEvent>,
    /// Per-peer queued inbound `(bytes, items)` currently waiting in `inbox`.
    pub peer_inbox: BTreeMap<PeerId, (usize, usize)>,
    pub max_peer_inbox_bytes: usize,
    pub max_peer_inbox_items: usize,
    pub outbox: Vec<(PeerId, Channel, Arc<[u8]>)>,
    /// Peers the session dropped on its own.
    pub kicks: Vec<PeerId>,
    /// Peers whose real transport is not taking more right now.
    pub blocked: BTreeSet<PeerId>,
    /// Per-peer effective framing (already reduced by `ROOM_ENVELOPE_LEN` once).
    pub framings: BTreeMap<PeerId, Framing>,
    /// Verified admission identities for peers currently in or entering this room.
    pub identities: BTreeMap<PeerId, PeerIdentity>,
    /// Fallback when a peer has no specific entry.
    pub max_packet: usize,
    /// The peer of the `Disconnected` event handed out last.
    leaving: Option<PeerId>,
}

impl PipeState {
    /// Push an inbound packet for `peer` while enforcing that peer's own byte and item bounds.
    /// Returns `false` if the packet does not fit.
    pub fn push_packet(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> bool {
        let len = data.len();
        let (bytes, items) = self.peer_inbox.get(&peer).copied().unwrap_or((0, 0));
        let Some(next_bytes) = bytes.checked_add(len) else { return false };
        let Some(next_items) = items.checked_add(1) else { return false };
        if next_bytes > self.max_peer_inbox_bytes || next_items > self.max_peer_inbox_items {
            return false;
        }
        self.peer_inbox.insert(peer, (next_bytes, next_items));
        self.inbox.push_back(TransportEvent::Packet(peer, channel, data));
        true
    }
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
        if let Some(TransportEvent::Packet(peer, _, ref data)) = event
            && let Some((bytes, items)) = s.peer_inbox.get_mut(&peer)
        {
            *bytes = bytes.saturating_sub(data.len());
            *items = items.saturating_sub(1);
            if *items == 0 {
                s.peer_inbox.remove(&peer);
            }
        }
        s.leaving = match event {
            Some(TransportEvent::Disconnected(id)) => {
                s.identities.remove(&id);
                Some(id)
            }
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

    fn framing(&self, peer: PeerId) -> Framing {
        let s = self.lock();
        s.framings.get(&peer).copied().unwrap_or(Framing::LinkFragments { max_packet: s.max_packet })
    }

    fn peer_identity(&self, peer: PeerId) -> Option<PeerIdentity> {
        self.lock().identities.get(&peer).copied()
    }
}
