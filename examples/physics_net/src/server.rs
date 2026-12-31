//! Authoritative server: Physics3D simulation of dynamic boxes, kinematic player proxies,
//! input validation, and the teleport pad. No renderer or windowing dependency.

use std::f32::consts::PI;
use std::io::Write;
use std::net::SocketAddr;

use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::tcp::TcpServer;
use efeengine_multiplayer::transport::udp::{UdpConfig, UdpTransport};
use efeengine_multiplayer::transport::websocket::{WebSocketConfig, WebSocketServer};
use efeengine_multiplayer::{
    InputInfo, MultiplayerPlugin, NetAppExt, PeerId, Replicated, ServerSession, Transport, register_systems, server_system,
};
use efeengine_net_physics::{
    CharacterInput3d, CharacterMotor3d, NetPhysics3dPlugin, NetworkBody, NetworkPose3d, PredictedCharacter, sync_character_proxy_3d,
    teleport_body_3d,
};
use efeengine_physics3d::{Collider3D, Physics3D, Physics3DPlugin, RigidBody3D};

use crate::{
    BOX_HALF, BOX_SPAWNS, CHAR_HALF_HEIGHT, CHAR_RADIUS, Player, PushBox, TELEPORT_DEST, TELEPORT_POS, TELEPORT_RADIUS, level_parts,
    net_config, net_physics_config, spawn_for_slot,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tcp,
    Udp,
    Ws,
}

impl Kind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "tcp" => Ok(Self::Tcp),
            "udp" => Ok(Self::Udp),
            "ws" => Ok(Self::Ws),
            other => Err(format!("unknown transport {other:?} (available: tcp, udp, ws)")),
        }
    }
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

pub struct Options {
    pub kind: Kind,
    pub listen: SocketAddr,
    pub max_players: usize,
    /// Quit after this long; 0 = run until killed.
    pub seconds: f64,
}

/// Tracks the last discontinuity counter applied to the player's Rapier kinematic proxy so a
/// teleport repositions the proxy instantaneously instead of sweeping across the arena.
#[derive(Debug, Default)]
struct ProxyState(u32);

struct Deadline(f64);

/// Flush a single line to stdout so tests reading over a pipe see it immediately.
pub fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

/// Range check for untrusted client inputs.
pub fn check_input(input: &mut CharacterInput3d) -> bool {
    if !input.move_x.is_finite() || !input.move_z.is_finite() || !input.yaw.is_finite() {
        return false;
    }
    if input.move_x.abs() > 1.01 || input.move_z.abs() > 1.01 || input.yaw.abs() > PI + 1e-3 {
        return false;
    }
    input.move_x = input.move_x.clamp(-1.0, 1.0);
    input.move_z = input.move_z.clamp(-1.0, 1.0);
    true
}

/// Set up a server engine listening on `options.listen` and return the bound address.
pub fn setup(engine: &mut Engine, options: &Options) -> Result<SocketAddr, String> {
    let failed = |e: &dyn std::fmt::Display| format!("cannot listen on {} ({}): {e}", options.listen, options.kind);
    match options.kind {
        Kind::Tcp => {
            let transport = TcpServer::listen(options.listen).map_err(|e| failed(&e))?;
            let addr = transport.local_addr().map_err(|e| failed(&e))?;
            setup_with(engine, transport, options)?;
            Ok(addr)
        }
        Kind::Udp => {
            let transport = UdpTransport::listen(options.listen, UdpConfig::default()).map_err(|e| failed(&e))?;
            let addr = transport.local_addr().map_err(|e| failed(&e))?;
            setup_with(engine, transport, options)?;
            Ok(addr)
        }
        Kind::Ws => {
            let transport = WebSocketServer::bind(options.listen, WebSocketConfig::default()).map_err(|e| failed(&e))?;
            let addr = transport.local_addr().map_err(|e| failed(&e))?;
            setup_with(engine, transport, options)?;
            Ok(addr)
        }
    }
}

/// Set up a server engine over a caller-supplied transport (used by virtual-network tests).
pub fn setup_with(engine: &mut Engine, transport: impl Transport + 'static, options: &Options) -> Result<(), String> {
    engine.add_plugin(Physics3DPlugin::new()).map_err(|e| e.to_string())?;
    engine
        .add_plugin(MultiplayerPlugin::<CharacterInput3d>::server(transport, net_config(options.max_players)))
        .map_err(|e| e.to_string())?;
    engine.add_plugin(NetPhysics3dPlugin::new(net_physics_config())).map_err(|e| e.to_string())?;
    crate::register(engine).map_err(|e| e.to_string())?;

    spawn_arena(engine);
    if options.seconds > 0.0 {
        engine.insert_resource(Deadline(options.seconds));
    }
    engine.on_join::<CharacterInput3d>(join).map_err(|e| e.to_string())?;
    engine
        .on_leave::<CharacterInput3d>(|engine, peer, avatar| {
            say(&format!("leave client={}", peer.0));
            let _ = engine.world_mut().despawn(avatar);
        })
        .map_err(|e| e.to_string())?;
    engine
        .set_input_validator::<CharacterInput3d>(|_info: &InputInfo<'_, CharacterInput3d>, input| check_input(input))
        .map_err(|e| e.to_string())?;

    register_systems!(engine, [check_teleport_pad, sync_player_proxies, stop_at_deadline]);
    Ok(())
}

fn spawn_arena(engine: &mut Engine) {
    let world = engine.world_mut();
    for part in level_parts() {
        let mut t = Transform3D::from_position(part.position);
        t.set_rotation(part.rotation);
        let h = part.half_extents;
        world.spawn((t, RigidBody3D::fixed(), Collider3D::cuboid(h.x, h.y, h.z)));
    }
    for (idx, pos) in BOX_SPAWNS.iter().copied().enumerate() {
        world.spawn((
            Replicated,
            NetworkBody,
            NetworkPose3d::default(),
            Transform3D::from_position(pos),
            RigidBody3D::dynamic(),
            Collider3D::cuboid(BOX_HALF, BOX_HALF, BOX_HALF).with_mass(3.0).with_friction(0.45),
            PushBox { index: idx as u32 },
        ));
    }
}

fn join(engine: &mut Engine, peer: PeerId) -> Entity {
    let world = engine.world_mut();
    let taken: Vec<u32> = world.query_mut::<&Player>().into_iter().map(|p| p.slot).collect();
    let slot = (0..).find(|s| !taken.contains(s)).unwrap_or(0);
    let pos = spawn_for_slot(slot);
    say(&format!("join client={} slot={slot}", peer.0));
    world.spawn((
        Replicated,
        PredictedCharacter,
        CharacterMotor3d::at(pos),
        Transform3D::from_position(pos),
        RigidBody3D::kinematic_position(),
        Collider3D::capsule_y(CHAR_HALF_HEIGHT, CHAR_RADIUS),
        Player { slot, teleports: 0, name: [0; crate::NAME_LEN] },
        ProxyState::default(),
    ))
}

/// Authoritative teleport pad: when a player steps onto `TELEPORT_POS`, teleport them cleanly
/// (bumping `discontinuity` so predicting clients snap with zero visual offset).
#[server_system(fixed, order = order::PHYSICS - 20)]
pub fn check_teleport_pad(cx: &mut Ctx<'_>) {
    let avatars: Vec<Entity> = match cx.resources.get::<ServerSession<CharacterInput3d>>() {
        Some(session) => session.clients().filter_map(|c| session.avatar(c)).collect(),
        None => return,
    };
    for e in avatars {
        let should_tp = cx.world.get::<&CharacterMotor3d>(e).ok().is_some_and(|m| {
            let p = m.position_vec();
            let horiz = Vec2::new(p.x - TELEPORT_POS.x, p.z - TELEPORT_POS.z).length();
            horiz <= TELEPORT_RADIUS && p.y <= 1.8
        });
        if !should_tp {
            continue;
        }
        if let Ok(mut motor) = cx.world.get::<&mut CharacterMotor3d>(e) {
            motor.teleport_with_yaw(TELEPORT_DEST, 0.0, true);
        }
        if let Ok(mut player) = cx.world.get::<&mut Player>(e) {
            player.teleports += 1;
            say(&format!("teleport slot={} count={}", player.slot, player.teleports));
        }
    }
}

/// Drive each player's server-side kinematic proxy from the authoritative motor pose so dynamic
/// boxes can be pushed without double-integrating movement.
#[server_system(fixed, order = order::PHYSICS - 10)]
pub fn sync_player_proxies(cx: &mut Ctx<'_>) {
    let items: Vec<(Entity, CharacterMotor3d, u32)> =
        cx.world.query::<(Entity, &CharacterMotor3d, &ProxyState)>().iter().map(|(e, m, p)| (e, *m, p.0)).collect();
    if items.is_empty() {
        return;
    }
    let Some(mut physics) = cx.resources.remove::<Physics3D>() else { return };
    for (e, motor, last_disc) in items {
        if motor.discontinuity != last_disc {
            let _ = teleport_body_3d(cx.world, Some(&mut physics), e, motor.position_vec(), motor.rotation_quat(), true);
            if let Ok(mut proxy) = cx.world.get::<&mut ProxyState>(e) {
                proxy.0 = motor.discontinuity;
            }
        } else {
            let _ = sync_character_proxy_3d(cx.world, &mut physics, e, &motor);
        }
    }
    cx.resources.insert(physics);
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
    fn check_input_rejects_bad_values() {
        let mut ok = CharacterInput3d { move_x: 0.5, move_z: -1.0, yaw: 1.0, jump_held: true, jump_pressed: false };
        assert!(check_input(&mut ok));
        for bad in [
            CharacterInput3d { move_x: 2.0, ..Default::default() },
            CharacterInput3d { move_z: f32::NAN, ..Default::default() },
            CharacterInput3d { yaw: 10.0, ..Default::default() },
            CharacterInput3d { yaw: f32::INFINITY, ..Default::default() },
        ] {
            let mut b = bad;
            assert!(!check_input(&mut b));
        }
    }
}
