//! One transport, many rooms: each room is a headless engine with its own server session.
//!
//! `Engine` is not `Send` (input filters, overlays and hooks are not), so rooms are stepped one
//! after another on the thread that calls [`RoomServer::update`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

use efe_net_protocol::{Header, JoinTarget, Message, ROOM_ENVELOPE_LEN, ROOM_MAGIC, RoomReason, decode, encode, unwrap_room, wrap_room};
use efeengine_core::engine::Engine;

use super::pipe::Pipe;
use super::{RoomId, RoomInfo, SceneCatalogue};
use crate::input::NetInput;
use crate::plugin::{Config, MultiplayerPlugin};
use crate::server::ServerSession;
use crate::transport::admission::{PeerAuthenticator, PeerIdentity};
use crate::transport::{Channel, PeerId, Transport, TransportError, TransportEvent};

/// Bad or excess packets outside a room session within [`STRIKE_WINDOW`] after which a peer is
/// disconnected.
const MAX_STRIKES: u32 = 64;
const STRIKE_WINDOW: Duration = Duration::from_secs(10);
/// Packets held for a peer whose transport is blocked before it is given up.
const MAX_BACKLOG: usize = 1024;
/// Inbound packets buffered per peer in one room's pipe between ticks.
const MAX_PEER_INBOX_ITEMS: usize = 1024;

#[derive(Debug, Clone)]
pub struct RoomsConfig {
    /// Settings of every room's session. `scene` and `max_clients` are set per room.
    pub session: Config,
    pub max_rooms: usize,
    pub max_players: usize,
    /// Connections, in rooms or not.
    pub max_peers: usize,
    /// Rooms one peer may create within `create_window`.
    pub max_creates: usize,
    pub create_window: Duration,
    /// Rooms all peers together may create within `create_window`: a peer that reconnects
    /// starts its own count over, not this one.
    pub max_total_creates: usize,
    /// An empty room is closed after this.
    pub empty_timeout: Duration,
    /// A peer that stays outside every room this long is disconnected.
    pub lobby_timeout: Duration,
    /// When `true`, peers without a verified admission identity are refused with
    /// [`RoomReason::Unauthorized`]. Defaults to `false` so LAN rooms keep working.
    pub require_admission: bool,
    /// Source of the per-room seeds. Give each server run another one.
    pub seed: u64,
}

impl Default for RoomsConfig {
    fn default() -> Self {
        Self {
            session: Config::default(),
            max_rooms: 16,
            max_players: 8,
            max_peers: 256,
            max_creates: 3,
            create_window: Duration::from_secs(60),
            max_total_creates: 32,
            empty_timeout: Duration::from_secs(30),
            lobby_timeout: Duration::from_secs(60),
            require_admission: false,
            seed: 0,
        }
    }
}

/// What the room factory gets.
pub struct RoomSpec {
    pub id: RoomId,
    pub kind: String,
    pub scene: String,
    pub seed: u64,
    config: Config,
    pipe: Pipe,
}

impl RoomSpec {
    /// The room's server plugin; the factory must add it to the engine it returns, followed by
    /// the usual registration calls.
    pub fn plugin<I: NetInput>(&self) -> MultiplayerPlugin<I> {
        MultiplayerPlugin::server(self.pipe.clone(), self.config.clone())
    }
}

type Factory = Box<dyn Fn(&RoomSpec) -> Result<Engine, String>>;

struct Room {
    engine: Engine,
    pipe: Pipe,
    info: RoomInfo,
    members: BTreeSet<PeerId>,
    empty_since: Option<Duration>,
}

struct Peer {
    /// Room and membership epoch.
    room: Option<(RoomId, u32)>,
    identity: Option<PeerIdentity>,
    backlog: VecDeque<(Channel, Arc<[u8]>)>,
    backlog_bytes: usize,
    lobby_since: Duration,
    tokens: f64,
    refilled: Duration,
    strikes: u32,
    strikes_since: Duration,
    creates: VecDeque<Duration>,
}

/// Owns the real transport and every room. Call [`update`](Self::update) once per tick.
pub struct RoomServer<I> {
    transport: Box<dyn Transport>,
    config: RoomsConfig,
    catalogue: SceneCatalogue,
    factory: Factory,
    rooms: BTreeMap<RoomId, Room>,
    peers: BTreeMap<PeerId, Peer>,
    next_room: RoomId,
    next_epoch: u32,
    /// When players created rooms, within the window.
    creates: VecDeque<Duration>,
    now: Duration,
    last_tick: Option<Duration>,
    input: PhantomData<fn() -> I>,
}

impl<I: NetInput> RoomServer<I> {
    pub fn new<E: std::fmt::Display>(
        transport: impl Transport + 'static,
        config: RoomsConfig,
        catalogue: SceneCatalogue,
        factory: impl Fn(&RoomSpec) -> Result<Engine, E> + 'static,
    ) -> Self {
        Self {
            transport: Box::new(transport),
            config,
            catalogue,
            factory: Box::new(move |spec| factory(spec).map_err(|e| e.to_string())),
            rooms: BTreeMap::new(),
            peers: BTreeMap::new(),
            next_room: 1,
            next_epoch: 0,
            creates: VecDeque::new(),
            now: Duration::ZERO,
            last_tick: None,
            input: PhantomData,
        }
    }

    pub fn rooms(&self) -> impl Iterator<Item = &RoomInfo> {
        self.rooms.values().map(|r| &r.info)
    }

    pub fn players(&self, room: RoomId) -> impl Iterator<Item = PeerId> + '_ {
        self.rooms.get(&room).into_iter().flat_map(|r| r.members.iter().copied())
    }

    pub fn room_of(&self, peer: PeerId) -> Option<RoomId> {
        self.peers.get(&peer).and_then(|p| p.room).map(|(id, _)| id)
    }

    /// Verified admission identity of `peer`, if the underlying transport authenticated it.
    pub fn peer_identity(&self, peer: PeerId) -> Option<&PeerIdentity> {
        self.peers.get(&peer).and_then(|p| p.identity.as_ref())
    }

    /// Connected peers, in rooms or not.
    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    pub fn engine(&self, room: RoomId) -> Option<&Engine> {
        self.rooms.get(&room).map(|r| &r.engine)
    }

    pub fn engine_mut(&mut self, room: RoomId) -> Option<&mut Engine> {
        self.rooms.get_mut(&room).map(|r| &mut r.engine)
    }

    /// Open a room without a player asking for it. It is subject to the empty timeout too.
    pub fn create_room(&mut self, kind: &str, scene: &str) -> Result<RoomId, RoomReason> {
        if !self.catalogue.contains(scene) {
            return Err(RoomReason::UnknownScene);
        }
        if self.rooms.len() >= self.config.max_rooms {
            return Err(RoomReason::RoomLimit);
        }
        let id = self.next_room;
        self.next_room += 1;
        let mut session = self.config.session.clone();
        scene.clone_into(&mut session.scene);
        session.max_clients = self.config.max_players;
        let max_packet = self.transport.max_packet_len().saturating_sub(ROOM_ENVELOPE_LEN);
        let pipe = Pipe::default();
        {
            let mut state = pipe.lock();
            state.max_packet = max_packet;
            state.max_peer_inbox_bytes = session.limits.max_reassembled.saturating_add(session.limits.max_queued_outbound);
            state.max_peer_inbox_items = MAX_PEER_INBOX_ITEMS;
        }
        let info = RoomInfo { id, kind: kind.to_owned(), scene: scene.to_owned(), seed: mix(self.config.seed, id) };
        let spec = RoomSpec { id, kind: info.kind.clone(), scene: info.scene.clone(), seed: info.seed, config: session, pipe };

        let (factory, catalogue) = (&self.factory, &self.catalogue);
        let built = catch_unwind(AssertUnwindSafe(|| {
            let mut engine = factory(&spec)?;
            if engine.resources().get::<ServerSession<I>>().is_none() {
                return Err("the factory did not add `RoomSpec::plugin`".to_owned());
            }
            engine.insert_resource(info.clone());
            catalogue.load(&info.scene, &mut engine)?;
            Ok(engine)
        }));
        let engine = match built {
            Ok(Ok(engine)) => engine,
            Ok(Err(e)) => {
                log::error!("room {id} ({}): {e}", info.kind);
                return Err(RoomReason::Failed);
            }
            Err(_) => {
                log::error!("room {id} ({}): panic while setting it up", info.kind);
                return Err(RoomReason::Failed);
            }
        };
        self.rooms.insert(id, Room { engine, pipe: spec.pipe, info, members: BTreeSet::new(), empty_since: None });
        Ok(id)
    }

    /// Close a room; its players are told and stay connected.
    pub fn close_room(&mut self, room: RoomId) {
        self.remove_room(room, RoomReason::Closed);
    }

    fn remove_room(&mut self, id: RoomId, reason: RoomReason) {
        let Some(room) = self.rooms.remove(&id) else { return };
        for peer in &room.members {
            let Some(p) = self.peers.get_mut(peer) else { continue };
            if let Some((_, epoch)) = p.room.take_if(|(r, _)| *r == id) {
                p.lobby_since = self.now;
                self.send_lobby(*peer, &Message::RoomClosed { epoch, reason });
            }
        }
        if catch_unwind(AssertUnwindSafe(move || drop(room))).is_err() {
            log::error!("room {id}: panic while closing it");
        }
    }

    /// Receive, step every room by `dt` seconds and send.
    pub fn update(&mut self, dt: f64) {
        self.now += Duration::from_secs_f64(dt.max(0.0));
        let elapsed = self.last_tick.replace(self.now).map_or(Duration::ZERO, |prev| self.now.saturating_sub(prev));
        if let Err(e) = self.transport.begin_tick(elapsed) {
            log::warn!("room server transport begin_tick: {e}");
        }
        self.retry_backlogs();
        self.receive();
        let ids: Vec<RoomId> = self.rooms.keys().copied().collect();
        for id in ids {
            self.step_room(id, dt);
        }
        self.expire();
        if let Err(e) = self.transport.flush() {
            log::warn!("room server transport: {e}");
        }
    }

    fn step_room(&mut self, id: RoomId, dt: f64) {
        let Some(room) = self.rooms.get_mut(&id) else { return };
        {
            let mut pipe = room.pipe.lock();
            pipe.blocked = room.members.iter().copied().filter(|m| self.peers.get(m).is_some_and(|p| !p.backlog.is_empty())).collect();
        }
        let engine = &mut room.engine;
        let ran = catch_unwind(AssertUnwindSafe(|| engine.run_frames(1, dt)));
        if ran.is_err() || !room.engine.is_running() {
            log::error!("room {id}: {}", if ran.is_err() { "panicked" } else { "its engine stopped" });
            return self.remove_room(id, RoomReason::Crashed);
        }
        let (outbox, kicks) = {
            let mut pipe = room.pipe.lock();
            (std::mem::take(&mut pipe.outbox), std::mem::take(&mut pipe.kicks))
        };
        for (peer, channel, data) in outbox {
            // only current members: nothing of a room reaches anyone else
            let Some((_, epoch)) = self.peers.get(&peer).and_then(|p| p.room).filter(|(r, _)| *r == id) else { continue };
            self.send(peer, channel, wrap_room(epoch, &data).into());
        }
        for peer in kicks {
            if let Some(p) = self.peers.get_mut(&peer)
                && p.room.take_if(|(r, _)| *r == id).is_some()
            {
                p.lobby_since = self.now;
                if let Some(room) = self.rooms.get_mut(&id) {
                    room.members.remove(&peer);
                    room.pipe.lock().framings.remove(&peer);
                }
            }
        }
    }

    fn expire(&mut self) {
        let now = self.now;
        let empty: Vec<RoomId> = self
            .rooms
            .iter_mut()
            .filter_map(|(&id, r)| {
                if !r.members.is_empty() {
                    r.empty_since = None;
                    return None;
                }
                (now.saturating_sub(*r.empty_since.get_or_insert(now)) >= self.config.empty_timeout).then_some(id)
            })
            .collect();
        for id in empty {
            self.remove_room(id, RoomReason::Closed);
        }
        let idle: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(_, p)| p.room.is_none() && now.saturating_sub(p.lobby_since) > self.config.lobby_timeout)
            .map(|(&id, _)| id)
            .collect();
        for peer in idle {
            self.disconnect(peer);
        }
    }

    fn receive(&mut self) {
        loop {
            match self.transport.poll() {
                Ok(Some(TransportEvent::Connected(peer))) => {
                    let identity = self.transport.peer_identity(peer);
                    if self.config.require_admission && identity.is_none() {
                        self.send_lobby(peer, &Message::RoomRefused { reason: RoomReason::Unauthorized });
                        let _ = self.transport.disconnect(peer);
                        continue;
                    }
                    if self.peers.len() >= self.config.max_peers {
                        self.send_lobby(peer, &Message::RoomRefused { reason: RoomReason::Full });
                        let _ = self.transport.disconnect(peer);
                        continue;
                    }
                    let tokens = f64::from(self.config.session.limits.max_messages_per_second);
                    let new = Peer {
                        room: None,
                        identity,
                        backlog: VecDeque::new(),
                        backlog_bytes: 0,
                        lobby_since: self.now,
                        tokens,
                        refilled: self.now,
                        strikes: 0,
                        strikes_since: self.now,
                        creates: VecDeque::new(),
                    };
                    self.peers.insert(peer, new);
                }
                Ok(Some(TransportEvent::Packet(peer, channel, data))) => self.packet(peer, channel, &data),
                Ok(Some(TransportEvent::Disconnected(peer))) => {
                    self.leave(peer);
                    self.peers.remove(&peer);
                }
                Ok(None) => break,
                Err(e) => {
                    log::warn!("room server transport: {e}");
                    break;
                }
            }
        }
    }

    fn packet(&mut self, peer: PeerId, channel: Channel, data: &[u8]) {
        let limits = &self.config.session.limits;
        let framing = self.transport.framing(peer);
        let Some(p) = self.peers.get_mut(&peer) else { return };
        if let Some((epoch, inner)) = unwrap_room(data)
            && let Some((room, current)) = p.room
            && epoch == current
        {
            if inner.len() > framing.without_overhead(ROOM_ENVELOPE_LEN).max_inbound(channel, limits) {
                return self.strike(peer);
            }
            let accepted = match self.rooms.get(&room) {
                // the room's session checks and rate-limits it
                Some(room) => room.pipe.lock().push_packet(peer, channel, inner.into()),
                None => return,
            };
            if !accepted && channel.reliable() {
                self.disconnect(peer);
            }
            return;
        }
        let rate = f64::from(limits.max_messages_per_second);
        p.tokens = (p.tokens + self.now.saturating_sub(p.refilled).as_secs_f64() * rate).min(rate);
        p.refilled = self.now;
        if p.tokens < 1.0 {
            return self.strike(peer);
        }
        p.tokens -= 1.0;
        // a late packet of a room that was left
        if data.starts_with(&ROOM_MAGIC) {
            return;
        }
        if data.len() > framing.max_inbound(Channel::Control, limits).min(limits.max_datagram) {
            return self.strike(peer);
        }
        match decode(data, limits) {
            Ok((_, Message::RoomJoin { game, target })) => self.join(peer, &game, target),
            Ok((_, Message::RoomLeave { epoch })) => {
                if p.room.is_some_and(|(_, current)| current == epoch) {
                    self.leave(peer);
                    self.send_lobby(peer, &Message::RoomClosed { epoch, reason: RoomReason::Left });
                }
            }
            Ok((_, Message::Disconnect { .. })) => self.disconnect(peer),
            _ => self.strike(peer),
        }
    }

    fn join(&mut self, peer: PeerId, game: &str, target: JoinTarget) {
        let room = match self.choose(peer, game, target) {
            Ok(id) => id,
            Err(reason) => return self.send_lobby(peer, &Message::RoomRefused { reason }),
        };
        self.leave(peer);
        self.next_epoch = self.next_epoch.wrapping_add(1);
        let epoch = self.next_epoch;
        let framing = self.transport.framing(peer).without_overhead(ROOM_ENVELOPE_LEN);
        let (Some(p), Some(r)) = (self.peers.get_mut(&peer), self.rooms.get_mut(&room)) else { return };
        p.room = Some((room, epoch));
        r.members.insert(peer);
        {
            let mut pipe = r.pipe.lock();
            pipe.framings.insert(peer, framing);
            if let Some(identity) = p.identity {
                pipe.identities.insert(peer, identity);
            }
            pipe.inbox.push_back(TransportEvent::Connected(peer));
        }
        let message = Message::RoomJoined { epoch, room, kind: r.info.kind.clone(), scene: r.info.scene.clone() };
        self.send_lobby(peer, &message);
    }

    /// The room a join request leads to, creating it if asked for.
    fn choose(&mut self, peer: PeerId, game: &str, target: JoinTarget) -> Result<RoomId, RoomReason> {
        if game != self.config.session.game {
            return Err(RoomReason::Game);
        }
        let authorized_room = self.peers.get(&peer).and_then(|p| p.identity).and_then(|id| id.authorized_room);
        let current = self.room_of(peer);
        let max = self.config.max_players;
        if let Some(allowed) = authorized_room {
            let matches_allowed = |id: RoomId, kind: Option<&str>| {
                self.rooms
                    .get(&id)
                    .is_some_and(|r| kind.is_none_or(|k| r.info.kind == k) && r.members.len() < max && Some(r.info.id) != current)
            };
            return match target {
                JoinTarget::Id(id) if id == allowed => {
                    let room = self.rooms.get(&id).ok_or(RoomReason::UnknownRoom)?;
                    match () {
                        () if current == Some(id) => Err(RoomReason::AlreadyThere),
                        () if room.members.len() >= max => Err(RoomReason::Full),
                        () => Ok(id),
                    }
                }
                JoinTarget::Any { kind } | JoinTarget::AnyOrCreate { kind, .. } if matches_allowed(allowed, Some(&kind)) => Ok(allowed),
                _ => Err(RoomReason::Unauthorized),
            };
        }
        let any = |kind: &str| {
            self.rooms.values().find(|r| r.info.kind == kind && r.members.len() < max && Some(r.info.id) != current).map(|r| r.info.id)
        };
        let (kind, scene) = match target {
            JoinTarget::Id(id) => {
                let room = self.rooms.get(&id).ok_or(RoomReason::UnknownRoom)?;
                return match () {
                    () if current == Some(id) => Err(RoomReason::AlreadyThere),
                    () if room.members.len() >= max => Err(RoomReason::Full),
                    () => Ok(id),
                };
            }
            JoinTarget::Any { kind } => return any(&kind).ok_or(RoomReason::NoRoom),
            JoinTarget::AnyOrCreate { kind, scene } => match any(&kind) {
                Some(id) => return Ok(id),
                None => (kind, scene),
            },
            JoinTarget::Create { kind, scene } => (kind, scene),
        };
        if !self.catalogue.contains(&scene) {
            return Err(RoomReason::UnknownScene);
        }
        let (now, window) = (self.now, self.config.create_window);
        let p = self.peers.get_mut(&peer).ok_or(RoomReason::Failed)?;
        while p.creates.front().is_some_and(|&at| now.saturating_sub(at) >= window) {
            p.creates.pop_front();
        }
        while self.creates.front().is_some_and(|&at| now.saturating_sub(at) >= window) {
            self.creates.pop_front();
        }
        if p.creates.len() >= self.config.max_creates || self.creates.len() >= self.config.max_total_creates {
            return Err(RoomReason::RateLimit);
        }
        p.creates.push_back(now);
        self.creates.push_back(now);
        self.create_room(&kind, &scene)
    }

    /// Take `peer` out of its room.
    fn leave(&mut self, peer: PeerId) {
        let Some(p) = self.peers.get_mut(&peer) else { return };
        let Some((id, _)) = p.room.take() else { return };
        p.lobby_since = self.now;
        if let Some(room) = self.rooms.get_mut(&id) {
            room.members.remove(&peer);
            let mut pipe = room.pipe.lock();
            pipe.framings.remove(&peer);
            pipe.inbox.push_back(TransportEvent::Disconnected(peer));
        }
    }

    fn strike(&mut self, peer: PeerId) {
        let now = self.now;
        let Some(p) = self.peers.get_mut(&peer) else { return };
        if now.saturating_sub(p.strikes_since) > STRIKE_WINDOW {
            (p.strikes, p.strikes_since) = (0, now);
        }
        p.strikes += 1;
        if p.strikes > MAX_STRIKES {
            self.disconnect(peer);
        }
    }

    fn disconnect(&mut self, peer: PeerId) {
        self.leave(peer);
        self.peers.remove(&peer);
        let _ = self.transport.disconnect(peer);
    }

    fn send_lobby(&mut self, peer: PeerId, message: &Message) {
        self.send(peer, Channel::Control, encode(&Header::default(), message).into());
    }

    fn max_backlog_bytes(&self) -> usize {
        let limits = &self.config.session.limits;
        limits.max_reassembled.saturating_add(limits.max_queued_outbound).saturating_add(ROOM_ENVELOPE_LEN)
    }

    fn enqueue_backlog(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) {
        let max_bytes = self.max_backlog_bytes();
        let overflow = match self.peers.get_mut(&peer) {
            Some(p) => {
                let len = data.len();
                match p.backlog_bytes.checked_add(len) {
                    Some(next) if p.backlog.len() < MAX_BACKLOG && next <= max_bytes => {
                        p.backlog_bytes = next;
                        p.backlog.push_back((channel, data));
                        false
                    }
                    _ => true,
                }
            }
            None => false,
        };
        if overflow {
            self.disconnect(peer);
        }
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) {
        if self.peers.get(&peer).is_some_and(|p| !p.backlog.is_empty()) {
            if channel.reliable() {
                self.enqueue_backlog(peer, channel, data);
            }
            return;
        }
        match self.transport.send(peer, channel, data.clone()) {
            Err(TransportError::WouldBlock) if channel.reliable() => {
                self.enqueue_backlog(peer, channel, data);
            }
            Err(e) => {
                log::debug!("send to {peer:?}: {e}");
                if channel.reliable() {
                    self.disconnect(peer);
                }
            }
            Ok(()) => {}
        }
    }

    fn retry_backlogs(&mut self) {
        let mut failed = Vec::new();
        for (&peer, p) in &mut self.peers {
            while let Some((channel, data)) = p.backlog.front() {
                match self.transport.send(peer, *channel, data.clone()) {
                    Ok(()) => {
                        let len = data.len();
                        p.backlog_bytes = p.backlog_bytes.saturating_sub(len);
                        p.backlog.pop_front();
                    }
                    Err(TransportError::WouldBlock) => break,
                    Err(e) => {
                        log::warn!("backlog send to {peer:?}: {e}");
                        failed.push(peer);
                        break;
                    }
                }
            }
        }
        for peer in failed {
            self.disconnect(peer);
        }
    }
}

/// splitmix64 of the server seed and the room id.
fn mix(seed: u64, id: u64) -> u64 {
    let mut z = seed.wrapping_add(id.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl<I: NetInput> PeerAuthenticator for RoomServer<I> {
    fn identity(&self, peer: PeerId) -> Option<&PeerIdentity> {
        self.peer_identity(peer)
    }
}
