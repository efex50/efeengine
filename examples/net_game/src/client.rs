//! The client: input (keyboard or bot), sprites for what the server sends, and the HUD.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use efeengine_core::input::{InputEventKind, TouchPhase};
use efeengine_core::prelude::*;
use efeengine_multiplayer::protocol::Reason;
use efeengine_multiplayer::transport::admission::ws::AdmittedWebSocketClient;
#[cfg(not(target_arch = "wasm32"))]
use efeengine_multiplayer::transport::renet::{RenetClientConfig, RenetClientTransport, RenetLimits};
#[cfg(not(target_family = "wasm"))]
use efeengine_multiplayer::transport::tcp::TcpClient;
#[cfg(not(target_family = "wasm"))]
use efeengine_multiplayer::transport::udp::{UdpConfig, UdpTransport};
use efeengine_multiplayer::transport::websocket::{WebSocketClient, WebSocketConfig};
use efeengine_multiplayer::{
    ClientSession, ClientStatus, LocalInput, MultiplayerPlugin, NET_RECEIVE, Transport, client_system, register_systems,
};
use efeengine_platform::Request;
use efeengine_world_ui::{Anchor2D, Text2D, WorldUiPlugin};

use crate::admission::{
    AdmissionFailure, CredentialKind, IssuedCredential, ObservedTransport, WaitingTransport, fetch_credential, fetch_error_failure,
    normalize_issue_url,
};
use crate::hud::HudMsg;
use crate::stick::Stick;
use crate::tags::{TAG_LIFT, TAG_SIZE, name_tags};
use crate::{Clock, Coin, DASH, HALF, Input, NAME_LEN, Player};

const TILE: f32 = 16.0;
/// Ticks a bot keeps its place before it picks the next.
const WANDER_EVERY: u64 = 240;
/// A bot dashes while its target is farther than this.
const BOT_DASH_FROM: f32 = 80.0;
pub const ZOOM: f32 = 2.0;
/// Window size in pixels: the arena and the strip below it for the status line.
pub const WINDOW: (u32, u32) = (960, 680);
/// How long a headless client stays after the last coin, so that the others see it too.
const LINGER: f64 = 1.0;
const COLOURS: [[f32; 4]; 4] = [[1.0, 1.0, 1.0, 1.0], [1.0, 0.55, 0.45, 1.0], [0.55, 1.0, 0.55, 1.0], [1.0, 0.85, 0.3, 1.0]];

pub struct Options {
    /// `tcp`, `udp`, `ws`, `admitted-ws`, or native `renet`; browsers use `ws` or `admitted-ws`.
    pub transport: String,
    /// `host:port`, or a `ws://` / `wss://` URL for `ws` and `admitted-ws`; unused for `renet`.
    pub connect: String,
    pub name: String,
    /// Walk to the coins by itself.
    pub bot: bool,
    /// Headless: quit once this many coins were collected in total; 0 = never.
    pub until_coins: u32,
    /// Quit after this long; 0 = never.
    pub seconds: f64,
    /// HTTP issuer URL for `admitted-ws` and `renet`.
    pub issuer: Option<String>,
    /// Room id requested from the issuer (defaults to 1).
    pub room_id: u64,
}

/// A direction that replaces the keyboard and the bot while this resource exists (tests).
pub struct Steer(pub Vec2);

/// Set when a headless client could not finish.
#[derive(Clone, Default)]
pub struct Failed(Arc<AtomicBool>);

impl Failed {
    pub fn get(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

pub(crate) struct Settings {
    pub(crate) address: String,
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

/// What this client has seen, for the report of a headless run.
#[derive(Default)]
pub(crate) struct Seen {
    /// By slot: name, score, path length walked and last position.
    players: BTreeMap<u32, (String, u32, f32, Vec2)>,
    pub(crate) played: bool,
    done_since: Option<f64>,
}

#[cfg(not(target_family = "wasm"))]
fn resolve(address: &str) -> Result<std::net::SocketAddr, String> {
    use std::net::ToSocketAddrs;
    address
        .to_socket_addrs()
        .map_err(|e| format!("bad address {address:?}: {e}"))?
        .next()
        .ok_or_else(|| format!("{address:?} has no address"))
}

fn add<T: Transport + 'static>(engine: &mut Engine, transport: T) -> Result<(), String> {
    engine.add_plugin(MultiplayerPlugin::<Input>::client(transport, crate::config(1))).map_err(|e| e.to_string())?;
    Ok(())
}

/// Drives HTTP credential fetches for `admitted-ws` and `renet` without blocking frames.
pub(crate) struct AdmissionDriver {
    issuer_url: String,
    ws_url: String,
    kind: CredentialKind,
    account: String,
    room_id: u64,
    pending: Option<Request<IssuedCredential>>,
    waiting_failed: Option<Arc<AtomicBool>>,
    failure: Arc<Mutex<Option<AdmissionFailure>>>,
}

impl AdmissionDriver {
    fn new(issuer_url: String, ws_url: String, kind: CredentialKind, account: String, room_id: u64) -> Self {
        Self { issuer_url, ws_url, kind, account, room_id, pending: None, waiting_failed: None, failure: Arc::new(Mutex::new(None)) }
    }

    pub(crate) fn current_failure(&self) -> Option<AdmissionFailure> {
        self.failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub(crate) fn is_fetching(&self) -> bool {
        self.pending.is_some()
    }

    fn set_failure(&self, failure: AdmissionFailure) {
        *self.failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(failure);
    }

    fn clear_failure(&self) {
        *self.failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn begin_fetch(&mut self) -> WaitingTransport {
        self.clear_failure();
        if let Some(mut old) = self.pending.take() {
            old.cancel();
        }
        let flag = Arc::new(AtomicBool::new(false));
        self.waiting_failed = Some(Arc::clone(&flag));
        self.pending = Some(fetch_credential(&self.issuer_url, &self.account, self.room_id, self.kind));
        WaitingTransport::new(flag)
    }

    fn fail_pending(&mut self, failure: AdmissionFailure) {
        self.set_failure(failure);
        if let Some(flag) = self.waiting_failed.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn connect_with(&self, credential: IssuedCredential) -> Result<Box<dyn Transport>, AdmissionFailure> {
        match credential {
            IssuedCredential::Ws(ticket) => {
                let client = AdmittedWebSocketClient::connect(&self.ws_url, ticket, WebSocketConfig::default())
                    .map_err(|e| AdmissionFailure { message: format!("Cannot connect to {}: {e}", self.ws_url), auto_retry: false })?;
                Ok(Box::new(ObservedTransport::new(client, Arc::clone(&self.failure))))
            }
            #[cfg(not(target_arch = "wasm32"))]
            IssuedCredential::Renet(token) => {
                let bind = "0.0.0.0:0".parse().expect("valid ephemeral bind");
                let client = RenetClientTransport::connect(RenetClientConfig { bind, token, limits: RenetLimits::default() })
                    .map_err(|e| AdmissionFailure { message: format!("Cannot start encrypted connection: {e}"), auto_retry: false })?;
                Ok(Box::new(ObservedTransport::new(client, Arc::clone(&self.failure))))
            }
        }
    }
}

fn connect(engine: &mut Engine, options: &Options) -> Result<Option<AdmissionDriver>, String> {
    let server = &options.connect;
    let failed = |e: &dyn std::fmt::Display| format!("cannot connect to {server}: {e}");
    match options.transport.as_str() {
        "ws" => {
            add(engine, WebSocketClient::connect(&ws_url(server)).map_err(|e| failed(&e))?)?;
            Ok(None)
        }
        "admitted-ws" => {
            let issuer = options.issuer.as_deref().ok_or("--transport admitted-ws requires --issuer URL")?;
            let issuer_url = normalize_issue_url(issuer)?;
            let url = ws_url(server);
            let mut driver = AdmissionDriver::new(issuer_url, url, CredentialKind::Ws, options.name.clone(), options.room_id);
            let waiting = driver.begin_fetch();
            add(engine, waiting)?;
            Ok(Some(driver))
        }
        #[cfg(not(target_arch = "wasm32"))]
        "renet" => {
            let issuer = options.issuer.as_deref().ok_or("--transport renet requires --issuer URL")?;
            let issuer_url = normalize_issue_url(issuer)?;
            let mut driver = AdmissionDriver::new(issuer_url, String::new(), CredentialKind::Renet, options.name.clone(), options.room_id);
            let waiting = driver.begin_fetch();
            add(engine, waiting)?;
            Ok(Some(driver))
        }
        #[cfg(not(target_family = "wasm"))]
        "tcp" => {
            add(engine, TcpClient::connect(resolve(server)?).map_err(|e| failed(&e))?)?;
            Ok(None)
        }
        #[cfg(not(target_family = "wasm"))]
        "udp" => {
            add(engine, UdpTransport::connect(resolve(server)?, UdpConfig::default()).map_err(|e| failed(&e))?)?;
            Ok(None)
        }
        other => Err(format!("unknown transport {other:?} (available: tcp, udp, ws, admitted-ws, renet)")),
    }
}

fn ws_url(server: &str) -> String {
    if server.contains("://") { server.to_owned() } else { format!("ws://{server}/") }
}

/// Set up a client engine, windowed or headless.
pub fn setup(engine: &mut Engine, options: &Options, headless: bool) -> Result<Failed, String> {
    let driver = connect(engine, options)?;
    let admitted = driver.is_some();
    let display_addr = if options.transport == "renet" {
        options.issuer.as_deref().map_or_else(|| "renet".into(), |url| format!("renet via {url}"))
    } else {
        options.connect.clone()
    };
    crate::register(engine).map_err(|e| e.to_string())?;
    let failed = Failed::default();
    engine.insert_resource(Settings {
        address: display_addr,
        name: crate::name_bytes(&options.name),
        bot: options.bot,
        headless,
        until_coins: options.until_coins,
        seconds: options.seconds,
        failed: failed.clone(),
    });
    engine.insert_resource(Seen::default());
    if let Some(driver) = driver {
        engine.insert_resource(driver);
        register_systems!(engine, [poll_admission]);
    }
    register_systems!(engine, [read_input, report, quit_on_escape]);
    if !headless {
        setup_scene(engine)?;
        engine.insert_resource(Stick::default());
        register_systems!(engine, [dress, crate::hud::update_hud, fit_camera, crate::stick::read_stick, crate::stick::draw_stick]);
        if options.transport == "ws" || admitted {
            engine.insert_resource(Retry::new(ws_url(&options.connect), admitted));
            register_systems!(engine, [retry]);
        }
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
    crate::hud::setup(engine)?;
    engine.add_plugin(WorldUiPlugin).map_err(|e| e.to_string())?;
    engine.set_renderer_2d(SpriteRenderer::new());
    Ok(())
}

/// One frame of an atlas that is `frames` frames wide.
fn frame_uv(frame: usize, frames: usize) -> (Vec2, Vec2) {
    let w = 1.0 / frames as f32;
    (vec2(frame as f32 * w, 0.0), vec2((frame + 1) as f32 * w, 1.0))
}

/// Seconds between a failed connection and the next try.
const RETRY_AFTER: f64 = 5.0;

/// A lost or refused-by-the-network connection is opened again, by itself or on demand. One that
/// was playing is tried again at once: the usual cause is that the server dropped a client that
/// had stopped running (a hidden tab).
pub(crate) struct Retry {
    url: String,
    admitted: bool,
    at: Option<f64>,
    /// The last connection failed and no new one is playing yet.
    pub(crate) offline: bool,
    /// Whether retrying runs automatically on a timer (false for explicit admission refusals).
    pub(crate) auto_retry: bool,
    /// The current connection got as far as playing.
    played: bool,
}

impl Retry {
    fn new(url: String, admitted: bool) -> Self {
        Self { url, admitted, at: None, offline: false, auto_retry: true, played: false }
    }

    /// Whether to open a new connection now.
    #[cfg(test)]
    fn due(&mut self, status: ClientStatus, now: f64, asked: bool) -> bool {
        self.due_with(status, now, asked, true)
    }

    /// Like [`due`](Self::due), allowing explicit admission refusals to wait for manual retry.
    fn due_with(&mut self, status: ClientStatus, now: f64, asked: bool, auto_retry: bool) -> bool {
        match status {
            ClientStatus::Playing => {
                (self.at, self.offline, self.auto_retry, self.played) = (None, false, true, true);
                false
            }
            ClientStatus::Disconnected(_) => {
                if std::mem::take(&mut self.played) {
                    self.auto_retry = true;
                    return true;
                }
                self.offline = true;
                self.auto_retry = auto_retry;
                let due = asked || (auto_retry && now >= *self.at.get_or_insert(now + RETRY_AFTER));
                if due {
                    self.at = None;
                }
                due
            }
            _ => false,
        }
    }
}

/// Polls an in-flight HTTP credential fetch and swaps in the admitted transport once ready.
#[client_system(stage = PreUpdate, order = NET_RECEIVE - 1)]
pub fn poll_admission(cx: &mut Ctx<'_>) {
    let status = cx.resources.get::<ClientSession<Input>>().map(|s| s.status());
    let mut ready_transport: Option<Box<dyn Transport>> = None;
    if let Some(driver) = cx.resources.get_mut::<AdmissionDriver>() {
        if driver.pending.is_some() && matches!(status, Some(ClientStatus::Disconnected(_))) {
            if let Some(mut pending) = driver.pending.take() {
                pending.cancel();
            }
            driver.waiting_failed = None;
            if driver.current_failure().is_none() {
                driver.set_failure(AdmissionFailure { message: "Ticket server timed out".into(), auto_retry: true });
            }
            return;
        }
        let outcome = driver.pending.as_mut().and_then(Request::try_take);
        if let Some(outcome) = outcome {
            driver.pending = None;
            match outcome {
                Ok(credential) => match driver.connect_with(credential) {
                    Ok(transport) => {
                        driver.waiting_failed = None;
                        ready_transport = Some(transport);
                    }
                    Err(failure) => driver.fail_pending(failure),
                },
                Err(err) => driver.fail_pending(fetch_error_failure(&err)),
            }
        }
    }
    if let (Some(transport), Some(session)) = (ready_transport, cx.resources.get_mut::<ClientSession<Input>>()) {
        session.reconnect(cx.world, transport);
    }
}

#[client_system(stage = PreUpdate, order = order::LATE)]
pub fn retry(cx: &mut Ctx<'_>) {
    let Some(status) = cx.resources.get::<ClientSession<Input>>().map(|s| s.status()) else { return };
    let now = cx.time.elapsed();
    let asked = cx.input.just_pressed(KeyCode::Enter)
        || cx.input.mouse_just_pressed(MouseButton::Left)
        || cx.input.events().iter().any(|e| matches!(e.kind, InputEventKind::Touch { phase: TouchPhase::Started, .. }))
        // the button: in the browser its clicks do not reach the canvas
        || cx.events::<HudMsg>().iter().any(|m| *m == HudMsg::Retry);
    let (fetching, failure_auto_retry) = cx
        .resources
        .get::<AdmissionDriver>()
        .map_or((false, true), |d| (d.is_fetching(), d.current_failure().is_none_or(|f| f.auto_retry)));
    if fetching {
        return;
    }
    let Some(retry) = cx.resources.get_mut::<Retry>() else { return };
    let admitted = retry.admitted;
    if !retry.due_with(status, now, asked, failure_auto_retry) {
        return;
    }
    if admitted {
        let Some(waiting) = cx.resources.get_mut::<AdmissionDriver>().map(AdmissionDriver::begin_fetch) else { return };
        if let Some(session) = cx.resources.get_mut::<ClientSession<Input>>() {
            session.reconnect(cx.world, Box::new(waiting));
        }
        return;
    }
    match WebSocketClient::connect(&retry.url) {
        Ok(transport) => {
            if let Some(session) = cx.resources.get_mut::<ClientSession<Input>>() {
                session.reconnect(cx.world, Box::new(transport));
            }
        }
        Err(e) => global_warn(&format!("net_game: cannot connect: {e}")),
    }
}

/// The keyboard or touch screen, or the bot, into the input the next fixed steps send.
#[client_system(stage = PreUpdate, order = order::LATE)]
pub fn read_input(cx: &mut Ctx<'_>) {
    let Some(settings) = cx.resources.get::<Settings>() else { return };
    let (name, bot) = (settings.name, settings.bot);
    drop(settings);
    let steer = cx.resources.get::<Steer>().map(|s| s.0);
    let mut dash = false;
    let dir = if let Some(dir) = steer {
        dir
    } else if bot {
        let to_target = bot_direction(cx);
        dash = to_target.length() > BOT_DASH_FROM;
        to_target
    } else {
        let input = cx.game_input();
        let held = |a: KeyCode, b: KeyCode| f32::from(u8::from(input.pressed(a) || input.pressed(b)));
        let keys = vec2(
            held(KeyCode::D, KeyCode::Right) - held(KeyCode::A, KeyCode::Left),
            held(KeyCode::W, KeyCode::Up) - held(KeyCode::S, KeyCode::Down),
        );
        let scale = (cx.window.scale_factor as f32).max(0.01);
        // a tap can be over before the frame reads it
        dash = input.pressed(KeyCode::Space) || input.just_pressed(KeyCode::Space) || cx.resources.get::<Stick>().is_some_and(|s| s.dash());
        if keys != Vec2::ZERO { keys } else { cx.resources.get::<Stick>().map_or(Vec2::ZERO, |s| s.direction(scale)) }
    };
    let buttons = if dash { DASH } else { 0 };
    cx.resources.insert(LocalInput(Input { dir: dir.normalize_or_zero(), buttons, name }));
}

/// Where a bot walks. Only its direction goes to the server, as with a keyboard.
fn bot_direction(cx: &Ctx<'_>) -> Vec2 {
    let Some(avatar) = cx.resources.get::<ClientSession<Input>>().and_then(|s| s.avatar()) else { return Vec2::ZERO };
    let Ok(from) = cx.world.get::<&Transform>(avatar).map(|t| t.position) else { return Vec2::ZERO };
    let Ok(slot) = cx.world.get::<&Player>(avatar).map(|p| p.slot) else { return Vec2::ZERO };
    let others: Vec<(Vec2, u32)> = cx
        .world
        .query::<(Entity, &Transform, &Player)>()
        .iter()
        .filter(|(e, ..)| *e != avatar)
        .map(|(_, t, p)| (t.position, p.slot))
        .collect();
    let coins: Vec<Vec2> = cx.world.query::<(&Transform, &Coin)>().iter().map(|(t, _)| t.position).collect();
    // A new place every few seconds, at a different moment for each bot.
    let turn = cx.resources.get::<Clock>().map_or(0, |c| c.0.wrapping_add(u64::from(slot) * 37) / WANDER_EVERY);
    let spot = spread_point(slot.wrapping_add((turn % 97) as u32 * 61));
    bot_target((from, slot), &others, &coins, spot) - from
}

/// The nearest coin nobody else is closer to (the lower slot wins a tie). Without one, a bot in
/// a crowd goes to `spot`, a place of its own, so that bots do not chase one coin in a clump; with at
/// least as many coins as other players it goes for the nearest coin all the same.
fn bot_target((from, slot): (Vec2, u32), others: &[(Vec2, u32)], coins: &[Vec2], spot: Vec2) -> Vec2 {
    let nearest = |mine_only: bool| {
        coins
            .iter()
            .copied()
            .filter(|c| {
                let mine = (from.distance(*c), slot);
                !mine_only || others.iter().all(|&(at, other)| (at.distance(*c), other) > mine)
            })
            .min_by(|a, b| from.distance(*a).total_cmp(&from.distance(*b)))
    };
    let few_players = others.len() <= coins.len();
    nearest(true).or_else(|| nearest(false).filter(|_| few_players)).unwrap_or(if from.distance(spot) < 3.0 { from } else { spot })
}

/// Points spread evenly over the arena (a low-discrepancy sequence).
fn spread_point(index: u32) -> Vec2 {
    let n = index as f32 + 1.0;
    let unit = vec2((n * 0.754_877_7).fract(), (n * 0.569_840_3).fract());
    (unit * 2.0 - Vec2::ONE) * (HALF - Vec2::splat(16.0))
}

/// Keep the whole arena in view whatever the size of the window or canvas, its top at the top
/// edge: space left over is below, with the status line.
#[client_system]
pub fn fit_camera(cx: &mut Ctx<'_>) {
    let (width, height) = cx.window.size;
    let zoom = ZOOM * (width as f32 / WINDOW.0 as f32).min(height as f32 / WINDOW.1 as f32);
    if zoom > 0.0 {
        for (camera, transform) in cx.world.query_mut::<(&mut Camera, &mut Transform)>() {
            camera.zoom = zoom;
            transform.position.y = HALF.y - height as f32 / (2.0 * zoom);
        }
    }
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
        let label = Text2D { size: TAG_SIZE, color, bold: true, ..Default::default() };
        let _ = cx.world.insert(e, (sprite, label, Anchor2D::entity(e).with_offset(vec2(0.0, -TAG_LIFT))));
    }
    name_tags(cx);

    let new_coins: Vec<Entity> = cx.world.query::<(Entity, &Coin)>().without::<&Sprite>().iter().map(|(e, _)| e).collect();
    for e in new_coins {
        let _ = cx.world.insert_one(e, Sprite { layer: 1, ..Sprite::new(assets.coins) }.with_size(Vec2::splat(TILE)));
    }
    for (coin, sprite) in cx.world.query_mut::<(&Coin, &mut Sprite)>() {
        (sprite.uv_min, sprite.uv_max) = frame_uv((time * 8.0 + coin.phase * 4.0) as usize % 4, 4);
    }
}

/// A cached web build or installed app against a newer server, or the other way round. A plain
/// reload keeps a PWA's old build while the new one waits.
const OUTDATED: &str = "The game and its server are different versions. Reload to update it, or close it completely and open it again.";

/// What to tell the player when not playing, preferring a specific admission refusal when present.
pub(crate) fn message_with_failure(
    status: ClientStatus,
    played: bool,
    address: &str,
    failure: Option<&AdmissionFailure>,
    fetching: bool,
) -> Option<String> {
    if status == ClientStatus::Connecting && fetching {
        return Some("Requesting admission ticket ...".into());
    }
    if matches!(status, ClientStatus::Disconnected(_))
        && let Some(failure) = failure
    {
        return Some(failure.message.clone());
    }
    message(status, played, address)
}
pub(crate) fn message(status: ClientStatus, played: bool, address: &str) -> Option<String> {
    match status {
        ClientStatus::Playing => None,
        ClientStatus::Connecting => Some(format!("Connecting to {address} ...")),
        ClientStatus::Rejected(Reason::Full) => Some("The server is full".into()),
        ClientStatus::Rejected(Reason::Schema | Reason::Version) => Some(OUTDATED.into()),
        ClientStatus::Rejected(reason) => Some(format!("The server refused the connection ({reason:?})")),
        ClientStatus::Disconnected(_) if !played => Some(format!("Cannot reach the server at {address}")),
        ClientStatus::Disconnected(Reason::Quit) => Some("The server closed the connection".into()),
        ClientStatus::Disconnected(reason) => Some(format!("Disconnected ({reason:?})")),
    }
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
    let failure = cx.resources.get::<AdmissionDriver>().and_then(|d| d.current_failure());
    let fetching = cx.resources.get::<AdmissionDriver>().is_some_and(|d| d.is_fetching());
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
        if let (true, Some(text)) = (cut && !done, message_with_failure(status, seen.played, &settings.address, failure.as_ref(), fetching))
        {
            println!("error: {text}");
            settings.failed.0.store(true, Ordering::Relaxed);
        }
        cx.commands.quit();
    }
    drop(settings);
    cx.resources.insert(seen);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_game_is_rejoined_at_once_and_after_that_every_few_seconds() {
        let lost = ClientStatus::Disconnected(Reason::Timeout);
        let mut retry = Retry::new(String::new(), false);
        assert!(!retry.due(ClientStatus::Playing, 0.0, false));
        assert!(retry.due(lost, 1.0, false) && !retry.offline);
        assert!(!retry.due(ClientStatus::Connecting, 1.1, false));
        // that one failed
        assert!(!retry.due(lost, 1.2, false) && retry.offline);
        assert!(!retry.due(lost, 1.0 + RETRY_AFTER, false));
        assert!(retry.due(lost, 1.3 + RETRY_AFTER, false));
        assert!(!retry.due(lost, 1.4 + RETRY_AFTER, false));
        assert!(retry.due(lost, 1.5 + RETRY_AFTER, true));
    }

    #[test]
    fn an_admission_refusal_waits_for_manual_retry_and_shows_its_reason() {
        let refused = ClientStatus::Disconnected(Reason::Quit);
        let failure = AdmissionFailure { message: "Admission refused: ticket expired".into(), auto_retry: false };
        let mut retry = Retry::new(String::new(), true);
        assert_eq!(
            message_with_failure(refused, false, "ws://x", Some(&failure), false).as_deref(),
            Some("Admission refused: ticket expired")
        );
        assert!(!retry.due_with(refused, 1.0, false, false));
        assert!(retry.offline && !retry.auto_retry);
        // Never retries on timer, only on explicit user action.
        assert!(!retry.due_with(refused, 100.0, false, false));
        assert!(retry.due_with(refused, 100.1, true, false));
        // Playing again resets auto_retry so a later drop rejoins immediately.
        assert!(!retry.due_with(ClientStatus::Playing, 101.0, false, true));
        assert!(retry.auto_retry);
        assert!(retry.due_with(refused, 102.0, false, false));
    }

    #[test]
    fn a_version_mismatch_says_to_update_and_is_not_retried() {
        let mut retry = Retry::new(String::new(), false);
        for reason in [Reason::Schema, Reason::Version] {
            let status = ClientStatus::Rejected(reason);
            assert_eq!(message(status, false, "x").as_deref(), Some(OUTDATED));
            assert!(!retry.due(status, 1.0, false) && !retry.due(status, 1.0 + 2.0 * RETRY_AFTER, true));
            assert!(!retry.offline);
        }
    }

    #[test]
    fn a_bot_in_a_crowd_leaves_coins_to_those_closer() {
        let coins = [vec2(10.0, 0.0)];
        let spot = vec2(-100.0, 50.0);
        let crowd = [(vec2(8.0, 0.0), 1), (vec2(-50.0, 0.0), 2)];
        assert_eq!(bot_target((Vec2::ZERO, 0), &crowd, &coins, spot), spot);
        assert_eq!(bot_target((vec2(9.0, 0.0), 0), &crowd, &coins, spot), coins[0]);
        // alone against one, it chases the coin anyway
        assert_eq!(bot_target((Vec2::ZERO, 0), &crowd[..1], &coins, spot), coins[0]);
        // two bots on one spot: only the lower slot goes
        let twin = [(Vec2::ZERO, 0), (vec2(-50.0, 0.0), 2)];
        assert_eq!(bot_target((Vec2::ZERO, 1), &twin, &coins, spot), spot);
        for index in 0..6000 {
            assert!(spread_point(index).abs().cmple(HALF).all(), "{index}");
        }
    }
}
