//! The plugin, its configuration and the registration calls a game makes.

use std::any::Any;
use std::marker::PhantomData;
use std::ops::RangeInclusive;
use std::sync::Mutex;
use std::time::Duration;

use efe_net_protocol::Limits;
use efeengine_core::engine::Engine;
use efeengine_core::engine::order;
use efeengine_core::engine::plugin::Plugin;
use efeengine_core::engine::resources::Resources;
use efeengine_core::engine::schedule::{Ctx, Stage};
use efeengine_core::engine::types::ScriptType;
use efeengine_core::hecs::{Component, Entity};

use crate::client::{ClientSession, LocalInput};
use crate::error::NetError;
use crate::input::{InputInfo, NetInput};
use crate::replication::{Replicate, Replication};
use crate::server::{Relevance, ServerSession};
use crate::side::Role;
use crate::sim::SimStep;
use crate::smoothing::Smoothing;
use crate::transport::Transport;
use crate::transport::admission::PeerIdentities;

/// `PreUpdate`: packets are read and applied.
pub const NET_RECEIVE: i32 = order::INPUT + 10;
/// `FixedUpdate`: the tick advances and avatars are simulated.
pub const NET_SIMULATE: i32 = order::EARLY;
/// `FixedUpdate`, last: the world is captured (server) or recorded (client).
pub const NET_CAPTURE: i32 = i32::MAX;

#[derive(Debug, Clone)]
pub struct Config {
    /// Identity of the game; both sides must have the same.
    pub game: String,
    /// The scene both sides load; the client refuses another one.
    pub scene: String,
    /// Hashes of required content; both sides must list the same.
    pub content: Vec<[u8; 32]>,
    pub limits: Limits,
    pub max_clients: usize,
    /// A baseline older than this gets a full snapshot again.
    pub expiry_ticks: u32,
    /// Client: how far in the past remote entities are shown, in ticks (at most 60). The delay
    /// stays at the start of the range while snapshots arrive evenly, grows at once towards its
    /// end when they are late, and comes back slowly. After a latency spike it is at least 6 for
    /// 30 s, if the range allows. A range of one value, `6..=6`, fixes it.
    /// [`ClientSession::interpolation_delay`](crate::ClientSession::interpolation_delay) is the
    /// current one.
    pub interpolation_delay: RangeInclusive<u32>,
    /// Inputs sent in each input packet.
    pub redundancy: usize,
    pub idle_timeout: Duration,
    /// Server: bytes of snapshot per client per tick. Entities that do not fit wait, the most
    /// relevant and the longest waiting first. The client's avatar and one other entity are
    /// sent even if they exceed it. `None`: everything that changed is sent.
    pub budget: Option<usize>,
    /// Server: entities farther than this from a client's avatar do not exist for that client
    /// (they leave again 10% farther out). Entities without a `Transform` are always there.
    pub interest_radius: Option<f32>,
    /// Client: how corrections of [`Replicate::smoothed`](crate::Replicate) components are shown.
    pub smoothing: Smoothing,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            game: "game".into(),
            scene: String::new(),
            content: Vec::new(),
            limits: Limits::default(),
            max_clients: 32,
            expiry_ticks: 128,
            interpolation_delay: 2..=30,
            redundancy: 8,
            idle_timeout: Duration::from_secs(10),
            budget: None,
            interest_radius: None,
            smoothing: Smoothing::default(),
        }
    }
}

/// Multiplayer as resources and systems. `I` is what a client sends each tick.
pub struct MultiplayerPlugin<I> {
    role: Role,
    config: Config,
    transport: Mutex<Option<Box<dyn Transport>>>,
    input: PhantomData<fn() -> I>,
}

impl<I: NetInput> MultiplayerPlugin<I> {
    fn new(role: Role, transport: impl Transport + 'static, config: Config) -> Self {
        Self { role, config, transport: Mutex::new(Some(Box::new(transport))), input: PhantomData }
    }

    pub fn server(transport: impl Transport + 'static, config: Config) -> Self {
        Self::new(Role::Server, transport, config)
    }

    pub fn client(transport: impl Transport + 'static, config: Config) -> Self {
        Self::new(Role::Client, transport, config)
    }
}

/// Run `f` with the session taken out of the resources, so it can have the whole engine.
fn with_session<S: Send + Sync + 'static>(engine: &mut Engine, f: impl FnOnce(&mut S, &mut Engine)) {
    if let Some(mut session) = engine.resources_mut().remove::<S>() {
        f(&mut session, engine);
        engine.insert_resource(session);
    }
}

impl<I: NetInput> Plugin for MultiplayerPlugin<I> {
    fn name(&self) -> &str {
        "multiplayer"
    }

    fn build(&self, engine: &mut Engine) {
        let Some(transport) = self.transport.lock().ok().and_then(|mut t| t.take()) else { return };
        engine.insert_resource(self.role);
        engine.insert_resource(Replication::default());
        match self.role {
            Role::Server => {
                engine.insert_resource(PeerIdentities::default());
                engine.insert_resource(ServerSession::<I>::new(transport, self.config.clone()));
                engine
                    .add_system(Stage::PreUpdate, |cx: &mut Ctx<'_>| {
                        cx.commands.engine_task(|e| with_session::<ServerSession<I>>(e, |s, e| s.receive(e)));
                    })
                    .order(NET_RECEIVE)
                    .name("net_receive");
                engine
                    .add_system(Stage::FixedUpdate, |cx: &mut Ctx<'_>| {
                        if let Some(mut s) = cx.resources.remove::<ServerSession<I>>() {
                            s.simulate(cx.world, cx.resources, cx.time.fixed_delta());
                            cx.resources.insert(s);
                        }
                    })
                    .order(NET_SIMULATE)
                    .name("net_simulate");
                engine
                    .add_system(Stage::FixedUpdate, |cx: &mut Ctx<'_>| {
                        cx.commands.engine_task(|e| with_session::<ServerSession<I>>(e, |s, e| s.capture_and_send(e)));
                    })
                    .order(NET_CAPTURE)
                    .name("net_capture");
            }
            Role::Client => {
                engine.insert_resource(ClientSession::<I>::new(transport, self.config.clone()));
                engine.insert_resource(LocalInput(I::default()));
                engine
                    .add_system(Stage::PreUpdate, |cx: &mut Ctx<'_>| {
                        cx.commands.engine_task(|e| with_session::<ClientSession<I>>(e, |s, e| s.receive(e)));
                    })
                    .order(NET_RECEIVE)
                    .name("net_receive");
                engine
                    .add_system(Stage::FixedUpdate, |cx: &mut Ctx<'_>| {
                        if let Some(mut s) = cx.resources.remove::<ClientSession<I>>() {
                            let now = Duration::from_secs_f64(cx.time.elapsed());
                            let frame = cx.time.frame();
                            s.simulate(cx.world, cx.resources, cx.time.fixed_delta(), cx.types, now, frame);
                            cx.resources.insert(s);
                        }
                    })
                    .order(NET_SIMULATE)
                    .name("net_simulate");
                engine
                    .add_system(Stage::FixedUpdate, |cx: &mut Ctx<'_>| {
                        cx.commands.engine_task(|e| with_session::<ClientSession<I>>(e, |s, e| s.after_step(e)));
                    })
                    .order(NET_CAPTURE)
                    .name("net_capture");
                engine
                    .add_system(Stage::PostUpdate, |cx: &mut Ctx<'_>| {
                        if let Some(mut s) = cx.resources.remove::<ClientSession<I>>() {
                            s.present(cx.world, cx.types, cx.time.delta());
                            cx.resources.insert(s);
                        }
                    })
                    .order(order::TRANSFORM + 1)
                    .name("net_present");
            }
        }
    }
}

/// Registration calls, after `add_plugin(MultiplayerPlugin..)` and before the first frame.
pub trait NetAppExt {
    /// Replicate component `T` (registering it first if needed).
    fn replicate<T: ScriptType + Component>(&mut self, mode: Replicate) -> Result<&mut Self, NetError>;
    /// Save and restore resource `R` (RNG state, cooldowns) with the client's prediction.
    fn predict_resource<R: Clone + Send + Sync + 'static>(&mut self) -> Result<&mut Self, NetError>;
    /// The shared per-avatar step (both roles).
    fn set_simulation<I: NetInput>(&mut self, f: impl Fn(&mut SimStep<'_, I>) + Send + Sync + 'static) -> Result<&mut Self, NetError>;
    /// Server: spawn and return the avatar of a new client.
    fn on_join<I: NetInput>(
        &mut self,
        f: impl FnMut(&mut Engine, crate::PeerId) -> Entity + Send + Sync + 'static,
    ) -> Result<&mut Self, NetError>;
    /// Server: a client left. Without this its avatar is despawned.
    fn on_leave<I: NetInput>(
        &mut self,
        f: impl FnMut(&mut Engine, crate::PeerId, Entity) + Send + Sync + 'static,
    ) -> Result<&mut Self, NetError>;
    /// Server, with a budget or interest radius: how much each entity matters to a client.
    /// Only ratios count (clamped to 0.01..=100); the avatar is always first. The default
    /// falls with the distance to the avatar.
    fn set_relevance<I: NetInput>(&mut self, f: impl Fn(&Relevance<'_>) -> f32 + Send + Sync + 'static) -> Result<&mut Self, NetError>;
    /// Server: check each input (ranges, allowed buttons) before it is simulated. Return `false`
    /// to apply `I::default()` instead; the value may also be clamped. Nothing on the server
    /// sees an input that did not pass. Cooldowns belong in the simulation function, which the
    /// client predicts (`structure.md`, "Input validation and cooldowns").
    fn set_input_validator<I: NetInput>(
        &mut self,
        f: impl FnMut(&InputInfo<'_, I>, &mut I) -> bool + Send + Sync + 'static,
    ) -> Result<&mut Self, NetError>;
}

fn server_session<I: NetInput>(engine: &mut Engine) -> Result<&mut ServerSession<I>, NetError> {
    engine.resources_mut().get_mut::<ServerSession<I>>().ok_or(NetError::NoPlugin)
}

impl NetAppExt for Engine {
    fn replicate<T: ScriptType + Component>(&mut self, mode: Replicate) -> Result<&mut Self, NetError> {
        if self.types().of::<T>().is_none() {
            self.register_component::<T>()?;
        }
        self.track_changes::<T>();
        let desc = self.types().of::<T>().map(|t| (t.id(), t.desc().clone()));
        let (id, desc) = desc.ok_or_else(|| NetError::Schema(T::NAME.into()))?;
        let replication = self.resources_mut().get_mut::<Replication>().ok_or(NetError::NoPlugin)?;
        replication.add(id, &desc, mode).map_err(NetError::Schema)?;
        Ok(self)
    }

    fn predict_resource<R: Clone + Send + Sync + 'static>(&mut self) -> Result<&mut Self, NetError> {
        let replication = self.resources_mut().get_mut::<Replication>().ok_or(NetError::NoPlugin)?;
        replication.resources.push((
            Box::new(|r: &Resources| r.get::<R>().map(|v| Box::new(v.clone()) as Box<dyn Any + Send + Sync>)),
            Box::new(|r: &mut Resources, saved: Option<&(dyn Any + Send + Sync)>| match saved {
                Some(saved) => {
                    if let Some(v) = saved.downcast_ref::<R>() {
                        r.insert(v.clone());
                    }
                }
                None => {
                    r.remove::<R>();
                }
            }),
        ));
        Ok(self)
    }

    fn set_simulation<I: NetInput>(&mut self, f: impl Fn(&mut SimStep<'_, I>) + Send + Sync + 'static) -> Result<&mut Self, NetError> {
        let f: crate::sim::SimFn<I> = std::sync::Arc::new(f);
        let resources = self.resources_mut();
        if let Some(s) = resources.get_mut::<ServerSession<I>>() {
            s.simulate = Some(f);
        } else if let Some(c) = resources.get_mut::<ClientSession<I>>() {
            c.simulate = Some(f);
        } else {
            return Err(NetError::NoPlugin);
        }
        Ok(self)
    }

    fn on_join<I: NetInput>(
        &mut self,
        f: impl FnMut(&mut Engine, crate::PeerId) -> Entity + Send + Sync + 'static,
    ) -> Result<&mut Self, NetError> {
        server_session::<I>(self)?.join = Some(Box::new(f));
        Ok(self)
    }

    fn on_leave<I: NetInput>(
        &mut self,
        f: impl FnMut(&mut Engine, crate::PeerId, Entity) + Send + Sync + 'static,
    ) -> Result<&mut Self, NetError> {
        server_session::<I>(self)?.leave = Some(Box::new(f));
        Ok(self)
    }

    fn set_relevance<I: NetInput>(&mut self, f: impl Fn(&Relevance<'_>) -> f32 + Send + Sync + 'static) -> Result<&mut Self, NetError> {
        server_session::<I>(self)?.relevance = Some(Box::new(f));
        Ok(self)
    }

    fn set_input_validator<I: NetInput>(
        &mut self,
        f: impl FnMut(&InputInfo<'_, I>, &mut I) -> bool + Send + Sync + 'static,
    ) -> Result<&mut Self, NetError> {
        server_session::<I>(self)?.validate = Some(Box::new(f));
        Ok(self)
    }
}
