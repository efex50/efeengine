//! The predicting side: handshake, snapshots, inputs, reconciliation and interpolation.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use efe_net_protocol::{Header, Message, PROTOCOL_VERSION, Reason, Snapshot, WireError, seq_diff, seq_newer};
use efeengine_core::bytemuck;
use efeengine_core::engine::Engine;
use efeengine_core::engine::EngineState;
use efeengine_core::engine::components::Transform;
use efeengine_core::engine::resources::Resources;
use efeengine_core::engine::types::ScriptType;
use efeengine_core::hecs::{Component, Entity, World};

use crate::history::{History, State, read_state, restore_resources, save_resources};
use crate::input::{NetInput, from_bytes, to_bytes};
use crate::interpolation::Interpolation;
use crate::link::{Link, LinkError, Refused};
use crate::plugin::Config;
use crate::replication::Replication;
use crate::replication::mirror::Mirror;
use crate::server::tick_rate;
use crate::sim::{SimFn, SimStep};
use crate::smoothing::Corrections;
use crate::transport::{Channel, PeerId, Transport, TransportError, TransportEvent};

/// The game writes its current input here; each fixed step samples it and then calls
/// [`NetInput::clear_edges`].
#[derive(Debug, Clone, Default)]
pub struct LocalInput<I>(pub I);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientStatus {
    Connecting,
    Playing,
    /// The server refused the handshake, or the client refused the server.
    Rejected(Reason),
    Disconnected(Reason),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientStats {
    pub snapshots: u64,
    pub full_snapshots: u64,
    /// Predictions the server disagreed with.
    pub corrections: u64,
    pub replayed_ticks: u64,
    /// Fixed steps added or skipped to stay just ahead of the server.
    pub tick_adjustments: u64,
    /// Times the history was thrown away because the clock was far off.
    pub resyncs: u64,
    pub bad_packets: u64,
}

/// Snapshots looked at before the clock is adjusted.
const MARGIN_SAMPLES: usize = 20;
const TARGET_MARGIN: i32 = 2;
/// Snapshots in a row without a newer input that still count as jitter. More is a stall.
const MAX_QUIET: usize = 4;
/// Input send times kept for [`ClientSession::round_trip`]: 10 s of ticks at 60 Hz.
const MAX_SENT: usize = 600;

/// Client resource of [`MultiplayerPlugin`](crate::MultiplayerPlugin).
pub struct ClientSession<I> {
    pub(crate) transport: Mutex<Box<dyn Transport>>,
    pub(crate) config: Config,
    link: Option<Link>,
    last_tick: Option<Duration>,
    status: ClientStatus,
    started: Option<Duration>,
    pub(crate) mirror: Mirror,
    corrections: Corrections,
    history: History<I>,
    interpolation: Interpolation,
    tick: u32,
    applied: Option<u32>,
    /// Bit `i`: snapshot `applied - 1 - i` was applied too.
    applied_before: u32,
    avatar: u64,
    rtt_ticks: u32,
    margins: VecDeque<i16>,
    /// The newest input the server has reported, and the margins of the snapshots since then
    /// that reported none newer.
    newest_input: u32,
    quiet: Vec<i16>,
    /// After the clock moved: margins count again once the server has an input of this tick.
    measure_from: Option<u32>,
    /// Looks in a row at which every margin was one tick over the target.
    spare: u32,
    /// Fixed steps still to add (positive) or skip (negative).
    adjust: i32,
    /// Tick and time of each input packet the server has not reported yet.
    sent: VecDeque<(u32, Duration)>,
    /// The newest input any snapshot has reported.
    echoed: u32,
    round_trip: Option<Duration>,
    /// The frame and first tick of the last [`Self::catch_up`].
    caught_up: Option<(u64, u32)>,
    pub(crate) simulate: Option<SimFn<I>>,
    stats: ClientStats,
}

fn transport(t: &mut Mutex<Box<dyn Transport>>) -> &mut dyn Transport {
    t.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut()
}

impl<I: NetInput> ClientSession<I> {
    pub(crate) fn new(transport: Box<dyn Transport>, config: Config) -> Self {
        Self {
            transport: Mutex::new(transport),
            config,
            link: None,
            last_tick: None,
            status: ClientStatus::Connecting,
            started: None,
            mirror: Mirror::default(),
            corrections: Corrections::default(),
            history: History::new(),
            interpolation: Interpolation::default(),
            tick: 0,
            applied: None,
            applied_before: 0,
            avatar: 0,
            rtt_ticks: 0,
            margins: VecDeque::new(),
            newest_input: 0,
            quiet: Vec::new(),
            measure_from: None,
            spare: 0,
            adjust: 0,
            sent: VecDeque::new(),
            echoed: 0,
            round_trip: None,
            caught_up: None,
            simulate: None,
            stats: ClientStats::default(),
        }
    }

    pub fn status(&self) -> ClientStatus {
        self.status
    }

    /// The tick the client is simulating (ahead of the server).
    pub fn tick(&self) -> u32 {
        self.tick
    }

    /// The server tick of the newest applied snapshot.
    pub fn server_tick(&self) -> Option<u32> {
        self.applied
    }

    /// How far in the past remote entities are shown now, in ticks, not counting what the
    /// link takes at its best ([`Config::interpolation_delay`](crate::Config)).
    pub fn interpolation_delay(&self) -> f32 {
        self.interpolation.delay()
    }

    /// The smoothed time from sending an input to reading the first snapshot that reports it;
    /// `None` until one has come back.
    ///
    /// Both sides read the network once a frame, so this is the link's round trip plus up to a
    /// server frame and up to a client frame of waiting (about one tick together on average at
    /// 60 Hz; more on a slow frame rate or a server that runs less than one step a frame). It
    /// does not include the input margin or the interpolation delay. One sample is taken per
    /// client frame and each moves the value an eighth of the way, so a lone late packet barely
    /// shows. While nothing comes back the last value stays.
    pub fn round_trip(&self) -> Option<Duration> {
        self.round_trip
    }

    /// The local entity this client controls.
    pub fn avatar(&self) -> Option<Entity> {
        self.mirror.entity(self.avatar)
    }

    /// The local entity of a network id.
    pub fn entity(&self, id: u64) -> Option<Entity> {
        self.mirror.entity(id)
    }

    pub fn stats(&self) -> ClientStats {
        self.stats
    }

    /// Start over on a new connection, after the last one failed or ended. What the server had
    /// sent is despawned from `world`.
    pub fn reconnect(&mut self, world: &mut World, new: Box<dyn Transport>) {
        self.transport = Mutex::new(new);
        self.last_tick = None;
        self.reset(world, ClientStatus::Connecting);
        self.stats = ClientStats::default();
    }

    /// Leave the game.
    pub fn disconnect(&mut self) {
        if let Some(mut link) = self.link.take() {
            let header = Header { tick: self.tick, ..Header::default() };
            let t = transport(&mut self.transport);
            let framing = t.framing(link.peer);
            let sent =
                link.send(framing, Channel::Control, header, &Message::Disconnect { reason: Reason::Quit }, &self.config.limits).is_ok()
                    && link.flush_final(t, &self.config.limits);
            let _ = t.disconnect(link.peer);
            if sent {
                let _ = t.flush();
            }
        }
        self.status = ClientStatus::Disconnected(Reason::Quit);
    }

    /// Forget the server's world and the connection's state, as before a handshake. The mirrored
    /// entities are despawned.
    pub(crate) fn reset(&mut self, world: &mut World, status: ClientStatus) {
        self.mirror.despawn_all(world);
        self.link = None;
        self.status = status;
        self.started = None;
        self.mirror = Mirror::default();
        self.history = History::new();
        self.interpolation = Interpolation::default();
        self.corrections = Corrections::default();
        (self.tick, self.applied, self.avatar) = (0, None, 0);
        self.applied_before = 0;
        (self.rtt_ticks, self.adjust, self.spare, self.newest_input) = (0, 0, 0, 0);
        self.measure_from = None;
        self.quiet.clear();
        self.margins.clear();
        self.sent.clear();
        (self.echoed, self.round_trip) = (0, None);
        self.caught_up = None;
    }

    /// Do not let the handshake timeout run while there is nothing to shake hands with.
    pub(crate) fn hold(&mut self) {
        if self.link.is_none() {
            self.started = None;
        }
    }

    fn fail_link(&mut self, err: &LinkError) {
        let reason = match err {
            LinkError::Framing(_) | LinkError::Transport(TransportError::TooLarge) => {
                log::error!("client link failed: {err}");
                Reason::Protocol
            }
            // The transport reports `Disconnected` after what it has already received, and that may
            // hold the server's reason (`Reject` when it is full). The timeouts end it otherwise.
            LinkError::Transport(TransportError::NotConnected) => return,
            _ => {
                log::warn!("client link failed: {err}");
                Reason::Timeout
            }
        };
        self.end(ClientStatus::Disconnected(reason));
    }

    fn flush_link(&mut self, now: Duration, always_flush_transport: bool) {
        let failed = if let Some(link) = &mut self.link {
            let t = transport(&mut self.transport);
            let res = link.flush(t, now, &self.config.limits, self.config.idle_timeout);
            let sent_any = matches!(res, Ok(true));
            if (always_flush_transport || sent_any)
                && let Err(e) = t.flush()
            {
                log::warn!("client transport: {e}");
            }
            res.err()
        } else {
            None
        };
        if let Some(err) = failed {
            self.fail_link(&err);
        }
    }

    fn send(&mut self, channel: Channel, header: Header, message: &Message, now: Duration) {
        let failed = if let Some(link) = &mut self.link {
            let t = transport(&mut self.transport);
            let framing = t.framing(link.peer);
            link.send(framing, channel, header, message, &self.config.limits).err()
        } else {
            return;
        };
        if let Some(err) = failed {
            return self.fail_link(&err);
        }
        self.flush_link(now, true);
    }

    fn send_inputs(&mut self, header: Header, inputs: Vec<Vec<u8>>, now: Duration) {
        let failed = if let Some(link) = &mut self.link {
            let t = transport(&mut self.transport);
            let framing = t.framing(link.peer);
            link.send_input(framing, header, inputs, &self.config.limits).err()
        } else {
            return;
        };
        if let Some(err) = failed {
            return self.fail_link(&err);
        }
        self.flush_link(now, true);
    }

    fn end(&mut self, status: ClientStatus) {
        if let Some(link) = self.link.take() {
            let _ = transport(&mut self.transport).disconnect(link.peer);
        }
        self.status = status;
    }

    fn connected(&mut self, engine: &Engine, server: PeerId, now: Duration) {
        self.link = Some(Link::new(server, now, false, &self.config.limits));
        self.started = Some(now);
        let schema_hash = engine.resources().get::<Replication>().map_or(0, |r| r.schema_hash());
        let hello = Message::Hello { schema_hash, game: self.config.game.clone() };
        self.send(Channel::Control, Header::default(), &hello, now);
    }

    pub(crate) fn receive(&mut self, engine: &mut Engine) {
        let now = Duration::from_secs_f64(engine.time().elapsed());
        let elapsed = self.last_tick.replace(now).map_or(Duration::ZERO, |prev| now.saturating_sub(prev));
        if let Err(e) = transport(&mut self.transport).begin_tick(elapsed) {
            log::warn!("client transport begin_tick: {e}");
        }
        let waiting_since = *self.started.get_or_insert(now);
        let echoed = self.echoed;
        let mut just_connected = false;
        while !matches!(self.status, ClientStatus::Rejected(_) | ClientStatus::Disconnected(_)) {
            let event = match transport(&mut self.transport).poll() {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(e) => {
                    log::warn!("client transport: {e}");
                    break;
                }
            };
            match event {
                TransportEvent::Connected(server) => {
                    self.connected(engine, server, now);
                    just_connected = true;
                }
                TransportEvent::Packet(_, channel, data) => self.packet(engine, channel, &data, now),
                TransportEvent::Disconnected(_) => self.end(ClientStatus::Disconnected(Reason::Quit)),
            }
        }
        if !matches!(self.status, ClientStatus::Rejected(_) | ClientStatus::Disconnected(_)) {
            // Skip an empty transport flush during Playing so the tick's single flush happens in
            // `simulate()` alongside the input packet (avoiding an extra standalone ACK on renet).
            self.flush_link(now, self.status != ClientStatus::Playing && !just_connected);
        }
        if self.status == ClientStatus::Playing && self.applied.is_some_and(|a| !seq_newer(self.tick, a)) {
            self.catch_up(engine.time().frame(), engine.time().fixed_delta_f64());
        }
        // once a frame: of snapshots read together, only the newest report is fresh
        if self.echoed != echoed {
            self.measure(now);
        }
        match (self.status, &self.link) {
            (ClientStatus::Connecting, _) if now.saturating_sub(waiting_since) > self.config.limits.handshake_timeout => {
                self.end(ClientStatus::Disconnected(Reason::Timeout));
            }
            (ClientStatus::Playing, Some(link)) if now.saturating_sub(link.last_heard) > self.config.idle_timeout => {
                self.end(ClientStatus::Disconnected(Reason::Timeout));
            }
            _ => {}
        }
    }

    fn packet(&mut self, engine: &mut Engine, channel: Channel, data: &[u8], now: Duration) {
        let Some(peer) = self.link.as_ref().map(|l| l.peer) else { return };
        let framing = transport(&mut self.transport).framing(peer);
        let Some(link) = &mut self.link else { return };
        let (header, message) = match link.receive(channel, data, now, framing, &self.config.limits) {
            Ok(Some(m)) => m,
            Ok(None) => return,
            Err(Refused::Bad(WireError::UnsupportedVersion(v))) => {
                log::warn!("server uses unsupported protocol version {v} (expected {PROTOCOL_VERSION})");
                self.stats.bad_packets += 1;
                return self.end(ClientStatus::Rejected(Reason::Version));
            }
            Err(e) => {
                if let Refused::Bad(e) = e {
                    log::warn!("bad packet from the server: {e}");
                }
                self.stats.bad_packets += 1;
                return;
            }
        };
        match message {
            Message::Welcome { schema_hash, tick_rate: rate, scene, content, .. } if self.status == ClientStatus::Connecting => {
                let ours = engine.resources().get::<Replication>().map_or(0, |r| r.schema_hash());
                let refused = if schema_hash != ours {
                    Some(Reason::Schema)
                } else if rate != tick_rate(engine) {
                    Some(Reason::TickRate)
                } else if scene != self.config.scene {
                    Some(Reason::Scene)
                } else if content != self.config.content {
                    Some(Reason::Content)
                } else {
                    None
                };
                if let Some(reason) = refused {
                    return self.end(ClientStatus::Rejected(reason));
                }
                if let Some(link) = &mut self.link {
                    link.session = header.session;
                }
                let rtt = now.saturating_sub(self.started.unwrap_or(now)).as_secs_f64();
                self.rtt_ticks = (rtt / engine.time().fixed_delta_f64()).ceil() as u32;
                self.tick = header.tick.wrapping_add(self.rtt_ticks + TARGET_MARGIN as u32);
                self.status = ClientStatus::Playing;
            }
            Message::Snapshot(s) if self.status == ClientStatus::Playing => self.snapshot(engine, header, true, &s),
            Message::Delta(s) if self.status == ClientStatus::Playing => self.snapshot(engine, header, false, &s),
            Message::Reject { reason } => self.end(ClientStatus::Rejected(reason)),
            Message::Disconnect { reason } => self.end(ClientStatus::Disconnected(reason)),
            _ => {}
        }
    }

    fn snapshot(&mut self, engine: &mut Engine, header: Header, full: bool, snapshot: &Snapshot) {
        let stale = self.applied.is_some_and(|a| !seq_newer(header.tick, a));
        let gap = !full && self.applied.is_none_or(|a| seq_newer(header.baseline, a));
        if stale || gap {
            return;
        }
        let EngineState { world, types, resources, time, .. } = &mut engine.state;
        let dt = time.fixed_delta();
        let Some(replication) = resources.remove::<Replication>() else { return };
        let changes = match self.mirror.apply(full, snapshot, &replication) {
            Ok(changes) => changes,
            Err(e) => {
                log::warn!("snapshot refused: {e}");
                resources.insert(replication);
                return self.end(ClientStatus::Disconnected(Reason::Protocol));
            }
        };
        self.avatar = snapshot.avatar;
        let own = self.avatar;
        self.mirror.sync_world(&changes, world, types, &replication, |id, schema| {
            replication.entry(schema).is_some_and(|e| e.mode.interpolated || (id == own && e.mode.predicted))
        });
        if let Some(previous) = self.applied {
            let age = seq_diff(header.tick, previous) as u32;
            let bit = 1u32.checked_shl(age - 1).unwrap_or(0);
            self.applied_before = self.applied_before.checked_shl(age).unwrap_or(0) | bit;
        }
        self.applied = Some(header.tick);
        self.stats.snapshots += 1;
        self.stats.full_snapshots += u64::from(full);
        self.interpolation.push(header.tick, &self.mirror, &replication, self.avatar);
        self.reconcile(header.tick, world, types, resources, &replication, dt);
        resources.insert(replication);
        if snapshot.newest_input != 0 {
            if seq_newer(snapshot.newest_input, self.echoed) {
                self.echoed = snapshot.newest_input;
            }
            self.sync_clock(snapshot.newest_input, snapshot.input_margin);
        }
    }

    /// The server has passed the client's clock, which runs ahead of it as long as both run:
    /// this one did not for a while (a hidden browser tab, a debugger). Jump ahead again as
    /// after the handshake, rather than wait for the margins of inputs that all arrive too
    /// late.
    fn catch_up(&mut self, frame: u64, dt: f64) {
        let Some(applied) = self.applied else { return };
        let rtt = self.round_trip.map_or(self.rtt_ticks, |t| (t.as_secs_f64() / dt).ceil() as u32);
        let next = applied.wrapping_add(rtt + TARGET_MARGIN as u32);
        self.tick = next.wrapping_sub(1);
        self.caught_up = Some((frame, next));
        self.history.clear();
        self.sent.clear();
        self.margins.clear();
        self.quiet.clear();
        (self.adjust, self.spare) = (0, 0);
        // margins of inputs sent before this say nothing about the new clock
        self.measure_from = Some(next);
        self.stats.resyncs += 1;
    }

    /// A round trip sample from the newest reported input.
    fn measure(&mut self, now: Duration) {
        while let Some(&(tick, at)) = self.sent.front() {
            if seq_newer(tick, self.echoed) {
                break;
            }
            self.sent.pop_front();
            if tick == self.echoed {
                let sample = now.saturating_sub(at);
                self.round_trip = Some(self.round_trip.map_or(sample, |old| (old * 7 + sample) / 8));
            }
        }
    }

    /// Compare what was predicted for server tick `at` with what the server has; on a
    /// difference take the server's values and simulate the later ticks again.
    fn reconcile(
        &mut self,
        at: u32,
        world: &mut World,
        types: &efeengine_core::engine::types::TypeRegistry,
        resources: &mut Resources,
        replication: &Replication,
        dt: f32,
    ) {
        let Some(avatar) = self.mirror.entity(self.avatar) else { return };
        let have = self.mirror.entities.get(&self.avatar);
        let server: State =
            replication.entries.iter().filter(|e| e.mode.predicted).map(|e| (e.id, have.and_then(|c| c.get(&e.id)).cloned())).collect();
        if server.is_empty() {
            return;
        }
        let frame = self.history.position(at);
        let agreed = frame.is_some_and(|i| self.history.frames[i].state == server);
        if !agreed {
            // a first state or a resync is no correction of something shown before
            let shown = frame
                .filter(|&i| !self.history.frames[i].state.is_empty())
                .map(|_| read_state(world, types, replication, avatar, |e| self.mirror.id_of(e)));
            let missing = frame.is_none() && self.history.has_gap_before(at);
            if let Some(i) = frame {
                let frame = &self.history.frames[i];
                if !frame.state.is_empty() {
                    self.stats.corrections += 1;
                }
                restore_resources(replication, resources, &frame.resources);
            }
            for (schema, value) in &server {
                match value {
                    Some(wire) => self.mirror.write(world, types, replication, self.avatar, *schema, wire),
                    None => {
                        if let Some(ty) = types.get(*schema) {
                            let _ = ty.remove(world, avatar);
                        }
                    }
                }
            }
            if missing {
                // Authoritative tick fell outside retained history: hard reset without replaying
                // across missing ticks.
                self.history.reset_for_gap();
                self.corrections = Corrections::default();
                self.stats.resyncs += 1;
            } else {
                let mut gapped = false;
                if let Some(i) = frame {
                    self.history.frames[i].state = server;
                    gapped = self.history.truncate_at_gap(i);
                    if gapped {
                        self.stats.resyncs += 1;
                    }
                }
                for f in self.history.frames.iter_mut().filter(|f| seq_newer(f.tick, at)) {
                    if let Some(simulate) = &self.simulate {
                        simulate(&mut SimStep { world, resources, entity: avatar, input: &f.input, dt, tick: f.tick, replay: true });
                        self.stats.replayed_ticks += 1;
                    }
                    f.state = read_state(world, types, replication, avatar, |e| self.mirror.id_of(e));
                    f.resources = save_resources(replication, resources);
                }
                if gapped {
                    self.corrections = Corrections::default();
                } else if let Some(before) = shown {
                    let after = read_state(world, types, replication, avatar, |e| self.mirror.id_of(e));
                    let transform = types.of::<Transform>().map(|t| t.id());
                    self.corrections.add(replication, &before, &after, transform, self.config.smoothing.snap_distance);
                }
            }
        }
        // ticks up to `at` are settled
        self.history.settle_before(at);
    }

    /// The value of a predicted component of the avatar as it should be drawn: the simulated
    /// value plus what is left of earlier corrections ([`Replicate::smoothed`]). For
    /// `Transform` the engine does this to `GlobalTransform` by itself.
    ///
    /// [`Replicate::smoothed`]: crate::Replicate::smoothed
    pub fn presented<T: ScriptType + Component>(&self, engine: &Engine) -> Option<T> {
        let ty = engine.types().of::<T>()?;
        let mut value: T = *engine.world().get::<&T>(self.avatar()?).ok()?;
        let replication = engine.resources().get::<Replication>()?;
        if let Some(entry) = replication.entry(ty.id()) {
            self.corrections.apply(ty.id(), &entry.schema, bytemuck::bytes_of_mut(&mut value));
        }
        Some(value)
    }

    /// After transform propagation: let the corrections decay and draw the avatar with them.
    pub(crate) fn present(&mut self, world: &mut World, types: &efeengine_core::engine::types::TypeRegistry, dt: f32) {
        self.corrections.decay(dt, self.config.smoothing.half_life);
        let (Some(avatar), Some(ty)) = (self.mirror.entity(self.avatar), types.of::<Transform>()) else { return };
        if let Some(offset) = self.corrections.transform(ty.id()) {
            crate::smoothing::offset_global(world, avatar, offset);
        }
    }

    /// Keep the server receiving each input shortly before it needs it.
    ///
    /// The margin is the newest input the server has, counted from its tick. While none arrives
    /// it falls by one a tick, which says how long the link stalled and not how far the clock is
    /// off: after a spike the held inputs arrive at once and the margin is what it was. So a
    /// long run of snapshots without a newer input is left out.
    fn sync_clock(&mut self, newest_input: u32, margin: i16) {
        if self.measure_from.is_some_and(|from| seq_newer(from, newest_input)) {
            return;
        }
        self.measure_from = None;
        if !seq_newer(newest_input, self.newest_input) {
            if self.quiet.len() <= MAX_QUIET {
                self.quiet.push(margin);
            }
            return;
        }
        self.newest_input = newest_input;
        if self.quiet.len() <= MAX_QUIET {
            self.margins.extend(&self.quiet);
        }
        self.quiet.clear();
        self.margins.push_back(margin);
        if self.margins.len() < MARGIN_SAMPLES {
            return;
        }
        // the third smallest: single late or lost packets do not move the clock
        let mut sorted: Vec<i16> = self.margins.drain(..).collect();
        sorted.sort_unstable();
        let low = i32::from(sorted[2]);
        // a tick more than wanted, on every snapshot, for a second: nothing needs it
        self.spare = if sorted[0] == 3 { self.spare + 1 } else { 0 };
        if (1..=3).contains(&low) && self.spare < 3 {
            return;
        }
        self.spare = 0;
        let by = TARGET_MARGIN - low;
        // the first tick sent with the whole change made: two a step when moving ahead
        self.measure_from = Some(self.tick.wrapping_add(2 * by.max(0) as u32 + 1));
        if by.abs() > 16 {
            self.tick = self.tick.wrapping_add_signed(by);
            self.history.clear();
            self.sent.clear();
            self.stats.resyncs += 1;
        } else {
            self.adjust = by;
        }
    }

    /// One fixed step: sample input, send it and predict.
    pub(crate) fn simulate(
        &mut self,
        world: &mut World,
        resources: &mut Resources,
        dt: f32,
        types: &efeengine_core::engine::types::TypeRegistry,
        now: Duration,
        frame: u64,
    ) {
        // after a jump ahead, one step: the others of that long frame are time already counted
        if self.status != ClientStatus::Playing || self.caught_up == Some((frame, self.tick)) {
            return;
        }
        let steps = match self.adjust.signum() {
            1 => 2,
            -1 => 0,
            _ => 1,
        };
        if steps != 1 {
            self.adjust -= self.adjust.signum();
            self.stats.tick_adjustments += 1;
        }
        for _ in 0..steps {
            let raw = match resources.get_mut::<LocalInput<I>>() {
                Some(local) => {
                    let raw = local.0.clone();
                    local.0.clear_edges();
                    raw
                }
                None => I::default(),
            };
            // predict with exactly what the server will decode
            let input = from_bytes::<I>(&to_bytes(&raw)).unwrap_or_default();
            self.tick = self.tick.wrapping_add(1);
            self.history.push(self.tick, input.clone());
            if let (Some(avatar), Some(simulate)) = (self.mirror.entity(self.avatar), &self.simulate) {
                simulate(&mut SimStep { world, resources, entity: avatar, input: &input, dt, tick: self.tick, replay: false });
            }
            self.record(world, resources, types);
        }
        if steps > 0 {
            let max = self.config.limits.max_inputs.min(self.config.redundancy);
            let inputs = self
                .history
                .frames
                .iter()
                .rev()
                .enumerate()
                .take_while(|(age, f)| *age < max && seq_diff(self.tick, f.tick) == *age as i32)
                .map(|(_, f)| to_bytes(&f.input))
                .collect();
            let header = Header { tick: self.tick, ack: self.applied.unwrap_or(0), baseline: self.applied_before, ..Header::default() };
            self.send_inputs(header, inputs, now);
            self.sent.push_back((self.tick, now));
            if self.sent.len() > MAX_SENT {
                self.sent.pop_front();
            }
        }
    }

    /// Store the predicted state of the current tick.
    fn record(&mut self, world: &World, resources: &Resources, types: &efeengine_core::engine::types::TypeRegistry) {
        let (Some(avatar), Some(replication)) = (self.mirror.entity(self.avatar), resources.get::<Replication>()) else { return };
        if let Some(frame) = self.history.frames.back_mut().filter(|f| f.tick == self.tick) {
            frame.state = read_state(world, types, &replication, avatar, |e| self.mirror.id_of(e));
            frame.resources = save_resources(&replication, resources);
        }
    }

    /// After the step's systems: record the final predicted state and move remote entities.
    pub(crate) fn after_step(&mut self, engine: &mut Engine) {
        if self.status != ClientStatus::Playing {
            return;
        }
        let EngineState { world, types, resources, .. } = &mut engine.state;
        self.record(world, resources, types);
        if let Some(replication) = resources.get::<Replication>() {
            self.interpolation.step(&self.config.interpolation_delay, world, types, &replication, &self.mirror);
        }
    }
}
