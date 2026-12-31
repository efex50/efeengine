//! Custom UDP transport fixture running through the loopback fault proxy.

use std::time::{Duration, Instant};

use efeengine_multiplayer::transport::udp::{SERVER, UdpConfig, UdpTransport};
use efeengine_multiplayer::*;

use crate::suite::{Capabilities, EventLog, SOCKET_DEADLINE, SessionDriver, SessionPair, TransportFixture, build_session_pair, drain};
use crate::udp_proxy::{CLEAN, Conditions, Proxy, local_addr};

pub struct UdpFixture {
    server: UdpTransport,
    client: UdpTransport,
    proxy: Proxy,
    server_log: EventLog,
    client_log: EventLog,
    client_peer: PeerId,
    lossy: bool,
}

impl UdpFixture {
    pub fn new(conditions: Conditions, config: UdpConfig) -> Self {
        let server = UdpTransport::listen(local_addr(), config).expect("udp listen");
        let proxy = Proxy::with_limit(server.local_addr().expect("udp addr"), conditions, Some(1200));
        let client = UdpTransport::connect(proxy.addr(), config).expect("udp connect");
        let mut fixture = Self {
            server,
            client,
            proxy,
            server_log: EventLog::default(),
            client_log: EventLog::default(),
            client_peer: PeerId(0),
            lossy: conditions.loss > 0,
        };
        let deadline = Instant::now() + SOCKET_DEADLINE;
        while fixture.server_log.connected().is_empty() || fixture.client_log.connected().is_empty() {
            assert!(Instant::now() < deadline, "timed out: udp connect");
            fixture.pump(Duration::from_micros(200));
            std::thread::sleep(Duration::from_micros(200));
        }
        fixture.client_peer = fixture.server_log.connected()[0];
        fixture
    }
}

impl TransportFixture for UdpFixture {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            keepalive_and_timeout: true,
            reliable_under_disruption: self.lossy,
            unreliable_channels: true,
            ordered_all_channels: false,
            disconnect_flushes_control: true,
            empty_payload: true,
            enforces_disconnect_state: true,
        }
    }

    fn pump(&mut self, _dt: Duration) {
        self.proxy.pump();
        drain(&mut self.server, &mut self.server_log.0);
        drain(&mut self.client, &mut self.client_log.0);
    }

    fn real_time(&self) -> bool {
        true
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

    fn set_blackout(&mut self, blackout: bool) {
        self.proxy.conditions.loss = if blackout { 100 } else { 0 };
    }

    fn clear_disruption(&mut self) {
        self.proxy.conditions = CLEAN;
    }

    fn dropped(&self) -> Option<usize> {
        Some(self.proxy.dropped)
    }
}

struct ProxyDriver(Proxy);

impl SessionDriver for ProxyDriver {
    fn step(&mut self, _dt: Duration) {
        self.0.pump();
    }

    fn real_time(&self) -> bool {
        true
    }

    fn dropped(&self) -> Option<usize> {
        Some(self.0.dropped)
    }
}

pub fn session_pair(conditions: Conditions, config: Config, transform: Replicate) -> SessionPair {
    let server = UdpTransport::listen(local_addr(), UdpConfig::default()).expect("udp listen");
    let proxy = Proxy::with_limit(server.local_addr().expect("udp addr"), conditions, Some(1200));
    let client = UdpTransport::connect(proxy.addr(), UdpConfig::default()).expect("udp connect");
    build_session_pair(server, client, config, transform, Box::new(ProxyDriver(proxy)))
}
