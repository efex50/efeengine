//! Client: connects over TCP/UDP/WebSocket (WebSocket in the browser), predicts the local
//! character against [`StaticCollision3d`], interpolates remote players and dynamic boxes
//! (never runs `Physics3DPlugin`), and optionally renders the 3D scene via `Render3D`.

use std::collections::BTreeMap;
use std::f32::consts::PI;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use efeengine_core::math::{Mat3, Mat4, Quat, Vec3, vec3};
use efeengine_core::prelude::*;
#[cfg(not(target_family = "wasm"))]
use efeengine_multiplayer::transport::tcp::TcpClient;
#[cfg(not(target_family = "wasm"))]
use efeengine_multiplayer::transport::udp::{UdpConfig, UdpTransport};
use efeengine_multiplayer::transport::websocket::WebSocketClient;
use efeengine_multiplayer::{ClientSession, ClientStatus, LocalInput, MultiplayerPlugin, Transport, client_system, register_systems};
use efeengine_net_physics::{CharacterInput3d, CharacterMotor3d, CharacterPresenter3d, NetPhysics3dPlugin, PredictedCharacter};
use efeengine_render3d::contract::{EnvironmentLight, Geometry, MaterialAsset, ModelAsset, ModelNode, ModelPart, Sky, Sphere, Vertex};
use efeengine_render3d::{Assets3D, DirectionalLight, Render3DPlugin, Render3DSettings, ShadowLight, fixtures};

use crate::{
    BOX_HALF, BOX_SPAWNS, CHAR_HALF_HEIGHT, CHAR_RADIUS, JumpFx, NAME_LEN, PartKind, Player, PushBox, TELEPORT_POS, TELEPORT_RADIUS,
    level_parts, name_bytes, net_config, net_physics_config,
};

pub const WINDOW: (u32, u32) = (960, 640);
const TURN_SPEED: f32 = 2.0;

pub struct Options {
    /// `tcp`, `udp` or `ws`; only `ws` in the browser.
    pub transport: String,
    /// `host:port`, or a `ws://` URL for `ws`.
    pub connect: String,
    pub name: String,
    /// Drive autonomously into boxes, across the stairs/ramp, and onto the teleport pad.
    pub bot: bool,
    /// Quit after this long; 0 = never.
    pub seconds: f64,
}

/// Optional input override used by automated virtual-network tests.
pub struct Steer(pub CharacterInput3d);

/// Set when a headless client disconnects or is rejected before finishing.
#[derive(Clone, Default)]
pub struct Failed(Arc<AtomicBool>);

impl Failed {
    pub fn get(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

struct Settings {
    _name: [u8; NAME_LEN],
    bot: bool,
    headless: bool,
    seconds: f64,
    failed: Failed,
}

#[derive(Default)]
struct ViewState {
    yaw: f32,
    jump_was_down: bool,
    bot_tick: u32,
    played: bool,
    players: BTreeMap<u32, (Vec3, f32, u32)>,
    boxes: BTreeMap<u32, (Vec3, f32)>,
    sound_events: u64,
}

#[derive(Clone, Copy)]
struct Look {
    player_self: MeshHandle,
    player_other: MeshHandle,
    push_box: MeshHandle,
    camera: Entity,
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

/// Set up a client engine connecting over the transport described in `options`.
pub fn setup(engine: &mut Engine, options: &Options, headless: bool) -> Result<Failed, String> {
    match options.transport.as_str() {
        #[cfg(not(target_family = "wasm"))]
        "tcp" => {
            let transport = TcpClient::connect(resolve(&options.connect)?).map_err(|e| e.to_string())?;
            setup_with(engine, transport, options, headless)
        }
        #[cfg(not(target_family = "wasm"))]
        "udp" => {
            let transport = UdpTransport::connect(resolve(&options.connect)?, UdpConfig::default()).map_err(|e| e.to_string())?;
            setup_with(engine, transport, options, headless)
        }
        "ws" => {
            let url = if options.connect.starts_with("ws://") || options.connect.starts_with("wss://") {
                options.connect.clone()
            } else {
                format!("ws://{}", options.connect)
            };
            let transport = WebSocketClient::connect(&url).map_err(|e| e.to_string())?;
            setup_with(engine, transport, options, headless)
        }
        other => Err(format!("unknown transport {other:?}")),
    }
}

/// Set up a client engine over a caller-supplied transport (used by virtual-network tests).
pub fn setup_with(engine: &mut Engine, transport: impl Transport + 'static, options: &Options, headless: bool) -> Result<Failed, String> {
    engine.add_plugin(MultiplayerPlugin::<CharacterInput3d>::client(transport, net_config(1))).map_err(|e| e.to_string())?;
    engine.add_plugin(NetPhysics3dPlugin::new(net_physics_config())).map_err(|e| e.to_string())?;
    crate::register(engine).map_err(|e| e.to_string())?;

    let failed = Failed::default();
    engine.insert_resource(Settings {
        _name: name_bytes(&options.name),
        bot: options.bot,
        headless,
        seconds: options.seconds,
        failed: failed.clone(),
    });
    engine.insert_resource(ViewState::default());

    if !headless {
        engine.add_plugin(Render3DPlugin::default()).map_err(|e| e.to_string())?;
        let look = build_scene(engine);
        engine.insert_resource(look);
        register_systems!(engine, [attach_visuals, update_camera]);
    }

    register_systems!(engine, [mark_local_avatar, read_input, consume_jump_fx, track_state]);
    Ok(failed)
}

fn mat(color: [f32; 3], roughness: f32) -> MaterialAsset {
    MaterialAsset { base_color: [color[0], color[1], color[2], 1.0], metallic: 0.0, roughness, ..MaterialAsset::default() }
}

fn model_of(geometry: Geometry, material: MaterialAsset) -> ModelAsset {
    ModelAsset {
        geometries: vec![geometry],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![material],
        ..ModelAsset::default()
    }
}

fn scaled_cube(hx: f32, hy: f32, hz: f32) -> Geometry {
    let mut g = fixtures::cube();
    for v in &mut g.vertices {
        v.position = [v.position[0] * hx * 2.0, v.position[1] * hy * 2.0, v.position[2] * hz * 2.0];
    }
    g.bounds = Sphere::of(&g.vertices);
    g
}

fn capsule_mesh(half_height: f32, radius: f32) -> Geometry {
    let segments = 16u32;
    let cap_rings = 6u32;
    let total_rings = cap_rings * 2 + 1;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for r in 0..=total_rings {
        let (y, rad, ny) = if r <= cap_rings {
            let theta = (r as f32 / cap_rings as f32) * std::f32::consts::FRAC_PI_2;
            let (s, c) = theta.sin_cos();
            (half_height + c * radius, s * radius, c)
        } else {
            let k = r - cap_rings - 1;
            let theta = std::f32::consts::FRAC_PI_2 + (k as f32 / cap_rings as f32) * std::f32::consts::FRAC_PI_2;
            let (s, c) = theta.sin_cos();
            (-half_height + c * radius, s * radius, c)
        };
        let nr = (1.0 - ny * ny).max(0.0).sqrt();
        for s in 0..=segments {
            let u = s as f32 / segments as f32;
            let (sp, cp) = (u * std::f32::consts::TAU).sin_cos();
            vertices.push(Vertex {
                position: [cp * rad, y, sp * rad],
                normal: [cp * nr, ny, sp * nr],
                uv: [u, r as f32 / total_rings as f32],
                tangent: [-sp, 0.0, cp, 1.0],
            });
        }
    }
    let stride = segments + 1;
    for r in 0..total_rings {
        for s in 0..segments {
            let a = r * stride + s;
            let b = a + stride;
            indices.extend([a, a + 1, b, b, a + 1, b + 1]);
        }
    }
    let bounds = Sphere::of(&vertices);
    Geometry { vertices, indices, bounds, skin: Vec::new() }
}

fn build_scene(engine: &mut Engine) -> Look {
    let mut sun = Transform3D::default();
    sun.set_rotation(Quat::from_rotation_y(-0.6) * Quat::from_rotation_x(-0.85));
    engine.world_mut().spawn((DirectionalLight { color: [1.0, 0.96, 0.88], intensity: 2.8, enabled: 1 }, ShadowLight::default(), sun));

    if let Some(settings) = engine.resources_mut().get_mut::<Render3DSettings>() {
        settings.frame.sky = Sky::Gradient { top: [0.16, 0.42, 0.84], bottom: [0.78, 0.86, 0.92] };
        settings.frame.environment = EnvironmentLight::Hemisphere { sky: [0.58, 0.72, 0.90], ground: [0.46, 0.42, 0.34], intensity: 0.72 };
        settings.frame.ambient = [0.32, 0.34, 0.38];
    }

    let (part_meshes, player_self, player_other, push_box, pad_mesh) = {
        let assets = engine.resources_mut().get_mut::<Assets3D>().expect("Assets3D");
        let add = |assets: &mut Assets3D, g: Geometry, color: [f32; 3], rough: f32| {
            assets.add_model(model_of(g, mat(color, rough))).expect("valid procedural model")
        };
        let parts: Vec<(MeshHandle, Transform3D)> = level_parts()
            .into_iter()
            .map(|p| {
                let color = match p.kind {
                    PartKind::Floor => [0.76, 0.74, 0.68],
                    PartKind::Wall => [0.50, 0.54, 0.62],
                    PartKind::Stair => [0.74, 0.54, 0.36],
                    PartKind::Ramp => [0.24, 0.60, 0.64],
                    PartKind::Landing => [0.64, 0.50, 0.34],
                };
                let h = p.half_extents;
                let mesh = add(assets, scaled_cube(h.x, h.y, h.z), color, 0.8);
                let mut t = Transform3D::from_position(p.position);
                t.set_rotation(p.rotation);
                (mesh, t)
            })
            .collect();
        let cap = capsule_mesh(CHAR_HALF_HEIGHT, CHAR_RADIUS);
        let player_self = add(assets, cap.clone(), [0.18, 0.72, 0.36], 0.45);
        let player_other = add(assets, cap, [0.86, 0.30, 0.28], 0.45);
        let push_box = add(assets, scaled_cube(BOX_HALF, BOX_HALF, BOX_HALF), [0.94, 0.62, 0.16], 0.58);
        let pad_mat = MaterialAsset { base_color: [0.10, 0.86, 0.98, 1.0], unlit: true, ..MaterialAsset::default() };
        let pad_mesh =
            assets.add_model(model_of(scaled_cube(TELEPORT_RADIUS * 0.85, 0.05, TELEPORT_RADIUS * 0.85), pad_mat)).expect("pad mesh");
        (parts, player_self, player_other, push_box, pad_mesh)
    };

    let world = engine.world_mut();
    for (mesh, t) in part_meshes {
        world.spawn((mesh, t));
    }
    world.spawn((pad_mesh, Transform3D::from_position(TELEPORT_POS + vec3(0.0, 0.05, 0.0))));
    let camera = world.spawn((Camera::perspective_3d(), Transform3D::from_position(vec3(0.0, 6.0, 12.0))));
    Look { player_self, player_other, push_box, camera }
}

/// Tag the client's own avatar with [`PredictedCharacter`] so `CharacterPresenter3d` smooths its corrections.
#[client_system(stage = PreUpdate)]
pub fn mark_local_avatar(cx: &mut Ctx<'_>) {
    let avatar = cx.resources.get::<ClientSession<CharacterInput3d>>().and_then(|s| s.avatar());
    if let Some(e) = avatar
        && cx.world.get::<&PredictedCharacter>(e).is_err()
    {
        let _ = cx.world.insert_one(e, PredictedCharacter);
    }
}

#[client_system(stage = PreUpdate, order = order::INPUT)]
pub fn read_input(cx: &mut Ctx<'_>) {
    if let Some(next) = cx.resources.get::<Steer>().map(|s| s.0) {
        if let Some(local) = cx.resources.get_mut::<LocalInput<CharacterInput3d>>() {
            latch(local, next);
        }
        return;
    }

    let dt = cx.time.delta();
    let bot = cx.resources.get::<Settings>().is_some_and(|s| s.bot);
    let next = if bot {
        let Some(view) = cx.resources.get_mut::<ViewState>() else { return };
        let t = view.bot_tick;
        view.bot_tick = t.wrapping_add(1);
        // Walk straight into the dynamic boxes first, then strafe toward the teleport pad and jump periodically.
        CharacterInput3d {
            move_x: if t < 90 {
                0.0
            } else if (t / 90) % 2 == 1 {
                0.35
            } else {
                -0.35
            },
            move_z: 1.0,
            yaw: 0.0,
            jump_held: t >= 70 && t % 75 < 15,
            jump_pressed: t >= 70 && t % 75 == 10,
        }
    } else {
        let input = cx.input;
        let axis = |neg, pos| input.pressed(pos) as i32 as f32 - input.pressed(neg) as i32 as f32;
        let move_x = axis(KeyCode::A, KeyCode::D);
        let move_z = axis(KeyCode::S, KeyCode::W) + axis(KeyCode::Down, KeyCode::Up);
        let turn = axis(KeyCode::E, KeyCode::Q) + axis(KeyCode::Right, KeyCode::Left);
        let jump_held = input.pressed(KeyCode::Space);
        if input.just_pressed(KeyCode::Escape) {
            cx.commands.quit();
        }
        let Some(view) = cx.resources.get_mut::<ViewState>() else { return };
        view.yaw = ((view.yaw + turn * TURN_SPEED * dt) + PI).rem_euclid(std::f32::consts::TAU) - PI;
        let jump_pressed = jump_held && !view.jump_was_down;
        view.jump_was_down = jump_held;
        CharacterInput3d { move_x: move_x.clamp(-1.0, 1.0), move_z: move_z.clamp(-1.0, 1.0), yaw: view.yaw, jump_held, jump_pressed }
    };

    if let Some(local) = cx.resources.get_mut::<LocalInput<CharacterInput3d>>() {
        latch(local, next);
    }
}

/// Take the new input, but keep a jump press that no fixed step has used yet.
fn latch(local: &mut LocalInput<CharacterInput3d>, next: CharacterInput3d) {
    let waiting = local.0.jump_pressed;
    local.0 = next;
    local.0.jump_pressed |= waiting;
}

/// Client-side consumer for jump side effects (sound/particle trigger slot); fires once per jump.
#[client_system(stage = Update)]
pub fn consume_jump_fx(cx: &mut Ctx<'_>) {
    let triggered = match cx.resources.get_mut::<JumpFx>() {
        Some(fx) => std::mem::take(&mut fx.pending_sound),
        None => false,
    };
    if triggered && let Some(view) = cx.resources.get_mut::<ViewState>() {
        view.sound_events += 1;
    }
}

#[client_system(stage = PostUpdate)]
pub fn attach_visuals(cx: &mut Ctx<'_>) {
    let Some(look) = cx.resources.get::<Look>().map(|l| *l) else { return };
    let avatar = cx.resources.get::<ClientSession<CharacterInput3d>>().and_then(|s| s.avatar());
    let mut attach: Vec<(Entity, MeshHandle)> = Vec::new();
    for (e, _) in cx.world.query::<(Entity, &Player)>().without::<&MeshHandle>().iter() {
        attach.push((e, if Some(e) == avatar { look.player_self } else { look.player_other }));
    }
    for (e, _) in cx.world.query::<(Entity, &PushBox)>().without::<&MeshHandle>().iter() {
        attach.push((e, look.push_box));
    }
    for (e, mesh) in attach {
        let _ = cx.world.insert_one(e, mesh);
    }
}

#[client_system(stage = PostUpdate, order = order::TRANSFORM + 2)]
pub fn update_camera(cx: &mut Ctx<'_>) {
    let Some(look) = cx.resources.get::<Look>().map(|l| *l) else { return };
    let Some(avatar) = cx.resources.get::<ClientSession<CharacterInput3d>>().and_then(|s| s.avatar()) else { return };
    let (target, yaw) = match (cx.world.get::<&GlobalTransform3D>(avatar), cx.world.get::<&CharacterMotor3d>(avatar)) {
        (Ok(gt), Ok(m)) => (gt.position(), m.yaw),
        (_, Ok(m)) => (m.position_vec(), m.yaw),
        _ => return,
    };
    let (sy, cy) = yaw.sin_cos();
    let back = vec3(sy, 0.0, cy);
    let cam_pos = target + back * 7.5 + vec3(0.0, 4.2, 0.0);
    let look_at = target + vec3(0.0, 0.3, 0.0);
    let forward = (look_at - cam_pos).normalize_or(Vec3::NEG_Z);
    let right = forward.cross(Vec3::Y).normalize_or(Vec3::X);
    let up = right.cross(forward);
    let q = Quat::from_mat3(&Mat3::from_cols(right, up, -forward));
    if let Ok(mut t) = cx.world.get::<&mut Transform3D>(look.camera) {
        t.position = cam_pos.to_array();
        t.rotation = q.to_array();
    }
}

#[client_system(stage = PostUpdate)]
pub fn track_state(cx: &mut Ctx<'_>) {
    let Some((status, stats)) = cx.resources.get::<ClientSession<CharacterInput3d>>().map(|s| (s.status(), s.stats())) else {
        return;
    };
    let (headless, seconds, failed) = match cx.resources.get::<Settings>() {
        Some(s) => (s.headless, s.seconds, s.failed.clone()),
        None => return,
    };
    let jumps = cx.resources.get::<JumpFx>().map_or(0, |f| f.count);
    let snaps = cx.resources.get::<CharacterPresenter3d>().map_or(0, |p| p.snaps());
    let player_rows: Vec<(u32, Vec3, u32)> =
        cx.world.query::<(&CharacterMotor3d, &Player)>().iter().map(|(m, p)| (p.slot, m.position_vec(), p.teleports)).collect();
    let box_rows: Vec<(u32, Vec3)> =
        cx.world.query::<(&Transform3D, &PushBox)>().iter().map(|(t, b)| (b.index, Vec3::from_array(t.position))).collect();

    let Some(view) = cx.resources.get_mut::<ViewState>() else { return };
    if status == ClientStatus::Playing {
        view.played = true;
    }
    for (slot, pos, tp) in player_rows {
        let entry = view.players.entry(slot).or_insert((pos, 0.0, tp));
        let step = (pos - entry.0).length();
        if step < 3.0 {
            entry.1 += step;
        }
        entry.0 = pos;
        entry.2 = tp;
    }
    for (idx, pos) in box_rows {
        let origin = BOX_SPAWNS.get(idx as usize).copied().unwrap_or(Vec3::ZERO);
        let entry = view.boxes.entry(idx).or_insert((pos, 0.0));
        entry.0 = pos;
        entry.1 = entry.1.max((pos - origin).length());
    }

    if !headless {
        return;
    }
    let ended = matches!(status, ClientStatus::Rejected(_) | ClientStatus::Disconnected(_));
    let timeout = seconds > 0.0 && cx.time.elapsed() >= seconds;
    if ended || timeout {
        if ended || !view.played {
            failed.0.store(true, Ordering::Relaxed);
        }
        for (slot, (pos, walked, tp)) in &view.players {
            println!("player slot={slot} pos={:.2},{:.2},{:.2} walked={walked:.2} teleports={tp}", pos.x, pos.y, pos.z);
        }
        for (idx, (pos, moved)) in &view.boxes {
            println!("box index={idx} pos={:.2},{:.2},{:.2} moved={moved:.2}", pos.x, pos.y, pos.z);
        }
        println!(
            "summary jumps={jumps} sound_events={} corrections={} snaps={snaps} replayed={}",
            view.sound_events, stats.corrections, stats.replayed_ticks
        );
        cx.commands.quit();
    }
}
