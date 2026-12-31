//! An in-process network with latency, jitter, loss, duplication and reordering, all drawn
//! from a seed, on a virtual clock: the same calls give the same deliveries.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{Channel, PeerId, Transport, TransportError, TransportEvent};

/// The only peer a client transport knows.
pub const SERVER: PeerId = PeerId(0);

#[derive(Debug, Clone, Copy, Default)]
pub struct Conditions {
    /// One-way delay.
    pub latency: Duration,
    /// Extra random delay up to this.
    pub jitter: Duration,
    /// Probability of losing an unreliable packet; a reliable one is late by a round trip.
    pub loss: f64,
    /// Probability of delivering an unreliable packet twice.
    pub duplicate: f64,
    /// Probability of holding an unreliable packet back so later ones overtake it.
    pub reorder: f64,
}

#[derive(Debug, Default)]
struct Endpoint {
    /// Delivery time and tie breaker to event.
    queue: BTreeMap<(Duration, u64), TransportEvent>,
    ready: VecDeque<TransportEvent>,
    /// Latest delivery time of reliable traffic from each peer.
    reliable_at: BTreeMap<PeerId, Duration>,
}

#[derive(Debug)]
struct Inner {
    now: Duration,
    rng: u64,
    order: u64,
    conditions: Conditions,
    endpoints: BTreeMap<PeerId, Endpoint>,
    next_peer: u64,
    sent_packets: u64,
    sent_bytes: u64,
    in_order: bool,
    stalled_until: Duration,
}

impl Inner {
    fn random(&mut self) -> u64 {
        // splitmix64
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn chance(&mut self, p: f64) -> bool {
        ((self.random() >> 11) as f64 / (1u64 << 53) as f64) < p
    }

    fn delay(&mut self) -> Duration {
        let jitter = self.conditions.jitter.as_micros() as u64;
        let extra = if jitter == 0 { 0 } else { self.random() % (jitter + 1) };
        self.conditions.latency + Duration::from_micros(extra)
    }

    /// When a packet sent now and delayed by `delay` arrives.
    fn arrival(&self, delay: Duration) -> Duration {
        let held = if self.now < self.stalled_until { self.stalled_until + self.conditions.latency } else { Duration::ZERO };
        (self.now + delay).max(held)
    }

    fn enqueue(&mut self, to: PeerId, at: Duration, event: TransportEvent) {
        self.order += 1;
        let order = self.order;
        if let Some(e) = self.endpoints.get_mut(&to) {
            e.queue.insert((at, order), event);
        }
    }

    fn send_reliable(&mut self, from: PeerId, to: PeerId, event: TransportEvent) {
        let mut delay = self.delay();
        if self.chance(self.conditions.loss) {
            delay += self.conditions.latency * 2;
        }
        let mut at = self.arrival(delay);
        if let Some(e) = self.endpoints.get_mut(&to) {
            let last = e.reliable_at.entry(from).or_default();
            at = at.max(*last);
            *last = at;
        }
        self.enqueue(to, at, event);
    }

    fn send_unreliable(&mut self, to: PeerId, event: TransportEvent) {
        if self.chance(self.conditions.loss) {
            return;
        }
        let copies = if self.chance(self.conditions.duplicate) { 2 } else { 1 };
        for _ in 0..copies {
            let mut delay = self.delay();
            if self.chance(self.conditions.reorder) {
                delay += self.conditions.jitter.max(Duration::from_millis(20)) * 2;
            }
            let at = self.arrival(delay);
            self.enqueue(to, at, event.clone());
        }
    }
}

#[derive(Clone, Debug)]
pub struct SimNetwork(Arc<Mutex<Inner>>);

impl SimNetwork {
    pub fn new(conditions: Conditions, seed: u64) -> Self {
        let mut endpoints = BTreeMap::new();
        endpoints.insert(SERVER, Endpoint::default());
        let inner = Inner {
            now: Duration::ZERO,
            rng: seed,
            order: 0,
            conditions,
            endpoints,
            next_peer: 1,
            sent_packets: 0,
            sent_bytes: 0,
            in_order: false,
            stalled_until: Duration::ZERO,
        };
        Self(Arc::new(Mutex::new(inner)))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn server(&self) -> SimTransport {
        SimTransport { net: self.clone(), me: SERVER, max_packet: 1200, disconnected: BTreeSet::new() }
    }

    /// A new client, connected to the server.
    pub fn connect(&self) -> SimTransport {
        let mut n = self.lock();
        let peer = PeerId(n.next_peer);
        n.next_peer += 1;
        n.endpoints.insert(peer, Endpoint::default());
        n.send_reliable(peer, SERVER, TransportEvent::Connected(peer));
        n.send_reliable(SERVER, peer, TransportEvent::Connected(SERVER));
        SimTransport { net: self.clone(), me: peer, max_packet: 1200, disconnected: BTreeSet::new() }
    }

    /// Move the virtual clock forward.
    pub fn advance(&self, by: Duration) {
        self.lock().now += by;
    }

    pub fn set_conditions(&self, conditions: Conditions) {
        self.lock().conditions = conditions;
    }

    /// Deliver every channel complete and in the order sent, as TCP and WebSocket do: a late
    /// packet holds back the ones behind it. `loss`, `duplicate` and `reorder` then act as on
    /// reliable traffic.
    pub fn set_in_order(&self, in_order: bool) {
        self.lock().in_order = in_order;
    }

    /// A latency spike: what is sent in the next `length` arrives after it.
    pub fn stall(&self, length: Duration) {
        let mut n = self.lock();
        n.stalled_until = n.now + length;
    }

    /// Packets and bytes handed to the network so far (lost ones included).
    pub fn traffic(&self) -> (u64, u64) {
        let n = self.lock();
        (n.sent_packets, n.sent_bytes)
    }
}

pub struct SimTransport {
    net: SimNetwork,
    me: PeerId,
    pub max_packet: usize,
    /// Peers this endpoint has already disconnected locally.
    disconnected: BTreeSet<PeerId>,
}

impl SimTransport {
    pub fn peer_id(&self) -> PeerId {
        self.me
    }

    fn knows_peer(&self, n: &Inner, peer: PeerId) -> bool {
        !self.disconnected.contains(&peer) && n.endpoints.contains_key(&peer) && (self.me != SERVER) == (peer == SERVER)
    }
}

impl Transport for SimTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        let mut n = self.net.lock();
        let now = n.now;
        let Some(e) = n.endpoints.get_mut(&self.me) else { return Ok(None) };
        while let Some(entry) = e.queue.first_entry() {
            if entry.key().0 > now {
                break;
            }
            let event = entry.remove();
            e.ready.push_back(event);
        }
        Ok(e.ready.pop_front())
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        if data.len() > self.max_packet {
            return Err(TransportError::TooLarge);
        }
        let mut n = self.net.lock();
        if !self.knows_peer(&n, peer) {
            return Err(TransportError::NotConnected);
        }
        n.sent_packets += 1;
        n.sent_bytes += data.len() as u64;
        let event = TransportEvent::Packet(self.me, channel, data);
        if channel.reliable() || n.in_order {
            n.send_reliable(self.me, peer, event);
        } else {
            n.send_unreliable(peer, event);
        }
        Ok(())
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        let mut n = self.net.lock();
        if !self.knows_peer(&n, peer) {
            return Err(TransportError::NotConnected);
        }
        self.disconnected.insert(peer);
        // queued behind the reliable traffic already sent to the peer
        n.send_reliable(self.me, peer, TransportEvent::Disconnected(self.me));
        Ok(())
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        Ok(())
    }

    fn max_packet_len(&self) -> usize {
        self.max_packet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(seed: u64) -> Vec<u8> {
        let c =
            Conditions { latency: Duration::from_millis(50), jitter: Duration::from_millis(30), loss: 0.2, duplicate: 0.2, reorder: 0.2 };
        let net = SimNetwork::new(c, seed);
        let mut server = net.server();
        let mut client = net.connect();
        let mut got = Vec::new();
        for i in 0..100u8 {
            client.send(SERVER, Channel::State, Arc::from([i])).unwrap();
            client.send(SERVER, Channel::Control, Arc::from([i])).unwrap();
            net.advance(Duration::from_millis(16));
        }
        net.advance(Duration::from_secs(2));
        let mut reliable = Vec::new();
        while let Some(e) = server.poll().unwrap() {
            if let TransportEvent::Packet(_, ch, d) = e {
                if ch == Channel::State { got.push(d[0]) } else { reliable.push(d[0]) }
            }
        }
        assert_eq!(reliable, (0..100).collect::<Vec<_>>(), "reliable is complete and ordered");
        got
    }

    #[test]
    fn deterministic_and_imperfect() {
        let a = run(7);
        assert_eq!(a, run(7));
        assert_ne!(a, run(8));
        let mut unique = a.clone();
        unique.sort_unstable();
        unique.dedup();
        assert!(unique.len() < 100, "some are lost");
        assert!(a.len() > unique.len(), "some are duplicated");
        assert!(a.windows(2).any(|w| w[0] > w[1]), "some are reordered");
    }

    #[test]
    fn disconnect_enforces_peer_state() {
        let net = SimNetwork::new(Conditions::default(), 42);
        let mut server = net.server();
        let mut client = net.connect();
        let peer = client.peer_id();
        assert_eq!(server.disconnect(PeerId(99_999)), Err(TransportError::NotConnected));
        assert_eq!(client.disconnect(peer), Err(TransportError::NotConnected));
        server.send(peer, Channel::Control, Arc::from(&b"bye"[..])).unwrap();
        server.disconnect(peer).unwrap();
        assert_eq!(server.disconnect(peer), Err(TransportError::NotConnected));
        assert_eq!(server.send(peer, Channel::Control, Arc::from(&b"late"[..])), Err(TransportError::NotConnected));
        assert_eq!(server.send(peer, Channel::State, Arc::from(&b"late"[..])), Err(TransportError::NotConnected));
        net.advance(Duration::from_millis(10));
        let mut got = Vec::new();
        while let Some(ev) = client.poll().unwrap() {
            got.push(ev);
        }
        assert!(matches!(
            got.as_slice(),
            [TransportEvent::Connected(SERVER), TransportEvent::Packet(SERVER, Channel::Control, _), TransportEvent::Disconnected(SERVER)]
        ));
    }
}
