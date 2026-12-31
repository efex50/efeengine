//! A small multiplayer arena: players run around and pick up coins the server spawns.
//!
//! * Shared (both sides): the components, the input, [`simulate`] (predicted movement, replayed
//!   by the client after a correction) and the [`tick_clock`] hybrid system.
//! * `server`: spawning, scoring and input validation ([`server`]).
//! * `client`: input, sprites and the HUD ([`client`]); in the browser the same client is the
//!   library's web build.

use efeengine_core::prelude::*;
use efeengine_multiplayer::{
    Config, NetAppExt, NetError, NetInput, Reader, Replicate, Role, SimStep, WireError, Writer, hybrid_system, register_systems,
};

pub mod address;
pub mod admission;
#[cfg(not(target_family = "wasm"))]
pub mod cli;
#[cfg(feature = "client")]
pub mod client;
#[cfg(feature = "client")]
mod hud;
#[cfg(all(feature = "server", not(target_family = "wasm")))]
pub mod public;
#[cfg(all(feature = "server", not(target_family = "wasm")))]
pub mod server;
#[cfg(feature = "client")]
mod stick;
#[cfg(feature = "client")]
mod tags;
#[cfg(all(feature = "client", target_family = "wasm"))]
mod web;

/// Half the size of the arena in world units.
pub const HALF: Vec2 = Vec2::new(240.0, 160.0);
pub const PLAYER_R: f32 = 8.0;
pub const COIN_R: f32 = 6.0;
pub const SPEED: f32 = 140.0;
pub const NAME_LEN: usize = 12;

/// Bit of [`Input::buttons`]: burst forward, if the cooldown allows.
pub const DASH: u8 = 1;
/// Every bit of [`Input::buttons`] that means something; the server refuses the others.
pub const BUTTONS: u8 = DASH;
pub const DASH_SPEED: f32 = SPEED * 3.0;
/// How long a dash lasts, and the ticks from its start to the next one.
pub const DASH_TICKS: u32 = 8;
pub const DASH_COOLDOWN: u32 = 60;

/// A connected player.
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct Player {
    /// Lowest free number: picks the start position and the colour.
    pub slot: u32,
    pub score: u32,
    /// ASCII, padded with zeros.
    pub name: [u8; NAME_LEN],
}

#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct Coin {
    /// Desynchronises the spin of the coins.
    pub phase: f32,
}

/// The cooldown of a player's dash, counted in ticks: the server and the client's prediction,
/// replays included, get the same answer from [`SimStep::tick`].
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct Dash {
    /// The first tick at which the next dash may start.
    pub ready_at: u32,
}

/// Fixed steps since this engine started.
#[derive(Debug, Clone, Copy, Default)]
pub struct Clock(pub u64);

/// What a client sends each tick: a wish to move, never a position. The name travels here
/// because inputs are the only thing a client can send.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Input {
    pub dir: Vec2,
    /// [`DASH`] while the button is held.
    pub buttons: u8,
    pub name: [u8; NAME_LEN],
}

impl NetInput for Input {
    fn encode(&self, w: &mut Writer) {
        w.f32(self.dir.x);
        w.f32(self.dir.y);
        w.u8(self.buttons);
        w.bytes(&self.name);
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self { dir: vec2(r.f32()?, r.f32()?), buttons: r.u8()?, name: r.array()? })
    }
}

/// Printable ASCII only, cut to [`NAME_LEN`].
pub fn name_bytes(name: &str) -> [u8; NAME_LEN] {
    let mut out = [0; NAME_LEN];
    for (to, c) in out.iter_mut().zip(name.bytes().filter(|c| c.is_ascii_graphic())) {
        *to = c;
    }
    out
}

impl Player {
    pub fn display_name(&self) -> String {
        let name: String = self.name.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
        if name.is_empty() { format!("player{}", self.slot + 1) } else { name }
    }
}

/// One player's step, the same on the server and in the client's prediction.
pub fn simulate(step: &mut SimStep<'_, Input>) {
    let dir = step.input.dir.clamp_length_max(1.0);
    let mut speed = SPEED;
    if let Ok(mut dash) = step.world.get::<&mut Dash>(step.entity) {
        let mut left = dash.ready_at.wrapping_sub(step.tick) as i32;
        if left <= 0 && step.input.buttons & DASH != 0 && dir != Vec2::ZERO {
            dash.ready_at = step.tick.wrapping_add(DASH_COOLDOWN);
            left = DASH_COOLDOWN as i32;
        }
        if left > (DASH_COOLDOWN - DASH_TICKS) as i32 {
            speed = DASH_SPEED;
        }
    }
    if let Ok(mut t) = step.world.get::<&mut Transform>(step.entity) {
        let limit = HALF - Vec2::splat(PLAYER_R);
        t.position = (t.position + dir * speed * step.dt).clamp(-limit, limit);
    }
    let server = step.resources.get::<Role>().is_some_and(|r| *r == Role::Server);
    if server && step.input.name != [0; NAME_LEN] {
        let changed = step.world.get::<&Player>(step.entity).is_ok_and(|p| p.name != step.input.name);
        if changed && let Ok(mut p) = step.world.get::<&mut Player>(step.entity) {
            p.name = step.input.name;
        }
    }
}

#[hybrid_system(access = Access::new().res_mut::<Clock>())]
pub fn tick_clock(cx: &ParCtx<'_>) {
    cx.res_mut::<Clock>().0 += 1;
}

/// The handshake refuses a peer whose replicated components differ. It cannot see the encoding
/// of [`Input`]: a change of that alone needs a new `game` string.
pub fn config(max_players: usize) -> Config {
    Config { game: "net_game".into(), scene: "arena".into(), max_clients: max_players, ..Config::default() }
}

/// What both sides set up after adding the multiplayer plugin.
pub fn register(engine: &mut Engine) -> Result<(), NetError> {
    engine.replicate::<Transform>(Replicate::PREDICTED.interpolated())?;
    engine.replicate::<Player>(Replicate::LATEST)?;
    engine.replicate::<Coin>(Replicate::LATEST)?;
    engine.replicate::<Dash>(Replicate::PREDICTED)?;
    engine.set_simulation::<Input>(simulate)?;
    engine.insert_resource(Clock::default());
    register_systems!(engine, [tick_clock]);
    Ok(())
}
