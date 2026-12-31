//! Reusable contract test suite that every [`Transport`] implementation must pass.
//!
//! Transport-specific promises (such as UDP cookies and exact 1200-byte datagram ceilings) stay
//! in each transport's own test file.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;
#[cfg(not(target_family = "wasm"))]
use std::time::Instant;

use efeengine_core::prelude::*;
use efeengine_multiplayer::*;

use crate::common::{DT, Health, Move, headless, picture, position, register};

/// Maximum wall-clock wait for socket-based fixtures.
#[cfg(not(target_family = "wasm"))]
pub const SOCKET_DEADLINE: Duration = Duration::from_secs(60);

/// What a transport fixture guarantees beyond basic `Transport` behavior.
#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    /// Transport keeps idle connections alive and disconnects when the peer goes silent.
    pub keepalive_and_timeout: bool,
    /// `Control` survives loss, duplication and reordering underneath the transport.
    pub reliable_under_disruption: bool,
    /// Unreliable channels (`State` / `Input`) deliver intact packets under disruption.
    pub unreliable_channels: bool,
    /// Transport delivers every channel complete and in order (no loss or reordering).
    pub ordered_all_channels: bool,
    /// `disconnect` delivers `Control` packets queued right before it.
    pub disconnect_flushes_control: bool,
    /// Transport accepts zero-length payloads.
    pub empty_payload: bool,
    /// Transport rejects `disconnect` of unknown peers and `send` after a local `disconnect`.
    pub enforces_disconnect_state: bool,
}

/// Recorded events from one side of a transport pair.
#[derive(Default)]
pub struct EventLog(pub Vec<TransportEvent>);

impl EventLog {
    pub fn connected(&self) -> Vec<PeerId> {
        self.0.iter().filter_map(|e| if let TransportEvent::Connected(p) = e { Some(*p) } else { None }).collect()
    }

    pub fn disconnected(&self) -> Vec<PeerId> {
        self.0.iter().filter_map(|e| if let TransportEvent::Disconnected(p) = e { Some(*p) } else { None }).collect()
    }

    pub fn packets(&self, channel: Channel) -> Vec<Arc<[u8]>> {
        self.0
            .iter()
            .filter_map(|e| match e {
                TransportEvent::Packet(_, c, d) if *c == channel => Some(d.clone()),
                _ => None,
            })
            .collect()
    }
}

pub fn drain(transport: &mut dyn Transport, into: &mut Vec<TransportEvent>) {
    while let Some(event) = transport.poll().expect("poll") {
        into.push(event);
    }
}

/// A deterministic packet carrying its sequence number `i` in its first 4 bytes.
pub fn numbered(i: u32, max: usize) -> Arc<[u8]> {
    assert!(max >= 4);
    let len = 4 + (i as usize * 97) % (max - 3);
    let mut v = vec![i as u8; len];
    v[..4].copy_from_slice(&i.to_le_bytes());
    v.into()
}

/// A connected pair of transports for direct packet-level contract checks.
pub trait TransportFixture {
    fn capabilities(&self) -> Capabilities;
    /// Advance virtual time (if simulated), pump any proxy, and drain both sides into logs.
    fn pump(&mut self, dt: Duration);
    /// Whether this fixture uses real wall-clock time for deadlines and pacing.
    fn real_time(&self) -> bool {
        false
    }
    fn server(&mut self) -> &mut dyn Transport;
    fn client(&mut self) -> &mut dyn Transport;
    fn server_peer(&self) -> PeerId;
    fn client_peer(&self) -> PeerId;
    fn server_log(&self) -> &EventLog;
    fn client_log(&self) -> &EventLog;
    fn max_packet(&self) -> usize;
    /// Drop all traffic in both directions (for keepalive/timeout tests).
    fn set_blackout(&mut self, _blackout: bool) {}
    /// Stop injecting loss/delay so closing handshakes finish promptly.
    fn clear_disruption(&mut self) {}
    /// Packets dropped by the underlying fault layer, if observable.
    fn dropped(&self) -> Option<usize> {
        None
    }
}

/// Drives the clock or fault proxy underneath a server/client engine pair.
pub trait SessionDriver {
    fn step(&mut self, dt: Duration);
    fn real_time(&self) -> bool {
        false
    }
    fn dropped(&self) -> Option<usize> {
        None
    }
}

pub struct SessionPair {
    pub server: Engine,
    pub client: Engine,
    pub driver: Box<dyn SessionDriver>,
}

/// Step a fixture until `done` returns true, using virtual steps for simulated transports and
/// wall-clock deadlines for real sockets.
#[track_caller]
fn wait_for(fixture: &mut dyn TransportFixture, what: &str, max_steps: usize, mut done: impl FnMut(&dyn TransportFixture) -> bool) {
    if fixture.real_time() {
        #[cfg(not(target_family = "wasm"))]
        {
            let deadline = Instant::now() + SOCKET_DEADLINE;
            while !done(fixture) {
                assert!(Instant::now() < deadline, "timed out: {what}");
                fixture.pump(Duration::from_micros(500));
                std::thread::sleep(Duration::from_micros(200));
            }
            return;
        }
    }
    for _ in 0..max_steps {
        if done(fixture) {
            return;
        }
        fixture.pump(Duration::from_secs_f64(DT));
    }
    panic!("timed out after {max_steps} virtual steps: {what}");
}

/// Advance a session pair by one frame (virtual for simulated, real-time paced for sockets).
struct SessionStepper {
    #[cfg(not(target_family = "wasm"))]
    start: Instant,
    frame: u32,
}

impl SessionStepper {
    fn new() -> Self {
        Self {
            #[cfg(not(target_family = "wasm"))]
            start: Instant::now(),
            frame: 0,
        }
    }

    #[track_caller]
    fn step(&mut self, pair: &mut SessionPair, what: &str) {
        self.frame += 1;
        let dt = Duration::from_secs_f64(DT);
        if pair.driver.real_time() {
            #[cfg(not(target_family = "wasm"))]
            {
                assert!(self.start.elapsed() < SOCKET_DEADLINE, "timed out: {what}");
                pair.server.run_frames(1, DT);
                pair.client.run_frames(1, DT);
                let target = self.start + dt * self.frame;
                loop {
                    pair.driver.step(dt);
                    if Instant::now() >= target {
                        break;
                    }
                    std::thread::sleep(Duration::from_micros(200));
                }
                return;
            }
        }
        let _ = what;
        pair.driver.step(dt);
        pair.server.run_frames(1, DT);
        pair.client.run_frames(1, DT);
    }
}

#[track_caller]
fn wait_session(pair: &mut SessionPair, what: &str, max_frames: u32, done: impl Fn(&Engine, &Engine) -> bool) {
    let mut stepper = SessionStepper::new();
    while !done(&pair.server, &pair.client) {
        assert!(pair.driver.real_time() || stepper.frame < max_frames, "timed out after {max_frames} virtual frames: {what}");
        stepper.step(pair, what);
    }
}

/// Helper to build a session pair with `server_transport` and `client_transport`.
pub fn build_session_pair(
    server_transport: impl Transport + 'static,
    client_transport: impl Transport + 'static,
    config: Config,
    transform: Replicate,
    driver: Box<dyn SessionDriver>,
) -> SessionPair {
    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Move>::server(server_transport, config.clone())).expect("server plugin");
    register(&mut server, transform);
    server.on_join::<Move>(|e, _| e.world_mut().spawn((Transform::default(), Health { hp: 100, ..Default::default() }))).expect("on_join");

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<Move>::client(client_transport, config)).expect("client plugin");
    register(&mut client, transform);

    SessionPair { server, client, driver }
}

/// Hundreds of ordered `Control` messages travel both ways alongside unreliable `State`/`Input`
/// traffic without loss or reordering.
pub fn control_is_complete_and_ordered(mut f: impl TransportFixture) {
    let caps = f.capabilities();
    let max = f.max_packet().min(2048);
    let (server_peer, client_peer) = (f.server_peer(), f.client_peer());
    const N: u32 = 600;
    const UNRELIABLE: u32 = 200;
    let sent: Vec<Arc<[u8]>> = (0..N).map(|i| numbered(i, max)).collect();
    let (mut up, mut down, mut unreliable) = (0usize, 0usize, 0u32);

    // Drive sends in bounded bursts so transports that disconnect on full buffers (WebSocket)
    // stay drained.
    let mut done = false;
    #[cfg(not(target_family = "wasm"))]
    let deadline = Instant::now() + SOCKET_DEADLINE;
    let mut steps = 0usize;
    while !done {
        if f.real_time() {
            #[cfg(not(target_family = "wasm"))]
            assert!(Instant::now() < deadline, "timed out: control delivery ({up}/{down})");
        } else {
            assert!(steps < 10_000, "timed out after {steps} virtual steps: control delivery ({up}/{down})");
        }
        for _ in 0..8 {
            if up < sent.len() {
                match f.client().send(server_peer, Channel::Control, sent[up].clone()) {
                    Ok(()) => up += 1,
                    Err(TransportError::WouldBlock) => break,
                    Err(e) => panic!("client control send failed at {up}: {e}"),
                }
            }
        }
        for _ in 0..8 {
            if down < sent.len() {
                match f.server().send(client_peer, Channel::Control, sent[down].clone()) {
                    Ok(()) => down += 1,
                    Err(TransportError::WouldBlock) => break,
                    Err(e) => panic!("server control send failed at {down}: {e}"),
                }
            }
        }
        if unreliable < UNRELIABLE {
            let payload = numbered(unreliable, 100);
            let _ = f.client().send(server_peer, Channel::Input, payload.clone());
            let _ = f.server().send(client_peer, Channel::State, payload);
            unreliable += 1;
        }
        let _ = f.client().flush();
        let _ = f.server().flush();
        f.pump(Duration::from_secs_f64(DT));
        if f.real_time() {
            #[cfg(not(target_family = "wasm"))]
            std::thread::sleep(Duration::from_micros(200));
        }
        steps += 1;
        done = f.server_log().packets(Channel::Control).len() >= sent.len()
            && f.client_log().packets(Channel::Control).len() >= sent.len()
            && (!caps.ordered_all_channels
                || (unreliable == UNRELIABLE
                    && f.server_log().packets(Channel::Input).len() >= UNRELIABLE as usize
                    && f.client_log().packets(Channel::State).len() >= UNRELIABLE as usize));
    }

    assert_eq!(f.server_log().packets(Channel::Control), sent, "client -> server control order/completeness");
    assert_eq!(f.client_log().packets(Channel::Control), sent, "server -> client control order/completeness");
    if caps.reliable_under_disruption {
        assert!(f.dropped().unwrap_or(0) > 0, "disruption layer should have dropped packets");
    }
    if caps.unreliable_channels {
        for (got, label) in [(f.server_log().packets(Channel::Input), "input"), (f.client_log().packets(Channel::State), "state")] {
            assert!(!got.is_empty(), "expected at least one {label} packet");
            for d in &got {
                let i = u32::from_le_bytes(d[..4].try_into().expect("4-byte seq"));
                assert_eq!(d, &numbered(i, 100), "{label} payload corrupted");
            }
            if caps.ordered_all_channels {
                let want: Vec<Arc<[u8]>> = (0..UNRELIABLE).map(|i| numbered(i, 100)).collect();
                assert_eq!(got, want, "{label} should be complete and ordered");
            }
        }
    }
    assert!(f.server_log().disconnected().is_empty() && f.client_log().disconnected().is_empty());
}

/// Exact max-size packets succeed, `max + 1` returns `TooLarge` (per channel for
/// [`Framing::Whole`]), and unknown peers return `NotConnected`.
pub fn sizes_and_unknown_peers(mut f: impl TransportFixture) {
    let caps = f.capabilities();
    let (server_peer, client_peer) = (f.server_peer(), f.client_peer());
    let framing = f.server().framing(client_peer);
    let limit_for = |channel: Channel| match framing {
        Framing::LinkFragments { max_packet } => max_packet,
        Framing::Whole { max_message, max_unreliable } => {
            if channel.reliable() {
                max_message
            } else {
                max_unreliable
            }
        }
    };

    for channel in [Channel::Control, Channel::State, Channel::Input] {
        let max = limit_for(channel);
        let fits: Arc<[u8]> = vec![1; max].into();
        let too_big: Arc<[u8]> = vec![0; max + 1].into();
        f.client().send(server_peer, channel, fits).expect("max-size send succeeds");
        assert_eq!(f.client().send(server_peer, channel, too_big), Err(TransportError::TooLarge), "channel {channel:?}");
    }
    if caps.empty_payload {
        f.client().send(server_peer, Channel::Control, Arc::from([])).expect("empty send succeeds");
    }
    let _ = f.client().flush();

    let expected_control = 1 + usize::from(caps.empty_payload);
    wait_for(&mut f, "full-size packets", 1000, |f| {
        f.server_log().packets(Channel::Control).len() == expected_control
            && f.server_log().packets(Channel::State).len() == 1
            && f.server_log().packets(Channel::Input).len() == 1
    });

    assert_eq!(f.server_log().packets(Channel::Control)[0].len(), limit_for(Channel::Control));
    if caps.empty_payload {
        assert!(f.server_log().packets(Channel::Control)[1].is_empty());
    }
    assert_eq!(f.server_log().packets(Channel::State)[0].len(), limit_for(Channel::State));
    assert_eq!(f.server_log().packets(Channel::Input)[0].len(), limit_for(Channel::Input));

    let fits: Arc<[u8]> = vec![1; limit_for(Channel::State)].into();
    assert_eq!(f.server().send(PeerId(99_999), Channel::State, fits), Err(TransportError::NotConnected));
    if caps.enforces_disconnect_state {
        assert_eq!(f.server().disconnect(PeerId(99_999)), Err(TransportError::NotConnected));
    }
}

/// Control packets queued immediately before `disconnect` arrive before `Disconnected`, and the
/// disconnecting side does not emit a `Disconnected` event for itself.
pub fn disconnect_delivers_prior_control(mut f: impl TransportFixture) {
    let caps = f.capabilities();
    let (server_peer, client_peer) = (f.server_peer(), f.client_peer());
    let sent: Vec<Arc<[u8]>> = (0..20).map(|i| numbered(i, 100)).collect();
    for msg in &sent {
        f.server().send(client_peer, Channel::Control, msg.clone()).expect("queue control before disconnect");
    }
    f.server().disconnect(client_peer).expect("disconnect");
    if caps.enforces_disconnect_state {
        assert_eq!(f.server().send(client_peer, Channel::State, numbered(0, 100)), Err(TransportError::NotConnected));
    }
    let _ = f.server().flush();
    f.clear_disruption();

    wait_for(&mut f, "goodbye", 2000, |f| !f.client_log().disconnected().is_empty());
    if caps.disconnect_flushes_control {
        assert_eq!(f.client_log().packets(Channel::Control), sent, "control messages sent before disconnect");
    }
    assert!(
        matches!(f.client_log().0.last(), Some(TransportEvent::Disconnected(p)) if *p == server_peer),
        "last client event should be Disconnected({server_peer:?}), got {:?}",
        f.client_log().0.last()
    );
    assert!(f.server_log().disconnected().is_empty(), "a local disconnect must not be reported");
}

/// Keepalives hold an idle connection past `idle_timeout`; total loss ends both sides.
pub fn keepalive_holds_idle_and_silence_ends_it(mut f: impl TransportFixture, idle_timeout: Duration) {
    assert!(f.capabilities().keepalive_and_timeout);
    let hold_for = idle_timeout * 3;
    if f.real_time() {
        #[cfg(not(target_family = "wasm"))]
        {
            let start = Instant::now();
            while start.elapsed() < hold_for {
                f.pump(Duration::from_millis(1));
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    } else {
        let ticks = (hold_for.as_secs_f64() / DT).ceil() as usize;
        for _ in 0..ticks {
            f.pump(Duration::from_secs_f64(DT));
        }
    }
    assert!(
        f.server_log().disconnected().is_empty() && f.client_log().disconnected().is_empty(),
        "idle connection should survive with keepalives"
    );

    f.set_blackout(true);
    wait_for(&mut f, "silence timeout", 2000, |f| !f.server_log().disconnected().is_empty() && !f.client_log().disconnected().is_empty());
}

/// Full session replication over 400 entities, despawns/updates, and prompt disconnect notice.
pub fn session_replicates_world(mut pair: SessionPair) {
    let entities: Vec<Entity> = (0..400)
        .map(|i| {
            pair.server.world_mut().spawn((
                Replicated,
                Transform::from_position(vec2(i as f32, 0.0)),
                Health { hp: i, ..Default::default() },
            ))
        })
        .collect();

    wait_session(&mut pair, "initial 401-entity snapshot", 3600, |s, c| {
        let want = picture(s);
        want.len() == 401 && picture(c) == want
    });
    {
        let s = pair.client.resources().get::<ClientSession<Move>>().expect("client session");
        assert_eq!(s.status(), ClientStatus::Playing);
        assert!(s.avatar().is_some());
    }

    for &e in entities.iter().step_by(3) {
        pair.server.world_mut().despawn(e).expect("despawn");
    }
    for &e in entities.iter().skip(1).step_by(3) {
        pair.server.world_mut().get::<&mut Health>(e).expect("health").hp += 1000;
    }
    let want = picture(&pair.server);
    assert!(want.len() < 401);
    wait_session(&mut pair, "delta updates and despawns", 3600, |_, c| picture(c) == want);
    if let Some(dropped) = pair.driver.dropped() {
        assert!(dropped > 0, "expected the lossy network to drop packets");
    }

    pair.client.resources_mut().get_mut::<ClientSession<Move>>().expect("client session").disconnect();
    let mut stepper = SessionStepper::new();
    #[cfg(not(target_family = "wasm"))]
    let left = Instant::now();
    let start_frame = stepper.frame;
    while pair.server.resources().get::<ServerSession<Move>>().expect("server session").clients().next().is_some() {
        assert!(pair.driver.real_time() || stepper.frame - start_frame < 300, "server did not notice disconnect promptly");
        stepper.step(&mut pair, "disconnect notice");
    }
    if pair.driver.real_time() {
        #[cfg(not(target_family = "wasm"))]
        assert!(left.elapsed() < Config::default().idle_timeout / 2, "{:?}", left.elapsed());
    }
}

/// Rough-network scenario: client predicts movement immediately on input, reverses direction,
/// stops, and converges with the authoritative server.
pub fn rough_network_prediction_converges(mut pair: SessionPair) {
    wait_session(&mut pair, "join under rough conditions", 1800, |_, c| {
        c.resources().get::<ClientSession<Move>>().expect("session").avatar().is_some()
    });
    let avatar = pair.client.resources().get::<ClientSession<Move>>().expect("session").avatar().expect("avatar");
    let before = position(&pair.client, avatar);

    let mut stepper = SessionStepper::new();
    pair.client.insert_resource(LocalInput(Move { dir: vec2(1.0, 0.0), fire: false }));
    stepper.step(&mut pair, "first predicted step");
    let after_one = position(&pair.client, avatar);
    assert!(after_one.x > before.x, "local prediction must respond immediately: before={before:?} after={after_one:?}");

    for _ in 0..40 {
        stepper.step(&mut pair, "move right");
    }
    pair.client.insert_resource(LocalInput(Move { dir: vec2(-1.0, 0.0), fire: false }));
    for _ in 0..40 {
        stepper.step(&mut pair, "move left");
    }
    pair.client.insert_resource(LocalInput(Move::default()));

    wait_session(&mut pair, "converge after settling", 1800, |s, c| {
        let server_avatar = s.resources().get::<ServerSession<Move>>().expect("server session");
        let Some(peer) = server_avatar.clients().next() else { return false };
        let Some(se) = server_avatar.avatar(peer) else { return false };
        let Some(ce) = c.resources().get::<ClientSession<Move>>().expect("client session").avatar() else { return false };
        position(s, se).distance(position(c, ce)) < 0.01
    });
}
