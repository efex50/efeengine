//! Combines several [`Transport`] listeners behind one [`Transport`], with fair polling,
//! per-peer [`Framing`] delegation and collision-free peer identifiers.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use super::admission::{PeerAuthenticator, PeerIdentity};
use super::{Channel, Framing, PeerId, Transport, TransportError, TransportEvent};

/// Default maximum events drained from one listener per [`Transport::begin_tick`] turn. It only stops
/// an endless flood: a full server sends several packets per peer and tick, and a lower limit would
/// leave a rest behind on every tick, so the delay would grow without end.
const DEFAULT_POLL_LIMIT: usize = 16 * 1024;

/// Handle of a listener added to a [`TransportMux`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ListenerId(pub usize);

#[derive(Debug, Clone, Copy)]
struct LocalRoute {
    listener: ListenerId,
    local: PeerId,
    generation: u64,
}

/// Several server [`Transport`] listeners presented as one [`Transport`].
///
/// Global [`PeerId`] values are allocated monotonically with checked arithmetic rather than
/// arithmetic packing, so ids from different listeners or reconnects never collide. Polling rotates
/// across listeners round-robin; once [`begin_tick`](Transport::begin_tick) has been called, each
/// listener is also bounded per tick by [`set_poll_limit`](Self::set_poll_limit).
pub struct TransportMux {
    listeners: Vec<Box<dyn Transport>>,
    to_local: BTreeMap<PeerId, LocalRoute>,
    to_global: BTreeMap<(ListenerId, PeerId), (PeerId, u64)>,
    identities: BTreeMap<PeerId, PeerIdentity>,
    pending: VecDeque<TransportEvent>,
    next_peer: u64,
    next_generation: u64,
    /// Next listener index to inspect in [`poll`](Transport::poll).
    cursor: usize,
    poll_counts: Vec<usize>,
    poll_limit: usize,
    tick_budget_active: bool,
}

impl Default for TransportMux {
    fn default() -> Self {
        Self::new()
    }
}

impl TransportMux {
    pub fn new() -> Self {
        Self {
            listeners: Vec::new(),
            to_local: BTreeMap::new(),
            to_global: BTreeMap::new(),
            identities: BTreeMap::new(),
            pending: VecDeque::new(),
            next_peer: 1,
            next_generation: 1,
            cursor: 0,
            poll_counts: Vec::new(),
            poll_limit: DEFAULT_POLL_LIMIT,
            tick_budget_active: false,
        }
    }

    /// Add a listener and return its [`ListenerId`].
    pub fn add(&mut self, transport: Box<dyn Transport>) -> ListenerId {
        let id = ListenerId(self.listeners.len());
        self.listeners.push(transport);
        self.poll_counts.push(0);
        id
    }

    /// Number of registered listeners.
    pub fn len(&self) -> usize {
        self.listeners.len()
    }

    pub fn is_empty(&self) -> bool {
        self.listeners.is_empty()
    }

    /// Maximum events polled from any single listener per [`Transport::begin_tick`] turn.
    /// Values below 1 are clamped to 1.
    pub fn set_poll_limit(&mut self, limit: usize) {
        self.poll_limit = limit.max(1);
    }

    fn alloc_peer(&mut self) -> Result<(PeerId, u64), TransportError> {
        let peer = self.next_peer;
        let generation = self.next_generation;
        self.next_peer = peer.checked_add(1).ok_or_else(|| TransportError::Io("peer id space exhausted".into()))?;
        self.next_generation = generation.checked_add(1).ok_or_else(|| TransportError::Io("peer generation space exhausted".into()))?;
        Ok((PeerId(peer), generation))
    }

    fn map_event(&mut self, listener: ListenerId, event: TransportEvent) -> Result<Option<TransportEvent>, TransportError> {
        match event {
            TransportEvent::Connected(local) => {
                let (global, generation) = self.alloc_peer()?;
                let identity = self.listeners[listener.0].peer_identity(local);
                let previous = self.to_global.insert((listener, local), (global, generation));
                self.to_local.insert(global, LocalRoute { listener, local, generation });
                if let Some(identity) = identity {
                    self.identities.insert(global, identity);
                }
                if let Some((old_global, old_gen)) = previous {
                    if self.to_local.get(&old_global).is_some_and(|r| r.generation == old_gen) {
                        self.to_local.remove(&old_global);
                        self.identities.remove(&old_global);
                    }
                    self.pending.push_back(TransportEvent::Connected(global));
                    return Ok(Some(TransportEvent::Disconnected(old_global)));
                }
                Ok(Some(TransportEvent::Connected(global)))
            }
            TransportEvent::Packet(local, channel, data) => {
                Ok(self.to_global.get(&(listener, local)).map(|&(global, _)| TransportEvent::Packet(global, channel, data)))
            }
            TransportEvent::Disconnected(local) => {
                let Some((global, generation)) = self.to_global.remove(&(listener, local)) else {
                    return Ok(None);
                };
                if self.to_local.get(&global).is_some_and(|r| r.generation == generation) {
                    self.to_local.remove(&global);
                    self.identities.remove(&global);
                }
                Ok(Some(TransportEvent::Disconnected(global)))
            }
        }
    }

    fn remove_route(&mut self, peer: PeerId, route: LocalRoute) {
        self.to_local.remove(&peer);
        self.identities.remove(&peer);
        if self.to_global.get(&(route.listener, route.local)).is_some_and(|&(_, g)| g == route.generation) {
            self.to_global.remove(&(route.listener, route.local));
        }
    }
}

impl PeerAuthenticator for TransportMux {
    fn identity(&self, peer: PeerId) -> Option<&PeerIdentity> {
        self.identities.get(&peer)
    }
}

impl Transport for TransportMux {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        if let Some(event) = self.pending.pop_front() {
            return Ok(Some(event));
        }
        let len = self.listeners.len();
        if len == 0 {
            return Ok(None);
        }
        // Guard against a listener emitting only stale events when `begin_tick` is not in use.
        let mut stale_budget = self.poll_limit.saturating_mul(len);
        let mut checked = 0;
        while checked < len && stale_budget > 0 {
            let idx = self.cursor % len;
            if self.tick_budget_active && self.poll_counts[idx] >= self.poll_limit {
                self.cursor = (idx + 1) % len;
                checked += 1;
                continue;
            }
            match self.listeners[idx].poll() {
                Ok(Some(event)) => {
                    self.poll_counts[idx] = self.poll_counts[idx].saturating_add(1);
                    self.cursor = (idx + 1) % len;
                    if let Some(mapped) = self.map_event(ListenerId(idx), event)? {
                        return Ok(Some(mapped));
                    }
                    // Dropped a stale event: check remaining listeners fairly without stalling.
                    stale_budget -= 1;
                    checked = 0;
                }
                Ok(None) => {
                    self.cursor = (idx + 1) % len;
                    checked += 1;
                }
                Err(e) => {
                    self.cursor = (idx + 1) % len;
                    return Err(e);
                }
            }
        }
        Ok(None)
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        let route = *self.to_local.get(&peer).ok_or(TransportError::NotConnected)?;
        self.listeners[route.listener.0].send(route.local, channel, data)
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        let route = *self.to_local.get(&peer).ok_or(TransportError::NotConnected)?;
        match self.listeners[route.listener.0].disconnect(route.local) {
            Ok(()) => {
                self.remove_route(peer, route);
                Ok(())
            }
            Err(TransportError::NotConnected) => {
                self.remove_route(peer, route);
                Err(TransportError::NotConnected)
            }
            Err(e) => Err(e),
        }
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        let mut first_err = None;
        for listener in &mut self.listeners {
            if let Err(e) = listener.flush()
                && first_err.is_none()
            {
                first_err = Some(e);
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    fn max_packet_len(&self) -> usize {
        self.listeners.iter().map(|l| l.max_packet_len()).min().unwrap_or(0)
    }

    fn framing(&self, peer: PeerId) -> Framing {
        match self.to_local.get(&peer) {
            Some(route) => self.listeners[route.listener.0].framing(route.local),
            None => Framing::LinkFragments { max_packet: self.max_packet_len() },
        }
    }

    fn begin_tick(&mut self, elapsed: Duration) -> Result<(), TransportError> {
        self.tick_budget_active = true;
        self.poll_counts.fill(0);
        let mut first_err = None;
        for listener in &mut self.listeners {
            if let Err(e) = listener.begin_tick(elapsed)
                && first_err.is_none()
            {
                first_err = Some(e);
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    fn peer_identity(&self, peer: PeerId) -> Option<PeerIdentity> {
        self.identities.get(&peer).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct StubState {
        events: VecDeque<TransportEvent>,
        flushes: usize,
        begin_ticks: usize,
        sent: Vec<(PeerId, Channel, Arc<[u8]>)>,
        disconnected: Vec<PeerId>,
        disconnect_err: Option<TransportError>,
    }

    struct Stub {
        state: Arc<Mutex<StubState>>,
        framing: Framing,
        max_packet: usize,
    }

    impl Stub {
        fn new(framing: Framing, max_packet: usize) -> (Self, Arc<Mutex<StubState>>) {
            let state = Arc::new(Mutex::new(StubState::default()));
            (Self { state: state.clone(), framing, max_packet }, state)
        }
    }

    impl Transport for Stub {
        fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
            Ok(self.state.lock().unwrap().events.pop_front())
        }
        fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
            self.state.lock().unwrap().sent.push((peer, channel, data));
            Ok(())
        }
        fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
            let mut s = self.state.lock().unwrap();
            if let Some(err) = s.disconnect_err.take() {
                return Err(err);
            }
            s.disconnected.push(peer);
            Ok(())
        }
        fn flush(&mut self) -> Result<(), TransportError> {
            self.state.lock().unwrap().flushes += 1;
            Ok(())
        }
        fn max_packet_len(&self) -> usize {
            self.max_packet
        }
        fn framing(&self, _peer: PeerId) -> Framing {
            self.framing
        }
        fn begin_tick(&mut self, _elapsed: Duration) -> Result<(), TransportError> {
            self.state.lock().unwrap().begin_ticks += 1;
            Ok(())
        }
    }

    #[test]
    fn unique_peer_ids_per_listener_and_reconnect_with_framing_delegation() {
        let f_udp = Framing::LinkFragments { max_packet: 1171 };
        let f_whole = Framing::Whole { max_message: 65_536, max_state: 60_000, max_unreliable: 1200 };
        let (a, sa) = Stub::new(f_udp, 1171);
        let (b, sb) = Stub::new(f_whole, 1200);
        let mut mux = TransportMux::new();
        mux.add(Box::new(a));
        mux.add(Box::new(b));

        sa.lock().unwrap().events.push_back(TransportEvent::Connected(PeerId(7)));
        sb.lock().unwrap().events.push_back(TransportEvent::Connected(PeerId(7)));

        let Some(TransportEvent::Connected(pa)) = mux.poll().unwrap() else { panic!("expected a") };
        let Some(TransportEvent::Connected(pb)) = mux.poll().unwrap() else { panic!("expected b") };
        assert_ne!(pa, pb);
        assert_eq!(mux.framing(pa), f_udp);
        assert_eq!(mux.framing(pb), f_whole);

        // Local disconnect suppresses stale events and prevents routing to a reused local id.
        mux.disconnect(pa).unwrap();
        assert_eq!(mux.send(pa, Channel::Control, Arc::from(&b"no"[..])), Err(TransportError::NotConnected));
        assert_eq!(mux.disconnect(pa), Err(TransportError::NotConnected));
        {
            let mut s = sa.lock().unwrap();
            s.events.push_back(TransportEvent::Packet(PeerId(7), Channel::Control, Arc::from(&b"stale"[..])));
            s.events.push_back(TransportEvent::Disconnected(PeerId(7)));
            s.events.push_back(TransportEvent::Connected(PeerId(7)));
        }
        let Some(TransportEvent::Connected(pa2)) = mux.poll().unwrap() else { panic!("expected reconnect") };
        assert_ne!(pa2, pa);
        assert_ne!(pa2, pb);
        assert_eq!(mux.send(pa, Channel::Control, Arc::from(&b"old"[..])), Err(TransportError::NotConnected));
        mux.send(pa2, Channel::Control, Arc::from(&b"new"[..])).unwrap();
        assert_eq!(sa.lock().unwrap().sent.len(), 1);
        assert_eq!(sa.lock().unwrap().sent[0].0, PeerId(7));
    }

    #[test]
    fn duplicate_connected_emits_disconnect_for_old_global_id_first() {
        let (a, sa) = Stub::new(Framing::LinkFragments { max_packet: 1200 }, 1200);
        let mut mux = TransportMux::new();
        mux.add(Box::new(a));
        sa.lock().unwrap().events.push_back(TransportEvent::Connected(PeerId(1)));
        let Some(TransportEvent::Connected(first)) = mux.poll().unwrap() else { panic!("first") };
        sa.lock().unwrap().events.push_back(TransportEvent::Connected(PeerId(1)));
        let Some(TransportEvent::Disconnected(gone)) = mux.poll().unwrap() else { panic!("disconnect old") };
        let Some(TransportEvent::Connected(second)) = mux.poll().unwrap() else { panic!("connect new") };
        assert_eq!(gone, first);
        assert_ne!(second, first);
    }

    #[test]
    fn round_robin_fairness_bounded_poll_and_idle_flush() {
        let (a, sa) = Stub::new(Framing::LinkFragments { max_packet: 1200 }, 1200);
        let (b, sb) = Stub::new(Framing::LinkFragments { max_packet: 1200 }, 1200);
        let (idle, si) = Stub::new(Framing::LinkFragments { max_packet: 1200 }, 1200);
        let mut mux = TransportMux::new();
        mux.add(Box::new(a));
        mux.add(Box::new(b));
        mux.add(Box::new(idle));
        mux.set_poll_limit(3);

        {
            let mut s = sa.lock().unwrap();
            s.events.push_back(TransportEvent::Connected(PeerId(1)));
            for i in 0..10u8 {
                s.events.push_back(TransportEvent::Packet(PeerId(1), Channel::Control, Arc::from([i])));
            }
        }
        {
            let mut s = sb.lock().unwrap();
            s.events.push_back(TransportEvent::Connected(PeerId(1)));
            s.events.push_back(TransportEvent::Packet(PeerId(1), Channel::Control, Arc::from([99])));
        }

        mux.begin_tick(Duration::from_millis(16)).unwrap();
        let mut drained = Vec::new();
        while let Some(ev) = mux.poll().unwrap() {
            drained.push(ev);
        }
        // Listener A is capped at 3 events this tick; listener B is still serviced immediately.
        assert_eq!(drained.len(), 5);
        assert!(matches!(&drained[0], TransportEvent::Connected(_)));
        assert!(matches!(&drained[1], TransportEvent::Connected(_)));
        assert!(matches!(&drained[3], TransportEvent::Packet(_, _, d) if d.as_ref() == [99]));

        mux.flush().unwrap();
        assert_eq!(sa.lock().unwrap().flushes, 1);
        assert_eq!(sb.lock().unwrap().flushes, 1);
        assert_eq!(si.lock().unwrap().flushes, 1);
        assert_eq!(si.lock().unwrap().begin_ticks, 1);

        // Next tick resets the per-listener budget so A drains further.
        mux.begin_tick(Duration::from_millis(16)).unwrap();
        let mut next = 0;
        while mux.poll().unwrap().is_some() {
            next += 1;
        }
        assert_eq!(next, 3);
    }

    #[test]
    fn would_block_disconnect_keeps_route_active() {
        let (a, sa) = Stub::new(Framing::LinkFragments { max_packet: 1200 }, 1200);
        let mut mux = TransportMux::new();
        mux.add(Box::new(a));
        sa.lock().unwrap().events.push_back(TransportEvent::Connected(PeerId(1)));
        let Some(TransportEvent::Connected(peer)) = mux.poll().unwrap() else { panic!("connected") };
        sa.lock().unwrap().disconnect_err = Some(TransportError::WouldBlock);
        assert_eq!(mux.disconnect(peer), Err(TransportError::WouldBlock));
        mux.send(peer, Channel::Control, Arc::from(&b"retry"[..])).unwrap();
        mux.disconnect(peer).unwrap();
    }
}
