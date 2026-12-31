//! The authoritative side: connections, inputs, simulation ticks and snapshots.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use efe_net_protocol::{Header, Message, PROTOCOL_VERSION, Reason, Snapshot, WireError, seq_diff, seq_newer};
use efeengine_core::engine::Engine;
use efeengine_core::engine::EngineState;
use efeengine_core::engine::components::{GlobalTransform, Parent, Transform};
use efeengine_core::engine::resources::Resources;
use efeengine_core::glam::Vec2;
use efeengine_core::hecs::{Entity, World};

use crate::input::{InputBuffer, InputInfo, NetInput, from_bytes};
use crate::link::{Link, LinkError, Refused};
use crate::plugin::Config;
use crate::replication::capture::Capture;
use crate::replication::view::{self, Candidate, PeerView};
use crate::replication::{NetId, Replicated, Replication};
use crate::sim::{SimFn, SimStep};
use crate::transport::admission::{PeerAuthenticator, PeerIdentities, PeerIdentity};
use crate::transport::{Channel, PeerId, Transport, TransportError, TransportEvent};

/// Bad packets or rate violations within [`STRIKE_WINDOW`] after which a client is dropped.
const MAX_STRIKES: u32 = 64;
const STRIKE_WINDOW: Duration = Duration::from_secs(10);
/// A baseline that still advances may be this many times older than `expiry_ticks`: a slow link.
const MAX_LAG: u32 = 8;

pub(crate) type JoinFn = Box<dyn FnMut(&mut Engine, PeerId) -> Entity + Send + Sync>;
pub(crate) type LeaveFn = Box<dyn FnMut(&mut Engine, PeerId, Entity) + Send + Sync>;
pub(crate) type RelevanceFn = Box<dyn Fn(&Relevance<'_>) -> f32 + Send + Sync>;
pub(crate) type ValidateFn<I> = Box<dyn FnMut(&InputInfo<'_, I>, &mut I) -> bool + Send + Sync>;

/// What the relevance function ([`NetAppExt::set_relevance`](crate::NetAppExt::set_relevance))
/// is asked about.
pub struct Relevance<'a> {
    pub world: &'a World,
    pub peer: PeerId,
    pub avatar: Option<Entity>,
    pub entity: Entity,
}

/// An entity stays in interest until it is this much farther than the radius.
const LEAVE_FACTOR: f32 = 1.1;
/// The default relevance halves at this distance.
const HALF_DISTANCE: f32 = 100.0;

fn position(world: &World, e: Entity) -> Option<Vec2> {
    if world.get::<&Parent>(e).is_ok()
        && let Ok(g) = world.get::<&GlobalTransform>(e)
    {
        return Some(g.position());
    }
    world.get::<&Transform>(e).ok().map(|t| t.position)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PeerStats {
    /// Newest snapshot tick the client confirmed.
    pub acked: Option<u32>,
    /// Inputs outside the acceptance window.
    pub rejected_inputs: u64,
    /// Inputs the decoder or the validator refused.
    pub invalid_inputs: u64,
    /// Ticks simulated without that tick's input.
    pub missed_inputs: u64,
    pub full_snapshots: u64,
    /// Snapshot payload and header bytes chosen under the budget (0 without one).
    pub budgeted_bytes: u64,
}

struct Peer<I> {
    link: Link,
    identity: Option<PeerIdentity>,
    ready: bool,
    connected_at: Duration,
    acked: Option<u32>,
    pending_full: Option<u32>,
    /// The tick at which `acked` last advanced.
    progressed: u32,
    inputs: InputBuffer<I>,
    avatar: Option<Entity>,
    strikes: u32,
    strikes_since: Duration,
    invalid: u64,
    full_snapshots: u64,
    /// Per-entity baselines, with a budget or an interest radius.
    view: Option<PeerView>,
    budgeted_bytes: u64,
}

/// Server resource of [`MultiplayerPlugin`](crate::MultiplayerPlugin).
pub struct ServerSession<I> {
    pub(crate) transport: Mutex<Box<dyn Transport>>,
    pub(crate) config: Config,
    peers: BTreeMap<PeerId, Peer<I>>,
    capture: Capture,
    tick: u32,
    sessions: u64,
    last_tick: Option<Duration>,
    pub(crate) simulate: Option<SimFn<I>>,
    pub(crate) join: Option<JoinFn>,
    pub(crate) leave: Option<LeaveFn>,
    pub(crate) validate: Option<ValidateFn<I>>,
    pub(crate) relevance: Option<RelevanceFn>,
}

fn transport(t: &mut Mutex<Box<dyn Transport>>) -> &mut dyn Transport {
    t.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut()
}

impl<I: NetInput> ServerSession<I> {
    pub(crate) fn new(transport: Box<dyn Transport>, config: Config) -> Self {
        Self {
            transport: Mutex::new(transport),
            config,
            peers: BTreeMap::new(),
            capture: Capture::default(),
            tick: 0,
            sessions: 0,
            last_tick: None,
            simulate: None,
            join: None,
            leave: None,
            validate: None,
            relevance: None,
        }
    }

    /// The simulation tick: fixed steps since the start.
    pub fn tick(&self) -> u32 {
        self.tick
    }

    /// Clients that completed the handshake.
    pub fn clients(&self) -> impl Iterator<Item = PeerId> + '_ {
        self.peers.iter().filter(|(_, p)| p.ready).map(|(&id, _)| id)
    }

    pub fn avatar(&self, peer: PeerId) -> Option<Entity> {
        self.peers.get(&peer).and_then(|p| p.avatar)
    }

    /// Verified admission identity of `peer`, if the underlying transport authenticated it.
    pub fn peer_identity(&self, peer: PeerId) -> Option<&PeerIdentity> {
        self.peers.get(&peer).and_then(|p| p.identity.as_ref())
    }

    pub fn net_id(&self, e: Entity) -> Option<NetId> {
        self.capture.id_of(e)
    }

    /// `(net id, entity bits)` of every replicated entity.
    pub fn replicated(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.capture.entity_bits()
    }

    pub fn peer_stats(&self, peer: PeerId) -> Option<PeerStats> {
        self.peers.get(&peer).map(|p| PeerStats {
            acked: p.acked,
            rejected_inputs: p.inputs.rejected_window,
            invalid_inputs: p.invalid,
            missed_inputs: p.inputs.missed,
            full_snapshots: p.full_snapshots,
            budgeted_bytes: p.budgeted_bytes,
        })
    }

    pub(crate) fn receive(&mut self, engine: &mut Engine) {
        let now = Duration::from_secs_f64(engine.time().elapsed());
        let elapsed = self.last_tick.replace(now).map_or(Duration::ZERO, |prev| now.saturating_sub(prev));
        if let Err(e) = transport(&mut self.transport).begin_tick(elapsed) {
            log::warn!("server transport begin_tick: {e}");
        }
        loop {
            match transport(&mut self.transport).poll() {
                Ok(Some(TransportEvent::Connected(id))) => {
                    let identity = transport(&mut self.transport).peer_identity(id);
                    if self.peers.len() >= self.config.max_clients {
                        let mut link = Link::new(id, now, true, &self.config.limits);
                        let sent = self.send_control(&mut link, &Message::Reject { reason: Reason::Full }).is_ok()
                            && link.flush_final(transport(&mut self.transport), &self.config.limits);
                        let _ = transport(&mut self.transport).disconnect(id);
                        if sent {
                            let _ = transport(&mut self.transport).flush();
                        }
                        continue;
                    }
                    if let Some(identity) = identity
                        && let Some(identities) = engine.resources_mut().get_mut::<PeerIdentities>()
                    {
                        identities.insert(id, identity);
                    }
                    let peer = Peer {
                        link: Link::new(id, now, true, &self.config.limits),
                        identity,
                        ready: false,
                        connected_at: now,
                        acked: None,
                        pending_full: None,
                        progressed: self.tick,
                        inputs: InputBuffer::default(),
                        avatar: None,
                        strikes: 0,
                        strikes_since: now,
                        invalid: 0,
                        full_snapshots: 0,
                        view: (self.config.budget.is_some() || self.config.interest_radius.is_some()).then(PeerView::default),
                        budgeted_bytes: 0,
                    };
                    self.peers.insert(id, peer);
                }
                Ok(Some(TransportEvent::Packet(id, channel, data))) => self.packet(engine, id, channel, &data, now),
                Ok(Some(TransportEvent::Disconnected(id))) => self.drop_peer(engine, id, None),
                Ok(None) => break,
                Err(e) => {
                    log::warn!("server transport: {e}");
                    break;
                }
            }
        }
        let limits = &self.config.limits;
        let late: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(_, p)| {
                if p.ready {
                    now.saturating_sub(p.link.last_heard) > self.config.idle_timeout
                } else {
                    now.saturating_sub(p.connected_at) > limits.handshake_timeout
                }
            })
            .map(|(&id, _)| id)
            .collect();
        for id in late {
            self.drop_peer(engine, id, Some(Reason::Timeout));
        }
        // Skip an empty transport flush in PreUpdate so the tick's single flush happens in
        // `capture_and_send()` alongside the snapshot (avoiding an extra standalone ACK on renet).
        self.flush(engine, now, false);
    }

    fn send_control(&mut self, link: &mut Link, message: &Message) -> Result<(), LinkError> {
        let header = Header { tick: self.tick, ..Header::default() };
        let framing = transport(&mut self.transport).framing(link.peer);
        link.send(framing, Channel::Control, header, message, &self.config.limits)
    }

    fn packet(&mut self, engine: &mut Engine, id: PeerId, channel: Channel, data: &[u8], now: Duration) {
        let framing = transport(&mut self.transport).framing(id);
        let Some(peer) = self.peers.get_mut(&id) else { return };
        let (header, message) = match peer.link.receive(channel, data, now, framing, &self.config.limits) {
            Ok(Some(m)) => m,
            Ok(None) => return,
            Err(Refused::Bad(WireError::UnsupportedVersion(v))) => {
                log::warn!("peer {id:?} uses unsupported protocol version {v} (expected {PROTOCOL_VERSION})");
                return self.drop_peer(engine, id, Some(Reason::Version));
            }
            Err(e) => {
                let reason = match e {
                    Refused::RateLimit => Reason::RateLimit,
                    Refused::Bad(e) => {
                        log::debug!("bad packet from {id:?}: {e}");
                        Reason::Protocol
                    }
                };
                if now.saturating_sub(peer.strikes_since) > STRIKE_WINDOW {
                    (peer.strikes, peer.strikes_since) = (0, now);
                }
                peer.strikes += 1;
                if peer.strikes > MAX_STRIKES {
                    self.drop_peer(engine, id, Some(reason));
                }
                return;
            }
        };
        if header.ack != 0 && !seq_newer(header.ack, self.tick) && peer.acked.is_none_or(|a| seq_newer(header.ack, a)) {
            peer.acked = Some(header.ack);
            peer.progressed = self.tick;
        }
        match message {
            Message::Hello { schema_hash, game } if !peer.ready => self.hello(engine, id, schema_hash, &game),
            Message::Input { inputs } if peer.ready => {
                // an input packet's baseline field says which earlier snapshots were applied
                if let Some(view) = &mut peer.view
                    && header.ack != 0
                    && !seq_newer(header.ack, self.tick)
                {
                    view.ack(header.ack, header.baseline);
                }
                for (age, bytes) in inputs.iter().enumerate() {
                    match from_bytes::<I>(bytes) {
                        Ok(input) => peer.inputs.accept(header.tick.wrapping_sub(age as u32), input, self.tick, &self.config.limits),
                        Err(_) => peer.invalid += 1,
                    }
                }
            }
            Message::Disconnect { .. } => self.drop_peer(engine, id, None),
            Message::Ack | Message::Hello { .. } | Message::Input { .. } => {}
            _ => peer.strikes += 1,
        }
    }

    fn hello(&mut self, engine: &mut Engine, id: PeerId, schema_hash: u64, game: &str) {
        let ours = engine.resources().get::<Replication>().map_or(0, |r| r.schema_hash());
        if game != self.config.game || schema_hash != ours {
            return self.drop_peer(engine, id, Some(Reason::Schema));
        }
        self.sessions += 1;
        // tells connections apart; not a secret
        let session = self.sessions.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let welcome = Message::Welcome {
            client: id.0,
            schema_hash: ours,
            tick_rate: tick_rate(engine),
            scene: self.config.scene.clone(),
            content: self.config.content.clone(),
        };
        let Some(mut peer) = self.peers.remove(&id) else { return };
        peer.link.session = session;
        peer.ready = true;
        if let Err(e) = self.send_control(&mut peer.link, &welcome) {
            log::warn!("failed to queue welcome for peer {id:?}: {e}");
            self.peers.insert(id, peer);
            return self.drop_peer(engine, id, Some(reason_for(&e)));
        }
        if let Some(join) = &mut self.join {
            let avatar = join(engine, id);
            let _ = engine.world_mut().insert_one(avatar, Replicated);
            peer.avatar = Some(avatar);
        }
        self.peers.insert(id, peer);
    }

    /// Remove a client; `reason` is sent to it first.
    fn drop_peer(&mut self, engine: &mut Engine, id: PeerId, reason: Option<Reason>) {
        let Some(mut peer) = self.peers.remove(&id) else { return };
        if let Some(identities) = engine.resources_mut().get_mut::<PeerIdentities>() {
            identities.remove(id);
        }
        let already_gone = matches!(peer.link.failed(), Some(LinkError::Transport(TransportError::NotConnected)));
        let mut sent_reason = false;
        if let Some(reason) = reason
            && !already_gone
        {
            let message = if peer.ready { Message::Disconnect { reason } } else { Message::Reject { reason } };
            if self.send_control(&mut peer.link, &message).is_ok() {
                sent_reason = peer.link.flush_final(transport(&mut self.transport), &self.config.limits);
            }
        }
        let _ = transport(&mut self.transport).disconnect(id);
        if sent_reason {
            let _ = transport(&mut self.transport).flush();
        }
        if let Some(avatar) = peer.avatar {
            match &mut self.leave {
                Some(leave) => leave(engine, id, avatar),
                None => {
                    let _ = engine.world_mut().despawn(avatar);
                }
            }
        }
    }

    fn drop_failed_peers(&mut self, engine: &mut Engine) {
        let failed: Vec<(PeerId, Option<Reason>)> = self
            .peers
            .iter()
            .filter_map(|(&id, p)| {
                let err = p.link.failed()?;
                let reason = reason_for_opt(err);
                match err {
                    LinkError::Framing(_) | LinkError::Transport(TransportError::TooLarge) => {
                        log::error!("dropping peer {id:?}: {err}");
                    }
                    LinkError::Transport(TransportError::NotConnected) => {
                        log::debug!("peer {id:?}: {err}");
                    }
                    _ => {
                        log::warn!("dropping peer {id:?}: {err}");
                    }
                }
                Some((id, reason))
            })
            .collect();
        for (id, reason) in failed {
            self.drop_peer(engine, id, reason);
        }
    }

    /// Disconnect a client (kick).
    pub fn disconnect(&mut self, engine: &mut Engine, peer: PeerId) {
        self.drop_peer(engine, peer, Some(Reason::Quit));
    }

    /// One fixed step: every client's input for this tick is taken, and its avatar, if it has
    /// one, is simulated with it.
    pub(crate) fn simulate(&mut self, world: &mut World, resources: &mut Resources, dt: f32) {
        self.tick = self.tick.wrapping_add(1);
        for (&id, peer) in self.peers.iter_mut().filter(|(_, p)| p.ready) {
            // with or without an avatar: nothing piles up, and a later one starts from the newest
            if let Some(mut input) = peer.inputs.take(self.tick) {
                let info = InputInfo { client: id.0, tick: self.tick, previous: &peer.inputs.last };
                if self.validate.as_mut().is_none_or(|v| v(&info, &mut input)) {
                    peer.inputs.last = input;
                } else {
                    peer.invalid += 1;
                    peer.inputs.last = I::default();
                }
            }
            let Some(avatar) = peer.avatar.filter(|&e| world.contains(e)) else { continue };
            if let Some(simulate) = &self.simulate {
                let input = peer.inputs.last.clone();
                simulate(&mut SimStep { world, resources, entity: avatar, input: &input, dt, tick: self.tick, replay: false });
            }
        }
    }

    /// Capture the world after the step and send every client what it is missing.
    pub(crate) fn capture_and_send(&mut self, engine: &mut Engine) {
        let EngineState { world, types, resources, .. } = &mut engine.state;
        let Some(replication) = resources.get::<Replication>() else { return };
        self.capture.run(world, types, &replication, self.tick);
        let schemas: Vec<u32> = replication.entries.iter().map(|e| e.id).collect();
        drop(replication);
        let world = &*world;

        let expiry = self.config.expiry_ticks;
        let max_lag = expiry.saturating_mul(MAX_LAG);
        // what is lost is found by acknowledgements; the age only bounds what is remembered
        let limits = view::Limits {
            budget: self.config.budget.unwrap_or(usize::MAX),
            max_entities: self.config.limits.max_entities,
            expiry_ticks: max_lag,
        };
        // the oldest tick a later delta may be relative to
        let mut needed = self.tick.wrapping_sub(expiry);
        let radius = self.config.interest_radius;
        let budgeted = self.peers.values().any(|p| p.view.is_some());
        let candidates: Vec<Candidate<'_>> = self
            .capture
            .tracked()
            .iter()
            .filter(|_| budgeted)
            .map(|(&id, t)| Candidate { id, tracked: t, latest: t.latest(), position: position(world, t.entity) })
            .collect();
        let t = transport(&mut self.transport);
        for (&id, peer) in self.peers.iter_mut().filter(|(_, p)| p.ready) {
            let framing = t.framing(id);
            if let Some(view) = &mut peer.view {
                let avatar = peer.avatar.filter(|&e| world.contains(e));
                let center = avatar.and_then(|e| position(world, e));
                let relevance = &self.relevance;
                let weight = |c: &Candidate<'_>, present: bool| {
                    let distance = center.zip(c.position).map(|(a, b)| a.distance(b));
                    if let (Some(radius), Some(d)) = (radius, distance)
                        && d > if present { radius * LEAVE_FACTOR } else { radius }
                    {
                        return None;
                    }
                    Some(match relevance {
                        Some(f) => f(&Relevance { world, peer: id, avatar, entity: c.tracked.entity }),
                        None => distance.map_or(1.0, |d| HALF_DISTANCE / (HALF_DISTANCE + d)),
                    })
                };
                let avatar_id = avatar.and_then(|e| self.capture.id_of(e)).map_or(0, |id| id.0);
                let chosen = view.select(self.tick, &candidates, &schemas, avatar_id, weight, &limits);
                let baseline = view.baseline();
                view.sent(self.tick, baseline.is_none(), &chosen);
                peer.budgeted_bytes += chosen.bytes as u64;
                let snapshot = Snapshot {
                    newest_input: peer.inputs.newest.unwrap_or(0),
                    input_margin: peer.inputs.margin(self.tick),
                    avatar: avatar_id,
                    despawned: chosen.despawned,
                    entities: chosen.entities,
                };
                let header = Header { tick: self.tick, baseline: baseline.unwrap_or(0), ..Header::default() };
                let (channel, message) = if baseline.is_some() {
                    (Channel::State, Message::Delta(snapshot))
                } else {
                    peer.full_snapshots += 1;
                    (Channel::Control, Message::Snapshot(snapshot))
                };
                let _ = peer.link.send(framing, channel, header, &message, &self.config.limits);
                continue;
            }
            if let (Some(full), Some(acked)) = (peer.pending_full, peer.acked)
                && !seq_newer(full, acked)
            {
                peer.pending_full = None;
            }
            // A full snapshot in flight is reliable: build on it, however long it takes, rather
            // than queueing another behind it. Without one, a baseline expires when the client
            // stops confirming newer ticks.
            let baseline = peer.pending_full.or_else(|| {
                peer.acked.filter(|&b| seq_diff(self.tick, peer.progressed) <= expiry as i32 && seq_diff(self.tick, b) <= max_lag as i32)
            });
            if let Some(b) = baseline
                && seq_newer(needed, b)
            {
                needed = b;
            }
            let (despawned, entities) = self.capture.delta(baseline);
            if entities.len() > self.config.limits.max_entities {
                log::error!("{} replicated entities are over the limit; clients will refuse the snapshot", entities.len());
            }
            let avatar = peer.avatar.and_then(|e| self.capture.id_of(e)).map_or(0, |id| id.0);
            let snapshot = Snapshot {
                newest_input: peer.inputs.newest.unwrap_or(0),
                input_margin: peer.inputs.margin(self.tick),
                avatar,
                despawned,
                entities,
            };
            let header = Header { tick: self.tick, baseline: baseline.unwrap_or(0), ..Header::default() };
            let (channel, message) = if baseline.is_some() {
                (Channel::State, Message::Delta(snapshot))
            } else {
                peer.pending_full = Some(self.tick);
                peer.full_snapshots += 1;
                (Channel::Control, Message::Snapshot(snapshot))
            };
            let _ = peer.link.send(framing, channel, header, &message, &self.config.limits);
        }
        // a pending full older than the lag limit means a link that will never catch up
        let floor = self.tick.wrapping_sub(max_lag);
        if seq_newer(floor, needed) {
            needed = floor;
        }
        self.capture.prune(needed.wrapping_sub(1));
        let now = Duration::from_secs_f64(engine.time().elapsed());
        self.flush(engine, now, true);
    }

    fn flush(&mut self, engine: &mut Engine, now: Duration, always_flush_transport: bool) {
        let t = transport(&mut self.transport);
        let mut sent_any = false;
        for peer in self.peers.values_mut() {
            if matches!(peer.link.flush(t, now, &self.config.limits, self.config.idle_timeout), Ok(true)) {
                sent_any = true;
            }
        }
        if (always_flush_transport || sent_any)
            && let Err(e) = t.flush()
        {
            log::warn!("server transport: {e}");
        }
        self.drop_failed_peers(engine);
    }
}

fn reason_for(err: &LinkError) -> Reason {
    reason_for_opt(err).unwrap_or(Reason::Quit)
}

fn reason_for_opt(err: &LinkError) -> Option<Reason> {
    match err {
        LinkError::Framing(_) | LinkError::Transport(TransportError::TooLarge) => Some(Reason::Protocol),
        LinkError::QueueFull { .. } | LinkError::SendBlocked { .. } | LinkError::Transport(TransportError::Io(_)) => Some(Reason::Timeout),
        LinkError::Transport(TransportError::NotConnected) => None,
        LinkError::Transport(TransportError::WouldBlock) => Some(Reason::Timeout),
    }
}

impl<I: NetInput> PeerAuthenticator for ServerSession<I> {
    fn identity(&self, peer: PeerId) -> Option<&PeerIdentity> {
        self.peer_identity(peer)
    }
}

/// Fixed steps per second, as agreed in the handshake.
pub(crate) fn tick_rate(engine: &Engine) -> u16 {
    (1.0 / engine.time().fixed_delta_f64()).round() as u16
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use efe_net_protocol::{Reader, Writer};
    use efeengine_core::prelude::EngineConfig;

    use super::*;
    use crate::transport::simulated::{Conditions, SimNetwork};
    use crate::{ClientSession, ClientStatus, LocalInput, MultiplayerPlugin, NetAppExt};

    const DT: f64 = 1.0 / 60.0;

    #[derive(Clone, Default, PartialEq)]
    struct B(u8);
    impl NetInput for B {
        fn encode(&self, w: &mut Writer) {
            w.u8(self.0);
        }
        fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
            r.u8().map(B)
        }
    }

    #[test]
    fn a_client_without_an_avatar_does_not_pile_up_inputs() {
        let net = SimNetwork::new(Conditions::default(), 1);
        let engine = || Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).expect("engine");
        let (mut server, mut client) = (engine(), engine());
        server.add_plugin(MultiplayerPlugin::<B>::server(net.server(), Config::default())).expect("plugin");
        client.add_plugin(MultiplayerPlugin::<B>::client(net.connect(), Config::default())).expect("plugin");
        let applied = Arc::new(Mutex::new(Vec::new()));
        let record = applied.clone();
        server.set_simulation::<B>(move |step| record.lock().expect("lock").push(step.input.0)).expect("simulation");
        let mut frame = |server: &mut Engine, value: u8| {
            client.insert_resource(LocalInput(B(value)));
            net.advance(Duration::from_secs_f64(DT));
            server.run_frames(1, DT);
            client.run_frames(1, DT);
            client.resources().get::<ClientSession<B>>().expect("session").status()
        };

        let ahead = Config::default().limits.input_ahead as usize;
        let mut status = ClientStatus::Connecting;
        for i in 0..300u32 {
            status = frame(&mut server, (i / 10) as u8);
            let session = server.resources().get::<ServerSession<B>>().expect("session");
            for peer in session.peers.values() {
                assert!(peer.inputs.pending.len() <= ahead, "frame {i}: {} waiting", peer.inputs.pending.len());
                assert!(peer.inputs.pending.keys().all(|&t| seq_newer(t, session.tick)), "frame {i}: a past tick is kept");
            }
        }
        assert_eq!(status, ClientStatus::Playing);
        assert!(applied.lock().expect("lock").is_empty(), "nothing is simulated without an avatar");

        let avatar = server.world_mut().spawn((Transform::default(),));
        let session = server.resources_mut().get_mut::<ServerSession<B>>().expect("session");
        session.peers.values_mut().for_each(|p| p.avatar = Some(avatar));
        frame(&mut server, 29);
        assert_eq!(*applied.lock().expect("lock"), [29], "the input of this tick, not an old one");
    }
}
