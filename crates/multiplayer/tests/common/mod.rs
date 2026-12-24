#![allow(dead_code)]

use std::time::Duration;

use efeengine_core::engine::Engine;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork, SimTransport};
use efeengine_multiplayer::*;

pub const DT: f64 = 1.0 / 60.0;

pub fn headless() -> Engine {
    Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).expect("headless engine")
}

pub fn conditions(latency_ms: u64, jitter_ms: u64, loss: f64) -> Conditions {
    Conditions {
        latency: Duration::from_millis(latency_ms),
        jitter: Duration::from_millis(jitter_ms),
        loss,
        duplicate: loss,
        reorder: loss,
    }
}

#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct Health {
    pub hp: i32,
    pub armor: u8,
    pub alive: ScriptBool,
    pub _pad: [u8; 2],
}

#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct Target {
    #[script(entity)]
    pub who: u64,
    pub weight: f32,
    pub _pad: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Move {
    pub dir: Vec2,
    pub fire: bool,
}

impl NetInput for Move {
    fn encode(&self, w: &mut Writer) {
        w.f32(self.dir.x);
        w.f32(self.dir.y);
        w.bool(self.fire);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self { dir: vec2(r.f32()?, r.f32()?), fire: r.bool()? })
    }
}

pub const SPEED: f32 = 120.0;

/// Counts shots fired; side effects must not repeat during replay.
#[derive(Debug, Clone, Default)]
pub struct Shots(pub Vec<u32>);

/// Simulation state that prediction has to roll back.
#[derive(Debug, Clone, Default)]
pub struct Distance(pub f32);

pub fn movement(step: &mut SimStep<'_, Move>) {
    let delta = step.input.dir * SPEED * step.dt;
    if let Ok(mut t) = step.world.get::<&mut Transform>(step.entity) {
        t.position += delta;
    }
    if let Some(d) = step.resources.get_mut::<Distance>() {
        d.0 += delta.length();
    }
    if step.input.fire {
        let tick = step.tick;
        step.effect(|r| r.get_or_insert_with(Shots::default).0.push(tick));
    }
}

/// Register what both sides share.
pub fn register(engine: &mut Engine, transform: Replicate) {
    engine.replicate::<Transform>(transform).unwrap();
    engine.replicate::<Health>(Replicate::LATEST).unwrap();
    engine.replicate::<Target>(Replicate::LATEST).unwrap();
    engine.predict_resource::<Distance>().unwrap();
    engine.insert_resource(Distance::default());
    engine.insert_resource(Shots::default());
    engine.set_simulation::<Move>(movement).unwrap();
}

pub fn server(net: &SimNetwork, config: Config, transform: Replicate) -> Engine {
    let mut e = headless();
    e.add_plugin(MultiplayerPlugin::<Move>::server(net.server(), config)).unwrap();
    register(&mut e, transform);
    e.on_join::<Move>(|e, _| {
        e.world_mut().spawn((Transform::default(), Health { hp: 100, armor: 1, alive: true.into(), ..Default::default() }))
    })
    .unwrap();
    e
}

pub fn client_with(transport: SimTransport, config: Config, transform: Replicate) -> Engine {
    let mut e = headless();
    e.add_plugin(MultiplayerPlugin::<Move>::client(transport, config)).unwrap();
    register(&mut e, transform);
    e
}

pub struct Harness {
    pub net: SimNetwork,
    pub server: Engine,
    pub clients: Vec<Engine>,
}

impl Harness {
    pub fn new(conditions: Conditions, clients: usize, config: Config, transform: Replicate) -> Self {
        let net = SimNetwork::new(conditions, 0xC0FFEE);
        let server = server(&net, config.clone(), transform);
        let clients = (0..clients).map(|_| client_with(net.connect(), config.clone(), transform)).collect();
        Self { net, server, clients }
    }

    /// One fixed step everywhere.
    pub fn step(&mut self) {
        self.net.advance(Duration::from_secs_f64(DT));
        self.server.run_frames(1, DT);
        for c in &mut self.clients {
            c.run_frames(1, DT);
        }
    }

    pub fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.step();
        }
    }

    pub fn session(&self) -> efeengine_core::engine::resources::Res<'_, ServerSession<Move>> {
        self.server.resources().get::<ServerSession<Move>>().expect("server session")
    }

    pub fn client(&self, i: usize) -> efeengine_core::engine::resources::Res<'_, ClientSession<Move>> {
        self.clients[i].resources().get::<ClientSession<Move>>().expect("client session")
    }

    pub fn input(&mut self, i: usize, input: Move) {
        self.clients[i].insert_resource(LocalInput(input));
    }

    pub fn run_until_playing(&mut self) {
        for _ in 0..600 {
            self.step();
            if (0..self.clients.len()).all(|i| self.client(i).avatar().is_some()) {
                return;
            }
        }
        panic!("clients did not join: {:?}", (0..self.clients.len()).map(|i| self.client(i).status()).collect::<Vec<_>>());
    }
}

pub fn position(engine: &Engine, e: Entity) -> Vec2 {
    engine.world().get::<&Transform>(e).expect("transform").position
}

/// Every replicated entity of the server, as `(net id, transform, health, target net id)`.
pub type Picture = std::collections::BTreeMap<u64, (Option<[u32; 2]>, Option<(i32, u8, bool)>, Option<(u64, u32)>)>;

pub fn picture(engine: &Engine) -> Picture {
    let world = engine.world();
    let id_of = |bits: u64| efeengine_core::ecs::entity_from_bits(bits).and_then(|e| world.get::<&NetId>(e).ok().map(|n| n.0)).unwrap_or(0);
    let mut q = world.query::<(&NetId, &Replicated, Option<&Transform>, Option<&Health>, Option<&Target>)>();
    q.iter()
        .map(|(id, _, t, h, target)| {
            let t = t.map(|t| [t.position.x.to_bits(), t.position.y.to_bits()]);
            let h = h.map(|h| (h.hp, h.armor, h.alive.get()));
            let target = target.map(|t| (id_of(t.who), t.weight.to_bits()));
            (id.0, (t, h, target))
        })
        .collect()
}
