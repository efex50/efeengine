//! Dedicated headless WebSocket server for Adana 1.6.
//! Runs on both local LAN, Tailscale mesh VPN, and Playit.gg TCP tunnels over a single WS port,
//! supporting both native clients and browser (wasm) clients simultaneously alongside server bots.

use std::io::Write;
use std::net::SocketAddr;

use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::websocket::{WebSocketConfig, WebSocketServer};
use efeengine_multiplayer::{InputInfo, MultiplayerPlugin, NetAppExt, PeerId, register_systems, server_system};
use efeengine_physics3d::{Physics3D, Physics3DConfig, Physics3DPlugin};

use crate::map::{ActiveMap, MapPhysicsWorld};
use crate::protocol::{
    BOMB_DROPPED, FIXED_DT, MAP_DUST2, MODE_DEFUSE, NetMatch, NetPlayer, PlayerBody, PlayerInput,
    validate_input,
};
use crate::sim::{SimState, init_match, pick_balanced_team, spawn_player, step_simulation_with_physics};
use crate::{net_config, register_net};

#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub listen: SocketAddr,
    pub max_players: usize,
    pub map_id: u8,
    pub mode: u8,
    pub bots: usize,
    pub seed: u32,
    pub seconds: f64,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], 27015)),
            max_players: 16,
            map_id: MAP_DUST2,
            mode: MODE_DEFUSE,
            bots: 6,
            seed: 0xAD4A_2026,
            seconds: 0.0,
        }
    }
}

struct Deadline(f64);

pub fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

pub fn setup_server(engine: &mut Engine, opts: &ServerOptions) -> Result<SocketAddr, String> {
    let ws = WebSocketServer::bind(opts.listen, WebSocketConfig::default())
        .map_err(|e| format!("cannot bind WebSocket server on {}: {e}", opts.listen))?;
    let bound = ws.local_addr().map_err(|e| e.to_string())?;

    engine
        .add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: vec3(0.0, -20.5, 0.0) }))
        .map_err(|e| e.to_string())?;
    engine
        .add_plugin(MultiplayerPlugin::<PlayerInput>::server(ws, net_config(opts.max_players)))
        .map_err(|e| e.to_string())?;
    register_net(engine).map_err(|e| e.to_string())?;

    let map = ActiveMap::from_id(opts.map_id);
    let mut map_physics = MapPhysicsWorld::default();
    map_physics.ensure_loaded(engine.world_mut(), &map);
    if let Some(mut phys) = engine.resources_mut().remove::<Physics3D>() {
        phys.sync(engine.world());
        engine.insert_resource(phys);
    }

    let mut sim = SimState::new(opts.mode, opts.map_id, opts.bots, opts.seed);
    init_match(engine.world_mut(), &mut sim, &map);

    engine.insert_resource(map_physics);
    engine.insert_resource(map);
    engine.insert_resource(sim);
    if opts.seconds > 0.0 {
        engine.insert_resource(Deadline(opts.seconds));
    }

    engine
        .on_join::<PlayerInput>(on_client_join)
        .map_err(|e| e.to_string())?;
    engine
        .on_leave::<PlayerInput>(on_client_leave)
        .map_err(|e| e.to_string())?;
    engine
        .set_input_validator::<PlayerInput>(|_info: &InputInfo<'_, PlayerInput>, input| validate_input(input))
        .map_err(|e| e.to_string())?;

    register_systems!(engine, [server_sim_step, server_deadline]);
    Ok(bound)
}

fn on_client_join(engine: &mut Engine, peer: PeerId) -> Entity {
    let map = engine.resources().get::<ActiveMap>().map(|m| (*m).clone()).unwrap_or_else(|| ActiveMap::from_id(MAP_DUST2));
    let mut sim = engine
        .resources_mut()
        .remove::<SimState>()
        .unwrap_or_else(|| SimState::new(MODE_DEFUSE, map.id, 0, 1));
    let team = pick_balanced_team(engine.world());
    let ent = spawn_player(
        engine.world_mut(),
        &mut sim,
        &map,
        team,
        false,
        &format!("Player{}", peer.0),
    );
    let slot = engine.world().get::<&NetPlayer>(ent).map(|p| p.slot).unwrap_or(0);
    engine.insert_resource(sim);
    say(&format!("join peer={} slot={slot} team={team}", peer.0));
    ent
}

fn on_client_leave(engine: &mut Engine, peer: PeerId, avatar: Entity) {
    let mut dropped_c4: Option<Vec3> = None;
    let slot = engine.world().get::<&NetPlayer>(avatar).map(|p| p.slot).unwrap_or(0);
    if engine.world().get::<&NetPlayer>(avatar).is_ok_and(|p| p.has_c4 != 0)
        && let Ok(b) = engine.world().get::<&PlayerBody>(avatar)
    {
        dropped_c4 = Some(b.pos());
    }
    if let Some(pos) = dropped_c4 {
        for m in engine.world_mut().query_mut::<&mut NetMatch>() {
            m.bomb_state = BOMB_DROPPED;
            m.bomb_x = pos.x;
            m.bomb_y = pos.y + 0.1;
            m.bomb_z = pos.z;
        }
    }
    if let Some(sim) = engine.resources_mut().get_mut::<SimState>() {
        sim.aux.remove(&slot);
    }
    let _ = engine.world_mut().despawn(avatar);
    say(&format!("leave peer={} slot={slot}", peer.0));
}

#[server_system(fixed)]
pub fn server_sim_step(cx: &mut Ctx<'_>) {
    let Some(map) = cx.resources.get::<ActiveMap>().map(|m| (*m).clone()) else { return };
    let Some(mut sim) = cx.resources.remove::<SimState>() else { return };
    let mut physics = cx.resources.remove::<Physics3D>();
    step_simulation_with_physics(cx.world, &mut sim, &map, None, FIXED_DT as f32, physics.as_mut());
    if let Some(phys) = physics {
        cx.resources.insert(phys);
    }
    cx.resources.insert(sim);
}

#[server_system]
pub fn server_deadline(cx: &mut Ctx<'_>) {
    if cx.resources.get::<Deadline>().is_some_and(|d| cx.time.elapsed() >= d.0) {
        cx.commands.quit();
    }
}
