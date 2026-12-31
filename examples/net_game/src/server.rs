//! The authoritative side: joins, input checks, coins and scores.

use std::collections::BTreeMap;
use std::io::Write;
use std::net::SocketAddr;

use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::mux::TransportMux;
use efeengine_multiplayer::transport::tcp::TcpServer;
use efeengine_multiplayer::transport::udp::{UdpConfig, UdpTransport};
use efeengine_multiplayer::transport::websocket::{WebSocketConfig, WebSocketServer};
use efeengine_multiplayer::{
    InputInfo, MultiplayerPlugin, NET_RECEIVE, NetAppExt, PeerAuthenticator, PeerId, PeerIdentities, Replicated, ServerSession, Transport,
    register_systems, server_system,
};
use net_game_issuer::DevIssuer;

use crate::public::{PublicBound, PublicConfig, build_public_transport};
use crate::{BUTTONS, COIN_R, Clock, Coin, Dash, HALF, Input, PLAYER_R, Player};

/// Coins lying around at most.
const ON_FIELD: usize = 8;
const SPAWN_EVERY: u64 = 20;
/// Ticks between two accepted name changes of a client.
const RENAME_EVERY: u32 = 60;

pub struct Options {
    /// What to listen on, at least one.
    pub listen: Vec<Endpoint>,
    pub max_players: usize,
    /// Coins spawned in total; 0 = no end.
    pub coins: u32,
    pub seed: u32,
    /// Quit after this long; 0 = run until killed.
    pub seconds: f64,
}

/// The server's coin state.
struct Coins {
    left_to_spawn: Option<u32>,
    rng: u32,
}

impl Coins {
    /// A pseudo-random number in `-1.0..1.0` (xorshift).
    fn random(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tcp,
    Udp,
    Ws,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    pub kind: Kind,
    pub addr: SocketAddr,
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::Ws => "ws",
        })
    }
}

/// `--transport`: a comma-separated list of `kind` or `kind=address`; `listen` is the address of
/// those without one.
pub fn endpoints(list: &str, listen: SocketAddr) -> Result<Vec<Endpoint>, String> {
    list.split(',')
        .map(|item| {
            let (kind, addr) = match item.split_once('=') {
                Some((kind, addr)) => (kind, addr.parse().map_err(|e| format!("bad address {addr:?}: {e}"))?),
                None => (item, listen),
            };
            let kind = match kind {
                "tcp" => Kind::Tcp,
                "udp" => Kind::Udp,
                "ws" => Kind::Ws,
                other => return Err(format!("unknown transport {other:?} (available: tcp, udp, ws)")),
            };
            Ok(Endpoint { kind, addr })
        })
        .collect()
}

struct Deadline(f64);

/// Enforced in public mode as defense in depth on top of the admitting transports.
struct RequireAdmission {
    room_id: u64,
    rejected: Vec<PeerId>,
}

/// Keeps the optional embedded development issuer alive until the server engine drops.
struct EmbeddedIssuer(DevIssuer);

impl Drop for EmbeddedIssuer {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

/// Set up a public-mode server listening simultaneously on encrypted UDP (`renet`) and admitted
/// WebSocket (`admitted-ws`) through one [`TransportMux`] and one shared admission ledger.
pub fn setup_public(engine: &mut Engine, options: &Options, public: &PublicConfig) -> Result<PublicBound, String> {
    let (mux, bound, issuer) = build_public_transport(public, options.max_players)?;
    let config = crate::config(options.max_players);
    engine.add_plugin(MultiplayerPlugin::<Input>::server(mux, config)).map_err(|e| e.to_string())?;
    install(engine, options)?;
    install_require_admission(engine, public.room_id);
    if let Some(issuer) = issuer {
        engine.insert_resource(EmbeddedIssuer(issuer));
    }
    Ok(bound)
}

/// [`setup_public`] over a caller-supplied transport (used to test `require_admission` enforcement).
pub fn setup_public_with(engine: &mut Engine, transport: impl Transport + 'static, options: &Options, room_id: u64) -> Result<(), String> {
    if room_id == 0 {
        return Err("room_id must be non-zero in public mode".into());
    }
    setup_with(engine, transport, options)?;
    install_require_admission(engine, room_id);
    Ok(())
}

fn install_require_admission(engine: &mut Engine, room_id: u64) {
    engine.insert_resource(RequireAdmission { room_id, rejected: Vec::new() });
    // Untagged so local-mode `tests/sides.rs` sees the unchanged system list.
    engine
        .add_system(Stage::PreUpdate, |cx: &mut Ctx<'_>| {
            let pending = cx.resources.get_mut::<RequireAdmission>().map(|r| std::mem::take(&mut r.rejected)).unwrap_or_default();
            if pending.is_empty() {
                return;
            }
            cx.commands.engine_task(move |engine| {
                let Some(mut session) = engine.resources_mut().remove::<ServerSession<Input>>() else { return };
                for peer in pending {
                    session.disconnect(engine, peer);
                }
                engine.insert_resource(session);
            });
        })
        .order(NET_RECEIVE + 1)
        .name("enforce_admission");
}

/// Range check of an input: refuse what no honest client sends. The speed and the dash cooldown
/// come from [`crate::simulate`], so a client cannot move faster or elsewhere than a direction
/// of length 1 and the buttons allow.
pub fn check_input(input: &mut Input) -> bool {
    if !input.dir.is_finite() || input.dir.length() > 1.01 {
        return false;
    }
    if input.buttons & !BUTTONS != 0 {
        return false;
    }
    if input.name.iter().any(|&c| c != 0 && !c.is_ascii_graphic()) {
        return false;
    }
    input.dir = input.dir.clamp_length_max(1.0);
    true
}

fn open(endpoint: Endpoint) -> Result<(Box<dyn Transport>, SocketAddr), String> {
    let Endpoint { kind, addr } = endpoint;
    let failed = |e: &dyn std::fmt::Display| format!("cannot listen on {addr} ({kind}): {e}");
    Ok(match kind {
        Kind::Tcp => {
            let transport = TcpServer::listen(addr).map_err(|e| failed(&e))?;
            let addr = transport.local_addr().map_err(|e| failed(&e))?;
            (Box::new(transport), addr)
        }
        Kind::Udp => {
            let transport = UdpTransport::listen(addr, UdpConfig::default()).map_err(|e| failed(&e))?;
            let addr = transport.local_addr().map_err(|e| failed(&e))?;
            (Box::new(transport), addr)
        }
        Kind::Ws => {
            let transport = WebSocketServer::bind(addr, WebSocketConfig::default()).map_err(|e| failed(&e))?;
            let addr = transport.local_addr().map_err(|e| failed(&e))?;
            (Box::new(transport), addr)
        }
    })
}

/// Add the plugin over all endpoints and return the addresses they listen on.
fn listen(engine: &mut Engine, options: &Options) -> Result<Vec<Endpoint>, String> {
    let mut parts = Vec::new();
    let mut bound = Vec::new();
    for &endpoint in &options.listen {
        let (transport, addr) = open(endpoint)?;
        parts.push(transport);
        bound.push(Endpoint { addr, ..endpoint });
    }
    if parts.is_empty() {
        return Err("nothing to listen on".into());
    }
    let config = crate::config(options.max_players);
    let mut mux = TransportMux::new();
    for transport in parts {
        mux.add(transport);
    }
    engine.add_plugin(MultiplayerPlugin::<Input>::server(mux, config)).map_err(|e| e.to_string())?;
    Ok(bound)
}

/// Set up a server engine; returns what it listens on.
pub fn setup(engine: &mut Engine, options: &Options) -> Result<Vec<Endpoint>, String> {
    let bound = listen(engine, options)?;
    install(engine, options)?;
    Ok(bound)
}

/// [`setup`] over a transport of the caller's instead of `options.listen`.
pub fn setup_with(engine: &mut Engine, transport: impl Transport + 'static, options: &Options) -> Result<(), String> {
    let config = crate::config(options.max_players);
    engine.add_plugin(MultiplayerPlugin::<Input>::server(transport, config)).map_err(|e| e.to_string())?;
    install(engine, options)
}

/// The game on an engine that has the multiplayer plugin.
fn install(engine: &mut Engine, options: &Options) -> Result<(), String> {
    crate::register(engine).map_err(|e| e.to_string())?;
    engine.insert_resource(Coins { left_to_spawn: (options.coins > 0).then_some(options.coins), rng: options.seed | 1 });
    if options.seconds > 0.0 {
        engine.insert_resource(Deadline(options.seconds));
    }

    engine.on_join::<Input>(join).map_err(|e| e.to_string())?;
    engine
        .on_leave::<Input>(|engine, peer, avatar| {
            say(&format!("leave client={}", peer.0));
            let _ = engine.world_mut().despawn(avatar);
        })
        .map_err(|e| e.to_string())?;
    // The server takes one input per client and tick whatever a client sends; only renaming
    // needs a rate limit of its own.
    let mut renamed: BTreeMap<u64, u32> = BTreeMap::new();
    engine
        .set_input_validator::<Input>(move |info: &InputInfo<'_, Input>, input| {
            if !check_input(input) {
                return false;
            }
            if input.name != info.previous.name {
                match renamed.get(&info.client) {
                    Some(&at) if info.tick.wrapping_sub(at) < RENAME_EVERY => input.name = info.previous.name,
                    _ => {
                        renamed.insert(info.client, info.tick);
                    }
                }
            }
            true
        })
        .map_err(|e| e.to_string())?;
    register_systems!(engine, [spawn_coins, collect_coins, stop_at_deadline]);
    Ok(())
}

/// A line on stdout, flushed: scripts and the tests read it through a pipe.
pub fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

fn join(engine: &mut Engine, peer: PeerId) -> Entity {
    if let Some(required_room) = engine.resources().get::<RequireAdmission>().map(|r| r.room_id) {
        let authorized = engine
            .resources()
            .get::<PeerIdentities>()
            .is_some_and(|ids| ids.identity(peer).is_some_and(|id| id.permits_room(required_room)));
        if !authorized {
            if let Some(req) = engine.resources_mut().get_mut::<RequireAdmission>() {
                req.rejected.push(peer);
            }
            say(&format!("reject client={} reason=unauthorized", peer.0));
            return engine.world_mut().spawn(());
        }
    }
    let world = engine.world_mut();
    let taken: Vec<u32> = world.query_mut::<&Player>().into_iter().map(|p| p.slot).collect();
    let slot = (0..).find(|s| !taken.contains(s)).unwrap_or(0);
    let side = if slot % 2 == 0 { -1.0 } else { 1.0 };
    let row = if (slot / 2) % 2 == 0 { 0.0 } else { 0.6 };
    let start = vec2(side * HALF.x * 0.6, row * HALF.y);
    say(&format!("join client={} slot={slot}", peer.0));
    world.spawn((Transform::from_position(start), Player { slot, ..Default::default() }, Dash::default()))
}

#[server_system(fixed)]
pub fn spawn_coins(cx: &mut Ctx<'_>) {
    if !cx.resources.get::<Clock>().is_some_and(|c| c.0.is_multiple_of(SPAWN_EVERY)) {
        return;
    }
    if cx.world.query::<&Coin>().iter().count() >= ON_FIELD {
        return;
    }
    let players: Vec<Vec2> = cx.world.query::<(&Transform, &Player)>().iter().map(|(t, _)| t.position).collect();
    let Some(coins) = cx.resources.get_mut::<Coins>() else { return };
    if coins.left_to_spawn == Some(0) {
        return;
    }
    let reach = HALF - Vec2::splat(20.0);
    let mut at = vec2(coins.random(), coins.random()) * reach;
    for _ in 0..8 {
        if players.iter().all(|p| p.distance(at) > 60.0) {
            break;
        }
        at = vec2(coins.random(), coins.random()) * reach;
    }
    let phase = coins.random().abs();
    if let Some(n) = &mut coins.left_to_spawn {
        *n -= 1;
    }
    cx.world.spawn((Replicated, Transform::from_position(at), Coin { phase }));
}

#[server_system(fixed)]
pub fn collect_coins(cx: &mut Ctx<'_>) {
    // the session, not the world, says which players are alive; slot order decides a tie
    let mut players: Vec<(u32, Entity, Vec2)> = match cx.resources.get::<ServerSession<Input>>() {
        Some(session) => session
            .clients()
            .filter_map(|c| session.avatar(c))
            .filter_map(|e| Some((cx.world.get::<&Player>(e).ok()?.slot, e, cx.world.get::<&Transform>(e).ok()?.position)))
            .collect(),
        None => return,
    };
    players.sort_by_key(|p| p.0);
    let mut taken: Vec<(Entity, Entity)> = Vec::new();
    for (coin, t, _) in cx.world.query::<(Entity, &Transform, &Coin)>().iter() {
        if let Some(&(_, player, _)) = players.iter().find(|(_, _, p)| p.distance(t.position) < PLAYER_R + COIN_R) {
            taken.push((coin, player));
        }
    }
    for (coin, player) in taken {
        let _ = cx.world.despawn(coin);
        if let Ok(mut p) = cx.world.get::<&mut Player>(player) {
            p.score += 1;
            say(&format!("coin name={} score={}", p.display_name(), p.score));
        }
    }
}

#[server_system]
pub fn stop_at_deadline(cx: &mut Ctx<'_>) {
    if cx.resources.get::<Deadline>().is_some_and(|d| cx.time.elapsed() >= d.0) {
        cx.commands.quit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_out_of_range_are_refused() {
        let input = |dir| Input { dir, buttons: 0, name: crate::name_bytes("a") };
        for bad in [vec2(3.0, 0.0), vec2(1.0, 1.0), vec2(f32::NAN, 0.0), vec2(0.0, f32::INFINITY)] {
            assert!(!check_input(&mut input(bad)), "{bad}");
        }
        let mut diagonal = input(vec2(1.0, 1.0).normalize());
        assert!(check_input(&mut diagonal));
        assert!(diagonal.dir.length() <= 1.0);
        let mut control = input(Vec2::X);
        control.name[0] = 7;
        assert!(!check_input(&mut control));
        let mut buttons = input(Vec2::X);
        buttons.buttons = BUTTONS;
        assert!(check_input(&mut buttons));
        buttons.buttons = BUTTONS | 0x80;
        assert!(!check_input(&mut buttons));
    }
}
