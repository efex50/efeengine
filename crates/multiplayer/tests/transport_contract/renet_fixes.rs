//! Regression tests for `renet` fixes: large unreliable `State` without promotion, default
//! `control_resend` matching upstream `renet`, deferred `send_packets` inside `begin_tick`,
//! datagram-per-tick bounds, and no doubled traffic at 150 ms RTT without loss.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::renet::{RenetClientConfig, RenetClientTransport, RenetLimits, ServerKey};
use efeengine_multiplayer::*;

use crate::common::{DT, Move, headless, register};
use crate::renet_fixture::{PROTOCOL_ID, server_and_proxy, token_for};
use crate::suite::{EventLog, SOCKET_DEADLINE, drain};
use crate::udp_proxy::{CLEAN, Conditions, Proxy, local_addr};

#[derive(Clone, Default)]
struct ChannelSpyCounts {
    control_msgs: Arc<AtomicUsize>,
    state_msgs: Arc<AtomicUsize>,
    state_bytes: Arc<AtomicUsize>,
    max_state: Arc<AtomicUsize>,
    max_input: Arc<AtomicUsize>,
}

impl ChannelSpyCounts {
    fn reset(&self) {
        self.control_msgs.store(0, Ordering::Relaxed);
        self.state_msgs.store(0, Ordering::Relaxed);
        self.state_bytes.store(0, Ordering::Relaxed);
        self.max_state.store(0, Ordering::Relaxed);
        self.max_input.store(0, Ordering::Relaxed);
    }
}

struct ChannelSpy<T> {
    inner: T,
    counts: ChannelSpyCounts,
}

impl<T: Transport> Transport for ChannelSpy<T> {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        self.inner.poll()
    }
    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        match channel {
            Channel::Control => {
                self.counts.control_msgs.fetch_add(1, Ordering::Relaxed);
            }
            Channel::State => {
                self.counts.state_msgs.fetch_add(1, Ordering::Relaxed);
                self.counts.state_bytes.fetch_add(data.len(), Ordering::Relaxed);
                self.counts.max_state.fetch_max(data.len(), Ordering::Relaxed);
            }
            Channel::Input => {
                self.counts.max_input.fetch_max(data.len(), Ordering::Relaxed);
            }
        }
        self.inner.send(peer, channel, data)
    }
    fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
        self.inner.disconnect(peer)
    }
    fn flush(&mut self) -> Result<(), TransportError> {
        self.inner.flush()
    }
    fn max_packet_len(&self) -> usize {
        self.inner.max_packet_len()
    }
    fn framing(&self, peer: PeerId) -> Framing {
        self.inner.framing(peer)
    }
    fn begin_tick(&mut self, elapsed: Duration) -> Result<(), TransportError> {
        self.inner.begin_tick(elapsed)
    }
}

fn spawn_moving_world(server: &mut Engine, count: usize) -> Vec<Entity> {
    (0..count).map(|i| server.world_mut().spawn((Transform::from_position(vec2(i as f32, 0.0)), Replicated))).collect()
}

fn nudge_entities(server: &mut Engine, entities: &[Entity], step: f32) {
    let world = server.world_mut();
    for (i, &e) in entities.iter().enumerate() {
        if let Ok(mut t) = world.get::<&mut Transform>(e) {
            t.position.x = i as f32 + step;
            t.position.y = (step * 0.5 + i as f32).sin();
        }
    }
}

fn build_renet_pair(
    conditions: Conditions,
    limits: RenetLimits,
    entity_count: usize,
) -> (Engine, Engine, Proxy, ChannelSpyCounts, ChannelSpyCounts, Vec<Entity>) {
    let key = ServerKey::generate().expect("key");
    let (server_t, proxy) = server_and_proxy(conditions, limits.clone(), &key, PROTOCOL_ID);
    let token = token_for(&key, PROTOCOL_ID, 77, proxy.addr(), 10, 60, None);
    let client_t = RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token, limits }).expect("client");

    let s_counts = ChannelSpyCounts::default();
    let c_counts = ChannelSpyCounts::default();
    let mut server = headless();
    server
        .add_plugin(MultiplayerPlugin::<Move>::server(ChannelSpy { inner: server_t, counts: s_counts.clone() }, Config::default()))
        .expect("server plugin");
    register(&mut server, Replicate::LATEST);
    server.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(),))).expect("on_join");
    let entities = spawn_moving_world(&mut server, entity_count);

    let mut client = headless();
    client
        .add_plugin(MultiplayerPlugin::<Move>::client(ChannelSpy { inner: client_t, counts: c_counts.clone() }, Config::default()))
        .expect("client plugin");
    register(&mut client, Replicate::LATEST);

    (server, client, proxy, s_counts, c_counts, entities)
}

fn pump_until_playing(server: &mut Engine, client: &mut Engine, proxy: &mut Proxy, entities: &[Entity]) {
    let deadline = Instant::now() + SOCKET_DEADLINE;
    let mut step = 0.0f32;
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for client to become Playing");
        step += 0.01;
        nudge_entities(server, entities, step);
        proxy.pump();
        server.run_frames(1, DT);
        client.run_frames(1, DT);
        let cs = client.resources().get::<ClientSession<Move>>().expect("client session");
        if cs.status() == ClientStatus::Playing && cs.server_tick().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn run_paced_ticks(server: &mut Engine, client: &mut Engine, proxy: &mut Proxy, entities: &[Entity], ticks: usize, step_base: f32) {
    let tick_dur = Duration::from_secs_f64(DT);
    let mut next = Instant::now();
    for t in 0..ticks {
        next += tick_dur;
        nudge_entities(server, entities, step_base + t as f32 * 0.02);
        proxy.pump();
        server.run_frames(1, DT);
        client.run_frames(1, DT);
        // Pump the proxy at 1 ms granularity inside each 16.67 ms tick so simulated RTT matches wall time.
        while let Some(rem) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(rem.min(Duration::from_millis(1)));
            proxy.pump();
        }
        let now = Instant::now();
        if now > next + tick_dur {
            next = now;
        }
    }
}

fn exact_payload(tag: u32, len: usize) -> Arc<[u8]> {
    let mut v = vec![(tag & 0xFF) as u8; len];
    v[..4].copy_from_slice(&tag.to_le_bytes());
    v.into()
}

pub fn default_control_resend_matches_upstream() {
    assert_eq!(RenetLimits::default().control_resend, Duration::from_millis(300));
}

pub fn large_state_stays_unreliable_without_promotion() {
    let limits = RenetLimits::default();
    let (mut server, mut client, mut proxy, s_counts, c_counts, entities) = build_renet_pair(CLEAN, limits, 180);
    pump_until_playing(&mut server, &mut client, &mut proxy, &entities);
    // Warm up a few ticks so any post-join control traffic settles, then reset counters.
    run_paced_ticks(&mut server, &mut client, &mut proxy, &entities, 10, 1.0);
    s_counts.reset();
    c_counts.reset();
    let tick_before = client.resources().get::<ClientSession<Move>>().expect("cs").server_tick().expect("tick");

    run_paced_ticks(&mut server, &mut client, &mut proxy, &entities, 60, 2.0);

    let tick_after = client.resources().get::<ClientSession<Move>>().expect("cs").server_tick().expect("tick");
    assert!(tick_after > tick_before + 40, "expected snapshots to advance ({tick_before} -> {tick_after})");
    assert_eq!(s_counts.control_msgs.load(Ordering::Relaxed), 0, "large State deltas must not be promoted to Control");
    assert!(s_counts.state_msgs.load(Ordering::Relaxed) >= 55, "expected steady State deltas on Channel::State");
    assert!(s_counts.max_state.load(Ordering::Relaxed) > 1200, "test deltas must exceed max_unreliable (1200 B)");
    assert!(c_counts.max_input.load(Ordering::Relaxed) <= 1200, "inputs must stay within max_unreliable (1200 B)");
}

pub fn begin_tick_defers_send_until_flush() {
    let key = ServerKey::generate().expect("key");
    let limits = RenetLimits::default();
    let (mut server, mut proxy) = server_and_proxy(CLEAN, limits.clone(), &key, PROTOCOL_ID);
    let token = token_for(&key, PROTOCOL_ID, 78, proxy.addr(), 5, 30, None);
    let mut client = RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token, limits }).expect("client");

    let mut s_log = EventLog::default();
    let mut c_log = EventLog::default();
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while s_log.connected().is_empty() || c_log.connected().is_empty() {
        assert!(Instant::now() < deadline, "timed out connecting");
        server.begin_tick(Duration::from_millis(2)).expect("s begin_tick");
        client.begin_tick(Duration::from_millis(2)).expect("c begin_tick");
        drain(&mut server, &mut s_log.0);
        drain(&mut client, &mut c_log.0);
        server.flush().expect("s flush");
        client.flush().expect("c flush");
        proxy.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    let peer = s_log.connected()[0];
    // Drain any handshake-adjacent ACK packets before measuring.
    for _ in 0..10 {
        server.begin_tick(Duration::from_millis(2)).expect("s begin_tick");
        client.begin_tick(Duration::from_millis(2)).expect("c begin_tick");
        drain(&mut server, &mut s_log.0);
        drain(&mut client, &mut c_log.0);
        server.flush().expect("s flush");
        client.flush().expect("c flush");
        proxy.pump();
        std::thread::sleep(Duration::from_millis(2));
    }

    // Send one State packet from server and wait until client reads it via `begin_tick` + `poll` only.
    proxy.reset_counters();
    let payload = exact_payload(1, 64);
    server.send(peer, Channel::State, payload.clone()).expect("send state");
    server.flush().expect("server flush");
    let before = c_log.packets(Channel::State).len();
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while c_log.packets(Channel::State).len() == before {
        assert!(Instant::now() < deadline, "timed out waiting for state");
        proxy.pump();
        client.begin_tick(Duration::from_millis(2)).expect("c begin_tick");
        drain(&mut client, &mut c_log.0);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(proxy.up_in, 0, "begin_tick must not emit standalone ACKs before flush() is called");

    client.flush().expect("client flush");
    std::thread::sleep(Duration::from_millis(5));
    proxy.pump();
    assert!(proxy.up_in >= 1, "flush() must send the queued ACK");
    assert!(proxy.up_in <= 2, "flush() should emit only the pending ACK, got {}", proxy.up_in);
}

pub fn small_state_datagrams_per_tick_bounded() {
    let limits = RenetLimits::default();
    let (mut server, mut client, mut proxy, _s_counts, _c_counts, entities) = build_renet_pair(CLEAN, limits, 1);
    pump_until_playing(&mut server, &mut client, &mut proxy, &entities);
    run_paced_ticks(&mut server, &mut client, &mut proxy, &entities, 30, 1.0);
    proxy.reset_counters();

    let ticks = 120usize;
    run_paced_ticks(&mut server, &mut client, &mut proxy, &entities, ticks, 2.0);

    // Unpatched renet 2.0.1 emits 1 data + 1 standalone ACK per tick in each direction (240 in 120 ticks).
    // Before our fix this was 4x (480 datagrams per direction).
    assert!(proxy.down_in <= ticks * 2 + 24, "too many downstream datagrams for small state: {}", proxy.down_in);
    assert!(proxy.up_in <= ticks * 2 + 24, "too many upstream datagrams for small state: {}", proxy.up_in);
    let rtt = client.resources().get::<ClientSession<Move>>().expect("cs").round_trip();
    assert!(rtt.is_some_and(|r| r < Duration::from_millis(80)), "unexpected loopback RTT: {rtt:?}");
}

pub fn no_doubled_traffic_at_150ms_rtt_without_loss() {
    let conditions = Conditions { loss: 0, duplicate: 0, reorder: 0, delay: Duration::from_millis(75), jitter: Duration::ZERO };
    let limits = RenetLimits::default();
    let (mut server, mut client, mut proxy, s_counts, _c_counts, entities) = build_renet_pair(conditions, limits, 180);
    pump_until_playing(&mut server, &mut client, &mut proxy, &entities);
    run_paced_ticks(&mut server, &mut client, &mut proxy, &entities, 30, 1.0);
    s_counts.reset();
    proxy.reset_counters();
    let tick_before = client.resources().get::<ClientSession<Move>>().expect("cs").server_tick().expect("tick");

    let ticks = 120usize;
    run_paced_ticks(&mut server, &mut client, &mut proxy, &entities, ticks, 2.0);

    let tick_after = client.resources().get::<ClientSession<Move>>().expect("cs").server_tick().expect("tick");
    let app_down = s_counts.state_bytes.load(Ordering::Relaxed);
    assert!(app_down > ticks * 3000, "expected multi-slice State traffic, got {app_down} B");
    assert_eq!(s_counts.control_msgs.load(Ordering::Relaxed), 0, "no State deltas should be promoted to Control");
    assert!(tick_after > tick_before + 80, "expected snapshots to advance ({tick_before} -> {tick_after})");

    // Old bug resent every slice at 100 ms (~2x app bytes, ~13 datagrams/tick down).
    let byte_bound = app_down + app_down / 4 + ticks * 256;
    assert!(
        proxy.down_bytes <= byte_bound,
        "unexpected retransmit/overhead at 150 ms RTT, 0% loss: wire={} B vs app={} B (bound {} B)",
        proxy.down_bytes,
        app_down,
        byte_bound
    );
    assert!(proxy.up_in <= ticks * 3, "too many upstream datagrams at 150 ms RTT: {}", proxy.up_in);
}

pub fn lossy_large_state_and_ordered_control() {
    let conditions = Conditions { loss: 5, duplicate: 0, reorder: 0, delay: Duration::from_millis(75), jitter: Duration::ZERO };
    let limits = RenetLimits::default();
    let key = ServerKey::generate().expect("key");
    let (mut server, mut proxy) = server_and_proxy(conditions, limits.clone(), &key, PROTOCOL_ID);
    let token = token_for(&key, PROTOCOL_ID, 79, proxy.addr(), 10, 60, None);
    let mut client = RenetClientTransport::connect(RenetClientConfig { bind: local_addr(), token, limits }).expect("client");

    let mut s_log = EventLog::default();
    let mut c_log = EventLog::default();
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while s_log.connected().is_empty() || c_log.connected().is_empty() {
        assert!(Instant::now() < deadline, "timed out connecting");
        server.begin_tick(Duration::from_millis(2)).expect("s begin_tick");
        client.begin_tick(Duration::from_millis(2)).expect("c begin_tick");
        drain(&mut server, &mut s_log.0);
        drain(&mut client, &mut c_log.0);
        server.flush().expect("s flush");
        client.flush().expect("c flush");
        proxy.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    let peer = s_log.connected()[0];

    let state_total = 120u32;
    let control_total = 30u32;
    let expected_control: Vec<Arc<[u8]>> = (0..control_total).map(|i| exact_payload(1000 + i, 512)).collect();
    let tick_dur = Duration::from_secs_f64(DT);
    let mut next = Instant::now();
    for i in 0..state_total {
        next += tick_dur;
        server.begin_tick(tick_dur).expect("s begin_tick");
        client.begin_tick(tick_dur).expect("c begin_tick");
        drain(&mut server, &mut s_log.0);
        drain(&mut client, &mut c_log.0);
        // 6,000 B = 5 slices of 1,200 B each on unreliable State.
        server.send(peer, Channel::State, exact_payload(i, 6000)).expect("send large state");
        if i % 4 == 0 && ((i / 4) as usize) < expected_control.len() {
            server.send(peer, Channel::Control, expected_control[(i / 4) as usize].clone()).expect("send control");
        }
        server.flush().expect("s flush");
        client.flush().expect("c flush");
        while let Some(rem) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(rem.min(Duration::from_millis(1)));
            proxy.pump();
        }
        let now = Instant::now();
        if now > next + tick_dur {
            next = now;
        }
    }

    let deadline = Instant::now() + SOCKET_DEADLINE;
    while c_log.packets(Channel::Control).len() < expected_control.len() {
        assert!(Instant::now() < deadline, "timed out waiting for reliable Control under 5% loss + 150 ms RTT");
        server.begin_tick(Duration::from_millis(2)).expect("s begin_tick");
        client.begin_tick(Duration::from_millis(2)).expect("c begin_tick");
        drain(&mut server, &mut s_log.0);
        drain(&mut client, &mut c_log.0);
        server.flush().expect("s flush");
        client.flush().expect("c flush");
        proxy.pump();
        std::thread::sleep(Duration::from_millis(2));
    }

    assert_eq!(c_log.packets(Channel::Control), expected_control, "Control must remain complete and ordered under loss");
    let got_state = c_log.packets(Channel::State);
    assert!(got_state.len() >= 60, "expected most 5-slice State messages to arrive at 5% loss, got {}", got_state.len());
    for pkt in &got_state {
        let tag = u32::from_le_bytes(pkt[..4].try_into().expect("tag"));
        assert_eq!(pkt, &exact_payload(tag, 6000), "unreliable sliced State payload corrupted");
    }
    assert!(s_log.disconnected().is_empty() && c_log.disconnected().is_empty());
    assert!(proxy.dropped > 0, "proxy should have dropped packets at 5% loss");
}
