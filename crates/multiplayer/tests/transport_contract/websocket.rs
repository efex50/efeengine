//! Loopback WebSocket transport fixture.

use std::time::{Duration, Instant};

use efeengine_multiplayer::transport::websocket::{SERVER, WebSocketClient, WebSocketConfig, WebSocketServer};
use efeengine_multiplayer::*;

use crate::suite::{Capabilities, EventLog, SOCKET_DEADLINE, SessionDriver, SessionPair, TransportFixture, build_session_pair, drain};
use crate::udp_proxy::local_addr;

pub struct WebSocketFixture {
    server: WebSocketServer,
    client: WebSocketClient,
    server_log: EventLog,
    client_log: EventLog,
    client_peer: PeerId,
}

impl WebSocketFixture {
    pub fn new(config: WebSocketConfig) -> Self {
        let server = WebSocketServer::bind(local_addr(), config.clone()).expect("ws bind");
        let url = format!("ws://{}/", server.local_addr().expect("ws addr"));
        let client = WebSocketClient::connect_with(&url, config).expect("ws connect");
        let mut fixture = Self { server, client, server_log: EventLog::default(), client_log: EventLog::default(), client_peer: PeerId(0) };
        let deadline = Instant::now() + SOCKET_DEADLINE;
        while fixture.server_log.connected().is_empty() || fixture.client_log.connected().is_empty() {
            assert!(Instant::now() < deadline, "timed out: ws connect");
            fixture.pump(Duration::from_millis(1));
            std::thread::sleep(Duration::from_millis(1));
        }
        fixture.client_peer = fixture.server_log.connected()[0];
        fixture
    }
}

impl TransportFixture for WebSocketFixture {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            keepalive_and_timeout: false,
            reliable_under_disruption: false,
            unreliable_channels: true,
            ordered_all_channels: true,
            disconnect_flushes_control: true,
            empty_payload: true,
            enforces_disconnect_state: true,
        }
    }

    fn pump(&mut self, _dt: Duration) {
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
}

struct LoopbackDriver;

impl SessionDriver for LoopbackDriver {
    fn step(&mut self, _dt: Duration) {}
    fn real_time(&self) -> bool {
        true
    }
}

pub fn session_pair(ws_config: WebSocketConfig, config: Config, transform: Replicate) -> SessionPair {
    let server = WebSocketServer::bind(local_addr(), ws_config.clone()).expect("ws bind");
    let url = format!("ws://{}/", server.local_addr().expect("ws addr"));
    let client = WebSocketClient::connect_with(&url, ws_config).expect("ws connect");
    build_session_pair(server, client, config, transform, Box::new(LoopbackDriver))
}
