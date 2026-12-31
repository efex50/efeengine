//! **Adana 1.6** — Classic Counter-Strike 1.6 inspired 3D tactical FPS on `efeengine`.
//!
//! - Offline vs Bots AND Authoritative WebSocket Multiplayer (with server-side bots).
//! - Two modes: **Defuse** (C4 plant/defuse, CS 1.6 economy & buy menu) and **Deathmatch**.
//! - Two classic maps: **de_dust2** and **cs_assault** (normal-mapped PBR textures).
//! - Native (SDL3 + wgpu) and Web (wasm32 + WebGPU/WebGL2 + Pointer Lock).

#[cfg(feature = "client")]
pub mod assets;
#[cfg(feature = "client")]
pub mod client;
pub mod map;
pub mod protocol;
#[cfg(all(feature = "server", not(target_family = "wasm")))]
pub mod server;
pub mod sim;
pub mod weapons;
#[cfg(all(feature = "client", target_family = "wasm"))]
pub mod web;

use std::sync::Arc;

use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::{Channel, Transport, TransportError, TransportEvent};
use efeengine_multiplayer::{Config, NetAppExt, NetError, PeerId, Replicate, Role, SimStep};
use efeengine_physics3d::Physics3D;

use crate::map::ActiveMap;
use crate::protocol::{
    NetGrenade, NetMatch, NetPlayer, PHASE_FREEZE, PlayerBody, PlayerInput,
    step_player_movement_physics,
};
use crate::sim::SimState;
use crate::weapons::WeaponId;

/// Shared multiplayer handshake config. Bump `game` whenever wire `PlayerInput` changes.
pub fn net_config(max_players: usize) -> Config {
    Config {
        game: "adana_1_6_v1".into(),
        scene: "adana".into(),
        max_clients: max_players,
        ..Config::default()
    }
}

/// Shared movement simulation run on the server for every human client and on each client
/// for local movement prediction + reconciliation.
pub fn simulate(step: &mut SimStep<'_, PlayerInput>) {
    let frozen = step
        .world
        .query::<&NetMatch>()
        .iter()
        .next()
        .is_some_and(|m| m.phase == PHASE_FREEZE);

    let (weapon, alive, slot) = match step.world.get::<&NetPlayer>(step.entity) {
        Ok(p) => (p.weapon_id(), p.alive != 0, p.slot),
        Err(_) => (WeaponId::Knife, true, 0),
    };

    {
        let physics = step.resources.get::<Physics3D>();
        if let Some(map) = step.resources.get::<ActiveMap>()
            && let Ok(mut body) = step.world.get::<&mut PlayerBody>(step.entity)
        {
            step_player_movement_physics(
                &mut body,
                step.input,
                weapon,
                frozen,
                alive,
                step.dt,
                &map,
                physics.as_deref(),
            );
        }
    }

    // On the authoritative server, cache the validated input so combat/buy/bomb systems read it.
    let is_server = step.resources.get::<Role>().is_some_and(|r| *r == Role::Server);
    if is_server && slot != 0
        && let Some(sim) = step.resources.get_mut::<SimState>()
    {
        sim.aux.entry(slot).or_default().last_input = step.input.clone();
    }
}

/// Register identical replication schemas and prediction simulation on both client and server.
pub fn register_net(engine: &mut Engine) -> Result<(), NetError> {
    engine.replicate::<PlayerBody>(Replicate::PREDICTED.interpolated())?;
    engine.replicate::<NetPlayer>(Replicate::LATEST)?;
    engine.replicate::<NetMatch>(Replicate::LATEST)?;
    engine.replicate::<NetGrenade>(Replicate::LATEST)?;
    engine.set_simulation::<PlayerInput>(simulate)?;
    Ok(())
}

/// A no-op transport used while the client is on the Main Menu or playing Offline vs Bots.
#[derive(Default)]
pub struct IdleTransport;

impl Transport for IdleTransport {
    fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
        Ok(None)
    }

    fn send(&mut self, _peer: PeerId, _channel: Channel, _data: Arc<[u8]>) -> Result<(), TransportError> {
        Ok(())
    }

    fn disconnect(&mut self, _peer: PeerId) -> Result<(), TransportError> {
        Ok(())
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
}
