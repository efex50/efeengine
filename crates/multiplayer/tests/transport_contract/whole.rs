//! A simulated [`Framing::Whole`] transport fixture (reliable ordered whole messages without
//! EFEN fragmentation), driven purely on a virtual clock.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use efeengine_multiplayer::protocol::{Kind, MAGIC};
use efeengine_multiplayer::transport::simulated::{Conditions, SERVER, SimNetwork, SimTransport};
use efeengine_multiplayer::*;

use crate::suite::{Capabilities, EventLog, SessionDriver, SessionPair, TransportFixture, build_session_pair, drain};

#[derive(Clone, Default)]
pub struct WireCounters {
    pub fragments_sent: Arc<AtomicUsize>,
    pub begin_ticks: Arc<AtomicUsize>,
    pub largest_sent: Arc<AtomicUsize>,
}

/// Wraps [`SimTransport`] to expose [`Framing::Whole`] and record wire invariants.
pub struct WholeTransport {
    inner: SimTransport,
    max_message: usize,
    max_state: usize,
    max_unreliable: usize,
    counters: WireCounters,
}

impl WholeTransport {
    pub fn new(inner: SimTransport, max_message: usize, max_unreliable: usize, counters: WireCounters) -> Self {
        Self::with_state(inner, max_message, max_unreliable, max_unreliable, counters)
    }

    pub fn with_state(inner: SimTransport, max_message: usize, max_state: usize, max_unreliable: usize, counters: WireCounters) -> Self {
        let mut inner = inner;
        inner.max_packet = max_message;
        Self { inner, max_message, max_state, max_unreliable, counters }
    }
}

impl Transport for WholeTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        self.inner.poll()
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        let max = match channel {
            Channel::Control => self.max_message,
            Channel::State => self.max_state,
            Channel::Input => self.max_unreliable,
        };
        if data.len() > max {
            return Err(TransportError::TooLarge);
        }
        if data.len() >= 7 && data[..4] == MAGIC && data[6] == Kind::Fragment as u8 {
            self.counters.fragments_sent.fetch_add(1, Ordering::Relaxed);
        }
        self.counters.largest_sent.fetch_max(data.len(), Ordering::Relaxed);
        self.inner.send(peer, channel, data)
    }

    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        self.inner.disconnect(peer)
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        self.inner.flush()
    }

    fn max_packet_len(&self) -> usize {
        self.max_message
    }

    fn framing(&self, _peer: PeerId) -> Framing {
        Framing::Whole { max_message: self.max_message, max_state: self.max_state, max_unreliable: self.max_unreliable }
    }

    fn begin_tick(&mut self, _elapsed: Duration) -> Result<(), TransportError> {
        self.counters.begin_ticks.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

pub struct WholeFixture {
    net: SimNetwork,
    server: WholeTransport,
    client: WholeTransport,
    server_log: EventLog,
    client_log: EventLog,
    client_peer: PeerId,
}

impl WholeFixture {
    pub fn new(conditions: Conditions, max_message: usize, max_unreliable: usize) -> Self {
        let net = SimNetwork::new(conditions, 0x5EED_0003);
        net.set_in_order(false);
        let mut inner_client = net.connect();
        let client_peer = inner_client.peer_id();
        let mut server = WholeTransport::new(net.server(), max_message, max_unreliable, WireCounters::default());
        inner_client.max_packet = max_message;
        let mut client = WholeTransport::new(inner_client, max_message, max_unreliable, WireCounters::default());
        let mut server_log = EventLog::default();
        let mut client_log = EventLog::default();
        for _ in 0..200 {
            net.advance(Duration::from_millis(10));
            drain(&mut server, &mut server_log.0);
            drain(&mut client, &mut client_log.0);
            if !server_log.connected().is_empty() && !client_log.connected().is_empty() {
                break;
            }
        }
        assert_eq!(server_log.connected(), [client_peer]);
        assert_eq!(client_log.connected(), [SERVER]);
        Self { net, server, client, server_log, client_log, client_peer }
    }
}

impl TransportFixture for WholeFixture {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            keepalive_and_timeout: false,
            reliable_under_disruption: false,
            unreliable_channels: true,
            ordered_all_channels: false,
            disconnect_flushes_control: true,
            empty_payload: true,
            enforces_disconnect_state: true,
        }
    }

    fn pump(&mut self, dt: Duration) {
        self.net.advance(dt);
        drain(&mut self.server, &mut self.server_log.0);
        drain(&mut self.client, &mut self.client_log.0);
    }

    fn server(&mut self) -> &mut dyn Transport {
        &mut self.server
    }

    fn client(&mut self) -> &mut dyn Transport {
        &mut self.client
    }

    fn server_peer(&self) -> PeerId {
        SERVER
    }

    fn client_peer(&self) -> PeerId {
        self.client_peer
    }

    fn server_log(&self) -> &EventLog {
        &self.server_log
    }

    fn client_log(&self) -> &EventLog {
        &self.client_log
    }

    fn max_packet(&self) -> usize {
        self.server.max_unreliable
    }

    fn clear_disruption(&mut self) {
        self.net.set_conditions(Conditions::default());
    }
}

struct SimDriver(SimNetwork);

impl SessionDriver for SimDriver {
    fn step(&mut self, dt: Duration) {
        self.0.advance(dt);
    }
}

pub fn session_pair(
    conditions: Conditions,
    max_message: usize,
    max_unreliable: usize,
    config: Config,
    transform: Replicate,
) -> (SessionPair, WireCounters, WireCounters) {
    let net = SimNetwork::new(conditions, 0x5EED_0004);
    let server_counters = WireCounters::default();
    let client_counters = WireCounters::default();
    let server = WholeTransport::new(net.server(), max_message, max_unreliable, server_counters.clone());
    let client = WholeTransport::new(net.connect(), max_message, max_unreliable, client_counters.clone());
    (build_session_pair(server, client, config, transform, Box::new(SimDriver(net))), server_counters, client_counters)
}
