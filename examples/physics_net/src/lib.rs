//! Small 3D multiplayer physics example using `efeengine-net-physics` (`dim3`).
//!
//! * Shared (both sides): static level geometry (`level_parts` / `static_world`), motor config,
//!   replicated components (`Player`, `PushBox`), the [`simulate`] callback running
//!   [`predict_character_3d`], and [`JumpFx`] guarded by [`SimStep::effect`].
//! * `server`: authoritative `Physics3D` simulation of dynamic boxes, player kinematic proxies,
//!   input validation, and the teleport pad.
//! * `client`: predicts the local character against [`StaticCollision3d`], interpolates remote
//!   players and dynamic boxes (no `Physics3DPlugin` on clients), and renders via `Render3D`.

use std::time::Duration;

use efeengine_core::math::{Quat, Vec3, vec3};
use efeengine_core::prelude::*;
use efeengine_multiplayer::{Config, NetAppExt, NetError, Replicate, SimStep, hybrid_system, register_systems};
use efeengine_net_physics::{
    CharacterInput3d, CharacterMotor3d, CharacterMotorConfig3d, NetPhysicsConfig, StaticCollider3d, StaticCollision3d, geometry_digest_3d,
    predict_character_3d,
};
use efeengine_physics3d::{Collider3D, Physics3DConfig};

#[cfg(not(target_family = "wasm"))]
pub mod cli;
#[cfg(feature = "client")]
pub mod client;
#[cfg(all(feature = "server", not(target_family = "wasm")))]
pub mod server;
#[cfg(all(feature = "client", target_family = "wasm"))]
mod web;

pub const FIXED_DT: f64 = 1.0 / 60.0;
pub const NAME_LEN: usize = 12;
pub const ARENA_HALF: f32 = 12.0;
pub const CHAR_HALF_HEIGHT: f32 = 0.55;
pub const CHAR_RADIUS: f32 = 0.35;
pub const CHAR_CENTER_Y: f32 = CHAR_HALF_HEIGHT + CHAR_RADIUS;
pub const BOX_HALF: f32 = 0.45;
pub const TELEPORT_POS: Vec3 = Vec3::new(0.0, 0.0, -7.5);
pub const TELEPORT_RADIUS: f32 = 1.15;
pub const TELEPORT_DEST: Vec3 = Vec3::new(0.0, CHAR_CENTER_Y + 0.05, 5.5);
pub const GEOMETRY_EPOCH: u32 = 1;

/// Initial dynamic box spawn positions (in front of players so they can push them right away).
pub const BOX_SPAWNS: [Vec3; 3] = [Vec3::new(0.0, BOX_HALF, -1.5), Vec3::new(1.3, BOX_HALF, -2.0), Vec3::new(-1.3, BOX_HALF, -2.0)];

/// Kind of static level part (drives mesh color on clients).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    Floor,
    Wall,
    Stair,
    Ramp,
    Landing,
}

/// One static piece shared identically by server `Physics3D`, [`StaticCollision3d`], and client visuals.
#[derive(Clone, Copy, Debug)]
pub struct LevelPart {
    pub id: u64,
    pub position: Vec3,
    pub rotation: Quat,
    pub half_extents: Vec3,
    pub kind: PartKind,
}

/// Shared arena layout: flat floor, perimeter walls, 5-step stairs (-X), walkable ramp (+X), and landings.
pub fn level_parts() -> Vec<LevelPart> {
    let run = 3.0_f32;
    let rise = 1.4_f32;
    let angle = rise.atan2(run);
    let ramp_hz = run.hypot(rise) * 0.5;
    let ramp_hy = 0.25_f32;
    let ramp_normal = vec3(0.0, angle.cos(), angle.sin());
    let ramp_center = vec3(4.5, rise * 0.5, -3.1) - ramp_normal * ramp_hy;

    vec![
        // Floor (`y = 0` top surface).
        LevelPart {
            id: 1,
            position: vec3(0.0, -0.5, 0.0),
            rotation: Quat::IDENTITY,
            half_extents: vec3(ARENA_HALF, 0.5, ARENA_HALF),
            kind: PartKind::Floor,
        },
        // Perimeter walls (tall enough that players cannot jump out of the arena).
        LevelPart {
            id: 2,
            position: vec3(0.0, 1.8, -ARENA_HALF - 0.25),
            rotation: Quat::IDENTITY,
            half_extents: vec3(ARENA_HALF + 0.5, 1.8, 0.25),
            kind: PartKind::Wall,
        },
        LevelPart {
            id: 3,
            position: vec3(0.0, 1.8, ARENA_HALF + 0.25),
            rotation: Quat::IDENTITY,
            half_extents: vec3(ARENA_HALF + 0.5, 1.8, 0.25),
            kind: PartKind::Wall,
        },
        LevelPart {
            id: 4,
            position: vec3(-ARENA_HALF - 0.25, 1.8, 0.0),
            rotation: Quat::IDENTITY,
            half_extents: vec3(0.25, 1.8, ARENA_HALF),
            kind: PartKind::Wall,
        },
        LevelPart {
            id: 5,
            position: vec3(ARENA_HALF + 0.25, 1.8, 0.0),
            rotation: Quat::IDENTITY,
            half_extents: vec3(0.25, 1.8, ARENA_HALF),
            kind: PartKind::Wall,
        },
        // 5-step stairs along -Z at x = -4.5 (each rise 0.28 m < step_height 0.35 m).
        LevelPart {
            id: 10,
            position: vec3(-4.5, 0.14, -2.0),
            rotation: Quat::IDENTITY,
            half_extents: vec3(1.5, 0.14, 0.4),
            kind: PartKind::Stair,
        },
        LevelPart {
            id: 11,
            position: vec3(-4.5, 0.28, -2.8),
            rotation: Quat::IDENTITY,
            half_extents: vec3(1.5, 0.28, 0.4),
            kind: PartKind::Stair,
        },
        LevelPart {
            id: 12,
            position: vec3(-4.5, 0.42, -3.6),
            rotation: Quat::IDENTITY,
            half_extents: vec3(1.5, 0.42, 0.4),
            kind: PartKind::Stair,
        },
        LevelPart {
            id: 13,
            position: vec3(-4.5, 0.56, -4.4),
            rotation: Quat::IDENTITY,
            half_extents: vec3(1.5, 0.56, 0.4),
            kind: PartKind::Stair,
        },
        LevelPart {
            id: 14,
            position: vec3(-4.5, 0.70, -6.0),
            rotation: Quat::IDENTITY,
            half_extents: vec3(1.5, 0.70, 1.2),
            kind: PartKind::Landing,
        },
        // Walkable ~25-degree ramp along -Z at x = +4.5.
        LevelPart {
            id: 20,
            position: ramp_center,
            rotation: Quat::from_rotation_x(angle),
            half_extents: vec3(1.5, ramp_hy, ramp_hz),
            kind: PartKind::Ramp,
        },
        LevelPart {
            id: 21,
            position: vec3(4.5, 0.70, -6.0),
            rotation: Quat::IDENTITY,
            half_extents: vec3(1.5, 0.70, 1.4),
            kind: PartKind::Landing,
        },
    ]
}

/// Convert [`level_parts`] into sorted static colliders for [`StaticCollision3d`].
pub fn level_colliders() -> Vec<StaticCollider3d> {
    level_parts()
        .into_iter()
        .map(|p| {
            let h = p.half_extents;
            StaticCollider3d::new(p.id, p.position, Collider3D::cuboid(h.x, h.y, h.z)).with_rotation(p.rotation)
        })
        .collect()
}

/// Build the immutable static collision world shared by server and predicting clients.
pub fn static_world() -> StaticCollision3d {
    StaticCollision3d::new(Physics3DConfig::default(), GEOMETRY_EPOCH, level_colliders()).expect("valid static arena")
}

/// Shared 3D character motor settings.
pub fn motor_config() -> CharacterMotorConfig3d {
    CharacterMotorConfig3d::meters()
}

/// Shared `NetPhysicsConfig` for `NetPhysics3dPlugin`.
pub fn net_physics_config() -> NetPhysicsConfig {
    NetPhysicsConfig::predict_local_character().with_teleport_distance(6.0).with_correction_time(Duration::from_millis(80))
}

/// Shared multiplayer config carrying the 3D geometry & motor digest for handshake validation.
pub fn net_config(max_players: usize) -> Config {
    let world = static_world();
    let motor = motor_config();
    Config { max_clients: max_players, interpolation_delay: 4..=12, content: vec![geometry_digest_3d(&world, &motor)], ..Config::default() }
}

/// Spawn position for player `slot` (facing `-Z` toward the boxes, stairs, ramp, and teleport pad).
pub fn spawn_for_slot(slot: u32) -> Vec3 {
    let offsets = [-1.5_f32, 1.5, -3.5, 3.5, -5.5, 5.5, -7.5, 7.5];
    let x = offsets[(slot as usize) % offsets.len()];
    let z = 3.0 + ((slot as usize / offsets.len()) as f32) * 1.5;
    vec3(x, CHAR_CENTER_Y, z)
}

/// Replicated player metadata.
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct Player {
    pub slot: u32,
    pub teleports: u32,
    pub name: [u8; NAME_LEN],
}

impl Player {
    pub fn display_name(&self) -> String {
        let name: String = self.name.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
        if name.is_empty() { format!("player{}", self.slot + 1) } else { name }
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

/// Marker identifying a server-simulated dynamic box replicated via `NetworkPose3d`.
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct PushBox {
    pub index: u32,
}

/// One-shot jump side-effect counter/flag incremented strictly inside [`SimStep::effect`].
///
/// Because [`SimStep::effect`] skips replay ticks, replays after server corrections never trigger
/// duplicate jump sounds or double-count jumps.
#[derive(Debug, Clone, Default)]
pub struct JumpFx {
    pub count: u64,
    pub pending_sound: bool,
}

/// Fixed steps since this engine started.
#[derive(Debug, Clone, Copy, Default)]
pub struct Clock(pub u64);

/// Shared per-player simulation callback executed identically on server and predicting client.
pub fn simulate(step: &mut SimStep<'_, CharacterInput3d>) {
    let Some(mcfg) = step.resources.get::<CharacterMotorConfig3d>().map(|c| *c) else { return };
    let Ok(mut motor) = step.world.get::<&mut CharacterMotor3d>(step.entity).map(|m| *m) else { return };
    let col_res = step.resources.get::<StaticCollision3d>();
    let Some(collision) = col_res.as_deref() else { return };
    let res = predict_character_3d(&mut motor, *step.input, collision, &mcfg, step.dt);
    drop(col_res);
    if let Ok(mut slot) = step.world.get::<&mut CharacterMotor3d>(step.entity) {
        *slot = motor;
    }
    if res.jumped {
        step.effect(|r| {
            if let Some(fx) = r.get_mut::<JumpFx>() {
                fx.count += 1;
                fx.pending_sound = true;
            }
        });
    }
}

#[hybrid_system(fixed, access = Access::new().res_mut::<Clock>())]
pub fn tick_clock(cx: &ParCtx<'_>) {
    cx.res_mut::<Clock>().0 += 1;
}

/// Register shared resources, replicated components, simulation callback, and hybrid systems.
/// Call **after** `MultiplayerPlugin` and `NetPhysics3dPlugin`.
pub fn register(engine: &mut Engine) -> Result<(), NetError> {
    engine.replicate::<Player>(Replicate::default())?;
    engine.replicate::<PushBox>(Replicate::default())?;
    engine.insert_resource(static_world());
    engine.insert_resource(motor_config());
    engine.insert_resource(JumpFx::default());
    engine.insert_resource(Clock::default());
    engine.set_simulation::<CharacterInput3d>(simulate)?;
    register_systems!(engine, [tick_clock]);
    Ok(())
}
