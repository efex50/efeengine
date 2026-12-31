//! Runs the shared transport contract suite against every built-in transport.

#[path = "../common/mod.rs"]
mod common;
#[cfg(all(not(target_family = "wasm"), feature = "renet"))]
#[path = "edge_cases.rs"]
mod edge_cases;
#[cfg(all(not(target_family = "wasm"), feature = "renet"))]
#[path = "renet_fixes.rs"]
mod renet_fixes;
#[cfg(all(not(target_family = "wasm"), feature = "renet"))]
#[path = "renet.rs"]
mod renet_fixture;
mod simulated;
mod suite;
#[cfg(not(target_family = "wasm"))]
mod tcp;
#[cfg(not(target_family = "wasm"))]
mod udp;
#[cfg(not(target_family = "wasm"))]
mod udp_proxy;
#[cfg(all(not(target_family = "wasm"), feature = "websocket", feature = "client", feature = "server"))]
mod websocket;
mod whole;

use std::time::Duration;

use efeengine_multiplayer::{Config, Replicate};
use simulated::SimFixture;
use suite::{
    control_is_complete_and_ordered, disconnect_delivers_prior_control, rough_network_prediction_converges, session_replicates_world,
    sizes_and_unknown_peers,
};

// --- Simulated (unreliable, virtual clock) ---

#[test]
fn simulated_lossy_control_is_complete_and_ordered() {
    control_is_complete_and_ordered(SimFixture::new(simulated::LOSSY, false));
}

#[test]
fn simulated_clean_sizes_and_unknown_peers() {
    sizes_and_unknown_peers(SimFixture::new(efeengine_multiplayer::transport::simulated::Conditions::default(), false));
}

#[test]
fn simulated_lossy_disconnect_delivers_prior_control() {
    disconnect_delivers_prior_control(SimFixture::new(simulated::LOSSY, false));
}

#[test]
fn simulated_lossy_session_replicates_world() {
    session_replicates_world(simulated::session_pair(simulated::LOSSY, false, Config::default(), Replicate::LATEST));
}

#[test]
fn simulated_rough_network_converges() {
    rough_network_prediction_converges(simulated::session_pair(simulated::ROUGH, false, Config::default(), Replicate::PREDICTED));
}

// --- Simulated (in-order reliable, virtual clock) ---

#[test]
fn simulated_ordered_control_is_complete_and_ordered() {
    control_is_complete_and_ordered(SimFixture::new(simulated::LOSSY, true));
}

#[test]
fn simulated_ordered_sizes_and_unknown_peers() {
    sizes_and_unknown_peers(SimFixture::new(simulated::LOSSY, true));
}

#[test]
fn simulated_ordered_disconnect_delivers_prior_control() {
    disconnect_delivers_prior_control(SimFixture::new(simulated::LOSSY, true));
}

#[test]
fn simulated_ordered_session_replicates_world() {
    session_replicates_world(simulated::session_pair(simulated::LOSSY, true, Config::default(), Replicate::LATEST));
}

// --- Custom UDP (native, loopback fault proxy) ---

#[cfg(not(target_family = "wasm"))]
mod udp_tests {
    use super::*;
    use efeengine_multiplayer::transport::udp::UdpConfig;
    use suite::keepalive_holds_idle_and_silence_ends_it;
    use udp::UdpFixture;
    use udp_proxy::{CLEAN, LOSSY, ROUGH};

    #[test]
    fn udp_lossy_control_is_complete_and_ordered() {
        control_is_complete_and_ordered(UdpFixture::new(LOSSY, UdpConfig::default()));
    }

    #[test]
    fn udp_clean_sizes_and_unknown_peers() {
        sizes_and_unknown_peers(UdpFixture::new(CLEAN, UdpConfig::default()));
    }

    #[test]
    fn udp_lossy_disconnect_delivers_prior_control() {
        disconnect_delivers_prior_control(UdpFixture::new(LOSSY, UdpConfig::default()));
    }

    #[test]
    fn udp_keepalive_holds_idle_and_silence_ends_it() {
        let idle = Duration::from_millis(400);
        let cfg = UdpConfig { idle_timeout: idle, keepalive: Duration::from_millis(50), ..Default::default() };
        keepalive_holds_idle_and_silence_ends_it(UdpFixture::new(CLEAN, cfg), idle);
    }

    #[test]
    fn udp_lossy_session_replicates_world() {
        session_replicates_world(udp::session_pair(LOSSY, Config::default(), Replicate::LATEST));
    }

    #[test]
    fn udp_rough_network_converges() {
        rough_network_prediction_converges(udp::session_pair(ROUGH, Config::default(), Replicate::PREDICTED));
    }
}

// --- TCP (native, loopback) ---

#[cfg(not(target_family = "wasm"))]
mod tcp_tests {
    use super::*;
    use efeengine_multiplayer::transport::tcp::TcpConfig;
    use tcp::TcpFixture;

    #[test]
    fn tcp_control_is_complete_and_ordered() {
        control_is_complete_and_ordered(TcpFixture::new(TcpConfig::default()));
    }

    #[test]
    fn tcp_sizes_and_unknown_peers() {
        sizes_and_unknown_peers(TcpFixture::new(TcpConfig::default()));
    }

    #[test]
    fn tcp_disconnect_delivers_prior_control() {
        disconnect_delivers_prior_control(TcpFixture::new(TcpConfig::default()));
    }

    #[test]
    fn tcp_session_replicates_world() {
        session_replicates_world(tcp::session_pair(TcpConfig::default(), Config::default(), Replicate::LATEST));
    }

    #[test]
    fn tcp_prediction_converges() {
        rough_network_prediction_converges(tcp::session_pair(TcpConfig::default(), Config::default(), Replicate::PREDICTED));
    }
}

// --- WebSocket (native, feature `websocket`) ---

#[cfg(all(not(target_family = "wasm"), feature = "websocket", feature = "client", feature = "server"))]
mod websocket_tests {
    use super::*;
    use efeengine_multiplayer::transport::websocket::WebSocketConfig;
    use websocket::WebSocketFixture;

    #[test]
    fn websocket_control_is_complete_and_ordered() {
        control_is_complete_and_ordered(WebSocketFixture::new(WebSocketConfig::default()));
    }

    #[test]
    fn websocket_sizes_and_unknown_peers() {
        sizes_and_unknown_peers(WebSocketFixture::new(WebSocketConfig::default()));
    }

    #[test]
    fn websocket_disconnect_delivers_prior_control() {
        disconnect_delivers_prior_control(WebSocketFixture::new(WebSocketConfig::default()));
    }

    #[test]
    fn websocket_session_replicates_world() {
        session_replicates_world(websocket::session_pair(WebSocketConfig::default(), Config::default(), Replicate::LATEST));
    }

    #[test]
    fn websocket_prediction_converges() {
        rough_network_prediction_converges(websocket::session_pair(WebSocketConfig::default(), Config::default(), Replicate::PREDICTED));
    }
}

// --- Encrypted renet + renet_netcode (native, feature `renet`, loopback fault proxy) ---

#[cfg(all(not(target_family = "wasm"), feature = "renet"))]
mod renet_tests {
    use super::*;
    use efeengine_multiplayer::transport::renet::RenetLimits;
    use renet_fixture::RenetFixture;
    use suite::keepalive_holds_idle_and_silence_ends_it;
    use udp_proxy::{CLEAN, LOSSY, ROUGH};

    #[test]
    fn renet_lossy_control_is_complete_and_ordered() {
        control_is_complete_and_ordered(RenetFixture::new(LOSSY, RenetLimits::default(), 5));
    }

    #[test]
    fn renet_clean_sizes_and_unknown_peers() {
        // `sizes_and_unknown_peers` queues max Control (64 KiB) + max State (64 KiB, unreliable)
        // + max Input (1200 B) in the same tick; give `available_bytes_per_tick` headroom above
        // their sum so upstream `renet`'s shared tick budget does not drop unreliable messages.
        let limits =
            RenetLimits { max_message: 64 * 1024, max_unreliable: 1200, available_bytes_per_tick: 160 * 1024, ..RenetLimits::default() };
        sizes_and_unknown_peers(RenetFixture::new(CLEAN, limits, 5));
    }

    #[test]
    fn renet_lossy_disconnect_delivers_prior_control() {
        disconnect_delivers_prior_control(RenetFixture::new(LOSSY, RenetLimits::default(), 5));
    }

    #[test]
    fn renet_keepalive_holds_idle_and_silence_ends_it() {
        keepalive_holds_idle_and_silence_ends_it(RenetFixture::new(CLEAN, RenetLimits::default(), 1), Duration::from_secs(1));
    }

    #[test]
    fn renet_lossy_session_replicates_world() {
        session_replicates_world(renet_fixture::session_pair(LOSSY, Config::default(), Replicate::LATEST));
    }

    #[test]
    fn renet_rough_network_converges() {
        rough_network_prediction_converges(renet_fixture::session_pair(ROUGH, Config::default(), Replicate::PREDICTED));
    }

    #[test]
    fn renet_oversized_baseline_uses_no_efen_fragmentation() {
        renet_fixture::oversized_baseline_uses_no_efen_fragmentation();
    }

    #[test]
    fn renet_backpressure_returns_would_block_without_dropping_control() {
        renet_fixture::backpressure_returns_would_block_without_dropping_control();
    }

    #[test]
    fn renet_close_with_reason_and_timeout_reason() {
        renet_fixture::close_with_reason_and_timeout_reason();
    }

    #[test]
    fn renet_wrong_key_wrong_protocol_and_expired_token_are_rejected() {
        renet_fixture::wrong_key_wrong_protocol_and_expired_token_are_rejected();
    }

    #[test]
    fn renet_modified_encrypted_datagram_is_dropped() {
        renet_fixture::modified_encrypted_datagram_is_dropped();
    }

    #[test]
    fn renet_config_validation_and_redaction() {
        renet_fixture::config_validation_and_redaction();
    }

    #[test]
    fn renet_mux_serves_renet_and_tcp_clients_together() {
        renet_fixture::mux_serves_renet_and_tcp_clients_together();
    }

    #[test]
    fn renet_missing_efad_user_data_is_rejected() {
        edge_cases::missing_efad_user_data_is_rejected();
    }

    #[test]
    fn renet_token_for_another_server_address_is_rejected() {
        edge_cases::token_for_another_server_address_is_rejected();
    }

    #[test]
    fn renet_duplicate_connection_id_is_handled_cleanly() {
        edge_cases::duplicate_connection_id_is_handled_cleanly();
    }

    #[test]
    fn renet_reconnect_with_fresh_credentials_succeeds() {
        edge_cases::reconnect_with_fresh_credentials_succeeds();
    }

    #[test]
    fn plain_udp_client_cannot_connect_to_renet_server() {
        edge_cases::plain_udp_client_cannot_connect_to_renet_server();
    }

    #[test]
    fn renet_baseline_larger_than_flush_budget_replicates_whole() {
        edge_cases::baseline_larger_than_flush_budget_replicates_whole();
    }

    #[test]
    fn renet_max_legal_and_illegal_message_lengths() {
        edge_cases::max_legal_and_illegal_message_lengths();
    }

    #[test]
    fn renet_slow_client_full_reliable_queue_does_not_block_healthy_client() {
        edge_cases::slow_client_full_reliable_queue_does_not_block_healthy_client();
    }

    #[test]
    fn renet_default_control_resend_matches_upstream() {
        renet_fixes::default_control_resend_matches_upstream();
    }

    #[test]
    fn renet_large_state_stays_unreliable_without_promotion() {
        renet_fixes::large_state_stays_unreliable_without_promotion();
    }

    #[test]
    fn renet_begin_tick_defers_send_until_flush() {
        renet_fixes::begin_tick_defers_send_until_flush();
    }

    #[test]
    fn renet_small_state_datagrams_per_tick_bounded() {
        renet_fixes::small_state_datagrams_per_tick_bounded();
    }

    #[test]
    fn renet_no_doubled_traffic_at_150ms_rtt_without_loss() {
        renet_fixes::no_doubled_traffic_at_150ms_rtt_without_loss();
    }

    #[test]
    fn renet_lossy_large_state_and_ordered_control() {
        renet_fixes::lossy_large_state_and_ordered_control();
    }
}

// --- Framing::Whole (virtual clock) + B1 regression checks ---

mod whole_and_framing_tests {
    use std::sync::atomic::Ordering;

    use efeengine_core::prelude::*;
    use efeengine_multiplayer::protocol::{Fragment, Header, Message, PROTOCOL_VERSION, Reason, encode};
    use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
    use efeengine_multiplayer::{
        Channel, ClientSession, ClientStatus, MultiplayerPlugin, NetAppExt, PeerId, ServerSession, Transport, TransportError,
        TransportEvent,
    };

    use super::*;
    use crate::common::{DT, Move, headless, register};
    use whole::{WholeFixture, WireCounters};

    #[test]
    fn whole_lossy_control_is_complete_and_ordered() {
        control_is_complete_and_ordered(WholeFixture::new(simulated::LOSSY, 2 << 20, 64 * 1024));
    }

    #[test]
    fn whole_clean_sizes_and_unknown_peers() {
        sizes_and_unknown_peers(WholeFixture::new(Conditions::default(), 4096, 1200));
    }

    #[test]
    fn whole_lossy_disconnect_delivers_prior_control() {
        disconnect_delivers_prior_control(WholeFixture::new(simulated::LOSSY, 2 << 20, 64 * 1024));
    }

    #[test]
    fn whole_lossy_session_replicates_world_without_efen_fragmentation() {
        let (pair, server_c, client_c) = whole::session_pair(simulated::LOSSY, 2 << 20, 1200, Config::default(), Replicate::LATEST);
        session_replicates_world(pair);
        assert_eq!(server_c.fragments_sent.load(Ordering::Relaxed), 0, "server must not EFEN-fragment on Framing::Whole");
        assert_eq!(client_c.fragments_sent.load(Ordering::Relaxed), 0, "client must not EFEN-fragment on Framing::Whole");
        assert!(server_c.largest_sent.load(Ordering::Relaxed) > 1200, "full snapshot should go as one whole message");
    }

    #[test]
    fn whole_rough_network_converges() {
        let (pair, server_c, client_c) = whole::session_pair(simulated::ROUGH, 2 << 20, 1200, Config::default(), Replicate::PREDICTED);
        rough_network_prediction_converges(pair);
        assert_eq!(server_c.fragments_sent.load(Ordering::Relaxed), 0);
        assert_eq!(client_c.fragments_sent.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn whole_oversized_baseline_and_large_welcome_do_not_stall_or_fragment() {
        let content = (0..45).map(|i| [i; 32]).collect();
        let mut config = Config { content, ..Config::default() };
        // Smaller than both the 401-entity baseline and the 45-hash Welcome.
        config.limits.max_queued_outbound = 1024;
        let (pair, server_c, client_c) = whole::session_pair(simulated::LOSSY, 2 << 20, 1200, config, Replicate::LATEST);
        session_replicates_world(pair);
        assert_eq!(server_c.fragments_sent.load(Ordering::Relaxed), 0);
        assert_eq!(client_c.fragments_sent.load(Ordering::Relaxed), 0);
        assert!(server_c.largest_sent.load(Ordering::Relaxed) > 1024);
    }

    #[test]
    fn begin_tick_runs_once_per_frame_not_per_poll() {
        let (mut pair, server_c, client_c) =
            whole::session_pair(Conditions::default(), 64 * 1024, 1200, Config::default(), Replicate::LATEST);
        pair.driver.step(Duration::from_secs_f64(DT));
        let s_before = server_c.begin_ticks.load(Ordering::Relaxed);
        let c_before = client_c.begin_ticks.load(Ordering::Relaxed);
        for _ in 0..10 {
            pair.driver.step(Duration::from_secs_f64(DT));
            pair.server.run_frames(1, DT);
            pair.client.run_frames(1, DT);
        }
        assert_eq!(server_c.begin_ticks.load(Ordering::Relaxed) - s_before, 10);
        assert_eq!(client_c.begin_ticks.load(Ordering::Relaxed) - c_before, 10);
    }

    /// A server that refuses and closes at once: every send fails, its reason waits in the queue.
    struct ClosedAfterReject(std::collections::VecDeque<TransportEvent>);

    impl Transport for ClosedAfterReject {
        fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
            Ok(self.0.pop_front())
        }
        fn send(&mut self, _: PeerId, _: Channel, _: std::sync::Arc<[u8]>) -> Result<(), TransportError> {
            Err(TransportError::NotConnected)
        }
        fn disconnect(&mut self, _: PeerId) -> Result<(), TransportError> {
            Ok(())
        }
        fn flush(&mut self) -> Result<(), TransportError> {
            Ok(())
        }
    }

    #[test]
    fn the_reason_of_a_server_that_already_closed_is_read() {
        let peer = PeerId(1);
        let reject: std::sync::Arc<[u8]> = encode(&Header::default(), &Message::Reject { reason: Reason::Full }).into();
        for (reason, expected) in [(Some(reject), ClientStatus::Rejected(Reason::Full)), (None, ClientStatus::Disconnected(Reason::Quit))] {
            let mut events = std::collections::VecDeque::from([TransportEvent::Connected(peer)]);
            events.extend(reason.map(|data| TransportEvent::Packet(peer, Channel::Control, data)));
            events.push_back(TransportEvent::Disconnected(peer));
            let mut client = headless();
            client.add_plugin(MultiplayerPlugin::<Move>::client(ClosedAfterReject(events), Config::default())).expect("client plugin");
            register(&mut client, Replicate::LATEST);
            client.run_frames(2, DT);
            assert_eq!(client.resources().get::<ClientSession<Move>>().expect("session").status(), expected);
        }
    }

    #[test]
    fn mixed_protocol_version_is_rejected_immediately_on_both_sides() {
        let net = SimNetwork::new(Conditions::default(), 77);
        let mut server = headless();
        server.add_plugin(MultiplayerPlugin::<Move>::server(net.server(), Config::default())).expect("server plugin");
        register(&mut server, Replicate::LATEST);
        let mut raw_client = net.connect();

        let mut bad_version = encode(&Header::default(), &Message::Hello { schema_hash: 0, game: "game".into() });
        bad_version[4..6].copy_from_slice(&(PROTOCOL_VERSION + 1).to_le_bytes());

        net.advance(Duration::from_millis(10));
        server.run_frames(1, DT);
        raw_client
            .send(efeengine_multiplayer::transport::simulated::SERVER, efeengine_multiplayer::Channel::Control, bad_version.clone().into())
            .expect("send");
        net.advance(Duration::from_millis(10));
        server.run_frames(1, DT);
        net.advance(Duration::from_millis(10));
        let mut rejected = false;
        while let Some(ev) = raw_client.poll().expect("poll") {
            if let efeengine_multiplayer::TransportEvent::Packet(_, _, data) = ev
                && matches!(
                    efeengine_multiplayer::protocol::decode(&data, &efeengine_multiplayer::Limits::default()),
                    Ok((_, Message::Reject { reason: Reason::Version }))
                )
            {
                rejected = true;
            }
        }
        assert!(rejected, "server must immediately reject unsupported protocol version");

        // Now test the client side rejecting a server speaking another version.
        let net2 = SimNetwork::new(Conditions::default(), 78);
        let mut raw_server = net2.server();
        let mut client = headless();
        client.add_plugin(MultiplayerPlugin::<Move>::client(net2.connect(), Config::default())).expect("client plugin");
        register(&mut client, Replicate::LATEST);
        net2.advance(Duration::from_millis(10));
        client.run_frames(1, DT);
        let peer = match raw_server.poll().expect("poll") {
            Some(efeengine_multiplayer::TransportEvent::Connected(p)) => p,
            other => panic!("expected Connected, got {other:?}"),
        };
        let mut bad_welcome = encode(
            &Header::default(),
            &Message::Welcome { client: peer.0, schema_hash: 0, tick_rate: 60, scene: String::new(), content: vec![] },
        );
        bad_welcome[4..6].copy_from_slice(&(PROTOCOL_VERSION + 1).to_le_bytes());
        raw_server.send(peer, efeengine_multiplayer::Channel::Control, bad_welcome.into()).expect("send");
        net2.advance(Duration::from_millis(10));
        client.run_frames(1, DT);
        assert_eq!(client.resources().get::<ClientSession<Move>>().expect("session").status(), ClientStatus::Rejected(Reason::Version));
    }

    #[test]
    fn client_fails_explicitly_when_single_input_exceeds_max_unreliable() {
        let net = SimNetwork::new(Conditions::default(), 79);
        let mut server = headless();
        server.add_plugin(MultiplayerPlugin::<Move>::server(net.server(), Config::default())).expect("server plugin");
        register(&mut server, Replicate::LATEST);
        server.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(),))).expect("on_join");

        // 38 bytes holds the header (36) + count (2), not even a single Move input (11 bytes).
        let client_transport = whole::WholeTransport::new(net.connect(), 64 * 1024, 38, WireCounters::default());
        let mut client = headless();
        client.add_plugin(MultiplayerPlugin::<Move>::client(client_transport, Config::default())).expect("client plugin");
        register(&mut client, Replicate::LATEST);

        let mut status = ClientStatus::Connecting;
        for _ in 0..30 {
            net.advance(Duration::from_secs_f64(DT));
            server.run_frames(1, DT);
            client.run_frames(1, DT);
            status = client.resources().get::<ClientSession<Move>>().expect("session").status();
            if matches!(status, ClientStatus::Disconnected(_)) {
                break;
            }
        }
        assert_eq!(status, ClientStatus::Disconnected(Reason::Protocol));
    }

    #[test]
    fn server_rejects_efen_fragment_on_whole_peer() {
        let net = SimNetwork::new(Conditions::default(), 80);
        let server_transport = whole::WholeTransport::new(net.server(), 64 * 1024, 1200, WireCounters::default());
        let mut server = headless();
        server.add_plugin(MultiplayerPlugin::<Move>::server(server_transport, Config::default())).expect("server plugin");
        register(&mut server, Replicate::LATEST);
        let mut raw_client = net.connect();
        net.advance(Duration::from_millis(10));
        server.run_frames(1, DT);
        let frag = encode(&Header::default(), &Message::Fragment(Fragment { message: 1, index: 0, count: 2, total: 10, data: vec![1; 5] }));
        for _ in 0..70 {
            raw_client
                .send(efeengine_multiplayer::transport::simulated::SERVER, efeengine_multiplayer::Channel::Control, frag.clone().into())
                .expect("send");
            net.advance(Duration::from_millis(1));
            server.run_frames(1, DT);
        }
        assert_eq!(server.resources().get::<ServerSession<Move>>().expect("session").clients().count(), 0);
        let mut disconnected = false;
        net.advance(Duration::from_millis(10));
        while let Some(ev) = raw_client.poll().expect("poll") {
            disconnected |= matches!(ev, efeengine_multiplayer::TransportEvent::Disconnected(_));
        }
        assert!(disconnected, "server must drop a whole-framing peer sending EFEN fragments");
    }
}
