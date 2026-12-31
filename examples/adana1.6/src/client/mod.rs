//! Client session management, FPS input capture, offline & WebSocket online lifecycle.

pub mod effects;
pub mod render;
pub mod ui;

use efeengine_audio::{AudioPlugin, Clips};
use efeengine_core::input::{InputEventKind, MouseButton, WindowEvent};
use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::websocket::WebSocketClient;
use efeengine_multiplayer::{ClientSession, ClientStatus, LocalInput, MultiplayerPlugin};
use efeengine_physics3d::{Physics3D, Physics3DConfig, Physics3DPlugin};
use efeengine_render3d::Render3DPlugin;

use crate::assets::GameAssets;
use crate::assets::audio::SfxBank;
use crate::assets::shaders::PostFxShader;
use crate::map::{ActiveMap, MapPhysicsWorld};
use crate::protocol::{
    BTN_ALT_FIRE, BTN_CROUCH, BTN_FIRE, BTN_JUMP, BTN_RELOAD, BTN_USE, BTN_WALK, FIXED_DT,
    MAP_DUST2, MODE_DEFUSE, NetGrenade, NetMatch, NetPlayer, PlayerBody, PlayerInput, TEAM_CT,
    name_bytes,
};
use crate::sim::{SimState, init_match, spawn_player, step_simulation_with_physics};
use crate::weapons::BuyItem;
use crate::{IdleTransport, net_config, register_net};

pub const DEFAULT_WINDOW: (u32, u32) = (1280, 720);

#[derive(Debug, Clone)]
pub struct ClientOptions {
    pub connect: Option<String>,
    pub default_server: String,
    pub name: String,
    pub map_id: u8,
    pub mode: u8,
    pub bots: usize,
    pub auto_offline: bool,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            connect: None,
            default_server: "ws://127.0.0.1:27015".into(),
            name: "AdanaPlayer".into(),
            map_id: MAP_DUST2,
            mode: MODE_DEFUSE,
            bots: 6,
            auto_offline: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Menu,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    None,
    Offline,
    Online,
}

#[derive(Debug, Clone)]
pub struct KillFeedEntry {
    pub text: String,
    pub ttl: f32,
}

/// Core client-side state resource.
pub struct ClientState {
    pub screen: Screen,
    pub session: SessionKind,
    pub player_name: String,
    pub server_url: String,
    pub selected_map: u8,
    pub selected_mode: u8,
    pub selected_bots: usize,
    pub selected_team: u8,
    pub sensitivity: f32,
    pub buy_menu_open: bool,
    pub scoreboard_open: bool,
    pub pointer_locked: bool,
    pub connect_error: String,

    // Offline local simulation state
    pub offline_sim: Option<SimState>,
    pub local_entity: Option<Entity>,
    pub offline_input: PlayerInput,

    // Look angles & one-shot requests accumulated in Update for FixedUpdate
    pub yaw: f32,
    pub pitch: f32,
    pub pending_weapon_req: u8,
    pub pending_buy_req: u8,
    pub pending_team_req: u8,
    pub synced_initial_yaw: bool,

    // Visual/Audio feedback trackers
    pub recoil_kick: f32,
    pub hurt_flash: f32,
    pub hitmarker_timer: f32,
    pub hitmarker_headshot: bool,
    pub muzzle_timer: f32,
    pub inspect_timer: f32,
    pub look_sway: Vec2,
    pub kill_streak: u8,
    pub streak_banner: String,
    pub streak_timer: f32,
    streak_kill_seq: u32,
    effects_reset_pending: bool,
    pub killfeed: Vec<KillFeedEntry>,
}

impl ClientState {
    pub fn from_options(opts: &ClientOptions) -> Self {
        Self {
            screen: Screen::Menu,
            session: SessionKind::None,
            player_name: if opts.name.trim().is_empty() { "AdanaPlayer".into() } else { opts.name.clone() },
            server_url: opts.connect.clone().unwrap_or_else(|| opts.default_server.clone()),
            selected_map: opts.map_id,
            selected_mode: opts.mode,
            selected_bots: opts.bots.clamp(0, 12),
            selected_team: TEAM_CT,
            sensitivity: 0.0024,
            buy_menu_open: false,
            scoreboard_open: false,
            pointer_locked: false,
            connect_error: String::new(),
            offline_sim: None,
            local_entity: None,
            offline_input: PlayerInput::default(),
            yaw: 0.0,
            pitch: 0.0,
            pending_weapon_req: 0,
            pending_buy_req: 0,
            pending_team_req: 0,
            synced_initial_yaw: false,
            recoil_kick: 0.0,
            hurt_flash: 0.0,
            hitmarker_timer: 0.0,
            hitmarker_headshot: false,
            muzzle_timer: 0.0,
            inspect_timer: 0.0,
            look_sway: Vec2::ZERO,
            kill_streak: 0,
            streak_banner: String::new(),
            streak_timer: 0.0,
            streak_kill_seq: 0,
            effects_reset_pending: true,
            killfeed: Vec::new(),
        }
    }

    pub fn reset_trackers(&mut self) {
        self.buy_menu_open = false;
        self.scoreboard_open = false;
        self.synced_initial_yaw = false;
        self.recoil_kick = 0.0;
        self.hurt_flash = 0.0;
        self.hitmarker_timer = 0.0;
        self.muzzle_timer = 0.0;
        self.hitmarker_headshot = false;
        self.inspect_timer = 0.0;
        self.look_sway = Vec2::ZERO;
        self.kill_streak = 0;
        self.streak_banner.clear();
        self.streak_timer = 0.0;
        self.streak_kill_seq = 0;
        self.effects_reset_pending = true;
        self.killfeed.clear();
    }
}

/// Wire up plugins, assets, cameras, HUD, input and simulation systems on the client engine.
pub fn setup_client(engine: &mut Engine, opts: &ClientOptions) -> Result<(), String> {
    engine.add_plugin(Render3DPlugin::default()).map_err(|e| e.to_string())?;
    engine.add_plugin(AudioPlugin::new()).map_err(|e| e.to_string())?;
    engine
        .add_plugin(Physics3DPlugin::with_config(Physics3DConfig { gravity: vec3(0.0, -20.5, 0.0) }))
        .map_err(|e| e.to_string())?;
    engine
        .add_plugin(MultiplayerPlugin::<PlayerInput>::client(IdleTransport, net_config(16)))
        .map_err(|e| e.to_string())?;
    register_net(engine).map_err(|e| e.to_string())?;

    let initial_map = ActiveMap::from_id(opts.map_id);
    let mut map_physics = MapPhysicsWorld::default();
    map_physics.ensure_loaded(engine.world_mut(), &initial_map);
    if let Some(mut phys) = engine.resources_mut().remove::<Physics3D>() {
        phys.sync(engine.world());
        engine.insert_resource(phys);
    }
    let assets = GameAssets::install(engine, &initial_map);
    let post_fx = PostFxShader::install(engine);
    let sfx = {
        let clips = engine.resources_mut().get_mut::<Clips>().ok_or("AudioPlugin missing Clips")?;
        SfxBank::register(clips)
    };

    engine.insert_resource(map_physics);
    engine.insert_resource(initial_map);
    engine.insert_resource(assets);
    engine.insert_resource(post_fx);
    engine.insert_resource(sfx);
    engine.insert_resource(LocalInput(PlayerInput::default()));

    let mut state = ClientState::from_options(opts);
    if opts.auto_offline {
        // Immediately enter an offline match (great for quick testing / EFE_CAPTURE!)
        state.screen = Screen::Playing;
        state.session = SessionKind::Offline;
    } else if opts.connect.is_some() {
        state.screen = Screen::Playing;
        state.session = SessionKind::Online;
    }

    let auto_offline = opts.auto_offline;
    let auto_connect = opts.connect.clone();

    engine.insert_resource(state);
    render::install_scene_objects(engine);
    ui::setup_ui(engine)?;

    engine.add_system(Stage::Update, client_input_system);
    engine.add_system(Stage::FixedUpdate, offline_sim_system);
    engine.add_system(Stage::PostUpdate, render::sync_render_and_audio).order(order::LATE);
    engine.add_system(Stage::PostUpdate, ui::update_ui_system).order(order::LATE + 10);

    if auto_offline {
        start_offline_engine(engine);
    } else if let Some(url) = auto_connect {
        connect_online_engine(engine, &url);
    }

    Ok(())
}

fn clear_match_entities(world: &mut World) {
    let ents: Vec<Entity> = world
        .query::<Entity>()
        .iter()
        .filter(|&e| {
            world.get::<&NetPlayer>(e).is_ok()
                || world.get::<&NetMatch>(e).is_ok()
                || world.get::<&NetGrenade>(e).is_ok()
        })
        .collect();
    for e in ents {
        let _ = world.despawn(e);
    }
}

pub fn start_offline_engine(engine: &mut Engine) {
    let (map_id, mode, bots, team, name) = {
        let st = engine.resources().get::<ClientState>().unwrap();
        (st.selected_map, st.selected_mode, st.selected_bots, st.selected_team, st.player_name.clone())
    };
    let map = ActiveMap::from_id(map_id);
    if let Some(assets) = engine.resources_mut().get_mut::<GameAssets>() {
        // Need world + resources separately; already loaded for default map, handle reload cleanly
        let _ = assets;
    }
    engine.insert_resource(map.clone());
    if let Some(mut map_physics) = engine.resources_mut().remove::<MapPhysicsWorld>() {
        map_physics.ensure_loaded(engine.world_mut(), &map);
        engine.insert_resource(map_physics);
    }
    if let Some(mut phys) = engine.resources_mut().remove::<Physics3D>() {
        phys.sync(engine.world());
        engine.insert_resource(phys);
    }
    clear_match_entities(engine.world_mut());
    let mut sim = SimState::new(mode, map_id, bots, 0xAD4A_1601);
    init_match(engine.world_mut(), &mut sim, &map);
    let local_ent = spawn_player(engine.world_mut(), &mut sim, &map, team, false, &name);
    let init_yaw = engine.world().get::<&PlayerBody>(local_ent).map(|b| b.yaw).unwrap_or(0.0);

    if let Some(st) = engine.resources_mut().get_mut::<ClientState>() {
        st.reset_trackers();
        st.session = SessionKind::Offline;
        st.screen = Screen::Playing;
        st.offline_sim = Some(sim);
        st.local_entity = Some(local_ent);
        st.yaw = init_yaw;
        st.pitch = 0.0;
        st.synced_initial_yaw = true;
        st.connect_error.clear();
    }
}

pub fn start_offline_ctx(cx: &mut Ctx<'_>) {
    let (map_id, mode, bots, team, name) = {
        let Some(st) = cx.resources.get::<ClientState>() else { return };
        (st.selected_map, st.selected_mode, st.selected_bots, st.selected_team, st.player_name.clone())
    };
    if let Some(mut session) = cx.resources.remove::<ClientSession<PlayerInput>>() {
        session.disconnect();
        session.reconnect(cx.world, Box::new(IdleTransport));
        cx.resources.insert(session);
    }
    clear_match_entities(cx.world);
    let map = ActiveMap::from_id(map_id);
    cx.resources.insert(map.clone());
    if let Some(mut map_physics) = cx.resources.remove::<MapPhysicsWorld>() {
        map_physics.ensure_loaded(cx.world, &map);
        cx.resources.insert(map_physics);
    }
    if let Some(mut phys) = cx.resources.remove::<Physics3D>() {
        phys.sync(cx.world);
        cx.resources.insert(phys);
    }
    if let Some(mut assets) = cx.resources.remove::<GameAssets>() {
        assets.ensure_map_loaded(cx.world, cx.resources, &map);
        cx.resources.insert(assets);
    }
    let mut sim = SimState::new(mode, map_id, bots, 0xAD4A_1601 ^ (cx.time.elapsed() * 1000.0) as u32);
    init_match(cx.world, &mut sim, &map);
    let local_ent = spawn_player(cx.world, &mut sim, &map, team, false, &name);
    let init_yaw = cx.world.get::<&PlayerBody>(local_ent).map(|b| b.yaw).unwrap_or(0.0);

    if let Some(st) = cx.resources.get_mut::<ClientState>() {
        st.reset_trackers();
        st.session = SessionKind::Offline;
        st.screen = Screen::Playing;
        st.offline_sim = Some(sim);
        st.local_entity = Some(local_ent);
        st.yaw = init_yaw;
        st.pitch = 0.0;
        st.synced_initial_yaw = true;
        st.connect_error.clear();
    }
    cx.commands.set_cursor_grab(true);
    cx.commands.set_cursor_visible(false);
}

pub fn connect_online_engine(engine: &mut Engine, url: &str) {
    let clean_url = normalize_ws_url(url);
    match WebSocketClient::connect(&clean_url) {
        Ok(ws) => {
            if let Some(mut session) = engine.resources_mut().remove::<ClientSession<PlayerInput>>() {
                session.reconnect(engine.world_mut(), Box::new(ws));
                engine.resources_mut().insert(session);
            }
            if let Some(st) = engine.resources_mut().get_mut::<ClientState>() {
                st.reset_trackers();
                st.session = SessionKind::Online;
                st.screen = Screen::Playing;
                st.offline_sim = None;
                st.local_entity = None;
                st.server_url = clean_url;
                st.connect_error.clear();
            }
        }
        Err(e) => {
            if let Some(st) = engine.resources_mut().get_mut::<ClientState>() {
                st.connect_error = format!("Connection error: {e}");
                st.screen = Screen::Menu;
                st.session = SessionKind::None;
            }
        }
    }
}

pub fn connect_online_ctx(cx: &mut Ctx<'_>) {
    let url = cx.resources.get::<ClientState>().map(|s| s.server_url.clone()).unwrap_or_default();
    let clean_url = normalize_ws_url(&url);
    clear_match_entities(cx.world);
    match WebSocketClient::connect(&clean_url) {
        Ok(ws) => {
            if let Some(mut session) = cx.resources.remove::<ClientSession<PlayerInput>>() {
                session.reconnect(cx.world, Box::new(ws));
                cx.resources.insert(session);
            }
            if let Some(st) = cx.resources.get_mut::<ClientState>() {
                st.reset_trackers();
                st.session = SessionKind::Online;
                st.screen = Screen::Playing;
                st.offline_sim = None;
                st.local_entity = None;
                st.server_url = clean_url;
                st.connect_error.clear();
            }
            cx.commands.set_cursor_grab(true);
            cx.commands.set_cursor_visible(false);
        }
        Err(e) => {
            if let Some(st) = cx.resources.get_mut::<ClientState>() {
                st.connect_error = format!("Cannot connect to {clean_url}: {e}");
                st.screen = Screen::Menu;
                st.session = SessionKind::None;
            }
        }
    }
}

pub fn return_to_menu_ctx(cx: &mut Ctx<'_>) {
    if let Some(mut session) = cx.resources.remove::<ClientSession<PlayerInput>>() {
        session.disconnect();
        session.reconnect(cx.world, Box::new(IdleTransport));
        cx.resources.insert(session);
    }
    clear_match_entities(cx.world);
    if let Some(st) = cx.resources.get_mut::<ClientState>() {
        st.reset_trackers();
        st.session = SessionKind::None;
        st.screen = Screen::Menu;
        st.offline_sim = None;
        st.local_entity = None;
        st.pointer_locked = false;
    }
    cx.commands.set_cursor_grab(false);
    cx.commands.set_cursor_visible(true);
}

pub fn normalize_ws_url(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with("ws://") || t.starts_with("wss://") {
        t.to_string()
    } else if t.is_empty() {
        "ws://127.0.0.1:27015".to_string()
    } else {
        format!("ws://{t}")
    }
}

/// Find the local player's Entity in either Offline or Online mode.
pub fn find_local_entity(cx: &Ctx<'_>) -> Option<Entity> {
    let st = cx.resources.get::<ClientState>()?;
    match st.session {
        SessionKind::Offline => st.local_entity,
        SessionKind::Online => cx.resources.get::<ClientSession<PlayerInput>>().and_then(|s| s.avatar()),
        SessionKind::None => None,
    }
}

/// Reads FPS mouse look, WASD, weapon hotkeys, Buy Menu (`B`), Scoreboard (`Tab`), Pause (`Esc`).
fn client_input_system(cx: &mut Ctx<'_>) {
    let lost_focus = cx
        .input
        .events()
        .iter()
        .any(|e| matches!(e.kind, InputEventKind::Window(WindowEvent::Focused(false) | WindowEvent::Hidden(true))));

    let esc = cx.input.just_pressed(KeyCode::Escape);
    let b_key = cx.input.just_pressed(KeyCode::B);
    let tab_held = cx.input.pressed(KeyCode::Tab);

    let local_ent = find_local_entity(cx);
    // Sync initial spawn yaw when joining online server
    if let Some(le) = local_ent
        && let Ok(body) = cx.world.get::<&PlayerBody>(le)
        && let Some(st) = cx.resources.get_mut::<ClientState>()
        && !st.synced_initial_yaw
    {
        st.yaw = body.yaw;
        st.pitch = body.pitch;
        st.synced_initial_yaw = true;
    }

    // Check if online server switched map
    let server_map_id = cx.world.query::<&NetMatch>().iter().next().map(|m| m.map_id);
    if let Some(server_map_id) = server_map_id {
        let current_map_id = cx.resources.get::<ActiveMap>().map(|am| am.id).unwrap_or(255);
        if server_map_id != current_map_id {
            let new_map = ActiveMap::from_id(server_map_id);
            cx.resources.insert(new_map.clone());
            if let Some(mut map_physics) = cx.resources.remove::<MapPhysicsWorld>() {
                map_physics.ensure_loaded(cx.world, &new_map);
                cx.resources.insert(map_physics);
            }
            if let Some(mut phys) = cx.resources.remove::<Physics3D>() {
                phys.sync(cx.world);
                cx.resources.insert(phys);
            }
            if let Some(mut assets) = cx.resources.remove::<GameAssets>() {
                assets.ensure_map_loaded(cx.world, cx.resources, &new_map);
                cx.resources.insert(assets);
            }
        }
    }

    let dt = cx.time.delta();
    let local_info = local_ent
        .and_then(|e| cx.world.get::<&NetPlayer>(e).ok().map(|p| (p.slot, p.alive != 0)));
    let latest_kill = cx
        .world
        .query::<&NetMatch>()
        .iter()
        .next()
        .map(|m| (m.kill_seq, m.kill_attacker_slot, m.kill_victim_slot, m.kill_headshot != 0));

    let Some(mut st) = cx.resources.remove::<ClientState>() else { return };
    st.inspect_timer = (st.inspect_timer - dt).max(0.0);
    st.streak_timer = (st.streak_timer - dt).max(0.0);

    // Track local kill-streak and headshot announcements.
    if let Some((local_slot, alive)) = local_info {
        if !alive {
            st.kill_streak = 0;
        }
        if let Some((kseq, atk, vic, hs)) = latest_kill
            && kseq != st.streak_kill_seq
        {
            let skipped_history = st.streak_kill_seq == 0 && kseq > 1;
            st.streak_kill_seq = kseq;
            if !skipped_history && atk == local_slot && vic != local_slot {
                st.kill_streak = st.kill_streak.saturating_add(1);
                st.streak_banner = match st.kill_streak {
                    1 if hs => "HEADSHOT!".into(),
                    1 => "ELIMINATED!".into(),
                    2 if hs => "DOUBLE KILL  •  HEADSHOT!".into(),
                    2 => "DOUBLE KILL!".into(),
                    3 => "TRIPLE KILL!".into(),
                    4 => "QUADRA KILL!".into(),
                    5 => "ACE — RAMPAGE!".into(),
                    n => format!("UNSTOPPABLE ({n} KILLS)!"),
                };
                st.streak_timer = 2.6;
            } else if vic == local_slot {
                st.kill_streak = 0;
            }
        }
    }

    // Handle Escape / Buy Menu / Focus transitions
    if st.screen == Screen::Playing {
        st.scoreboard_open = tab_held;
        if esc {
            if st.buy_menu_open {
                st.buy_menu_open = false;
                cx.commands.set_cursor_grab(true);
                cx.commands.set_cursor_visible(false);
            } else {
                st.screen = Screen::Paused;
                st.pointer_locked = false;
                cx.commands.set_cursor_grab(false);
                cx.commands.set_cursor_visible(true);
            }
        } else if b_key {
            st.buy_menu_open = !st.buy_menu_open;
            let grab = !st.buy_menu_open;
            cx.commands.set_cursor_grab(grab);
            cx.commands.set_cursor_visible(!grab);
        } else if lost_focus && st.pointer_locked {
            st.pointer_locked = false;
            cx.commands.set_cursor_grab(false);
            cx.commands.set_cursor_visible(true);
        }
    } else if st.screen == Screen::Paused && esc {
        st.screen = Screen::Playing;
        st.buy_menu_open = false;
        cx.commands.set_cursor_grab(true);
        cx.commands.set_cursor_visible(false);
    }

    // Quick keyboard shortcuts while Buy Menu is open (CS 1.6 muscle memory!)
    if st.screen == Screen::Playing && st.buy_menu_open {
        let hotkeys = [
            (KeyCode::Key1, BuyItem::Ak47),
            (KeyCode::Key2, BuyItem::M4a1),
            (KeyCode::Key3, BuyItem::Awp),
            (KeyCode::Key4, BuyItem::Mp5),
            (KeyCode::Key5, BuyItem::Deagle),
            (KeyCode::Key6, BuyItem::KevlarHelmet),
            (KeyCode::Key7, BuyItem::DefuseKit),
            (KeyCode::Key8, BuyItem::HeGrenade),
            (KeyCode::Key9, BuyItem::Flashbang),
            (KeyCode::Key0, BuyItem::SmokeGrenade),
        ];
        for (key, item) in hotkeys {
            if cx.input.just_pressed(key) {
                st.pending_buy_req = item as u8;
                st.buy_menu_open = false;
                cx.commands.set_cursor_grab(true);
                cx.commands.set_cursor_visible(false);
                break;
            }
        }
    }

    // Build PlayerInput for gameplay
    let mut input = PlayerInput {
        yaw: st.yaw,
        pitch: st.pitch,
        name: name_bytes(&st.player_name),
        ..Default::default()
    };

    if st.screen == Screen::Playing && !st.buy_menu_open {
        let mut want_lock = false;
        let scoped = local_ent
            .and_then(|e| cx.world.get::<&NetPlayer>(e).ok().map(|p| p.scope_level))
            .unwrap_or(0);
        let sway_alpha = (dt * 12.0).clamp(0.0, 1.0);
        {
            let gi = cx.game_input();
            if gi.mouse_just_pressed(MouseButton::Left) && !st.pointer_locked {
                st.pointer_locked = true;
                want_lock = true;
            }
            let zoom_scale = match scoped {
                1 => 0.48,
                2 => 0.22,
                _ => 1.0,
            };
            let (dx, dy) = gi.mouse_delta();
            st.yaw -= dx * st.sensitivity * zoom_scale;
            st.pitch = (st.pitch - dy * st.sensitivity * zoom_scale).clamp(-1.50, 1.50);
            let target_sway = (vec2(dx, dy) * 0.0025).clamp_length_max(0.12);
            st.look_sway = st.look_sway.lerp(target_sway, sway_alpha);

            if gi.just_pressed(KeyCode::F) {
                st.inspect_timer = 1.4;
            }

            if gi.pressed(KeyCode::Left) {
                st.yaw += 2.2 * dt;
            }
            if gi.pressed(KeyCode::Right) {
                st.yaw -= 2.2 * dt;
            }

            input.yaw = st.yaw;
            input.pitch = st.pitch;

            if gi.pressed(KeyCode::W) || gi.pressed(KeyCode::Up) {
                input.forward += 1.0;
            }
            if gi.pressed(KeyCode::S) || gi.pressed(KeyCode::Down) {
                input.forward -= 1.0;
            }
            if gi.pressed(KeyCode::D) {
                input.strafe += 1.0;
            }
            if gi.pressed(KeyCode::A) {
                input.strafe -= 1.0;
            }

            if gi.mouse_pressed(MouseButton::Left) {
                input.buttons |= BTN_FIRE;
            }
            if gi.mouse_pressed(MouseButton::Right) {
                input.buttons |= BTN_ALT_FIRE;
            }
            if gi.pressed(KeyCode::Space) {
                input.buttons |= BTN_JUMP;
            }
            if gi.pressed(KeyCode::LCtrl) || gi.pressed(KeyCode::C) {
                input.buttons |= BTN_CROUCH;
            }
            if gi.pressed(KeyCode::LShift) {
                input.buttons |= BTN_WALK;
            }
            if gi.pressed(KeyCode::R) {
                input.buttons |= BTN_RELOAD;
            }
            if gi.pressed(KeyCode::E) {
                input.buttons |= BTN_USE;
            }

            if gi.just_pressed(KeyCode::Key1) {
                st.pending_weapon_req = 1;
            } else if gi.just_pressed(KeyCode::Key2) {
                st.pending_weapon_req = 2;
            } else if gi.just_pressed(KeyCode::Key3) {
                st.pending_weapon_req = 3;
            } else if gi.just_pressed(KeyCode::Key4) {
                st.pending_weapon_req = 4;
            } else if gi.just_pressed(KeyCode::Key5) {
                st.pending_weapon_req = 5;
            } else if gi.just_pressed(KeyCode::Q) {
                let cur_slot = local_ent
                    .and_then(|e| cx.world.get::<&NetPlayer>(e).ok().map(|p| p.weapon_id().slot()))
                    .unwrap_or(crate::weapons::WeaponSlot::Primary);
                st.pending_weapon_req = if cur_slot == crate::weapons::WeaponSlot::Primary { 2 } else { 1 };
            }
        }
        if want_lock {
            cx.commands.set_cursor_grab(true);
            cx.commands.set_cursor_visible(false);
        }
    } else {
        let sway_alpha = (dt * 12.0).clamp(0.0, 1.0);
        st.look_sway = st.look_sway.lerp(Vec2::ZERO, sway_alpha);
    }

    input.weapon_req = st.pending_weapon_req;
    input.buy_req = st.pending_buy_req;
    input.team_req = st.pending_team_req;
    st.pending_weapon_req = 0;
    st.pending_buy_req = 0;
    st.pending_team_req = 0;

    // Deliver input to either Offline sim or Multiplayer LocalInput
    if st.session == SessionKind::Offline {
        st.offline_input = input;
    } else if st.session == SessionKind::Online {
        if let Some(local) = cx.resources.get_mut::<LocalInput<PlayerInput>>() {
            local.0 = input;
        }
        // Surface connection failures cleanly
        if let Some(session) = cx.resources.get::<ClientSession<PlayerInput>>() {
            match session.status() {
                ClientStatus::Rejected(r) => {
                    st.connect_error = format!("Server rejected connection: {r:?}");
                }
                ClientStatus::Disconnected(r) => {
                    st.connect_error = format!("Disconnected from server: {r:?}");
                }
                ClientStatus::Playing => {
                    st.connect_error.clear();
                }
                ClientStatus::Connecting => {}
            }
        }
    }

    cx.resources.insert(st);
}

/// Runs the local authoritative simulation at 60Hz when playing Offline vs Bots.
fn offline_sim_system(cx: &mut Ctx<'_>) {
    let Some(mut st) = cx.resources.remove::<ClientState>() else { return };
    if st.session == SessionKind::Offline && st.screen != Screen::Menu {
        if let (Some(sim), Some(local_ent), Some(map)) = (
            st.offline_sim.as_mut(),
            st.local_entity,
            cx.resources.get::<ActiveMap>().map(|m| (*m).clone()),
        ) {
            let input = st.offline_input.clone();
            // Clear one-shot requests after consuming them in this tick
            st.offline_input.weapon_req = 0;
            st.offline_input.buy_req = 0;
            st.offline_input.team_req = 0;
            let mut physics = cx.resources.remove::<Physics3D>();
            step_simulation_with_physics(
                cx.world,
                sim,
                &map,
                Some((local_ent, input)),
                FIXED_DT as f32,
                physics.as_mut(),
            );
            if let Some(phys) = physics {
                cx.resources.insert(phys);
            }
        }
    }
    cx.resources.insert(st);
}
