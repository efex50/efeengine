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
use efeengine_world_ui::{Anchor2D, Bar2D, Floating2D, Text2D, WorldUiPlugin};

pub mod map;
pub mod settings;
pub mod sfx;
pub mod touch;
pub mod ui;

use map::{EnemyKind, LevelMap, MAP_H, MAP_W, TILE, tile_center};
use touch::{Button, TouchPad};

// ---- tuning constants ----

const ZOOM: f32 = 2.4;
const GRAVITY: f32 = 720.0;
const MAX_FALL_SPEED: f32 = 420.0;

const PLAYER_HALF: Vec2 = Vec2::new(5.5, 10.0);
const PLAYER_SPRITE_SIZE: Vec2 = Vec2::new(24.0, 24.0);
const PLAYER_SPEED: f32 = 128.0;
const JUMP_VEL: f32 = 298.0;
const DOUBLE_JUMP_VEL: f32 = 278.0;
const COYOTE_TIME: f32 = 0.11;
const JUMP_BUFFER_TIME: f32 = 0.12;

const SWORD_COOLDOWN: f32 = 0.30;
const SWORD_DURATION: f32 = 0.15;
const SWORD_MANA_GAIN: f32 = 8.0;

const MAGIC_COOLDOWN: f32 = 0.36;
const MAGIC_MANA_COST: f32 = 18.0;
const MAGIC_SPEED: f32 = 285.0;
const MAGIC_LIFE: f32 = 1.45;

const STALKER_HALF: Vec2 = Vec2::new(6.0, 10.0);
const STALKER_HP: i32 = 45;
const STALKER_PATROL_SPEED: f32 = 46.0;
const STALKER_CHASE_SPEED: f32 = 76.0;
const STALKER_DAMAGE: i32 = 12;

const WISP_HALF: Vec2 = Vec2::new(7.5, 7.5);
const WISP_HP: i32 = 35;
const WISP_DAMAGE: i32 = 10;
const WISP_ORB_SPEED: f32 = 122.0;
const WISP_FIRE_INTERVAL: f32 = 2.25;

const COIN_HALF: Vec2 = Vec2::new(4.5, 4.5);
const COIN_VALUE: u32 = 5;
const COIN_MAGNET_DIST: f32 = 40.0;
const COIN_PICKUP_DIST: f32 = 13.0;

pub const POTION_COST: u32 = 15;
pub const POTION_HEAL: i32 = 50;
pub const WIND_BOOTS_COST: u32 = 40;
const MERCHANT_INTERACT_DIST: f32 = 38.0;

// Draw layers
const LAYER_BG: i32 = -30;
const LAYER_TILE: i32 = -10;
const LAYER_PROP: i32 = -2;
const LAYER_COIN: i32 = 2;
const LAYER_ENEMY: i32 = 4;
const LAYER_PLAYER: i32 = 6;
const LAYER_VFX: i32 = 8;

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

fn spawn_floating_text(world: &mut World, pos: Vec2, text: impl Into<String>, color: [f32; 4], size: f32) {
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

/// Player platforming movement, coyote time, jump buffer, double jump, sword & magic attacks.
fn player_system(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta().min(0.05);
    let (player_e, assets, map, stats_snapshot) = {
        let Some(g) = cx.resources.get_mut::<Game>() else { return };
        // Passive mana regeneration
        let max_mp = g.stats.max_mp();
        g.stats.mp = (g.stats.mp + g.stats.mp_regen() * dt).min(max_mp);
        (g.player, g.assets, g.map.clone(), g.stats.clone())
    };

    let pad = cx.resources.get::<TouchPad>();
    let held = |b: Button| pad.as_ref().is_some_and(|p| p.held(b));
    let tapped = |b: Button| pad.as_ref().is_some_and(|p| p.just_pressed(b));
    let touch_first = pad.as_ref().is_some_and(|p| p.visible);

    let input = cx.game_input();
    let left = input.pressed(KeyCode::A) || input.pressed(KeyCode::Left) || held(Button::Left);
    let right = input.pressed(KeyCode::D) || input.pressed(KeyCode::Right) || held(Button::Right);
    let move_x = right as i32 as f32 - left as i32 as f32;

    let jump_just =
        input.just_pressed(KeyCode::Space) || input.just_pressed(KeyCode::W) || input.just_pressed(KeyCode::Up) || tapped(Button::Jump);
    let jump_held = input.pressed(KeyCode::Space) || input.pressed(KeyCode::W) || input.pressed(KeyCode::Up) || held(Button::Jump);

    let sword_just = input.just_pressed(KeyCode::J)
        || input.just_pressed(KeyCode::Z)
        || input.mouse_just_pressed(MouseButton::Left)
        || tapped(Button::Sword);
    let magic_just = input.just_pressed(KeyCode::K)
        || input.just_pressed(KeyCode::X)
        || input.mouse_just_pressed(MouseButton::Right)
        || tapped(Button::Magic);
    drop(pad);

    let mut did_jump = false;
    let mut spawn_slash: Option<(Vec2, f32, i32, f32)> = None;
    let mut spawn_bolt: Option<(Vec2, f32, i32)> = None;
    let mut no_mana_pos: Option<Vec2> = None;

    {
        let Ok((tr, sp, pl)) = cx.world.query_one_mut::<(&mut Transform, &mut Sprite, &mut Player)>(player_e) else {
            return;
        };

        pl.sword_cd = (pl.sword_cd - dt).max(0.0);
        pl.magic_cd = (pl.magic_cd - dt).max(0.0);
        pl.invuln = (pl.invuln - dt).max(0.0);
        pl.hurt_flash = (pl.hurt_flash - dt).max(0.0);

        if move_x != 0.0 {
            pl.facing = move_x.signum();
        }

        // Smooth acceleration/deceleration so movement feels snappy
        let target_vx = move_x * PLAYER_SPEED;
        let accel = if pl.on_ground { 1600.0 } else { 980.0 };
        let diff = target_vx - pl.vel.x;
        let step = accel * dt;
        pl.vel.x += diff.clamp(-step, step);

        // Coyote time & jump buffer
        if pl.on_ground {
            pl.coyote = COYOTE_TIME;
            pl.air_jumps_left = if stats_snapshot.double_jump { 1 } else { 0 };
        } else {
            pl.coyote = (pl.coyote - dt).max(0.0);
        }
        if jump_just {
            pl.jump_buffer = JUMP_BUFFER_TIME;
        } else {
            pl.jump_buffer = (pl.jump_buffer - dt).max(0.0);
        }

        // Execute ground/coyote jump or Wind Boots double jump
        if pl.jump_buffer > 0.0 {
            if pl.coyote > 0.0 {
                pl.vel.y = JUMP_VEL;
                pl.on_ground = false;
                pl.coyote = 0.0;
                pl.jump_buffer = 0.0;
                did_jump = true;
            } else if pl.air_jumps_left > 0 {
                pl.vel.y = DOUBLE_JUMP_VEL;
                pl.air_jumps_left -= 1;
                pl.jump_buffer = 0.0;
                did_jump = true;
            }
        }

        // Variable jump height when button released while ascending
        if !jump_held && pl.vel.y > 110.0 {
            pl.vel.y *= 0.82;
        }

        // Gravity & tile collision
        pl.vel.y = (pl.vel.y - GRAVITY * dt).max(-MAX_FALL_SPEED);
        let (new_pos, new_vel, grounded, _) = map.move_and_collide(tr.position, pl.vel, PLAYER_HALF, dt);
        tr.position = new_pos;
        pl.vel = new_vel;
        pl.on_ground = grounded;

        // Flip & invulnerability / hurt tint
        sp.flip = if pl.facing < 0.0 { Sprite::FLIP_X } else { 0 };
        sp.color = if pl.hurt_flash > 0.0 {
            [1.0, 0.35, 0.35, 1.0]
        } else if pl.invuln > 0.0 && ((cx.time.elapsed() * 18.0) as i32 % 2 == 0) {
            [1.0, 1.0, 1.0, 0.5]
        } else {
            [1.0, 1.0, 1.0, 1.0]
        };

        // Attack 1: Sword Slash
        if sword_just && pl.sword_cd <= 0.0 {
            pl.sword_cd = SWORD_COOLDOWN;
            let reach = stats_snapshot.sword_reach();
            spawn_slash = Some((tr.position + Vec2::new(pl.facing * (reach * 0.65), 1.0), pl.facing, stats_snapshot.sword_damage(), reach));
        }

        // Attack 2: Ranged Magic Bolt
        if magic_just && pl.magic_cd <= 0.0 {
            if stats_snapshot.mp >= MAGIC_MANA_COST {
                pl.magic_cd = MAGIC_COOLDOWN;
                spawn_bolt = Some((tr.position + Vec2::new(pl.facing * 12.0, 2.0), pl.facing, stats_snapshot.magic_damage()));
            } else {
                pl.magic_cd = 0.25;
                no_mana_pos = Some(tr.position);
            }
        }
    }

    if did_jump {
        sfx::play(cx, |s| s.jump, 0.35);
    }

    if let Some((pos, facing, damage, reach)) = spawn_slash {
        let size = Vec2::new(reach, 26.0);
        cx.world.spawn((
            Transform::from_position(pos),
            Sprite {
                layer: LAYER_VFX,
                flip: if facing < 0.0 { Sprite::FLIP_X } else { 0 },
                color: [0.85, 0.98, 1.0, 0.95],
                ..Sprite::new(assets.sword_slash)
            }
            .with_size(size),
            SwordSlash { timer: SWORD_DURATION, duration: SWORD_DURATION, facing, damage, reach, hit_entities: Vec::new() },
        ));
        sfx::play(cx, |s| s.sword, 0.45);
    }

    if let Some((pos, facing, damage)) = spawn_bolt {
        if let Some(g) = cx.resources.get_mut::<Game>() {
            g.stats.mp = (g.stats.mp - MAGIC_MANA_COST).max(0.0);
        }
        cx.world.spawn((
            Transform::from_position(pos),
            Sprite {
                layer: LAYER_VFX,
                flip: if facing < 0.0 { Sprite::FLIP_X } else { 0 },
                color: [1.0, 1.0, 1.0, 1.0],
                ..Sprite::new(assets.magic_bolt)
            }
            .with_size(Vec2::new(20.0, 12.0)),
            MagicBolt { vel: Vec2::new(facing * MAGIC_SPEED, 0.0), damage, life: MAGIC_LIFE, from_player: true },
        ));
        sfx::play(cx, |s| s.magic, 0.45);
    }

    if let Some(pos) = no_mana_pos {
        spawn_floating_text(cx.world, pos, "Low MP!", [0.45, 0.72, 1.0, 1.0], 12.0);
    }

    // Update merchant proximity, zone name, and merchant prompt visibility
    let player_pos = cx.world.get::<&Transform>(player_e).map(|t| t.position).unwrap_or(map.player_spawn);
    let (near, prompt_e, relic_e, relic_claimed) = {
        let Some(g) = cx.resources.get_mut::<Game>() else { return };
        g.current_zone = g.map.zone_name(player_pos);
        g.near_merchant = player_pos.distance(g.map.merchant_pos) <= MERCHANT_INTERACT_DIST;
        (g.near_merchant, g.merchant_prompt, g.relic, g.relic_claimed)
    };
    if let Ok(mut txt) = cx.world.get::<&mut Text2D>(prompt_e) {
        txt.text = match (near, touch_first) {
            (true, false) => "[E] Merchant Shop".into(),
            (true, true) => "Merchant Shop".into(),
            (false, _) => "Merchant".into(),
        };
        txt.color = if near { [1.0, 0.9, 0.35, 1.0] } else { [0.75, 0.72, 0.65, 0.85] };
    }

    // Check Relic Crown pickup (Victory!)
    if !relic_claimed
        && let Some(re) = relic_e
        && let Ok(rpos) = cx.world.get::<&Transform>(re).map(|t| t.position)
        && player_pos.distance(rpos) < 18.0
    {
        let _ = cx.world.despawn(re);
        if let Some(g) = cx.resources.get_mut::<Game>() {
            g.relic = None;
            g.relic_claimed = true;
            g.pending_victory = true;
            g.stats.gold += 100;
        }
        spawn_floating_text(cx.world, rpos, "+100G RELIC!", [1.0, 0.9, 0.25, 1.0], 16.0);
        sfx::play(cx, |s| s.victory, 0.6);
    }
}

/// AI & physics for the 2 enemy types: Ruin Stalker (melee) and Void Wisp (flying ranged).
fn enemy_ai_system(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta().min(0.05);
    let t = cx.time.elapsed() as f32;
    let (player_e, map, bolt_tex) = {
        let Some(g) = cx.resources.get::<Game>() else { return };
        (g.player, g.map.clone(), g.assets.magic_bolt)
    };
    let player_pos = cx.world.get::<&Transform>(player_e).map(|t| t.position).unwrap_or(Vec2::ZERO);

    let mut enemy_shots: Vec<(Vec2, Vec2)> = Vec::new();

    for (tr, sp, en) in cx.world.query_mut::<(&mut Transform, &mut Sprite, &mut Enemy)>() {
        en.hurt_flash = (en.hurt_flash - dt).max(0.0);
        let to_player = player_pos - tr.position;
        let dist = to_player.length();

        match en.kind {
            EnemyKind::Stalker => {
                // Chase if player is nearby on roughly the same elevation; otherwise patrol safely.
                let chasing = to_player.x.abs() < 135.0 && to_player.y.abs() < 42.0;
                if chasing && to_player.x.abs() > 8.0 {
                    en.dir = to_player.x.signum();
                }

                // Turn before walking off a ledge!
                let floor_ahead = map.has_floor_ahead(tr.position, STALKER_HALF, en.dir);
                let speed = if chasing {
                    if floor_ahead { STALKER_CHASE_SPEED } else { 0.0 }
                } else {
                    if !floor_ahead {
                        en.dir = -en.dir;
                    }
                    STALKER_PATROL_SPEED
                };

                // Blend knockback velocity back toward desired patrol/chase velocity
                let target_vx = en.dir * speed;
                en.vel.x += (target_vx - en.vel.x) * (1.0 - (-10.0 * dt).exp());
                en.vel.y = (en.vel.y - GRAVITY * dt).max(-MAX_FALL_SPEED);

                let (new_pos, new_vel, _, hit_wall) = map.move_and_collide(tr.position, en.vel, STALKER_HALF, dt);
                tr.position = new_pos;
                en.vel = new_vel;
                if hit_wall && !chasing {
                    en.dir = -en.dir;
                }

                sp.flip = if en.dir < 0.0 { Sprite::FLIP_X } else { 0 };
                sp.color = if en.hurt_flash > 0.0 {
                    [1.0, 0.3, 0.3, 1.0]
                } else if chasing {
                    [1.0, 0.84, 0.84, 1.0]
                } else {
                    [1.0, 1.0, 1.0, 1.0]
                };
            }
            EnemyKind::Wisp => {
                // Hover smoothly around home anchor; gently drift toward optimal casting range if player is close.
                let bob = Vec2::new((t * 1.4 + en.phase).cos() * 14.0, (t * 2.6 + en.phase).sin() * 8.0);
                let mut goal = en.home + bob;
                if dist < 195.0 {
                    en.dir = if to_player.x >= 0.0 { 1.0 } else { -1.0 };
                    // Drift slightly toward player while maintaining comfortable hover distance (~90u)
                    let desired = player_pos - to_player.normalize_or_zero() * 95.0 + Vec2::new(0.0, 26.0);
                    goal = en.home.lerp(desired, 0.35) + bob * 0.5;

                    en.fire_cd -= dt;
                    if en.fire_cd <= 0.0 {
                        en.fire_cd = WISP_FIRE_INTERVAL;
                        let aim = to_player.normalize_or_zero();
                        if aim.length_squared() > 0.01 {
                            enemy_shots.push((tr.position + aim * 10.0, aim * WISP_ORB_SPEED));
                        }
                    }
                } else {
                    en.fire_cd = en.fire_cd.max(0.75);
                }

                let steer = (goal - tr.position) * 3.0;
                en.vel += (steer - en.vel) * (1.0 - (-6.0 * dt).exp());
                let (new_pos, new_vel, _, _) = map.move_and_collide(tr.position, en.vel, WISP_HALF, dt);
                tr.position = new_pos;
                en.vel = new_vel;

                let telegraph = en.fire_cd < 0.35 && dist < 195.0;
                sp.flip = if en.dir < 0.0 { Sprite::FLIP_X } else { 0 };
                sp.color = if en.hurt_flash > 0.0 {
                    [1.0, 0.4, 0.4, 1.0]
                } else if telegraph {
                    [1.0, 0.7, 1.0, 1.0]
                } else {
                    [1.0, 1.0, 1.0, 1.0]
                };
            }
        }
    }

    // Spawn Void Wisp dark orbs
    for (pos, vel) in enemy_shots {
        cx.world.spawn((
            Transform { position: pos, rotation: vel.y.atan2(vel.x), scale: Vec2::ONE },
            Sprite { color: [0.95, 0.25, 0.95, 1.0], layer: LAYER_VFX, ..Sprite::new(bolt_tex) }.with_size(Vec2::new(14.0, 10.0)),
            MagicBolt { vel, damage: WISP_DAMAGE, life: 2.2, from_player: false },
        ));
        sfx::play(cx, |s| s.magic, 0.24);
    }
}

/// Update Sword Slashes, Magic Bolts, combat hits, enemy deaths, coin drops, and player contact damage.
fn combat_system(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta().min(0.05);
    let (player_e, map, coin_tex) = {
        let Some(g) = cx.resources.get::<Game>() else { return };
        (g.player, g.map.clone(), g.assets.coin)
    };
    let player_pos = cx.world.get::<&Transform>(player_e).map(|t| t.position).unwrap_or(Vec2::ZERO);

    // Collect enemy snapshots for hit checks
    let enemy_boxes: Vec<(Entity, Vec2, Vec2)> = cx
        .world
        .query::<(Entity, &Transform, &Enemy)>()
        .iter()
        .map(|(e, t, en)| {
            let half = match en.kind {
                EnemyKind::Stalker => STALKER_HALF,
                EnemyKind::Wisp => WISP_HALF,
            };
            (e, t.position, half)
        })
        .collect();

    // Pending hits on enemies: (enemy_entity, damage, knockback_dir, from_sword)
    let mut enemy_hits: Vec<(Entity, i32, Vec2, bool)> = Vec::new();
    let mut despawn_list: Vec<Entity> = Vec::new();
    let mut player_damage: Option<(i32, Vec2)> = None;

    // 1) Sword Slash lifetime & hits (follows player slightly)
    for (e, tr, sp, slash) in cx.world.query_mut::<(Entity, &mut Transform, &mut Sprite, &mut SwordSlash)>() {
        slash.timer -= dt;
        tr.position = player_pos + Vec2::new(slash.facing * (slash.reach * 0.65), 1.0);
        let alpha = (slash.timer / slash.duration).clamp(0.0, 1.0);
        sp.color[3] = alpha;

        let half = Vec2::new(slash.reach * 0.55, 13.0);
        for &(ee, epos, ehalf) in &enemy_boxes {
            if slash.hit_entities.contains(&ee) {
                continue;
            }
            if aabb_overlap(tr.position, half, epos, ehalf) {
                slash.hit_entities.push(ee);
                enemy_hits.push((ee, slash.damage, Vec2::new(slash.facing * 130.0, 85.0), true));
            }
        }
        if slash.timer <= 0.0 {
            despawn_list.push(e);
        }
    }

    // 2) Magic Bolts (player bolts hit enemies; wisp orbs hit player)
    for (e, tr, bolt) in cx.world.query_mut::<(Entity, &mut Transform, &mut MagicBolt)>() {
        bolt.life -= dt;
        tr.position += bolt.vel * dt;

        let mut destroy = bolt.life <= 0.0 || map.is_solid_at(tr.position);
        if !destroy {
            if bolt.from_player {
                let half = Vec2::new(8.0, 6.0);
                for &(ee, epos, ehalf) in &enemy_boxes {
                    if aabb_overlap(tr.position, half, epos, ehalf) {
                        enemy_hits.push((ee, bolt.damage, Vec2::new(bolt.vel.x.signum() * 95.0, 55.0), false));
                        destroy = true;
                        break;
                    }
                }
            } else if aabb_overlap(tr.position, Vec2::new(5.0, 5.0), player_pos, PLAYER_HALF) {
                player_damage = Some((bolt.damage, Vec2::new(bolt.vel.x.signum() * 120.0, 110.0)));
                destroy = true;
            }
        }
        if destroy {
            despawn_list.push(e);
        }
    }

    for e in despawn_list {
        let _ = cx.world.despawn(e);
    }

    // 3) Apply enemy hits, update HP bars, handle kills & coin drops
    let mut dead_enemies: Vec<(Entity, Entity, Vec2, EnemyKind)> = Vec::new();
    let mut sword_hits_landed = 0u32;
    let mut any_hit = false;

    for (ee, dmg, knock, from_sword) in enemy_hits {
        let mut bar_update: Option<(Entity, f32)> = None;
        let mut hit_pos = None;
        if let Ok((tr, en)) = cx.world.query_one_mut::<(&Transform, &mut Enemy)>(ee) {
            if en.hp <= 0 {
                continue;
            }
            any_hit = true;
            if from_sword {
                sword_hits_landed += 1;
            }
            en.hp -= dmg;
            en.vel = knock;
            en.hurt_flash = 0.14;
            hit_pos = Some(tr.position);
            bar_update = Some((en.hp_bar, (en.hp.max(0) as f32) / (en.max_hp as f32)));
            if en.hp <= 0 {
                dead_enemies.push((ee, en.hp_bar, tr.position, en.kind));
            }
        }
        if let Some((bar_e, frac)) = bar_update
            && let Ok(mut bar) = cx.world.get::<&mut Bar2D>(bar_e)
        {
            bar.fraction = frac;
        }
        if let Some(p) = hit_pos {
            let color = if from_sword { [1.0, 0.95, 0.85, 1.0] } else { [0.45, 0.88, 1.0, 1.0] };
            spawn_floating_text(cx.world, p + Vec2::new(0.0, 6.0), format!("-{dmg}"), color, 13.0);
        }
    }

    if sword_hits_landed > 0
        && let Some(g) = cx.resources.get_mut::<Game>()
    {
        let max_mp = g.stats.max_mp();
        g.stats.mp = (g.stats.mp + SWORD_MANA_GAIN * sword_hits_landed as f32).min(max_mp);
    }

    let mut any_death = false;
    for (ee, bar_e, pos, kind) in dead_enemies {
        any_death = true;
        let _ = cx.world.despawn(ee);
        let _ = cx.world.despawn(bar_e);

        let coin_count = match kind {
            EnemyKind::Stalker => 3,
            EnemyKind::Wisp => 4,
        };
        let mut drops = Vec::with_capacity(coin_count);
        if let Some(g) = cx.resources.get_mut::<Game>() {
            g.kills += 1;
            g.enemies_alive = g.enemies_alive.saturating_sub(1);
            for _ in 0..coin_count {
                let vx = g.rand_range(-78.0, 78.0);
                let vy = g.rand_range(120.0, 195.0);
                drops.push(Vec2::new(vx, vy));
            }
        }
        for vel in drops {
            cx.world.spawn((
                Transform::from_position(pos + Vec2::new(0.0, 3.0)),
                Sprite { layer: LAYER_COIN, ..Sprite::new(coin_tex) }.with_size(Vec2::splat(11.0)),
                DroppedCoin { vel, value: COIN_VALUE, age: 0.0 },
            ));
        }
    }

    if any_death {
        sfx::play(cx, |s| s.enemy_die, 0.5);
    } else if any_hit {
        sfx::play(cx, |s| s.enemy_hit, 0.42);
    }

    // 4) Contact damage from living enemies to player
    if player_damage.is_none() {
        for (_, (tr, en)) in cx.world.query::<(Entity, (&Transform, &Enemy))>().iter() {
            let half = match en.kind {
                EnemyKind::Stalker => STALKER_HALF,
                EnemyKind::Wisp => WISP_HALF,
            };
            if aabb_overlap(player_pos, PLAYER_HALF, tr.position, half) {
                let dmg = match en.kind {
                    EnemyKind::Stalker => STALKER_DAMAGE,
                    EnemyKind::Wisp => WISP_DAMAGE,
                };
                let push_x = (player_pos.x - tr.position.x).signum();
                let push_x = if push_x == 0.0 { 1.0 } else { push_x };
                player_damage = Some((dmg, Vec2::new(push_x * 135.0, 145.0)));
                break;
            }
        }
    }

    // Apply player damage (or respawn at Sanctuary on defeat)
    if let Some((dmg, knock)) = player_damage {
        let can_hurt = cx.world.get::<&Player>(player_e).is_ok_and(|p| p.invuln <= 0.0);
        if can_hurt {
            let mut died = false;
            if let Some(g) = cx.resources.get_mut::<Game>() {
                g.stats.hp = (g.stats.hp - dmg).max(0);
                if g.stats.hp == 0 {
                    died = true;
                    g.stats.hp = g.stats.max_hp();
                    g.stats.mp = g.stats.max_mp();
                }
            }
            if let Ok((tr, pl)) = cx.world.query_one_mut::<(&mut Transform, &mut Player)>(player_e) {
                if died {
                    tr.position = map.player_spawn;
                    pl.vel = Vec2::ZERO;
                    pl.invuln = 1.5;
                    pl.hurt_flash = 0.35;
                } else {
                    pl.vel = knock;
                    pl.invuln = 0.85;
                    pl.hurt_flash = 0.18;
                }
            }
            if died {
                spawn_floating_text(
                    cx.world,
                    map.player_spawn + Vec2::new(0.0, 10.0),
                    "Returned to Sanctuary!",
                    [1.0, 0.5, 0.5, 1.0],
                    14.0,
                );
            } else {
                spawn_floating_text(cx.world, player_pos + Vec2::new(0.0, 8.0), format!("-{dmg} HP"), [1.0, 0.32, 0.32, 1.0], 13.0);
            }
            sfx::play(cx, |s| s.player_hurt, 0.55);
        }
    }
}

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

fn aabb_overlap(a: Vec2, ha: Vec2, b: Vec2, hb: Vec2) -> bool {
    (a.x - b.x).abs() < (ha.x + hb.x) && (a.y - b.y).abs() < (ha.y + hb.y)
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
    engine.add_system(Stage::Update, player_system).name("ruin_blade_player").run_if(ui::running);
    engine.add_system(Stage::Update, enemy_ai_system).name("ruin_blade_enemies").run_if(ui::running);
    engine.add_system(Stage::Update, combat_system).name("ruin_blade_combat").run_if(ui::running);
    engine.add_system(Stage::Update, coin_system).name("ruin_blade_coins").run_if(ui::running);
    engine.add_system(Stage::Update, camera_system).name("ruin_blade_camera");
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

            engine.set_renderer_2d(SpriteRenderer::new());
            global_info("[ruin_blade] A/D Move | Space Jump | J/LMB Sword | K/RMB Magic | E Shop | Esc Pause");
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}
