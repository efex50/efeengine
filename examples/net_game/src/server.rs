//! The authoritative side: joins, input checks, coins and scores.

use std::collections::BTreeMap;
use std::io::Write;
use std::net::SocketAddr;

use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::tcp::TcpServer;
use efeengine_multiplayer::{InputInfo, MultiplayerPlugin, NetAppExt, PeerId, Replicated, ServerSession, register_systems, server_system};

use crate::{COIN_R, Clock, Coin, HALF, Input, PLAYER_R, Player};

/// Coins lying around at most.
const ON_FIELD: usize = 8;
const SPAWN_EVERY: u64 = 20;
/// Ticks between two accepted name changes of a client.
const RENAME_EVERY: u32 = 60;

pub struct Options {
    pub transport: String,
    pub listen: SocketAddr,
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

struct Deadline(f64);

/// Range check of an input. The speed comes from [`crate::simulate`], so a client cannot move
/// faster or elsewhere than a direction of length 1 allows.
pub fn check_input(input: &mut Input) -> bool {
    if !input.dir.is_finite() || input.dir.length() > 1.01 {
        return false;
    }
    if input.name.iter().any(|&c| c != 0 && !c.is_ascii_graphic()) {
        return false;
    }
    input.dir = input.dir.clamp_length_max(1.0);
    true
}

/// Add the plugin for the chosen transport and return the address it listens on.
fn listen(engine: &mut Engine, options: &Options) -> Result<SocketAddr, String> {
    let config = crate::config(options.max_players);
    let text = |e: &dyn std::fmt::Display| e.to_string();
    match options.transport.as_str() {
        "tcp" => {
            let transport = TcpServer::listen(options.listen).map_err(|e| format!("cannot listen on {}: {e}", options.listen))?;
            let addr = transport.local_addr().map_err(|e| text(&e))?;
            engine.add_plugin(MultiplayerPlugin::<Input>::server(transport, config)).map_err(|e| text(&e))?;
            Ok(addr)
        }
        other => Err(format!("unknown transport {other:?} (available: tcp)")),
    }
}

/// Set up a server engine; returns the listening address.
pub fn setup(engine: &mut Engine, options: &Options) -> Result<SocketAddr, String> {
    let addr = listen(engine, options)?;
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
    Ok(addr)
}

/// A line on stdout, flushed: scripts and the tests read it through a pipe.
pub fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

fn join(engine: &mut Engine, peer: PeerId) -> Entity {
    let world = engine.world_mut();
    let taken: Vec<u32> = world.query_mut::<&Player>().into_iter().map(|p| p.slot).collect();
    let slot = (0..).find(|s| !taken.contains(s)).unwrap_or(0);
    let side = if slot % 2 == 0 { -1.0 } else { 1.0 };
    let row = if (slot / 2) % 2 == 0 { 0.0 } else { 0.6 };
    let start = vec2(side * HALF.x * 0.6, row * HALF.y);
    say(&format!("join client={} slot={slot}", peer.0));
    world.spawn((Transform::from_position(start), Player { slot, ..Default::default() }))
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
        let input = |dir| Input { dir, name: crate::name_bytes("a") };
        for bad in [vec2(3.0, 0.0), vec2(1.0, 1.0), vec2(f32::NAN, 0.0), vec2(0.0, f32::INFINITY)] {
            assert!(!check_input(&mut input(bad)), "{bad}");
        }
        let mut diagonal = input(vec2(1.0, 1.0).normalize());
        assert!(check_input(&mut diagonal));
        assert!(diagonal.dir.length() <= 1.0);
        let mut control = input(Vec2::X);
        control.name[0] = 7;
        assert!(!check_input(&mut control));
    }
}
