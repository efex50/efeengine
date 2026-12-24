//! The client: input (keyboard or bot), sprites for what the server sends, and the HUD.

use std::collections::BTreeMap;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use efeengine_core::prelude::*;
use efeengine_multiplayer::protocol::Reason;
use efeengine_multiplayer::transport::tcp::TcpClient;
use efeengine_multiplayer::{ClientSession, ClientStatus, LocalInput, MultiplayerPlugin, client_system, register_systems};
use efeengine_world_ui::{Anchor2D, Text2D, WorldUiPlugin};

use crate::{Clock, Coin, HALF, Input, NAME_LEN, Player};

const TILE: f32 = 16.0;
pub const ZOOM: f32 = 2.0;
/// Window size in pixels: the arena plus a strip for the HUD above and below.
pub const WINDOW: (u32, u32) = (960, 720);
/// How long a headless client stays after the last coin, so that the others see it too.
const LINGER: f64 = 1.0;
const COLOURS: [[f32; 4]; 4] = [[1.0, 1.0, 1.0, 1.0], [1.0, 0.55, 0.45, 1.0], [0.55, 1.0, 0.55, 1.0], [1.0, 0.85, 0.3, 1.0]];

pub struct Options {
    pub transport: String,
    /// `host:port`.
    pub connect: String,
    pub name: String,
    /// Walk to the coins by itself.
    pub bot: bool,
    /// Headless: quit once this many coins were collected in total; 0 = never.
    pub until_coins: u32,
    /// Quit after this long; 0 = never.
    pub seconds: f64,
}

/// Set when a headless client could not finish.
#[derive(Clone, Default)]
pub struct Failed(Arc<AtomicBool>);

impl Failed {
    pub fn get(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

struct Settings {
    address: String,
    name: [u8; NAME_LEN],
    bot: bool,
    headless: bool,
    until_coins: u32,
    seconds: f64,
    failed: Failed,
}

#[derive(Clone, Copy)]
struct Assets {
    player: TextureHandle,
    coins: TextureHandle,
}

#[derive(Clone, Copy)]
struct Hud {
    scores: Entity,
    status: Entity,
    message: Entity,
}

/// What this client has seen, for the report of a headless run.
#[derive(Default)]
struct Seen {
    /// By slot: name, score, path length walked and last position.
    players: BTreeMap<u32, (String, u32, f32, Vec2)>,
    played: bool,
    done_since: Option<f64>,
}

fn resolve(address: &str) -> Result<SocketAddr, String> {
    address
        .to_socket_addrs()
        .map_err(|e| format!("bad address {address:?}: {e}"))?
        .next()
        .ok_or_else(|| format!("{address:?} has no address"))
}

fn connect(engine: &mut Engine, options: &Options) -> Result<(), String> {
    let addr = resolve(&options.connect)?;
    let config = crate::config(1);
    match options.transport.as_str() {
        "tcp" => {
            let transport = TcpClient::connect(addr).map_err(|e| format!("cannot connect to {addr}: {e}"))?;
            engine.add_plugin(MultiplayerPlugin::<Input>::client(transport, config)).map_err(|e| e.to_string())?;
        }
        other => return Err(format!("unknown transport {other:?} (available: tcp)")),
    }
    Ok(())
}

/// Set up a client engine, windowed or headless.
pub fn setup(engine: &mut Engine, options: &Options, headless: bool) -> Result<Failed, String> {
    connect(engine, options)?;
    crate::register(engine).map_err(|e| e.to_string())?;
    let failed = Failed::default();
    engine.insert_resource(Settings {
        address: options.connect.clone(),
        name: crate::name_bytes(&options.name),
        bot: options.bot,
        headless,
        until_coins: options.until_coins,
        seconds: options.seconds,
        failed: failed.clone(),
    });
    engine.insert_resource(Seen::default());
    register_systems!(engine, [read_input, report, quit_on_escape]);
    if !headless {
        setup_scene(engine)?;
        register_systems!(engine, [dress, update_hud]);
    }
    Ok(failed)
}

fn setup_scene(engine: &mut Engine) -> Result<(), String> {
    let textures = engine.textures_mut();
    let mut load = |bytes: &[u8]| textures.add_png(bytes).map_err(|e| e.to_string());
    let assets = Assets {
        player: load(include_bytes!("../../coin_dash/assets/player.png"))?,
        coins: load(include_bytes!("../../coin_dash/assets/coin_sheet.png"))?,
    };
    let tiles = load(include_bytes!("../../coin_dash/assets/tiles.png"))?;
    engine.insert_resource(assets);

    let world = engine.world_mut();
    world.spawn((Camera { zoom: ZOOM, clear_color: [0.02, 0.03, 0.05, 1.0], ..Camera::orthographic_2d() }, Transform::default()));
    let (columns, rows) = ((HALF.x * 2.0 / TILE) as i32, (HALF.y * 2.0 / TILE) as i32);
    for y in 0..rows {
        for x in 0..columns {
            let hash = x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663);
            let frame = if hash.rem_euclid(11) == 0 { 2 } else { hash.rem_euclid(2) };
            let (uv_min, uv_max) = frame_uv(frame as usize, 5);
            let at = vec2((x as f32 + 0.5) * TILE, (y as f32 + 0.5) * TILE) - HALF;
            let sprite = Sprite { uv_min, uv_max, layer: -10, ..Sprite::new(tiles) }.with_size(Vec2::splat(TILE));
            world.spawn((Transform::from_position(at), sprite));
        }
    }
    let mut line = |y: f32, size: f32| world.spawn((Anchor2D::point(vec2(0.0, y)), Text2D { size, bold: true, ..Default::default() }));
    let hud = Hud { scores: line(HALF.y + 10.0, 22.0), status: line(-HALF.y - 10.0, 16.0), message: line(0.0, 30.0) };
    engine.insert_resource(hud);
    engine.add_plugin(WorldUiPlugin).map_err(|e| e.to_string())?;
    engine.set_renderer_2d(SpriteRenderer::new());
    Ok(())
}

/// One frame of an atlas that is `frames` frames wide.
fn frame_uv(frame: usize, frames: usize) -> (Vec2, Vec2) {
    let w = 1.0 / frames as f32;
    (vec2(frame as f32 * w, 0.0), vec2((frame + 1) as f32 * w, 1.0))
}

/// The keyboard, or the bot, into the input the next fixed steps send.
#[client_system(stage = PreUpdate, order = order::LATE)]
pub fn read_input(cx: &mut Ctx<'_>) {
    let Some(settings) = cx.resources.get::<Settings>() else { return };
    let (name, bot) = (settings.name, settings.bot);
    drop(settings);
    let dir = if bot {
        bot_direction(cx)
    } else {
        let input = cx.game_input();
        let held = |a: KeyCode, b: KeyCode| f32::from(u8::from(input.pressed(a) || input.pressed(b)));
        vec2(
            held(KeyCode::D, KeyCode::Right) - held(KeyCode::A, KeyCode::Left),
            held(KeyCode::W, KeyCode::Up) - held(KeyCode::S, KeyCode::Down),
        )
    };
    cx.resources.insert(LocalInput(Input { dir: dir.normalize_or_zero(), name }));
}

/// Towards the nearest coin that no other player is closer to, else the nearest one.
fn bot_direction(cx: &Ctx<'_>) -> Vec2 {
    let Some(avatar) = cx.resources.get::<ClientSession<Input>>().and_then(|s| s.avatar()) else { return Vec2::ZERO };
    let Ok(from) = cx.world.get::<&Transform>(avatar).map(|t| t.position) else { return Vec2::ZERO };
    let others: Vec<Vec2> =
        cx.world.query::<(Entity, &Transform, &Player)>().iter().filter(|(e, ..)| *e != avatar).map(|(_, t, _)| t.position).collect();
    cx.world
        .query::<(&Transform, &Coin)>()
        .iter()
        .map(|(t, _)| t.position)
        .min_by_key(|c| {
            let lost = others.iter().any(|o| o.distance(*c) < from.distance(*c));
            (lost, from.distance(*c) as u32)
        })
        .map_or(Vec2::ZERO, |c| c - from)
}

/// Give replicated entities their looks. Components added here are the client's own.
#[client_system]
pub fn dress(cx: &mut Ctx<'_>) {
    let Some(assets) = cx.resources.get::<Assets>().map(|a| *a) else { return };
    let time = cx.resources.get::<Clock>().map_or(0, |c| c.0) as f32 / 60.0;

    let new_players: Vec<(Entity, u32)> =
        cx.world.query::<(Entity, &Player)>().without::<&Sprite>().iter().map(|(e, p)| (e, p.slot)).collect();
    for (e, slot) in new_players {
        let color = COLOURS[slot as usize % COLOURS.len()];
        let sprite = Sprite { color, layer: 2, ..Sprite::new(assets.player) }.with_size(Vec2::splat(TILE));
        let label = Text2D { size: 14.0, color, bold: true, ..Default::default() };
        let _ = cx.world.insert(e, (sprite, label, Anchor2D::entity(e).with_offset(vec2(0.0, -24.0))));
    }
    for (p, text) in cx.world.query_mut::<(&Player, &mut Text2D)>() {
        text.text = p.display_name();
    }

    let new_coins: Vec<Entity> = cx.world.query::<(Entity, &Coin)>().without::<&Sprite>().iter().map(|(e, _)| e).collect();
    for e in new_coins {
        let _ = cx.world.insert_one(e, Sprite { layer: 1, ..Sprite::new(assets.coins) }.with_size(Vec2::splat(TILE)));
    }
    for (coin, sprite) in cx.world.query_mut::<(&Coin, &mut Sprite)>() {
        (sprite.uv_min, sprite.uv_max) = frame_uv((time * 8.0 + coin.phase * 4.0) as usize % 4, 4);
    }
}

/// The round trip, estimated from how far the client runs ahead of the newest server state it
/// has: that is the round trip plus the two ticks of margin it keeps.
fn ping_ms(session: &ClientSession<Input>, dt: f32) -> u32 {
    let lead = session.server_tick().map_or(0, |s| session.tick().wrapping_sub(s) as i32);
    ((lead - 2).max(0) as f32 * dt * 1000.0).round() as u32
}

/// What to tell the player when not playing.
fn message(status: ClientStatus, played: bool, address: &str) -> Option<String> {
    match status {
        ClientStatus::Playing => None,
        ClientStatus::Connecting => Some(format!("Connecting to {address} ...")),
        ClientStatus::Rejected(Reason::Full) => Some("The server is full".into()),
        ClientStatus::Rejected(reason) => Some(format!("The server refused the connection ({reason:?})")),
        ClientStatus::Disconnected(_) if !played => Some(format!("Cannot reach the server at {address}")),
        ClientStatus::Disconnected(Reason::Quit) => Some("The server closed the connection".into()),
        ClientStatus::Disconnected(reason) => Some(format!("Disconnected ({reason:?})")),
    }
}

#[client_system(stage = PostUpdate)]
pub fn update_hud(cx: &mut Ctx<'_>) {
    let Some(hud) = cx.resources.get::<Hud>().map(|h| *h) else { return };
    let dt = cx.time.fixed_delta();
    let Some((session_status, tick, corrections, ping)) =
        cx.resources.get::<ClientSession<Input>>().map(|s| (s.status(), s.tick(), s.stats().corrections, ping_ms(&s, dt)))
    else {
        return;
    };
    let text = cx.resources.get::<Seen>().and_then(|seen| {
        let address = cx.resources.get::<Settings>()?.address.clone();
        message(session_status, seen.played, &address)
    });
    let mut players: Vec<(u32, String, u32)> = cx.world.query::<&Player>().iter().map(|p| (p.slot, p.display_name(), p.score)).collect();
    players.sort_by_key(|p| p.0);
    let scores: Vec<String> = players.iter().map(|(_, name, score)| format!("{name}: {score}")).collect();

    let set = |e: Entity, value: String| {
        if let Ok(mut t) = cx.world.get::<&mut Text2D>(e) {
            t.text = value;
        }
    };
    set(hud.scores, scores.join("     "));
    set(hud.status, format!("ping ~{ping} ms  |  tick {tick}  |  corrections {corrections}"));
    set(hud.message, text.map_or_else(String::new, |t| format!("{t}  -  Esc quits")));
}

#[client_system]
pub fn quit_on_escape(cx: &mut Ctx<'_>) {
    if cx.input.pressed(KeyCode::Escape) {
        cx.commands.quit();
    }
}

/// Track what is seen; in a headless run, print it and quit when done or cut off.
#[client_system(stage = PostUpdate)]
pub fn report(cx: &mut Ctx<'_>) {
    let Some((status, tick, stats, avatar)) =
        cx.resources.get::<ClientSession<Input>>().map(|s| (s.status(), s.tick(), s.stats(), s.avatar()))
    else {
        return;
    };
    let now = cx.time.elapsed();
    let own = avatar.and_then(|e| cx.world.get::<&Player>(e).ok().map(|p| p.slot));
    let players: Vec<(u32, String, u32, Vec2)> =
        cx.world.query::<(&Player, &Transform)>().iter().map(|(p, t)| (p.slot, p.display_name(), p.score, t.position)).collect();
    let Some(mut seen) = cx.resources.remove::<Seen>() else { return };
    let Some(settings) = cx.resources.get::<Settings>() else { return };
    if status == ClientStatus::Playing {
        if !seen.played && settings.headless {
            println!("playing tick={tick}");
        }
        seen.played = true;
        for (slot, name, score, at) in players {
            let entry = seen.players.entry(slot).or_insert_with(|| (String::new(), 0, 0.0, at));
            entry.2 += entry.3.distance(at);
            (entry.0, entry.1, entry.3) = (name, score, at);
        }
    }

    let total: u32 = seen.players.values().map(|p| p.1).sum();
    if settings.until_coins > 0 && total >= settings.until_coins {
        seen.done_since.get_or_insert(now);
    }
    let done = seen.done_since.is_some_and(|t| now - t >= LINGER) || (settings.seconds > 0.0 && now >= settings.seconds);
    let cut = matches!(status, ClientStatus::Rejected(_) | ClientStatus::Disconnected(_));
    if settings.headless && (done || cut) {
        for (slot, (name, score, walked, _)) in &seen.players {
            println!("player slot={slot} name={name} score={score} walked={walked:.0} own={}", own == Some(*slot));
        }
        println!("end tick={tick} snapshots={} corrections={}", stats.snapshots, stats.corrections);
        if let (true, Some(text)) = (cut && !done, message(status, seen.played, &settings.address)) {
            println!("error: {text}");
            settings.failed.0.store(true, Ordering::Relaxed);
        }
        cx.commands.quit();
    }
    drop(settings);
    cx.resources.insert(seen);
}
