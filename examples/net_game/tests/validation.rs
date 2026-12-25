//! The server against clients that do not play fair, over the simulated network: packets written
//! by hand, so nothing on the sending side checks, clamps or paces them.

#![allow(clippy::disallowed_methods, clippy::disallowed_types)] // a test waits for real sockets
#![cfg(all(feature = "server", not(target_family = "wasm")))]

use std::sync::Arc;
use std::time::Duration;

use efeengine_core::prelude::*;
use efeengine_multiplayer::protocol::{Header, Message, encode};
use efeengine_multiplayer::transport::simulated::{Conditions, SERVER, SimNetwork, SimTransport};
use efeengine_multiplayer::transport::websocket::WebSocketClient;
use efeengine_multiplayer::{
    Channel, ClientSession, ClientStatus, LocalInput, MultiplayerPlugin, NetAppExt, NetInput, Reason, Replicate, Replication,
    ServerSession, Transport, Writer,
};
use net_game::server::{self, Options};
use net_game::{BUTTONS, Coin, DASH, DASH_COOLDOWN, DASH_SPEED, DASH_TICKS, Input, Player, SPEED};

const DT: f64 = 1.0 / 60.0;
const STEP: f32 = SPEED * DT as f32;

struct Game {
    net: SimNetwork,
    server: Engine,
}

impl Game {
    fn new(conditions: Conditions) -> Self {
        let net = SimNetwork::new(conditions, 1);
        let mut server = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).unwrap();
        let options = Options { listen: Vec::new(), max_players: 4, coins: 0, seed: 1, seconds: 0.0 };
        server::setup_with(&mut server, net.server(), &options).unwrap();
        Self { net, server }
    }

    /// One tick of network time and one server frame.
    fn step(&mut self) {
        self.net.advance(Duration::from_secs_f64(DT));
        self.server.run_frames(1, DT);
    }

    fn avatar_position(&self) -> Option<Vec2> {
        self.server.world().query::<(&Player, &Transform)>().iter().next().map(|(_, t)| t.position)
    }

    fn session(&self) -> efeengine_core::engine::resources::Res<'_, ServerSession<Input>> {
        self.server.resources().get::<ServerSession<Input>>().expect("server session")
    }

    /// Inputs refused, or `None` once the client was dropped.
    fn invalid(&self) -> Option<u64> {
        let session = self.session();
        let peer = session.clients().next()?;
        session.peer_stats(peer).map(|s| s.invalid_inputs)
    }
}

fn bytes(dir: Vec2, buttons: u8) -> Vec<u8> {
    let mut w = Writer::new();
    Input { dir, buttons, name: net_game::name_bytes("eve") }.encode(&mut w);
    w.buf
}

struct Hostile {
    link: SimTransport,
    sequence: u32,
}

impl Hostile {
    /// Connect and shake hands, then wait for the avatar.
    fn join(game: &mut Game) -> Self {
        let mut hostile = Self { link: game.net.connect(), sequence: 0 };
        game.step();
        let schema_hash = game.server.resources().get::<Replication>().unwrap().schema_hash();
        hostile.send(Channel::Control, 0, &Message::Hello { schema_hash, game: "net_game".into() });
        game.step();
        game.step();
        assert!(game.avatar_position().is_some(), "no avatar");
        hostile
    }

    fn send(&mut self, channel: Channel, tick: u32, message: &Message) {
        let header = Header { sequence: self.sequence, tick, ..Header::default() };
        self.sequence += 1;
        self.link.send(SERVER, channel, Arc::from(encode(&header, message))).unwrap();
    }

    /// `input` for the next four ticks, as far ahead as the server takes it.
    fn flood(&mut self, game: &Game, input: &[u8]) {
        let now = game.session().tick();
        let inputs = vec![input.to_vec(); 4];
        self.send(Channel::Input, now + 4, &Message::Input { inputs });
    }

    /// Send `input` once a tick for `ticks` ticks and return how far the avatar moved.
    fn play(&mut self, game: &mut Game, input: &[u8], ticks: u32) -> f32 {
        let from = game.avatar_position().unwrap();
        for _ in 0..ticks {
            self.flood(game, input);
            game.step();
        }
        game.avatar_position().unwrap().distance(from)
    }
}

/// Ticks in which the last inputs of a flood are still applied.
const DRAIN: u32 = 8;

#[test]
fn values_out_of_range_never_move_the_avatar() {
    let mut game = Game::new(Conditions::default());
    let mut eve = Hostile::join(&mut game);
    let start = game.avatar_position().unwrap();
    let mut truncated = bytes(Vec2::X, 0);
    truncated.pop();
    let mut long = bytes(Vec2::X, 0);
    long.push(0);
    let hostile = [
        bytes(vec2(50.0, 0.0), 0),
        bytes(vec2(1.0, 1.0), 0),
        bytes(vec2(f32::MAX, f32::MAX), DASH),
        bytes(vec2(f32::NAN, 0.0), 0),
        bytes(vec2(0.0, f32::INFINITY), 0),
        bytes(Vec2::X, BUTTONS | 0x80),
        bytes(Vec2::X, 0xFF),
        truncated,
        long,
    ];
    for input in &hostile {
        let before = game.invalid().expect("still connected");
        eve.play(&mut game, input, 5);
        assert!(game.invalid().unwrap() > before, "not counted: {input:?}");
        assert_eq!(game.avatar_position(), Some(start), "moved by {input:?}");
    }
    // the same channel does carry an honest input
    assert!(eve.play(&mut game, &bytes(Vec2::X, 0), 10) > 5.0 * STEP);
}

#[test]
fn inputs_sent_faster_than_the_tick_rate_move_no_faster() {
    let mut game = Game::new(Conditions::default());
    let mut eve = Hostile::join(&mut game);
    let right = bytes(Vec2::X, 0);
    let start = game.avatar_position().unwrap();

    // two packets a tick, four inputs each: eight times the inputs there are ticks
    for _ in 0..60 {
        eve.flood(&game, &right);
        eve.flood(&game, &right);
        game.step();
    }
    let moved = game.avatar_position().unwrap().distance(start);
    assert!(moved > 50.0 * STEP && moved <= 60.0 * STEP + 1e-3, "{moved} in 60 ticks, a tick is {STEP}");
    assert!(game.invalid().is_some(), "still within the packet limit");

    // past the packet limit the client is dropped, without having gained anything
    let mut last = game.avatar_position();
    for _ in 0..120 {
        for _ in 0..10 {
            eve.flood(&game, &right);
        }
        game.step();
        let now = game.avatar_position();
        if let (Some(a), Some(b)) = (last, now) {
            assert!(a.distance(b) <= STEP + 1e-3, "{a} to {b} in one tick");
        }
        last = now;
    }
    assert_eq!(game.invalid(), None, "the flood is still connected");
}

#[test]
fn a_held_dash_is_limited_by_the_servers_cooldown() {
    let mut game = Game::new(Conditions::default());
    let mut eve = Hostile::join(&mut game);
    let held = bytes(Vec2::X, DASH);
    // short of two cooldowns, with the four ticks sent ahead: two dashes, whatever the client
    // claims about the button
    let ticks = 2 * DASH_COOLDOWN - DRAIN;
    let from = game.avatar_position().unwrap();
    for _ in 0..ticks {
        eve.flood(&game, &held);
        game.step();
    }
    // released from here on; the ticks sent ahead still carry the held button
    eve.play(&mut game, &bytes(Vec2::ZERO, 0), DRAIN);
    let moved = game.avatar_position().unwrap().distance(from);
    let burst = (DASH_SPEED - SPEED) * DT as f32 * DASH_TICKS as f32;
    let least = (ticks - 2) as f32 * STEP + 2.0 * burst;
    let most = (ticks + 4) as f32 * STEP + 2.0 * burst;
    assert!((least..=most).contains(&moved), "{moved}, not {least}..={most}");
}

#[test]
fn a_predicted_dash_needs_no_correction() {
    let mut game = Game::new(Conditions { latency: Duration::from_millis(100), ..Conditions::default() });
    let mut client = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).unwrap();
    client.add_plugin(MultiplayerPlugin::<Input>::client(game.net.connect(), net_game::config(1))).unwrap();
    net_game::register(&mut client).unwrap();
    let state = |client: &Engine| {
        let s = client.resources().get::<ClientSession<Input>>().unwrap();
        let at = s.avatar().and_then(|e| client.world().get::<&Transform>(e).ok().map(|t| t.position));
        (s.status(), at, s.stats().corrections)
    };
    let run = |game: &mut Game, client: &mut Engine, input: Input, frames: u32| {
        client.insert_resource(LocalInput(input));
        for _ in 0..frames {
            game.step();
            client.run_frames(1, DT);
        }
    };
    run(&mut game, &mut client, Input::default(), 90);
    let (status, start, joined) = state(&client);
    assert_eq!(status, ClientStatus::Playing);

    let held = Input { dir: Vec2::X, buttons: DASH, ..Input::default() };
    run(&mut game, &mut client, held, 1);
    let first = state(&client).1.unwrap().distance(start.unwrap());
    assert!(first > 2.0 * STEP, "the dash is predicted at once: {first}");
    // the second dash starts while earlier ticks are still being confirmed
    run(&mut game, &mut client, Input { dir: Vec2::X, buttons: DASH, ..Input::default() }, DASH_COOLDOWN + 10);
    run(&mut game, &mut client, Input::default(), 90);
    let (_, at, corrections) = state(&client);
    assert_eq!(corrections, joined);
    assert!(at.unwrap().distance(game.avatar_position().unwrap()) < 1e-3);
}

/// A cached web build from before the dash against this server, over a real WebSocket: the
/// refusal must arrive before the connection closes, or the client would take it for a lost
/// server and retry for ever.
#[test]
fn a_client_without_the_dash_is_told_that_the_schema_differs() {
    let mut server = Engine::with_config(EngineConfig::headless()).unwrap();
    let listen = server::endpoints("ws", "127.0.0.1:0".parse().unwrap()).unwrap();
    let options = Options { listen, max_players: 4, coins: 0, seed: 1, seconds: 0.0 };
    let bound = server::setup(&mut server, &options).unwrap();

    let mut old = Engine::with_config(EngineConfig::headless()).unwrap();
    let transport = WebSocketClient::connect(&format!("ws://{}/", bound[0].addr)).unwrap();
    old.add_plugin(MultiplayerPlugin::<Input>::client(transport, net_game::config(1))).unwrap();
    old.replicate::<Transform>(Replicate::PREDICTED.interpolated()).unwrap();
    old.replicate::<Player>(Replicate::LATEST).unwrap();
    old.replicate::<Coin>(Replicate::LATEST).unwrap();

    let status = |old: &Engine| old.resources().get::<ClientSession<Input>>().unwrap().status();
    for _ in 0..600 {
        server.run_frames(1, DT);
        old.run_frames(1, DT);
        if status(&old) != ClientStatus::Connecting {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(status(&old), ClientStatus::Rejected(Reason::Schema));
}
