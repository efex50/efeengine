//! Simulated transport fixtures (both unreliable and in-order modes), driven entirely by a
//! deterministic virtual clock with zero real-time sleeps.

use std::time::Duration;

use efeengine_multiplayer::transport::simulated::{Conditions, SERVER, SimNetwork, SimTransport};
use efeengine_multiplayer::*;

use crate::suite::{Capabilities, EventLog, SessionDriver, SessionPair, TransportFixture, build_session_pair, drain};

pub const LOSSY: Conditions =
    Conditions { latency: Duration::from_millis(20), jitter: Duration::from_millis(10), loss: 0.2, duplicate: 0.15, reorder: 0.15 };

pub const ROUGH: Conditions =
    Conditions { latency: Duration::from_millis(120), jitter: Duration::from_millis(60), loss: 0.05, duplicate: 0.0, reorder: 0.0 };

pub struct SimFixture {
    net: SimNetwork,
    server: SimTransport,
    client: SimTransport,
    server_log: EventLog,
    client_log: EventLog,
    client_peer: PeerId,
    in_order: bool,
}

impl SimFixture {
    pub fn new(conditions: Conditions, in_order: bool) -> Self {
        let net = SimNetwork::new(conditions, 0x5EED_0001);
        net.set_in_order(in_order);
        let mut server = net.server();
        let mut client = net.connect();
        let client_peer = client.peer_id();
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
        Self { net, server, client, server_log, client_log, client_peer, in_order }
    }
}

impl TransportFixture for SimFixture {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            keepalive_and_timeout: false,
            // `SimNetwork` models loss internally rather than exposing a dropped-packet counter.
            reliable_under_disruption: false,
            unreliable_channels: true,
            ordered_all_channels: self.in_order,
            disconnect_flushes_control: true,
            empty_payload: true,
            // `SimTransport::disconnect` (simulated.rs:230-235) queues `Disconnected` without
            // checking peer membership or closing the sender side.
            enforces_disconnect_state: false,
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
        self.server.max_packet_len()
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

pub fn session_pair(conditions: Conditions, in_order: bool, config: Config, transform: Replicate) -> SessionPair {
    let net = SimNetwork::new(conditions, 0x5EED_0002);
    net.set_in_order(in_order);
    build_session_pair(net.server(), net.connect(), config, transform, Box::new(SimDriver(net)))
}
