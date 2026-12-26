//! ruin_blade: a mini 2D Metroidvania built with `efeengine`.
//!
//! Features:
//! * Interconnected multi-zone subterranean castle (Sanctuary, Mossy Crypt, East Ascent,
//!   Moonlit Gallery, and the high Crown Vault unlocked with Wind Boots Double Jump).
//! * Two attacks only: fast melee **Sword Slash** (`J` / `Z` / LMB, regenerates Mana on hit)
//!   and ranged **Magic Bolt** (`K` / `X` / RMB, consumes Mana).
//! * Two enemy types: **Ruin Stalker** (melee ground patroller/chaser) and **Void Wisp**
//!   (flying arcane creature firing dark energy orbs).
//! * Defeated enemies burst out bouncing gold coins with magnetic pickup.
//! * A cozy **Merchant Shop** in the Sanctuary (`E` near the Merchant) selling Health Potions,
//!   Sharpen Blade, Arcane Focus, Vitality Heart, and Wind Boots (Double Jump).
//! * Textures generated with Nano Banana and bundled as embedded PNGs.
//! * A sound setting that survives restarts, natively and in the browser ([`settings`]).
//!
//! Run: `cargo xtask run ruin_blade native` or `cargo run -p ruin_blade`.

#![allow(dead_code)]

use efeengine_audio::{AudioPlugin, Clips};
use efeengine_core::prelude::*;
use efeengine_sprite_shaders::SpriteShaderPlugin;
use efeengine_world_ui::{Anchor2D, Bar2D, Floating2D, Text2D, WorldUiPlugin};

pub mod combat;
pub mod map;
pub mod mods;
pub mod settings;
pub mod sfx;
pub mod spells;
pub mod touch;
pub mod ui;

use map::{EnemyKind, LevelMap, MAP_H, MAP_W, TILE, tile_center};
use touch::TouchPad;

// ---- tuning constants ----

const ZOOM: f32 = 2.4;
pub(crate) const GRAVITY: f32 = 720.0;
pub(crate) const MAX_FALL_SPEED: f32 = 420.0;

pub(crate) const PLAYER_HALF: Vec2 = Vec2::new(5.5, 10.0);
const PLAYER_SPRITE_SIZE: Vec2 = Vec2::new(24.0, 24.0);

pub(crate) const STALKER_HALF: Vec2 = Vec2::new(6.0, 10.0);
const STALKER_HP: i32 = 45;

pub(crate) const WISP_HALF: Vec2 = Vec2::new(7.5, 7.5);
const WISP_HP: i32 = 35;

const COIN_HALF: Vec2 = Vec2::new(4.5, 4.5);
pub(crate) const COIN_VALUE: u32 = 5;
const COIN_MAGNET_DIST: f32 = 40.0;
const COIN_PICKUP_DIST: f32 = 13.0;

pub const POTION_COST: u32 = 15;
pub const POTION_HEAL: i32 = 50;
pub const WIND_BOOTS_COST: u32 = 40;

// Draw layers
const LAYER_BG: i32 = -30;
const LAYER_TILE: i32 = -10;
const LAYER_PROP: i32 = -2;
pub(crate) const LAYER_COIN: i32 = 2;
const LAYER_ENEMY: i32 = 4;
const LAYER_PLAYER: i32 = 6;
pub(crate) const LAYER_VFX: i32 = 8;

// ---- assets & resources ----

#[derive(Clone, Copy)]
pub struct Assets {
    pub player: TextureHandle,
    pub stalker: TextureHandle,
    pub wisp: TextureHandle,
    pub merchant: TextureHandle,
    pub stone: TextureHandle,
    pub bg: TextureHandle,
    pub sword_slash: TextureHandle,
    pub magic_bolt: TextureHandle,
    pub coin: TextureHandle,
    pub relic: TextureHandle,
}

/// Persistent player stats and shop upgrades.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerStats {
    pub hp: i32,
    pub mp: f32,
    pub gold: u32,
    pub sword_lv: u32,
    pub magic_lv: u32,
    pub vitality_lv: u32,
    pub double_jump: bool,
}

impl Default for PlayerStats {
    fn default() -> Self {
        Self { hp: 100, mp: 60.0, gold: 0, sword_lv: 1, magic_lv: 1, vitality_lv: 1, double_jump: false }
    }
}

impl PlayerStats {
    pub fn max_hp(&self) -> i32 {
        100 + 25 * (self.vitality_lv.saturating_sub(1) as i32)
    }

    pub fn max_mp(&self) -> f32 {
        60.0 + 20.0 * (self.magic_lv.saturating_sub(1) as f32)
    }

    pub fn mp_regen(&self) -> f32 {
        6.0 + 2.5 * (self.magic_lv.saturating_sub(1) as f32)
    }

    pub fn sword_damage(&self) -> i32 {
        18 + 8 * (self.sword_lv.saturating_sub(1) as i32)
    }

    pub fn sword_reach(&self) -> f32 {
        26.0 + 3.0 * (self.sword_lv.saturating_sub(1) as f32)
    }

    pub fn magic_damage(&self) -> i32 {
        24 + 10 * (self.magic_lv.saturating_sub(1) as i32)
    }

    pub fn sword_upgrade_cost(&self) -> Option<u32> {
        match self.sword_lv {
            1 => Some(25),
            2 => Some(45),
            3 => Some(70),
            _ => None,
        }
    }

    pub fn magic_upgrade_cost(&self) -> Option<u32> {
        match self.magic_lv {
            1 => Some(30),
            2 => Some(55),
            3 => Some(85),
            _ => None,
        }
    }

    pub fn vitality_upgrade_cost(&self) -> Option<u32> {
        match self.vitality_lv {
            1 => Some(35),
            2 => Some(65),
            _ => None,
        }
    }
}

/// Core game state resource.
pub struct Game {
    pub assets: Assets,
    pub map: LevelMap,
    pub player: Entity,
    pub camera: Entity,
    pub merchant: Entity,
    pub merchant_prompt: Entity,
    pub relic: Option<Entity>,
    pub bg_entities: Vec<Entity>,
    pub camera_pos: Vec2,
    pub stats: PlayerStats,
    pub kills: u32,
    pub enemies_alive: usize,
    pub enemies_total: usize,
    pub near_merchant: bool,
    pub current_zone: &'static str,
    pub relic_claimed: bool,
    pub pending_victory: bool,
    pub rng: u32,
}

impl Game {
    pub fn rand_f32(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng >> 8) as f32 / (1u32 << 24) as f32
    }

    pub fn rand_range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.rand_f32()
    }
}

// ---- ECS components ----

pub struct Player {
    pub vel: Vec2,
    pub facing: f32,
    pub on_ground: bool,
    pub coyote: f32,
    pub jump_buffer: f32,
    pub air_jumps_left: u32,
    pub sword_cd: f32,
    pub magic_cd: f32,
    pub invuln: f32,
    pub hurt_flash: f32,
}

pub struct Enemy {
    pub kind: EnemyKind,
    pub hp: i32,
    pub max_hp: i32,
    pub vel: Vec2,
    pub dir: f32,
    pub home: Vec2,
    pub phase: f32,
    pub fire_cd: f32,
    pub hurt_flash: f32,
    pub hp_bar: Entity,
}

pub struct SwordSlash {
    pub timer: f32,
    pub duration: f32,
    pub facing: f32,
    pub damage: i32,
    pub reach: f32,
    pub hit_entities: Vec<Entity>,
}

pub struct MagicBolt {
    pub vel: Vec2,
    pub damage: i32,
    pub life: f32,
    pub from_player: bool,
}

pub struct DroppedCoin {
    pub vel: Vec2,
    pub value: u32,
    pub age: f32,
}

struct RelicProp {
    base_y: f32,
}

// ---- spawning helpers ----

fn load_assets(engine: &mut Engine) -> Assets {
    let t = engine.textures_mut();
    let mut load = |name: &str, bytes: &[u8]| t.add_png(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
    Assets {
        player: load("player.png", include_bytes!("../assets/player.png")),
        stalker: load("enemy_stalker.png", include_bytes!("../assets/enemy_stalker.png")),
        wisp: load("enemy_wisp.png", include_bytes!("../assets/enemy_wisp.png")),
        merchant: load("merchant.png", include_bytes!("../assets/merchant.png")),
        stone: load("stone_tile.png", include_bytes!("../assets/stone_tile.png")),
        bg: load("bg_ruins.png", include_bytes!("../assets/bg_ruins.png")),
        sword_slash: load("sword_slash.png", include_bytes!("../assets/sword_slash.png")),
        magic_bolt: load("magic_bolt.png", include_bytes!("../assets/magic_bolt.png")),
        coin: load("coin.png", include_bytes!("../assets/coin.png")),
        relic: load("relic.png", include_bytes!("../assets/relic.png")),
    }
}

fn spawn_level_tiles(world: &mut World, map: &LevelMap, stone: TextureHandle) {
    for ty in 0..MAP_H {
        for tx in 0..MAP_W {
            if !map.is_solid(tx as i32, ty as i32) {
                continue;
            }
            // Subtle shade variation so interior rock feels deeper than exposed surface tiles
            let exposed_top = !map.is_solid(tx as i32, ty as i32 + 1);
            let tint = if exposed_top { [1.0, 1.0, 1.0, 1.0] } else { [0.76, 0.78, 0.86, 1.0] };
            world.spawn((
                Transform::from_position(tile_center(tx, ty)),
                Sprite { color: tint, layer: LAYER_TILE, ..Sprite::new(stone) }.with_size(Vec2::splat(TILE)),
            ));
        }
    }
}

fn spawn_backgrounds(world: &mut World, map: &LevelMap, bg: TextureHandle) -> Vec<Entity> {
    let world_sz = map.world_size();
    let panel_w = 512.0;
    let panel_h = 320.0;
    let count = ((world_sz.x / panel_w).ceil() as usize) + 2;
    let mut out = Vec::with_capacity(count * 2);
    for row in 0..2 {
        let y = 140.0 + row as f32 * 240.0;
        for i in 0..count {
            let x = (i as f32) * panel_w;
            let e = world.spawn((
                Transform::from_position(Vec2::new(x, y)),
                Sprite { color: [0.55, 0.58, 0.68, 1.0], layer: LAYER_BG, ..Sprite::new(bg) }.with_size(Vec2::new(panel_w, panel_h)),
            ));
            out.push(e);
        }
    }
    out
}

fn spawn_enemy(world: &mut World, assets: Assets, kind: EnemyKind, pos: Vec2, phase: f32) -> Entity {
    let (tex, size, hp, bar_off, bar_fill) = match kind {
        EnemyKind::Stalker => (assets.stalker, Vec2::new(24.0, 24.0), STALKER_HP, Vec2::new(0.0, -28.0), [0.92, 0.25, 0.25, 1.0]),
        EnemyKind::Wisp => (assets.wisp, Vec2::new(22.0, 22.0), WISP_HP, Vec2::new(0.0, -25.0), [0.72, 0.35, 0.98, 1.0]),
    };

    // Reserve entity id for the enemy first so the HP bar can anchor to it.
    let enemy_entity = world.reserve_entity();
    let hp_bar = world.spawn((
        Anchor2D::entity(enemy_entity).with_offset(bar_off),
        Bar2D::new(Vec2::new(28.0, 4.0), 1.0, bar_fill, [0.1, 0.1, 0.14, 0.85]),
    ));

    world
        .insert(
            enemy_entity,
            (
                Transform::from_position(pos),
                Sprite { layer: LAYER_ENEMY, ..Sprite::new(tex) }.with_size(size),
                Enemy {
                    kind,
                    hp,
                    max_hp: hp,
                    vel: Vec2::ZERO,
                    dir: if phase > 0.5 { 1.0 } else { -1.0 },
                    home: pos,
                    phase: phase * std::f32::consts::TAU,
                    fire_cd: 1.0 + phase * 1.1,
                    hurt_flash: 0.0,
                    hp_bar,
                },
            ),
        )
        .expect("insert reserved enemy");

    enemy_entity
}

fn spawn_all_enemies(world: &mut World, assets: Assets, map: &LevelMap) -> usize {
    for (idx, sp) in map.enemies.iter().enumerate() {
        let phase = ((idx * 37) % 100) as f32 / 100.0;
        spawn_enemy(world, assets, sp.kind, sp.pos, phase);
    }
    map.enemies.len()
}

fn spawn_relic(world: &mut World, assets: Assets, pos: Vec2) -> Entity {
    world.spawn((
        Transform::from_position(pos + Vec2::new(0.0, 3.0)),
        Sprite { layer: LAYER_PROP, ..Sprite::new(assets.relic) }.with_size(Vec2::new(22.0, 22.0)),
        RelicProp { base_y: pos.y + 3.0 },
    ))
}

pub(crate) fn spawn_floating_text(world: &mut World, pos: Vec2, text: impl Into<String>, color: [f32; 4], size: f32) {
    world.spawn((
        Anchor2D::point(pos).with_offset(Vec2::new(0.0, -16.0)),
        Text2D { text: text.into(), size, color, bold: true },
        Floating2D::new(34.0, 0.75),
    ));
}

fn clear_combat_entities(world: &mut World) {
    let to_despawn: Vec<Entity> = world
        .query::<(Entity, &Enemy)>()
        .iter()
        .flat_map(|(e, en)| [e, en.hp_bar])
        .chain(world.query::<(Entity, &MagicBolt)>().iter().map(|(e, _)| e))
        .chain(world.query::<(Entity, &SwordSlash)>().iter().map(|(e, _)| e))
        .chain(world.query::<(Entity, &DroppedCoin)>().iter().map(|(e, _)| e))
        .collect();
    for e in to_despawn {
        let _ = world.despawn(e);
    }
}

/// Heal HP & MP to full and respawn all enemies (free Sanctuary rest).
pub fn rest_at_sanctuary(cx: &mut Ctx<'_>) {
    clear_combat_entities(cx.world);
    if let Some(state) = cx.resources.get_mut::<spells::SpellState>() {
        state.reset_epoch();
    }
    let (assets, map) = {
        let Some(g) = cx.resources.get_mut::<Game>() else { return };
        g.stats.hp = g.stats.max_hp();
        g.stats.mp = g.stats.max_mp();
        (g.assets, g.map.clone())
    };
    let count = spawn_all_enemies(cx.world, assets, &map);
    if let Some(g) = cx.resources.get_mut::<Game>() {
        g.enemies_alive = count;
        g.enemies_total = count;
    }
}

/// Start a fresh run from the Sanctuary with starter stats and all enemies + relic restored.
pub fn reset_run(cx: &mut Ctx<'_>) {
    clear_combat_entities(cx.world);
    if let Some(state) = cx.resources.get_mut::<spells::SpellState>() {
        state.reset_epoch();
    }
    let old_relic = cx.resources.get::<Game>().and_then(|g| g.relic);
    if let Some(r) = old_relic {
        let _ = cx.world.despawn(r);
    }
    let (assets, map, player_e) = {
        let Some(g) = cx.resources.get_mut::<Game>() else { return };
        g.stats = PlayerStats::default();
        g.kills = 0;
        g.relic_claimed = false;
        g.pending_victory = false;
        g.camera_pos = g.map.player_spawn;
        (g.assets, g.map.clone(), g.player)
    };
    if let Ok((t, p)) = cx.world.query_one_mut::<(&mut Transform, &mut Player)>(player_e) {
        t.position = map.player_spawn;
        p.vel = Vec2::ZERO;
        p.facing = 1.0;
        p.invuln = 0.8;
        p.sword_cd = 0.0;
        p.magic_cd = 0.0;
    }
    let count = spawn_all_enemies(cx.world, assets, &map);
    let relic = spawn_relic(cx.world, assets, map.relic_pos);
    if let Some(g) = cx.resources.get_mut::<Game>() {
        g.relic = Some(relic);
        g.enemies_alive = count;
        g.enemies_total = count;
    }
}

// ---- gameplay systems ----

/// Coin gravity, floor bounce, magnetic pull, and gold collection.
fn coin_system(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta().min(0.05);
    let t = cx.time.elapsed() as f32;
    let (player_e, map) = {
        let Some(g) = cx.resources.get::<Game>() else { return };
        (g.player, g.map.clone())
    };
    let player_pos = cx.world.get::<&Transform>(player_e).map(|t| t.position).unwrap_or(Vec2::ZERO);

    let mut picked: Vec<(Entity, Vec2, u32)> = Vec::new();
    for (e, tr, sp, coin) in cx.world.query_mut::<(Entity, &mut Transform, &mut Sprite, &mut DroppedCoin)>() {
        coin.age += dt;
        let to_p = player_pos - tr.position;
        let dist = to_p.length();

        if coin.age > 0.18 && dist < COIN_PICKUP_DIST {
            picked.push((e, tr.position, coin.value));
            continue;
        }

        if coin.age > 0.22 && dist < COIN_MAGNET_DIST {
            // Zip magnetically toward the player
            let pull = to_p.normalize_or_zero() * 210.0;
            coin.vel += (pull - coin.vel) * (1.0 - (-12.0 * dt).exp());
            tr.position += coin.vel * dt;
        } else {
            coin.vel.y = (coin.vel.y - GRAVITY * 0.85 * dt).max(-MAX_FALL_SPEED);
            let old_vy = coin.vel.y;
            let (new_pos, mut new_vel, grounded, hit_wall) = map.move_and_collide(tr.position, coin.vel, COIN_HALF, dt);
            if grounded && old_vy < -55.0 {
                new_vel.y = -old_vy * 0.42;
                new_vel.x *= 0.72;
            } else if grounded {
                new_vel.x *= (1.0 - 8.0 * dt).max(0.0);
            }
            if hit_wall {
                new_vel.x = -coin.vel.x * 0.45;
            }
            tr.position = new_pos;
            coin.vel = new_vel;
        }

        // Gentle sparkle pulse
        let scale = 0.92 + 0.12 * (t * 7.0 + coin.age * 3.0).sin().abs();
        sp.size = Vec2::new(11.0 * scale, 11.0);
    }

    let mut total_gain = 0u32;
    for (e, pos, val) in picked {
        let _ = cx.world.despawn(e);
        total_gain += val;
        spawn_floating_text(cx.world, pos + Vec2::new(0.0, 4.0), format!("+{val}G"), [1.0, 0.88, 0.22, 1.0], 12.0);
    }
    if total_gain > 0 {
        if let Some(g) = cx.resources.get_mut::<Game>() {
            g.stats.gold += total_gain;
        }
        sfx::play(cx, |s| s.coin, 0.4);
    }

    // Gentle hover animation on Relic Crown
    for (tr, relic) in cx.world.query_mut::<(&mut Transform, &RelicProp)>() {
        tr.position.y = relic.base_y + (t * 2.8).sin() * 3.0;
    }
}

/// Smooth clamped camera following the player with subtle parallax on the ruins backdrop.
fn camera_system(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta().min(0.05);
    let (player_e, camera_e, world_sz) = {
        let Some(g) = cx.resources.get::<Game>() else { return };
        (g.player, g.camera, g.map.world_size())
    };
    let Ok(target) = cx.world.get::<&Transform>(player_e).map(|t| t.position + Vec2::new(0.0, 14.0)) else {
        return;
    };

    let zoom = cx.resources.get::<TouchPad>().map_or(ZOOM, |p| p.zoom(ZOOM, cx.window.size.1));
    let view_half = Vec2::new(cx.window.size.0 as f32, cx.window.size.1 as f32) / (2.0 * zoom);
    let min_cam = view_half.min(world_sz * 0.5);
    let max_cam = (world_sz - view_half).max(world_sz * 0.5);

    let snapped = {
        let Some(g) = cx.resources.get_mut::<Game>() else { return };
        let k = 1.0 - (-8.5 * dt).exp();
        g.camera_pos += (target - g.camera_pos) * k;
        g.camera_pos = g.camera_pos.clamp(min_cam, max_cam);
        (g.camera_pos * zoom).round() / zoom
    };

    if let Ok((cam_tr, camera)) = cx.world.query_one_mut::<(&mut Transform, &mut Camera)>(camera_e) {
        cam_tr.position = snapped;
        camera.zoom = zoom;
    }
}

// ---- setup & entry point ----

/// Build the world, spawn the level, player, merchant, relic, enemies, and register gameplay systems.
/// Also used by headless integration tests.
pub fn setup(engine: &mut Engine) {
    let assets = load_assets(engine);
    let map = LevelMap::build();
    let world = engine.world_mut();

    let camera = world.spawn((
        Camera { zoom: ZOOM, clear_color: [0.03, 0.04, 0.07, 1.0], ..Camera::orthographic_2d() },
        Transform::from_position(map.player_spawn),
    ));

    let bg_entities = spawn_backgrounds(world, &map, assets.bg);
    spawn_level_tiles(world, &map, assets.stone);

    let merchant = world.spawn((
        Transform::from_position(map.merchant_pos + Vec2::new(0.0, 2.0)),
        Sprite { layer: LAYER_PROP, ..Sprite::new(assets.merchant) }.with_size(Vec2::new(26.0, 26.0)),
    ));
    let merchant_prompt = world.spawn((
        Anchor2D::entity(merchant).with_offset(Vec2::new(0.0, -34.0)),
        Text2D { text: "Merchant".into(), size: 12.0, color: [0.85, 0.8, 0.65, 0.9], bold: true },
    ));

    let relic = spawn_relic(world, assets, map.relic_pos);

    let player = world.spawn((
        Transform::from_position(map.player_spawn),
        Sprite { layer: LAYER_PLAYER, ..Sprite::new(assets.player) }.with_size(PLAYER_SPRITE_SIZE),
        Player {
            vel: Vec2::ZERO,
            facing: 1.0,
            on_ground: false,
            coyote: 0.0,
            jump_buffer: 0.0,
            air_jumps_left: 0,
            sword_cd: 0.0,
            magic_cd: 0.0,
            invuln: 0.5,
            hurt_flash: 0.0,
        },
    ));

    let enemy_count = spawn_all_enemies(world, assets, &map);

    engine.insert_resource(Game {
        assets,
        camera,
        player,
        merchant,
        merchant_prompt,
        relic: Some(relic),
        bg_entities,
        camera_pos: map.player_spawn,
        map,
        stats: PlayerStats::default(),
        kills: 0,
        enemies_alive: enemy_count,
        enemies_total: enemy_count,
        near_merchant: false,
        current_zone: "Sanctuary",
        relic_claimed: false,
        pending_victory: false,
        rng: 0x5EED_CAFE,
    });

    settings::setup(engine);
    touch::setup(engine);
    mods::setup(engine);
    if let Err(e) = engine.add_plugin(SpriteShaderPlugin::default()) {
        global_error(&format!("[ruin_blade] sprite shaders plugin failed: {e}"));
    }
    spells::setup(engine);
    engine.add_system(Stage::Update, combat::player_system).order(spells::ORDER_PLAYER).name("ruin_blade_player").run_if(ui::running);
    engine.add_system(Stage::Update, combat::enemy_ai_system).order(spells::ORDER_ENEMY_AI).name("ruin_blade_enemies").run_if(ui::running);
    engine.add_system(Stage::Update, combat::combat_system).order(spells::ORDER_COMBAT).name("ruin_blade_combat").run_if(ui::running);
    engine.add_system(Stage::Update, coin_system).order(spells::ORDER_COINS).name("ruin_blade_coins").run_if(ui::running);
    engine.add_system(Stage::Update, camera_system).order(spells::ORDER_CAMERA).name("ruin_blade_camera");
    engine.add_system(Stage::Update, combat::publish_spells_system).order(spells::ORDER_PUBLISH).name("ruin_blade_spells_publish");
}

#[main]
fn main() {
    match Engine::new("Ruin Blade") {
        Ok(mut engine) => {
            if let Err(e) = engine.add_plugin(AudioPlugin::new()) {
                eprintln!("audio plugin failed: {e}");
            } else if let Some(clips) = engine.resources_mut().get_mut::<Clips>() {
                let sfx = sfx::Sfx::register(clips);
                engine.insert_resource(sfx);
            }

            // Without stores (an old web page that does not boot them) the game still plays.
            match efeengine_storage::plugin!() {
                Ok(plugin) => {
                    if let Err(e) = engine.add_plugin(plugin) {
                        global_warn(&format!("[ruin_blade] settings will not be saved: {e}"));
                    }
                }
                Err(e) => global_warn(&format!("[ruin_blade] settings will not be saved: {e}")),
            }
            setup(&mut engine);

            if let Err(e) = engine.add_plugin(ui::plugin()) {
                eprintln!("ui plugin failed: {e}");
            }
            if let Err(e) = engine.add_plugin(WorldUiPlugin) {
                eprintln!("world ui plugin failed: {e}");
            }
            ui::setup(&mut engine, false);
            mods::load_bundled(&mut engine, &mods::Controls::from_host());

            global_info("[ruin_blade] A/D Move | Space Jump | J/LMB Sword | K/RMB Magic | E Shop | Esc Pause");
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}
