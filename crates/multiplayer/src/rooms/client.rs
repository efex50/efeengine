//! The client's side of rooms: asks for them, and gives the [`ClientSession`] a virtual transport
//! that carries only the packets of the room the client is in.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use efe_net_protocol::{
    Header, JoinTarget, Limits, Message, ROOM_ENVELOPE_LEN, ROOM_MAGIC, RoomReason, decode, encode, unwrap_room, wrap_room,
};
use efeengine_core::engine::Engine;
use efeengine_core::engine::plugin::PluginError;
use efeengine_core::engine::schedule::{Ctx, Stage};
use efeengine_core::hecs::Entity;

use super::{RoomInfo, SceneCatalogue};
use crate::client::{ClientSession, ClientStatus};
use crate::input::NetInput;
use crate::plugin::{Config, MultiplayerPlugin, NET_RECEIVE};
use crate::transport::{Channel, Framing, PeerId, Transport, TransportError, TransportEvent};

/// Maximum queued lobby messages waiting on `WouldBlock` before dropping duplicates/new requests.
const MAX_LOBBY_UNSENT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomEvent {
    /// The client is in the room; the session handshake follows.
    Joined(RoomInfo),
    /// A join request failed; a client that was in a room is still there, except for
    /// `UnknownScene`.
    Refused(RoomReason),
    /// The client is no longer in the room. `Left` also covers a session that ended on its
    /// own: [`ClientSession::status`] says why.
    Closed { room: u64, reason: RoomReason },
    /// The connection to the server is gone.
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomError {
    /// A join request is still unanswered.
    Busy,
}

impl std::fmt::Display for RoomError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a join request is pending")
    }
}

impl std::error::Error for RoomError {}

/// The real transport and what is shared with the session's virtual one.
struct Shared {
    transport: Box<dyn Transport>,
    server: Option<PeerId>,
    epoch: Option<u32>,
    inbox: VecDeque<TransportEvent>,
    /// The session disconnected by itself.
    ended: bool,
    /// Lobby messages the transport would not take yet, and when each is given up.
    unsent: VecDeque<(Message, Duration)>,
    now: Duration,
    retry_for: Duration,
}

impl Shared {
    fn send_lobby(&mut self, message: &Message) {
        if self.server.is_some() {
            if let Message::RoomLeave { epoch } = message
                && self.unsent.iter().any(|(m, _)| matches!(m, Message::RoomLeave { epoch: e } if e == epoch))
            {
                return;
            }
            if self.unsent.len() >= MAX_LOBBY_UNSENT {
                log::warn!("room client: lobby send queue is full");
                return;
            }
            self.unsent.push_back((message.clone(), self.now + self.retry_for));
            self.send_unsent();
        }
    }

    /// In order; what is refused with `WouldBlock` is tried again on the next call.
    fn send_unsent(&mut self) {
        let Some(server) = self.server else { return };
        while let Some((message, until)) = self.unsent.front() {
            if self.now > *until {
                log::warn!("room client: a lobby message could not be sent in time");
            } else {
                let data = encode(&Header::default(), message).into();
                match self.transport.send(server, Channel::Control, data) {
                    Err(TransportError::WouldBlock) => return,
                    Err(e) => log::warn!("room client transport: {e}"),
                    Ok(()) => {}
                }
            }
            self.unsent.pop_front();
            if let Err(e) = self.transport.flush() {
                log::warn!("room client transport: {e}");
            }
        }
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct RoomTransport(Arc<Mutex<Shared>>);

impl Transport for RoomTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        Ok(lock(&self.0).inbox.pop_front())
    }

    fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
        let mut s = lock(&self.0);
        let epoch = s.epoch.ok_or(TransportError::NotConnected)?;
        s.transport.send(peer, channel, wrap_room(epoch, &data).into())
    }

    /// Leaves the room, not the server.
    fn disconnect(&mut self, _: PeerId) -> Result<(), TransportError> {
        let mut s = lock(&self.0);
        if let Some(epoch) = s.epoch.take() {
            s.send_lobby(&Message::RoomLeave { epoch });
            s.ended = true;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        lock(&self.0).transport.flush()
    }

    fn max_packet_len(&self) -> usize {
        lock(&self.0).transport.max_packet_len().saturating_sub(ROOM_ENVELOPE_LEN)
    }

    fn framing(&self, peer: PeerId) -> Framing {
        let s = lock(&self.0);
        s.transport.framing(s.server.unwrap_or(peer)).without_overhead(ROOM_ENVELOPE_LEN)
    }
}

/// Client resource: the rooms of one server connection. Poll [`take_events`](Self::take_events)
/// after each frame or from a system.
pub struct RoomClient {
    shared: Arc<Mutex<Shared>>,
    catalogue: SceneCatalogue,
    game: String,
    limits: Limits,
    room: Option<RoomInfo>,
    /// Membership epoch of `room`.
    epoch: u32,
    /// The unanswered request and when it was made; sent once the server is connected.
    pending: Option<(JoinTarget, Duration)>,
    events: Vec<RoomEvent>,
    /// Entities the scene loader of the current room spawned.
    scenery: Vec<Entity>,
    now: Duration,
    last_tick: Option<Duration>,
}

impl RoomClient {
    /// Add a client [`MultiplayerPlugin`] that talks to a room server, and this resource. The
    /// usual registration calls follow. `config.scene` is replaced by each room's scene.
    pub fn install<I: NetInput>(
        engine: &mut Engine,
        transport: impl Transport + 'static,
        config: Config,
        catalogue: SceneCatalogue,
    ) -> Result<(), PluginError> {
        let shared = Arc::new(Mutex::new(Shared {
            transport: Box::new(transport),
            server: None,
            epoch: None,
            inbox: VecDeque::new(),
            ended: false,
            unsent: VecDeque::new(),
            now: Duration::ZERO,
            retry_for: config.limits.handshake_timeout,
        }));
        let rooms = Self {
            shared: shared.clone(),
            catalogue,
            game: config.game.clone(),
            limits: config.limits.clone(),
            room: None,
            epoch: 0,
            pending: None,
            events: Vec::new(),
            scenery: Vec::new(),
            now: Duration::ZERO,
            last_tick: None,
        };
        engine.add_plugin(MultiplayerPlugin::<I>::client(RoomTransport(shared), config))?;
        engine.insert_resource(rooms);
        engine
            .add_system(Stage::PreUpdate, |cx: &mut Ctx<'_>| {
                cx.commands.engine_task(|e| {
                    let Some(mut rooms) = e.resources_mut().remove::<RoomClient>() else { return };
                    if let Some(mut session) = e.resources_mut().remove::<ClientSession<I>>() {
                        rooms.update(&mut session, e);
                        e.insert_resource(session);
                    }
                    e.insert_resource(rooms);
                });
            })
            .order(NET_RECEIVE - 1)
            .name("net_rooms");
        Ok(())
    }

    /// The room the client is in.
    pub fn room(&self) -> Option<&RoomInfo> {
        self.room.as_ref()
    }

    pub fn take_events(&mut self) -> Vec<RoomEvent> {
        std::mem::take(&mut self.events)
    }

    /// Ask for a room, from another one or from none; the answer is a [`RoomEvent`].
    pub fn join(&mut self, target: JoinTarget) -> Result<(), RoomError> {
        if self.pending.is_some() {
            return Err(RoomError::Busy);
        }
        lock(&self.shared).send_lobby(&Message::RoomJoin { game: self.game.clone(), target: target.clone() });
        self.pending = Some((target, self.now));
        Ok(())
    }

    /// Leave the room but stay connected.
    pub fn leave(&mut self) {
        if self.room.is_some() {
            lock(&self.shared).send_lobby(&Message::RoomLeave { epoch: self.epoch });
        }
    }

    fn update<I: NetInput>(&mut self, session: &mut ClientSession<I>, engine: &mut Engine) {
        self.now = Duration::from_secs_f64(engine.time().elapsed());
        let elapsed = self.last_tick.replace(self.now).map_or(Duration::ZERO, |prev| self.now.saturating_sub(prev));
        let shared = self.shared.clone();
        {
            let mut s = lock(&shared);
            s.now = self.now;
            if let Err(e) = s.transport.begin_tick(elapsed) {
                log::warn!("room client transport begin_tick: {e}");
            }
            s.send_unsent();
        }
        if std::mem::take(&mut lock(&shared).ended)
            && let Some(room) = self.room.take()
        {
            self.events.push(RoomEvent::Closed { room: room.id, reason: RoomReason::Left });
        }
        loop {
            let event = lock(&shared).transport.poll();
            match event {
                Ok(Some(TransportEvent::Connected(server))) => {
                    let mut s = lock(&shared);
                    s.server = Some(server);
                    if let Some((target, since)) = &mut self.pending {
                        *since = self.now;
                        s.send_lobby(&Message::RoomJoin { game: self.game.clone(), target: target.clone() });
                    }
                }
                Ok(Some(TransportEvent::Packet(_, channel, data))) => self.packet(session, engine, channel, &data),
                Ok(Some(TransportEvent::Disconnected(_))) => {
                    let mut s = lock(&shared);
                    s.server = None;
                    s.unsent.clear();
                    if s.epoch.take().is_some() {
                        s.inbox.clear();
                    }
                    drop(s);
                    self.clear(session, engine, ClientStatus::Disconnected(efe_net_protocol::Reason::Quit));
                    self.pending = None;
                    self.events.push(RoomEvent::Lost);
                }
                Ok(None) => break,
                Err(e) => {
                    log::warn!("room client transport: {e}");
                    break;
                }
            }
        }
        if self.pending.as_ref().is_some_and(|(_, since)| self.now.saturating_sub(*since) > self.limits.handshake_timeout) {
            self.pending = None;
            // a request that never left must not be answered later
            lock(&shared).unsent.retain(|(m, _)| !matches!(m, Message::RoomJoin { .. }));
            self.events.push(RoomEvent::Refused(RoomReason::Timeout));
        }
        if lock(&shared).epoch.is_none() {
            session.hold();
            if let Err(e) = lock(&shared).transport.flush() {
                log::warn!("room client transport: {e}");
            }
        }
    }

    fn packet<I: NetInput>(&mut self, session: &mut ClientSession<I>, engine: &mut Engine, channel: Channel, data: &[u8]) {
        {
            let mut s = lock(&self.shared);
            if data.starts_with(&ROOM_MAGIC) {
                let Some(server) = s.server else { return };
                if let Some((epoch, inner)) = unwrap_room(data)
                    && s.epoch == Some(epoch)
                {
                    s.inbox.push_back(TransportEvent::Packet(server, channel, inner.into()));
                }
                return;
            }
        }
        match decode(data, &self.limits) {
            Ok((_, Message::RoomJoined { epoch, room, kind, scene })) => {
                self.pending = None;
                self.enter(session, engine, epoch, RoomInfo { id: room, kind, scene, seed: 0 });
            }
            Ok((_, Message::RoomRefused { reason })) => {
                self.pending = None;
                self.events.push(RoomEvent::Refused(reason));
            }
            Ok((_, Message::RoomClosed { epoch, reason })) if epoch == self.epoch => {
                if let Some(room) = self.room.take() {
                    let mut s = lock(&self.shared);
                    s.epoch = None;
                    s.inbox.clear();
                    drop(s);
                    self.clear(session, engine, ClientStatus::Disconnected(efe_net_protocol::Reason::Quit));
                    self.events.push(RoomEvent::Closed { room: room.id, reason });
                }
            }
            Ok(_) => {}
            Err(e) => log::warn!("bad room message from the server: {e}"),
        }
    }

    /// Drop everything of the previous room and start the session of the new one.
    fn enter<I: NetInput>(&mut self, session: &mut ClientSession<I>, engine: &mut Engine, epoch: u32, room: RoomInfo) {
        {
            let mut s = lock(&self.shared);
            s.epoch = None;
            s.inbox.clear();
        }
        self.clear(session, engine, ClientStatus::Connecting);
        session.config.scene.clone_from(&room.scene);
        let before: HashSet<Entity> = engine.world().iter().map(|e| e.entity()).collect();
        let loaded = self.catalogue.load(&room.scene, engine);
        self.scenery = engine.world().iter().map(|e| e.entity()).filter(|e| !before.contains(e)).collect();
        let mut s = lock(&self.shared);
        if let Err(e) = loaded {
            log::warn!("room {}: {e}", room.id);
            s.send_lobby(&Message::RoomLeave { epoch });
            drop(s);
            self.room = None;
            self.clear(session, engine, ClientStatus::Rejected(efe_net_protocol::Reason::Scene));
            self.events.push(RoomEvent::Refused(RoomReason::UnknownScene));
            return;
        }
        s.epoch = Some(epoch);
        if let Some(server) = s.server {
            s.inbox.push_back(TransportEvent::Connected(server));
        }
        drop(s);
        self.epoch = epoch;
        self.room = Some(room.clone());
        self.events.push(RoomEvent::Joined(room));
    }

    fn clear<I: NetInput>(&mut self, session: &mut ClientSession<I>, engine: &mut Engine, status: ClientStatus) {
        self.room = None;
        let world = engine.world_mut();
        for e in self.scenery.drain(..) {
            let _ = world.despawn(e);
        }
        session.reset(world, status);
    }
}
