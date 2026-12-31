//! Authoritative game simulation shared by both the dedicated server and local offline play.
//! Covers Defuse & Deathmatch rules, buy menu transactions, C4 plant/defuse/explode,
//! hitscan combat with wallbangs, grenades, and waypoint-navigating tactical bots.

pub mod bots;
pub mod combat;
pub mod grenades;

use std::collections::BTreeMap;

use efeengine_core::prelude::*;
use efeengine_multiplayer::Replicated;
use efeengine_physics3d::{Physics3D, QueryFilter3D};

use crate::map::{ActiveMap, STAND_H};
use crate::protocol::{
    BOMB_CARRIED, BOMB_DEFUSED, BOMB_DROPPED, BOMB_EXPLODED, BOMB_NONE, BOMB_PLANTED,
    BTN_ALT_FIRE, BTN_FIRE, BTN_RELOAD, BTN_USE, MODE_DEATHMATCH, MODE_DEFUSE, NetGrenade,
    NetMatch, NetPlayer, PHASE_FREEZE, PHASE_LIVE, PHASE_MATCH_END, PHASE_ROUND_END, PlayerBody,
    PlayerInput, TEAM_CT, TEAM_T, name_bytes, step_player_movement_physics,
};
use crate::weapons::{BuyItem, WeaponId, WeaponSlot};

pub const FREEZE_TICKS: u32 = 5 * 60;
pub const LIVE_DEFUSE_TICKS: u32 = 115 * 60;
pub const LIVE_DM_TICKS: u32 = 10 * 60 * 60;
pub const ROUND_END_TICKS: u32 = 5 * 60;
pub const MATCH_END_TICKS: u32 = 8 * 60;
pub const BOMB_TIMER_TICKS: u32 = 40 * 60;
pub const PLANT_TICKS: u16 = 192; // 3.2 s
pub const DEFUSE_TICKS_NO_KIT: u16 = 600; // 10 s
pub const DEFUSE_TICKS_KIT: u16 = 300; // 5 s
pub const DM_RESPAWN_TICKS: u16 = 120; // 2 s
pub const DM_FRAG_LIMIT: u16 = 30;
pub const DEFUSE_WIN_ROUNDS: u16 = 13;

/// Per-player server-only auxiliary state (not replicated on the wire).
#[derive(Debug, Default, Clone)]
pub struct PlayerAux {
    pub prev_buttons: u16,
    pub spray_count: u8,
    pub last_shot_tick: u32,
    pub action_ticks: u16,
    pub primary_mag: u16,
    pub primary_res: u16,
    pub secondary_mag: u16,
    pub secondary_res: u16,
    pub last_input: PlayerInput,
    pub bot: Option<bots::BotBrain>,
}

/// Authoritative match controller resource (lives on dedicated server or offline client).
pub struct SimState {
    pub tick: u32,
    pub rng: u32,
    pub mode: u8,
    pub map_id: u8,
    pub bot_count: usize,
    pub match_entity: Option<Entity>,
    pub t_loss_streak: u8,
    pub ct_loss_streak: u8,
    pub aux: BTreeMap<u32, PlayerAux>,
    pub next_slot: u32,
}

impl SimState {
    pub fn new(mode: u8, map_id: u8, bot_count: usize, seed: u32) -> Self {
        Self {
            tick: 0,
            rng: seed | 1,
            mode,
            map_id,
            bot_count,
            match_entity: None,
            t_loss_streak: 0,
            ct_loss_streak: 0,
            aux: BTreeMap::new(),
            next_slot: 1,
        }
    }

    pub fn rand_u32(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }

    pub fn rand_f32(&mut self) -> f32 {
        (self.rand_u32() >> 8) as f32 / (1u32 << 23) as f32
    }

    pub fn rand_signed(&mut self) -> f32 {
        self.rand_f32() * 2.0 - 1.0
    }

    pub fn alloc_slot(&mut self) -> u32 {
        let s = self.next_slot;
        self.next_slot += 1;
        s
    }
}

/// Spawn the singleton `NetMatch` entity and initial bots.
pub fn init_match(world: &mut World, sim: &mut SimState, map: &ActiveMap) {
    let phase = if sim.mode == MODE_DEFUSE { PHASE_FREEZE } else { PHASE_LIVE };
    let phase_ticks = if sim.mode == MODE_DEFUSE { FREEZE_TICKS } else { LIVE_DM_TICKS };
    let me = world.spawn((
        Replicated,
        NetMatch {
            mode: sim.mode,
            map_id: map.id,
            phase,
            phase_ticks,
            round: 1,
            ..Default::default()
        },
    ));
    sim.match_entity = Some(me);

    // Spawn configured bots balanced across T and CT.
    let bot_names = [
        "BOT_Mehmet", "BOT_Can", "BOT_Kerem", "BOT_Ali", "BOT_Yusuf", "BOT_Emre", "BOT_Burak",
        "BOT_Kaan", "BOT_Mert", "BOT_Omer", "BOT_Efe", "BOT_Arda",
    ];
    for i in 0..sim.bot_count {
        let team = if i % 2 == 0 { TEAM_CT } else { TEAM_T };
        let bname = bot_names[i % bot_names.len()];
        spawn_player(world, sim, map, team, true, bname);
    }

    if sim.mode == MODE_DEFUSE {
        assign_c4_to_t(world, sim);
    }
}

/// Spawn a new player or bot entity with starting loadout.
pub fn spawn_player(
    world: &mut World,
    sim: &mut SimState,
    map: &ActiveMap,
    team: u8,
    is_bot: bool,
    display_name: &str,
) -> Entity {
    let slot = sim.alloc_slot();
    let (pos, yaw) = pick_spawn(world, map, sim.mode, team, slot);
    let pistol = if team == TEAM_T { WeaponId::Glock18 } else { WeaponId::Usp };
    let primary = if sim.mode == MODE_DEATHMATCH {
        if team == TEAM_T { WeaponId::Ak47 } else { WeaponId::M4a1 }
    } else {
        WeaponId::Knife
    };
    let active = if primary != WeaponId::Knife { primary } else { pistol };
    let p_spec = primary.spec();
    let s_spec = pistol.spec();
    let a_spec = active.spec();

    let player = NetPlayer {
        slot,
        team,
        alive: 1,
        is_bot: u8::from(is_bot),
        hp: 100,
        armor: if sim.mode == MODE_DEATHMATCH { 100 } else { 0 },
        helmet: u8::from(sim.mode == MODE_DEATHMATCH),
        has_defuse_kit: 0,
        has_c4: 0,
        money: if sim.mode == MODE_DEATHMATCH { 16000 } else { 800 },
        weapon: active as u8,
        primary_weapon: if primary != WeaponId::Knife { primary as u8 } else { 0 },
        secondary_weapon: pistol as u8,
        he_count: u8::from(sim.mode == MODE_DEATHMATCH),
        flash_count: 0,
        smoke_count: 0,
        ammo_mag: a_spec.mag_size,
        ammo_reserve: a_spec.max_reserve,
        name: name_bytes(display_name),
        ..Default::default()
    };

    let body = PlayerBody { x: pos.x, y: pos.y, z: pos.z, yaw, grounded: 1, ..Default::default() };

    let mut aux = PlayerAux {
        primary_mag: if primary != WeaponId::Knife { p_spec.mag_size } else { 0 },
        primary_res: if primary != WeaponId::Knife { p_spec.max_reserve } else { 0 },
        secondary_mag: s_spec.mag_size,
        secondary_res: s_spec.max_reserve,
        ..Default::default()
    };
    if is_bot {
        aux.bot = Some(bots::BotBrain::new(sim.rand_u32()));
    }
    sim.aux.insert(slot, aux);

    world.spawn((Replicated, body, player))
}

/// Choose a clean spawn point for a player.
pub fn pick_spawn(world: &World, map: &ActiveMap, mode: u8, team: u8, slot: u32) -> (Vec3, f32) {
    if mode == MODE_DEATHMATCH && !map.dm_spawns.is_empty() {
        let enemies: Vec<Vec3> = world
            .query::<(&PlayerBody, &NetPlayer)>()
            .iter()
            .filter(|(_, p)| p.alive != 0 && p.team != team)
            .map(|(b, _)| b.pos())
            .collect();
        if !enemies.is_empty() {
            // Pick spawn farthest from nearest enemy
            let mut best = map.dm_spawns[0];
            let mut best_d = -1.0_f32;
            for &cand in &map.dm_spawns {
                let min_d = enemies
                    .iter()
                    .map(|e| e.distance_squared(cand.0))
                    .fold(f32::INFINITY, f32::min);
                if min_d > best_d {
                    best_d = min_d;
                    best = cand;
                }
            }
            return best;
        }
        return map.dm_spawns[(slot as usize) % map.dm_spawns.len()];
    }

    let list = if team == TEAM_T { &map.t_spawns } else { &map.ct_spawns };
    let occupied: Vec<Vec3> = world
        .query::<(&PlayerBody, &NetPlayer)>()
        .iter()
        .filter(|(_, p)| p.alive != 0)
        .map(|(b, _)| b.pos())
        .collect();
    // Pick the spawn farthest from any already-placed player to prevent spawn overlap.
    let mut best = list[(slot as usize) % list.len()];
    let mut best_d = -1.0_f32;
    for &cand in list {
        let min_d = occupied
            .iter()
            .map(|o| o.distance_squared(cand.0))
            .fold(f32::INFINITY, f32::min);
        if min_d > best_d {
            best_d = min_d;
            best = cand;
        }
    }
    if best_d < 1.2 * 1.2 {
        // Overflow spacing when more than 6 players are on one team
        let ring = ((slot % 6) as f32) * std::f32::consts::TAU / 6.0;
        best.0 += vec3(ring.cos() * 1.6, 0.0, ring.sin() * 1.6);
    }
    best
}

/// Choose the team with fewer players for auto-balance.
pub fn pick_balanced_team(world: &World) -> u8 {
    let mut t = 0usize;
    let mut ct = 0usize;
    for p in world.query::<&NetPlayer>().iter() {
        if p.team == TEAM_T {
            t += 1;
        } else if p.team == TEAM_CT {
            ct += 1;
        }
    }
    if t <= ct { TEAM_T } else { TEAM_CT }
}

/// Main authoritative simulation tick (called every `FixedUpdate` at 60Hz).
/// `local_input` is `Some((entity, input))` in Offline mode; on a dedicated server
/// human inputs come from `ServerSession` / `simulate` and bots compute their own inputs here.
pub fn step_simulation(
    world: &mut World,
    sim: &mut SimState,
    map: &ActiveMap,
    local_override: Option<(Entity, PlayerInput)>,
    dt: f32,
) {
    step_simulation_with_physics(world, sim, map, local_override, dt, None);
}

/// Authoritative simulation tick with optional 3D physics integration for character movement,
/// bullet impulses on dynamic props, and occluded HE / C4 blasts.
pub fn step_simulation_with_physics(
    world: &mut World,
    sim: &mut SimState,
    map: &ActiveMap,
    local_override: Option<(Entity, PlayerInput)>,
    dt: f32,
    mut physics: Option<&mut Physics3D>,
) {
    sim.tick = sim.tick.wrapping_add(1);
    let Some(match_ent) = sim.match_entity else { return };
    let mut match_state = match world.get::<&NetMatch>(match_ent) {
        Ok(m) => (*m).clone(),
        Err(_) => return,
    };

    let frozen = match_state.phase == PHASE_FREEZE;

    // 1. Collect all player entities
    let players: Vec<(Entity, u32, u8)> = world
        .query::<(Entity, &NetPlayer)>()
        .iter()
        .map(|(e, p)| (e, p.slot, p.is_bot))
        .collect();

    // Collect active smoke positions for line-of-sight blocking
    let smokes: Vec<Vec3> = world
        .query::<&NetGrenade>()
        .iter()
        .filter(|g| g.kind == 2 && g.smoke_ticks > 0)
        .map(|g| vec3(g.x, g.y + 1.1, g.z))
        .collect();

    // 2. Step bots + offline local player movement and actions
    for &(ent, slot, is_bot) in &players {
        let input = if let Some((le, ref li)) = local_override
            && le == ent
        {
            // Offline human player: apply movement directly here
            let (weapon, alive) = world
                .get::<&NetPlayer>(ent)
                .map(|p| (p.weapon_id(), p.alive != 0))
                .unwrap_or((WeaponId::Knife, false));
            if let Ok(mut body) = world.get::<&mut PlayerBody>(ent) {
                step_player_movement_physics(
                    &mut body,
                    li,
                    weapon,
                    frozen,
                    alive,
                    dt,
                    map,
                    physics.as_deref(),
                );
            }
            li.clone()
        } else if is_bot != 0 {
            let inp = bots::think(world, sim, map, &match_state, &smokes, ent, slot);
            let (weapon, alive) = world
                .get::<&NetPlayer>(ent)
                .map(|p| (p.weapon_id(), p.alive != 0))
                .unwrap_or((WeaponId::Knife, false));
            if let Ok(mut body) = world.get::<&mut PlayerBody>(ent) {
                step_player_movement_physics(
                    &mut body,
                    &inp,
                    weapon,
                    frozen,
                    alive,
                    dt,
                    map,
                    physics.as_deref(),
                );
            }
            inp
        } else {
            // Networked human player: movement already ran inside `simulate()`, read cached input
            sim.aux.get(&slot).map(|a| a.last_input.clone()).unwrap_or_default()
        };

        process_player_actions(
            world,
            sim,
            map,
            &mut match_state,
            ent,
            slot,
            &input,
            physics.as_deref_mut(),
        );
    }

    // 3. Step active grenades (HE, Flashbang, Smoke)
    grenades::step_grenades(world, sim, map, &mut match_state, dt, physics.as_deref_mut());

    // 4. Step match rules (Defuse timer, Bomb timer, Round end / DM respawn)
    step_match_rules(world, sim, map, &mut match_state, physics.as_deref_mut());

    // Write back singleton NetMatch
    if let Ok(mut m) = world.get::<&mut NetMatch>(match_ent) {
        *m = match_state;
    }
}

#[allow(clippy::too_many_arguments)]
fn process_player_actions(
    world: &mut World,
    sim: &mut SimState,
    map: &ActiveMap,
    match_state: &mut NetMatch,
    ent: Entity,
    slot: u32,
    input: &PlayerInput,
    physics: Option<&mut Physics3D>,
) {
    let prev_buttons = sim.aux.get(&slot).map(|a| a.prev_buttons).unwrap_or(0);
    let just_pressed = input.buttons & !prev_buttons;

    let (alive, team, pos) = match (world.get::<&NetPlayer>(ent), world.get::<&PlayerBody>(ent)) {
        (Ok(p), Ok(b)) => (p.alive != 0, p.team, b.pos()),
        _ => return,
    };

    // Handle team switch request
    if (input.team_req == TEAM_T || input.team_req == TEAM_CT) && input.team_req != team {
        if let Ok(mut p) = world.get::<&mut NetPlayer>(ent) {
            p.team = input.team_req;
            p.alive = 0;
            p.respawn_ticks = if match_state.mode == MODE_DEATHMATCH { 30 } else { 0 };
            if p.has_c4 != 0 {
                p.has_c4 = 0;
                match_state.bomb_state = BOMB_DROPPED;
                match_state.bomb_x = pos.x;
                match_state.bomb_y = pos.y + 0.1;
                match_state.bomb_z = pos.z;
            }
        }
        if let Some(a) = sim.aux.get_mut(&slot) {
            a.prev_buttons = input.buttons;
        }
        return;
    }

    // Update name if provided
    if input.name[0] != 0
        && let Ok(mut p) = world.get::<&mut NetPlayer>(ent)
        && p.name != input.name
    {
        p.name = input.name;
    }

    // Decay flashbang blind smoothly
    if let Ok(mut p) = world.get::<&mut NetPlayer>(ent) {
        if p.flash_alpha > 0 {
            p.flash_alpha = p.flash_alpha.saturating_sub(2);
        }
        if p.fire_cooldown > 0 {
            p.fire_cooldown -= 1;
        }
        if p.respawn_ticks > 0 {
            p.respawn_ticks -= 1;
        }
    }

    // Deathmatch respawn
    if !alive {
        if match_state.mode == MODE_DEATHMATCH {
            let ready = world.get::<&NetPlayer>(ent).is_ok_and(|p| p.respawn_ticks == 0);
            if ready {
                let (spos, syaw) = pick_spawn(world, map, MODE_DEATHMATCH, team, slot.wrapping_add(sim.tick));
                if let Ok(mut b) = world.get::<&mut PlayerBody>(ent) {
                    b.set_pos(spos);
                    b.set_vel(Vec3::ZERO);
                    b.yaw = syaw;
                    b.pitch = 0.0;
                    b.crouched = 0;
                    b.grounded = 1;
                }
                if let Ok(mut p) = world.get::<&mut NetPlayer>(ent) {
                    p.alive = 1;
                    p.hp = 100;
                    p.armor = 100;
                    p.helmet = 1;
                    p.flash_alpha = 0;
                    p.reload_ticks = 0;
                    p.scope_level = 0;
                    let w = p.weapon_id();
                    if w.is_gun() {
                        p.ammo_mag = w.spec().mag_size;
                        p.ammo_reserve = w.spec().max_reserve;
                    }
                }
            }
        }
        if let Some(a) = sim.aux.get_mut(&slot) {
            a.prev_buttons = input.buttons;
        }
        return;
    }

    // Pick up dropped C4 if Terrorist walks over it
    if match_state.mode == MODE_DEFUSE
        && match_state.bomb_state == BOMB_DROPPED
        && team == TEAM_T
    {
        let bpos = vec3(match_state.bomb_x, match_state.bomb_y, match_state.bomb_z);
        if pos.distance(bpos) < 1.5 {
            if let Ok(mut p) = world.get::<&mut NetPlayer>(ent) {
                p.has_c4 = 1;
                match_state.bomb_state = BOMB_CARRIED;
            }
        }
    }

    // Handle Buy Menu purchase request
    if input.buy_req != 0 {
        let item = BuyItem::from_u8(input.buy_req);
        handle_buy(world, sim, map, match_state, ent, slot, item, pos);
    }

    // Handle Weapon Switch request
    if input.weapon_req != 0 {
        handle_weapon_switch(world, sim, ent, slot, input.weapon_req);
    }

    // Handle Reload timer & reload button
    handle_reload(world, ent, (just_pressed & BTN_RELOAD) != 0);

    // Scope toggle (right-click on AWP)
    if (just_pressed & BTN_ALT_FIRE) != 0
        && let Ok(mut p) = world.get::<&mut NetPlayer>(ent)
    {
        if p.weapon_id().spec().has_scope {
            p.scope_level = (p.scope_level + 1) % 3;
        } else {
            p.scope_level = 0;
        }
    }

    // Freeze time stops shooting & bomb planting
    if match_state.phase == PHASE_FREEZE {
        if let Some(a) = sim.aux.get_mut(&slot) {
            a.prev_buttons = input.buttons;
        }
        return;
    }

    // Bomb Planting (Terrorist in Site A/B holding E or firing with C4) and Defusing (CT near planted C4 holding E)
    handle_bomb_interactions(world, sim, map, match_state, ent, slot, input);

    // Firing / Throwing Grenade / Knife Heavy Stab
    let cur_weapon = world.get::<&NetPlayer>(ent).map(|p| p.weapon_id()).unwrap_or(WeaponId::Knife);
    let alt_stab = cur_weapon == WeaponId::Knife && (input.buttons & BTN_ALT_FIRE) != 0;
    let wants_fire = if cur_weapon.spec().automatic {
        (input.buttons & BTN_FIRE) != 0 || alt_stab
    } else {
        (just_pressed & BTN_FIRE) != 0
    };

    if wants_fire {
        if cur_weapon.is_grenade() {
            grenades::try_throw_grenade(world, sim, ent, slot, cur_weapon);
        } else if cur_weapon != WeaponId::C4 {
            combat::try_fire_weapon(world, sim, map, match_state, ent, slot, alt_stab, physics);
        }
    }

    if let Some(a) = sim.aux.get_mut(&slot) {
        a.prev_buttons = input.buttons;
    }
}

fn handle_buy(
    world: &mut World,
    sim: &mut SimState,
    map: &ActiveMap,
    match_state: &NetMatch,
    ent: Entity,
    slot: u32,
    item: BuyItem,
    pos: Vec3,
) {
    if item == BuyItem::None {
        return;
    }
    let is_dm = match_state.mode == MODE_DEATHMATCH;
    let Ok(mut p) = world.get::<&mut NetPlayer>(ent) else { return };
    if !is_dm && !map.in_buy_zone(p.team, pos) {
        return;
    }
    let price = if is_dm { 0 } else { item.price() };
    if p.money < price {
        return;
    }

    let mut bought = false;
    match item {
        BuyItem::Glock18 | BuyItem::Usp | BuyItem::Deagle => {
            let wid = match item {
                BuyItem::Glock18 => WeaponId::Glock18,
                BuyItem::Usp => WeaponId::Usp,
                _ => WeaponId::Deagle,
            };
            let spec = wid.spec();
            p.secondary_weapon = wid as u8;
            if let Some(a) = sim.aux.get_mut(&slot) {
                a.secondary_mag = spec.mag_size;
                a.secondary_res = spec.max_reserve;
            }
            p.weapon = wid as u8;
            p.ammo_mag = spec.mag_size;
            p.ammo_reserve = spec.max_reserve;
            p.reload_ticks = 0;
            p.scope_level = 0;
            bought = true;
        }
        BuyItem::Mp5 | BuyItem::Ak47 | BuyItem::M4a1 | BuyItem::Awp => {
            let wid = match item {
                BuyItem::Mp5 => WeaponId::Mp5,
                BuyItem::Ak47 => WeaponId::Ak47,
                BuyItem::M4a1 => WeaponId::M4a1,
                _ => WeaponId::Awp,
            };
            let spec = wid.spec();
            p.primary_weapon = wid as u8;
            if let Some(a) = sim.aux.get_mut(&slot) {
                a.primary_mag = spec.mag_size;
                a.primary_res = spec.max_reserve;
            }
            p.weapon = wid as u8;
            p.ammo_mag = spec.mag_size;
            p.ammo_reserve = spec.max_reserve;
            p.reload_ticks = 0;
            p.scope_level = 0;
            bought = true;
        }
        BuyItem::Kevlar => {
            if p.armor < 100 {
                p.armor = 100;
                bought = true;
            }
        }
        BuyItem::KevlarHelmet => {
            if p.armor < 100 || p.helmet == 0 {
                p.armor = 100;
                p.helmet = 1;
                bought = true;
            }
        }
        BuyItem::DefuseKit => {
            if p.team == TEAM_CT && p.has_defuse_kit == 0 {
                p.has_defuse_kit = 1;
                bought = true;
            }
        }
        BuyItem::HeGrenade => {
            if p.he_count < 1 {
                p.he_count = 1;
                bought = true;
            }
        }
        BuyItem::Flashbang => {
            if p.flash_count < 2 {
                p.flash_count += 1;
                bought = true;
            }
        }
        BuyItem::SmokeGrenade => {
            if p.smoke_count < 1 {
                p.smoke_count = 1;
                bought = true;
            }
        }
        BuyItem::PrimaryAmmo => {
            let w = p.weapon_id();
            if w.is_gun() && p.ammo_reserve < w.spec().max_reserve {
                p.ammo_reserve = w.spec().max_reserve;
                bought = true;
            }
        }
        BuyItem::None => {}
    }

    if bought {
        p.money = p.money.saturating_sub(price);
        p.buy_seq = p.buy_seq.wrapping_add(1);
    }
}

fn handle_weapon_switch(world: &mut World, sim: &mut SimState, ent: Entity, slot: u32, req: u8) {
    let Ok(mut p) = world.get::<&mut NetPlayer>(ent) else { return };
    // Save current gun magazine/reserve into aux before switching
    let cur = p.weapon_id();
    if let Some(a) = sim.aux.get_mut(&slot) {
        match cur.slot() {
            WeaponSlot::Primary => {
                a.primary_mag = p.ammo_mag;
                a.primary_res = p.ammo_reserve;
            }
            WeaponSlot::Secondary => {
                a.secondary_mag = p.ammo_mag;
                a.secondary_res = p.ammo_reserve;
            }
            _ => {}
        }
    }

    let target = match req {
        1 => (p.primary_weapon != 0).then(|| WeaponId::from_u8(p.primary_weapon)),
        2 => (p.secondary_weapon != 0).then(|| WeaponId::from_u8(p.secondary_weapon)),
        3 => Some(WeaponId::Knife),
        4 => {
            // Cycle grenades: HE -> Flash -> Smoke
            let order = [WeaponId::HeGrenade, WeaponId::Flashbang, WeaponId::SmokeGrenade];
            let has = |w: WeaponId| match w {
                WeaponId::HeGrenade => p.he_count > 0,
                WeaponId::Flashbang => p.flash_count > 0,
                WeaponId::SmokeGrenade => p.smoke_count > 0,
                _ => false,
            };
            let start = order.iter().position(|&w| w == cur).map(|i| i + 1).unwrap_or(0);
            (0..3).map(|k| order[(start + k) % 3]).find(|&w| has(w))
        }
        5 => (p.has_c4 != 0).then_some(WeaponId::C4),
        10..=21 => {
            let w = WeaponId::from_u8(req - 10);
            let owned = match w {
                WeaponId::Knife => true,
                WeaponId::HeGrenade => p.he_count > 0,
                WeaponId::Flashbang => p.flash_count > 0,
                WeaponId::SmokeGrenade => p.smoke_count > 0,
                WeaponId::C4 => p.has_c4 != 0,
                _ => p.primary_weapon == w as u8 || p.secondary_weapon == w as u8,
            };
            owned.then_some(w)
        }
        _ => None,
    };

    let Some(next) = target else { return };
    if next == cur {
        return;
    }

    p.weapon = next as u8;
    p.reload_ticks = 0;
    p.scope_level = 0;
    p.fire_cooldown = 10;
    if let Some(a) = sim.aux.get(&slot) {
        match next.slot() {
            WeaponSlot::Primary => {
                p.ammo_mag = a.primary_mag;
                p.ammo_reserve = a.primary_res;
            }
            WeaponSlot::Secondary => {
                p.ammo_mag = a.secondary_mag;
                p.ammo_reserve = a.secondary_res;
            }
            _ => {
                p.ammo_mag = 1;
                p.ammo_reserve = 0;
            }
        }
    }
}

fn handle_reload(world: &mut World, ent: Entity, reload_pressed: bool) {
    let Ok(mut p) = world.get::<&mut NetPlayer>(ent) else { return };
    let w = p.weapon_id();
    if !w.is_gun() {
        p.reload_ticks = 0;
        return;
    }
    let spec = w.spec();
    if p.reload_ticks > 0 {
        p.reload_ticks -= 1;
        if p.reload_ticks == 0 {
            let need = spec.mag_size.saturating_sub(p.ammo_mag);
            let take = need.min(p.ammo_reserve);
            p.ammo_mag += take;
            p.ammo_reserve -= take;
        }
        return;
    }
    if (reload_pressed || p.ammo_mag == 0) && p.ammo_mag < spec.mag_size && p.ammo_reserve > 0 {
        p.reload_ticks = spec.reload_ticks;
        p.scope_level = 0;
        p.reload_seq = p.reload_seq.wrapping_add(1);
    }
}

fn handle_bomb_interactions(
    world: &mut World,
    sim: &mut SimState,
    map: &ActiveMap,
    match_state: &mut NetMatch,
    ent: Entity,
    slot: u32,
    input: &PlayerInput,
) {
    if match_state.mode != MODE_DEFUSE || match_state.phase != PHASE_LIVE {
        if let Ok(mut p) = world.get::<&mut NetPlayer>(ent) {
            p.action_kind = 0;
            p.action_progress = 0;
        }
        return;
    }
    let (pos, grounded, team, has_c4, has_kit, weapon) = match (world.get::<&PlayerBody>(ent), world.get::<&NetPlayer>(ent)) {
        (Ok(b), Ok(p)) => (b.pos(), b.grounded != 0, p.team, p.has_c4 != 0, p.has_defuse_kit != 0, p.weapon_id()),
        _ => return,
    };

    let holding_use = (input.buttons & BTN_USE) != 0;
    let holding_c4_fire = weapon == WeaponId::C4 && (input.buttons & BTN_FIRE) != 0;

    // Terrorist planting C4
    let site = map.bomb_site_at(pos);
    if team == TEAM_T
        && has_c4
        && match_state.bomb_state == BOMB_CARRIED
        && site != 0
        && grounded
        && (holding_use || holding_c4_fire)
    {
        let ticks = {
            let a = sim.aux.entry(slot).or_default();
            a.action_ticks += 1;
            a.action_ticks
        };
        let pct = ((ticks as u32 * 100) / PLANT_TICKS as u32).min(100) as u8;
        if let Ok(mut p) = world.get::<&mut NetPlayer>(ent) {
            p.action_kind = 1;
            p.action_progress = pct;
        }
        if ticks >= PLANT_TICKS {
            match_state.bomb_state = BOMB_PLANTED;
            match_state.bomb_site = site;
            match_state.bomb_x = pos.x;
            match_state.bomb_y = pos.y + 0.08;
            match_state.bomb_z = pos.z;
            match_state.bomb_ticks = BOMB_TIMER_TICKS;
            if let Ok(mut p) = world.get::<&mut NetPlayer>(ent) {
                p.has_c4 = 0;
                p.money = (p.money + 300).min(16000);
                p.action_kind = 0;
                p.action_progress = 0;
                if p.weapon_id() == WeaponId::C4 {
                    let aux = sim.aux.get(&slot);
                    if p.primary_weapon != 0 {
                        p.weapon = p.primary_weapon;
                        if let Some(a) = aux {
                            p.ammo_mag = a.primary_mag;
                            p.ammo_reserve = a.primary_res;
                        }
                    } else if p.secondary_weapon != 0 {
                        p.weapon = p.secondary_weapon;
                        if let Some(a) = aux {
                            p.ammo_mag = a.secondary_mag;
                            p.ammo_reserve = a.secondary_res;
                        }
                    } else {
                        p.weapon = WeaponId::Knife as u8;
                        p.ammo_mag = 0;
                        p.ammo_reserve = 0;
                    }
                    p.reload_ticks = 0;
                    p.scope_level = 0;
                }
            }
            if let Some(a) = sim.aux.get_mut(&slot) {
                a.action_ticks = 0;
            }
        }
        return;
    }

    // Counter-Terrorist defusing C4
    if team == TEAM_CT && match_state.bomb_state == BOMB_PLANTED && holding_use {
        let bpos = vec3(match_state.bomb_x, match_state.bomb_y, match_state.bomb_z);
        if pos.distance(bpos) < 2.2 {
            let need = if has_kit { DEFUSE_TICKS_KIT } else { DEFUSE_TICKS_NO_KIT };
            let ticks = {
                let a = sim.aux.entry(slot).or_default();
                a.action_ticks += 1;
                a.action_ticks
            };
            let pct = ((ticks as u32 * 100) / need as u32).min(100) as u8;
            if let Ok(mut p) = world.get::<&mut NetPlayer>(ent) {
                p.action_kind = 2;
                p.action_progress = pct;
            }
            if ticks >= need {
                match_state.bomb_state = BOMB_DEFUSED;
                if let Ok(mut p) = world.get::<&mut NetPlayer>(ent) {
                    p.money = (p.money + 300).min(16000);
                    p.action_kind = 0;
                    p.action_progress = 0;
                }
                if let Some(a) = sim.aux.get_mut(&slot) {
                    a.action_ticks = 0;
                }
                end_defuse_round(world, sim, match_state, TEAM_CT, 3500);
            }
            return;
        }
    }

    // Otherwise reset action progress
    if let Some(a) = sim.aux.get_mut(&slot) {
        a.action_ticks = 0;
    }
    if let Ok(mut p) = world.get::<&mut NetPlayer>(ent) {
        p.action_kind = 0;
        p.action_progress = 0;
    }
}

fn step_match_rules(
    world: &mut World,
    sim: &mut SimState,
    map: &ActiveMap,
    match_state: &mut NetMatch,
    physics: Option<&mut Physics3D>,
) {
    if match_state.phase_ticks > 0 {
        match_state.phase_ticks -= 1;
    }

    if match_state.mode == MODE_DEATHMATCH {
        match match_state.phase {
            PHASE_LIVE => {
                // Check frag limit or timer
                let mut best_kills = 0u16;
                let mut leader_team = TEAM_T;
                for p in world.query::<&NetPlayer>().iter() {
                    if p.kills > best_kills {
                        best_kills = p.kills;
                        leader_team = p.team;
                    }
                }
                if best_kills >= DM_FRAG_LIMIT || match_state.phase_ticks == 0 {
                    match_state.phase = PHASE_MATCH_END;
                    match_state.phase_ticks = MATCH_END_TICKS;
                    match_state.winner_team = leader_team;
                }
            }
            PHASE_MATCH_END => {
                if match_state.phase_ticks == 0 {
                    reset_full_match(world, sim, map, match_state);
                }
            }
            _ => {
                match_state.phase = PHASE_LIVE;
                match_state.phase_ticks = LIVE_DM_TICKS;
            }
        }
        return;
    }

    // ==================== DEFUSE MODE RULES ====================
    match match_state.phase {
        PHASE_FREEZE => {
            if match_state.phase_ticks == 0 {
                match_state.phase = PHASE_LIVE;
                match_state.phase_ticks = LIVE_DEFUSE_TICKS;
            }
        }
        PHASE_LIVE => {
            // Tick planted bomb
            if match_state.bomb_state == BOMB_PLANTED {
                if match_state.bomb_ticks > 0 {
                    match_state.bomb_ticks -= 1;
                }
                if match_state.bomb_ticks == 0 {
                    match_state.bomb_state = BOMB_EXPLODED;
                    match_state.blast_seq = match_state.blast_seq.wrapping_add(1);
                    match_state.blast_kind = 3; // C4 explosion
                    match_state.blast_x = match_state.bomb_x;
                    match_state.blast_y = match_state.bomb_y;
                    match_state.blast_z = match_state.bomb_z;
                    // Damage nearby players
                    let bpos = vec3(match_state.bomb_x, match_state.bomb_y, match_state.bomb_z);
                    if let Some(phys) = physics {
                        let _ = phys.explosion_occluded(
                            bpos + vec3(0.0, 0.35, 0.0),
                            24.0,
                            520.0,
                            &QueryFilter3D::new().only_dynamic(),
                            &QueryFilter3D::new().only_fixed(),
                        );
                    }
                    for (body, p) in world.query::<(&PlayerBody, &mut NetPlayer)>().iter() {
                        if p.alive != 0 {
                            let d = body.pos().distance(bpos);
                            if d < 24.0 {
                                let dmg = ((1.0 - d / 24.0) * 400.0) as u16;
                                if dmg >= p.hp {
                                    p.hp = 0;
                                    p.alive = 0;
                                    p.deaths += 1;
                                } else {
                                    p.hp -= dmg;
                                }
                            }
                        }
                    }
                    end_defuse_round(world, sim, match_state, TEAM_T, 3500);
                    return;
                }
            }

            // Count alive players per team
            let (mut t_total, mut ct_total, mut t_alive, mut ct_alive) = (0, 0, 0, 0);
            for p in world.query::<&NetPlayer>().iter() {
                if p.team == TEAM_T {
                    t_total += 1;
                    if p.alive != 0 {
                        t_alive += 1;
                    }
                } else if p.team == TEAM_CT {
                    ct_total += 1;
                    if p.alive != 0 {
                        ct_alive += 1;
                    }
                }
            }

            if t_total > 0 && ct_total > 0 {
                if ct_alive == 0 {
                    end_defuse_round(world, sim, match_state, TEAM_T, 3250);
                    return;
                }
                if t_alive == 0 && match_state.bomb_state != BOMB_PLANTED {
                    end_defuse_round(world, sim, match_state, TEAM_CT, 3250);
                    return;
                }
            }

            // Round timer expiry (only if bomb is not planted)
            if match_state.bomb_state != BOMB_PLANTED && match_state.phase_ticks == 0 {
                end_defuse_round(world, sim, match_state, TEAM_CT, 3250);
            }
        }
        PHASE_ROUND_END => {
            if match_state.phase_ticks == 0 {
                if match_state.t_score >= DEFUSE_WIN_ROUNDS || match_state.ct_score >= DEFUSE_WIN_ROUNDS {
                    match_state.phase = PHASE_MATCH_END;
                    match_state.phase_ticks = MATCH_END_TICKS;
                } else {
                    start_next_defuse_round(world, sim, map, match_state);
                }
            }
        }
        PHASE_MATCH_END => {
            if match_state.phase_ticks == 0 {
                reset_full_match(world, sim, map, match_state);
            }
        }
        _ => {}
    }
}

fn end_defuse_round(
    world: &mut World,
    sim: &mut SimState,
    match_state: &mut NetMatch,
    winner: u8,
    win_reward: u32,
) {
    match_state.phase = PHASE_ROUND_END;
    match_state.phase_ticks = ROUND_END_TICKS;
    match_state.winner_team = winner;
    if winner == TEAM_T {
        match_state.t_score += 1;
        sim.t_loss_streak = 0;
        sim.ct_loss_streak = (sim.ct_loss_streak + 1).min(4);
    } else {
        match_state.ct_score += 1;
        sim.ct_loss_streak = 0;
        sim.t_loss_streak = (sim.t_loss_streak + 1).min(4);
    }

    let t_loss = 1400 + (sim.t_loss_streak as u32) * 500;
    let ct_loss = 1400 + (sim.ct_loss_streak as u32) * 500;

    for p in world.query::<&mut NetPlayer>().iter() {
        let bonus = if p.team == winner {
            win_reward
        } else if p.team == TEAM_T {
            t_loss
        } else {
            ct_loss
        };
        p.money = (p.money + bonus).min(16000);
    }
}

fn start_next_defuse_round(
    world: &mut World,
    sim: &mut SimState,
    map: &ActiveMap,
    match_state: &mut NetMatch,
) {
    // Despawn lingering grenades
    let grens: Vec<Entity> = world.query::<(Entity, &NetGrenade)>().iter().map(|(e, _)| e).collect();
    for g in grens {
        let _ = world.despawn(g);
    }

    match_state.round += 1;
    match_state.phase = PHASE_FREEZE;
    match_state.phase_ticks = FREEZE_TICKS;
    match_state.winner_team = 0;
    match_state.bomb_state = BOMB_NONE;
    match_state.bomb_site = 0;
    match_state.bomb_ticks = 0;

    let mut t_idx = 0usize;
    let mut ct_idx = 0usize;
    let ents: Vec<Entity> = world.query::<(Entity, &NetPlayer)>().iter().map(|(e, _)| e).collect();
    for e in ents {
        let (team, alive, slot) = match world.get::<&NetPlayer>(e) {
            Ok(p) => (p.team, p.alive != 0, p.slot),
            Err(_) => continue,
        };
        let (spos, syaw) = if team == TEAM_T {
            let s = map.t_spawns[t_idx % map.t_spawns.len()];
            t_idx += 1;
            s
        } else {
            let s = map.ct_spawns[ct_idx % map.ct_spawns.len()];
            ct_idx += 1;
            s
        };
        if let Ok(mut b) = world.get::<&mut PlayerBody>(e) {
            b.set_pos(spos);
            b.set_vel(Vec3::ZERO);
            b.yaw = syaw;
            b.pitch = 0.0;
            b.crouched = 0;
            b.grounded = 1;
        }
        if let Ok(mut p) = world.get::<&mut NetPlayer>(e) {
            p.alive = 1;
            p.hp = 100;
            p.has_c4 = 0;
            p.flash_alpha = 0;
            p.reload_ticks = 0;
            p.scope_level = 0;
            p.action_kind = 0;
            p.action_progress = 0;
            if !alive {
                // Dead players reset to default pistol
                let pistol = if team == TEAM_T { WeaponId::Glock18 } else { WeaponId::Usp };
                p.armor = 0;
                p.helmet = 0;
                p.has_defuse_kit = 0;
                p.primary_weapon = 0;
                p.secondary_weapon = pistol as u8;
                p.he_count = 0;
                p.flash_count = 0;
                p.smoke_count = 0;
                p.weapon = pistol as u8;
                p.ammo_mag = pistol.spec().mag_size;
                p.ammo_reserve = pistol.spec().max_reserve;
                if let Some(a) = sim.aux.get_mut(&slot) {
                    a.primary_mag = 0;
                    a.primary_res = 0;
                    a.secondary_mag = pistol.spec().mag_size;
                    a.secondary_res = pistol.spec().max_reserve;
                }
            } else {
                // Survivors keep weapons & top up current mag
                let w = p.weapon_id();
                if w.is_gun() {
                    p.ammo_mag = w.spec().mag_size;
                }
            }
            let rseed = sim.rand_u32();
            if let Some(a) = sim.aux.get_mut(&slot)
                && let Some(bot) = a.bot.as_mut()
            {
                bot.reset_round(rseed);
            }
        }
    }

    assign_c4_to_t(world, sim);
    if let Ok(mut m) = world.get::<&mut NetMatch>(sim.match_entity.unwrap()) {
        m.bomb_state = BOMB_CARRIED;
    }
    match_state.bomb_state = BOMB_CARRIED;
}

fn assign_c4_to_t(world: &mut World, sim: &mut SimState) {
    let ts: Vec<Entity> = world
        .query::<(Entity, &NetPlayer)>()
        .iter()
        .filter(|(_, p)| p.team == TEAM_T && p.alive != 0)
        .map(|(e, _)| e)
        .collect();
    if ts.is_empty() {
        return;
    }
    let pick = ts[(sim.rand_u32() as usize) % ts.len()];
    if let Ok(mut p) = world.get::<&mut NetPlayer>(pick) {
        p.has_c4 = 1;
    }
}

fn reset_full_match(
    world: &mut World,
    sim: &mut SimState,
    map: &ActiveMap,
    match_state: &mut NetMatch,
) {
    match_state.round = 0;
    match_state.t_score = 0;
    match_state.ct_score = 0;
    match_state.winner_team = 0;
    sim.t_loss_streak = 0;
    sim.ct_loss_streak = 0;
    for p in world.query::<&mut NetPlayer>().iter() {
        p.kills = 0;
        p.deaths = 0;
        p.money = if match_state.mode == MODE_DEATHMATCH { 16000 } else { 800 };
        p.alive = 0;
    }
    if match_state.mode == MODE_DEFUSE {
        start_next_defuse_round(world, sim, map, match_state);
    } else {
        match_state.round = 1;
        match_state.phase = PHASE_LIVE;
        match_state.phase_ticks = LIVE_DM_TICKS;
    }
}

/// Ray-vs-player body & head hitbox intersection. Returns `(distance, is_headshot)`.
pub fn ray_player_hit(
    origin: Vec3,
    dir: Vec3,
    target_pos: Vec3,
    crouched: bool,
    max_dist: f32,
) -> Option<(f32, bool)> {
    let inv = vec3(
        if dir.x.abs() > 1e-8 { 1.0 / dir.x } else { 1e12 },
        if dir.y.abs() > 1e-8 { 1.0 / dir.y } else { 1e12 },
        if dir.z.abs() > 1e-8 { 1.0 / dir.z } else { 1e12 },
    );
    let h = if crouched { 1.24 } else { STAND_H };
    let head_min = vec3(target_pos.x - 0.24, target_pos.y + h - 0.36, target_pos.z - 0.24);
    let head_max = vec3(target_pos.x + 0.24, target_pos.y + h + 0.04, target_pos.z + 0.24);
    let head_hit = crate::map::ray_aabb(origin, inv, head_min, head_max, max_dist).map(|(t, _)| (t, true));

    let body_min = vec3(target_pos.x - 0.36, target_pos.y, target_pos.z - 0.36);
    let body_max = vec3(target_pos.x + 0.36, target_pos.y + h - 0.32, target_pos.z + 0.36);
    let body_hit = crate::map::ray_aabb(origin, inv, body_min, body_max, max_dist).map(|(t, _)| (t, false));

    match (head_hit, body_hit) {
        (Some(hh), Some(bh)) => Some(if hh.0 <= bh.0 + 0.15 { hh } else { bh }),
        (Some(hh), None) => Some(hh),
        (None, Some(bh)) => Some(bh),
        (None, None) => None,
    }
}
