//! Tactical CS 1.6 bot AI: works identically in Offline mode and on Dedicated Multiplayer Servers.
//! Supports Defuse (buying gear, pushing A/B sites, planting & defending C4, CT rotating & defusing)
//! and Deathmatch (roaming, target acquisition, strafing, burst fire, smoke occlusion).

use std::collections::VecDeque;

use efeengine_core::prelude::*;

use crate::map::{ActiveMap, WaypointZone};
use crate::protocol::{
    BOMB_PLANTED, BTN_ALT_FIRE, BTN_CROUCH, BTN_FIRE, BTN_JUMP, BTN_RELOAD, BTN_USE, MODE_DEFUSE,
    NetMatch, NetPlayer, PHASE_FREEZE, PlayerBody, PlayerInput, TEAM_CT, TEAM_T,
};
use crate::sim::SimState;
use crate::weapons::{BuyItem, WeaponId, WeaponSlot};

#[derive(Debug, Clone)]
pub struct BotBrain {
    pub path: Vec<usize>,
    pub target_wp: usize,
    pub preferred_site: u8, // 1 = A, 2 = B
    pub reaction_ticks: u16,
    pub burst_ticks: u16,
    pub strafe_dir: f32,
    pub strafe_timer: u16,
    pub stuck_ticks: u16,
    pub last_pos: Vec3,
    pub bought_this_round: bool,
    pub aim_jitter_yaw: f32,
    pub aim_jitter_pitch: f32,
}

impl BotBrain {
    pub fn new(seed: u32) -> Self {
        Self {
            path: Vec::new(),
            target_wp: 0,
            preferred_site: if seed % 2 == 0 { 1 } else { 2 },
            reaction_ticks: 0,
            burst_ticks: 0,
            strafe_dir: 1.0,
            strafe_timer: 40,
            stuck_ticks: 0,
            last_pos: Vec3::ZERO,
            bought_this_round: false,
            aim_jitter_yaw: 0.0,
            aim_jitter_pitch: 0.0,
        }
    }

    pub fn reset_round(&mut self, seed: u32) {
        self.path.clear();
        self.preferred_site = if seed % 2 == 0 { 1 } else { 2 };
        self.bought_this_round = false;
        self.reaction_ticks = 0;
        self.stuck_ticks = 0;
    }
}

pub fn think(
    world: &World,
    sim: &mut SimState,
    map: &ActiveMap,
    match_state: &NetMatch,
    smokes: &[Vec3],
    ent: Entity,
    slot: u32,
) -> PlayerInput {
    let (body, player) = match (world.get::<&PlayerBody>(ent), world.get::<&NetPlayer>(ent)) {
        (Ok(b), Ok(p)) => (b.clone(), p.clone()),
        _ => return PlayerInput::default(),
    };

    if player.alive == 0 {
        return PlayerInput::default();
    }

    let mut input = PlayerInput { yaw: body.yaw, pitch: body.pitch, ..Default::default() };

    // 1. Freeze-time buying in Defuse mode
    if match_state.mode == MODE_DEFUSE && match_state.phase == PHASE_FREEZE {
        if let Some(buy) = choose_bot_buy(&player, sim, slot) {
            input.buy_req = buy as u8;
        }
        return input;
    }

    // If completely blinded by a flashbang, stumble wildly and don't track enemies
    if player.flash_alpha > 150 {
        input.forward = 0.6;
        input.strafe = if (sim.tick / 20) % 2 == 0 { 1.0 } else { -1.0 };
        return input;
    }

    // 2. Look for nearest visible enemy (respecting walls and active smoke clouds!)
    let eye = body.eye_pos();
    let mut visible_enemy: Option<(Vec3, f32)> = None;
    for (other_ent, (ob, op)) in world.query::<(Entity, (&PlayerBody, &NetPlayer))>().iter() {
        if other_ent == ent || op.alive == 0 || op.team == player.team {
            continue;
        }
        let target_eye = ob.eye_pos() - vec3(0.0, 0.16, 0.0);
        let dist = eye.distance(target_eye);
        if dist > 68.0 {
            continue;
        }
        if !map.line_of_sight(eye, target_eye) || smoke_blocks_los(eye, target_eye, smokes) {
            continue;
        }
        if visible_enemy.is_none_or(|(_, d)| dist < d) {
            visible_enemy = Some((target_eye, dist));
        }
    }

    // 3. Defuse objective overrides: C4 planting or defusing when safe
    if match_state.mode == MODE_DEFUSE {
        if player.team == TEAM_T && player.has_c4 != 0 && match_state.bomb_state == crate::protocol::BOMB_CARRIED {
            if map.bomb_site_at(body.pos()) != 0 && visible_enemy.is_none() {
                input.buttons |= BTN_USE;
                input.buttons |= BTN_CROUCH;
                return input;
            }
        }
        if player.team == TEAM_CT && match_state.bomb_state == BOMB_PLANTED {
            let bpos = vec3(match_state.bomb_x, match_state.bomb_y, match_state.bomb_z);
            if body.pos().distance(bpos) < 1.9 && visible_enemy.is_none() {
                input.buttons |= BTN_USE;
                input.buttons |= BTN_CROUCH;
                return input;
            }
        }
    }

    let r1 = sim.rand_signed();
    let r2 = sim.rand_signed();
    let r3 = sim.rand_u32();

    let Some(aux) = sim.aux.get_mut(&slot) else { return input };
    let Some(brain) = aux.bot.as_mut() else { return input };

    // Refresh aim error every 18 ticks so bots feel human (not aimbots!)
    if sim.tick % 18 == 0 {
        brain.aim_jitter_yaw = r1 * 0.048;
        brain.aim_jitter_pitch = r2 * 0.036;
    }

    // 4. If already holding a grenade (switched earlier for a tactical throw), release it!
    let cur_weapon = player.weapon_id();
    if cur_weapon == WeaponId::HeGrenade {
        if let Some((enemy_pt, _)) = visible_enemy {
            let delta = enemy_pt - eye;
            let horiz = vec2(delta.x, delta.z).length().max(0.001);
            input.yaw = turn_towards(body.yaw, (-delta.x).atan2(-delta.z), 0.28);
            input.pitch = turn_towards(body.pitch, (delta.y.atan2(horiz) + 0.16).clamp(-1.1, 1.1), 0.25);
            if player.fire_cooldown == 0 {
                input.buttons |= BTN_FIRE;
            }
            return input;
        }
        input.weapon_req = if player.primary_weapon != 0 { 1 } else { 2 };
    } else if cur_weapon == WeaponId::SmokeGrenade {
        if match_state.mode == MODE_DEFUSE && match_state.bomb_state == BOMB_PLANTED {
            let bpos = vec3(match_state.bomb_x, match_state.bomb_y + 0.3, match_state.bomb_z);
            let delta = bpos - eye;
            let horiz = vec2(delta.x, delta.z).length().max(0.001);
            input.yaw = turn_towards(body.yaw, (-delta.x).atan2(-delta.z), 0.28);
            input.pitch = turn_towards(body.pitch, (delta.y.atan2(horiz) + 0.08).clamp(-1.1, 1.1), 0.25);
            if player.fire_cooldown == 0 {
                input.buttons |= BTN_FIRE;
            }
            return input;
        }
        input.weapon_req = if player.primary_weapon != 0 { 1 } else { 2 };
    }

    // Tactical CT smoke near planted C4 before defusing
    if match_state.mode == MODE_DEFUSE
        && player.team == TEAM_CT
        && match_state.bomb_state == BOMB_PLANTED
        && player.smoke_count > 0
        && visible_enemy.is_none()
    {
        let bpos = vec3(match_state.bomb_x, match_state.bomb_y, match_state.bomb_z);
        let d_bomb = body.pos().distance(bpos);
        if (2.2..=14.0).contains(&d_bomb) && map.line_of_sight(eye, bpos + vec3(0.0, 0.5, 0.0)) {
            input.weapon_req = 10 + WeaponId::SmokeGrenade as u8;
            return input;
        }
    }

    // 5. Reload if mag is empty (overridden below by emergency pistol switch when close to enemy)
    if cur_weapon.is_gun() && player.ammo_mag == 0 && player.ammo_reserve > 0 {
        input.buttons |= BTN_RELOAD;
    }

    // 6. Combat engagement if enemy is visible
    if let Some((enemy_pt, dist)) = visible_enemy {
        // Emergency pistol switch when primary magazine runs dry in a close-mid duel
        if cur_weapon.slot() == WeaponSlot::Primary
            && player.ammo_mag == 0
            && dist < 20.0
            && player.secondary_weapon != 0
        {
            input.weapon_req = 2;
            input.buttons &= !BTN_RELOAD;
        } else if player.he_count > 0
            && (9.0..=24.0).contains(&dist)
            && player.reload_ticks == 0
            && r3 % 90 == 0
            && brain.reaction_ticks < 8
        {
            // Opportunistic HE grenade throw at mid-range enemies
            input.weapon_req = 10 + WeaponId::HeGrenade as u8;
        }

        // AWP bots scope up when holding long sightlines (> 18m)
        if cur_weapon == WeaponId::Awp && dist > 18.0 && player.scope_level == 0 {
            input.buttons |= BTN_ALT_FIRE;
        }

        let delta = enemy_pt - eye;
        let horiz = vec2(delta.x, delta.z).length().max(0.001);
        let desired_yaw = (-delta.x).atan2(-delta.z) + brain.aim_jitter_yaw;
        let desired_pitch = delta.y.atan2(horiz).clamp(-1.3, 1.3) + brain.aim_jitter_pitch;

        input.yaw = turn_towards(body.yaw, desired_yaw, 0.17);
        input.pitch = turn_towards(body.pitch, desired_pitch, 0.14);

        let yaw_err = angle_diff(input.yaw, desired_yaw).abs();
        brain.reaction_ticks = brain.reaction_ticks.saturating_add(1);

        // Tactical strafe during gunfights
        if brain.strafe_timer == 0 {
            brain.strafe_dir = if r3 % 2 == 0 { 1.0 } else { -1.0 };
            brain.strafe_timer = 24 + (r3 % 30) as u16;
        } else {
            brain.strafe_timer -= 1;
        }

        if dist < 4.0 && cur_weapon == WeaponId::Knife {
            input.forward = 1.0;
        } else if dist > 18.0 {
            // Stop/crouch briefly for accurate bursts at medium-long range
            input.strafe = brain.strafe_dir * 0.25;
            if brain.burst_ticks % 45 < 18 {
                input.buttons |= BTN_CROUCH;
            }
        } else {
            input.strafe = brain.strafe_dir * 0.85;
            input.forward = if dist < 8.0 { -0.3 } else { 0.2 };
        }

        // Fire in controlled bursts once reaction window passes
        if brain.reaction_ticks > 12 && yaw_err < 0.18 && input.weapon_req == 0 {
            brain.burst_ticks = brain.burst_ticks.wrapping_add(1);
            let burst_on = (brain.burst_ticks % 28) < 16;
            if burst_on {
                input.buttons |= BTN_FIRE;
            }
        }
        return input;
    }

    brain.reaction_ticks = 0;

    // 6. Navigation along map waypoints
    let goal_pos = choose_goal_position(map, match_state, &player, brain, r3);
    if brain.path.is_empty() || sim.tick % 90 == 0 {
        let start_wp = map.nearest_waypoint(body.pos());
        let end_wp = map.nearest_waypoint(goal_pos);
        brain.path = find_path(map, start_wp, end_wp);
    }

    // Pop reached waypoints
    while let Some(&wp_idx) = brain.path.first() {
        let wp = map.waypoints[wp_idx].pos;
        let flat_dist = vec2(wp.x - body.pos().x, wp.z - body.pos().z).length();
        if flat_dist < 1.8 && (wp.y - body.pos().y).abs() < 2.2 {
            brain.path.remove(0);
        } else {
            break;
        }
    }

    let move_target = brain
        .path
        .first()
        .map(|&i| map.waypoints[i].pos)
        .unwrap_or(goal_pos);

    let to_target = move_target - body.pos();
    let desired_yaw = (-to_target.x).atan2(-to_target.z);
    input.yaw = turn_towards(body.yaw, desired_yaw, 0.14);
    input.pitch = turn_towards(body.pitch, 0.0, 0.10);
    input.forward = 1.0;

    // Unstuck detector: hop or sidestep if stuck on a corner
    if (body.pos() - brain.last_pos).length_squared() < 0.0004 {
        brain.stuck_ticks += 1;
        if brain.stuck_ticks > 16 {
            input.strafe = brain.strafe_dir;
            if brain.stuck_ticks % 20 == 0 {
                input.buttons |= BTN_JUMP;
            }
        }
        if brain.stuck_ticks > 55 {
            brain.path.clear();
            brain.stuck_ticks = 0;
        }
    } else {
        brain.stuck_ticks = 0;
    }
    brain.last_pos = body.pos();

    input
}

fn choose_bot_buy(player: &NetPlayer, sim: &mut SimState, slot: u32) -> Option<BuyItem> {
    let roll = sim.rand_u32();
    let aux = sim.aux.get_mut(&slot)?;
    let brain = aux.bot.as_mut()?;
    if brain.bought_this_round {
        return None;
    }

    if player.armor < 50 && player.money >= BuyItem::KevlarHelmet.price() + 2500 {
        return Some(BuyItem::KevlarHelmet);
    }
    if player.primary_weapon == 0 {
        if player.team == TEAM_T {
            if player.money >= BuyItem::Awp.price() && roll % 5 == 0 {
                return Some(BuyItem::Awp);
            }
            if player.money >= BuyItem::Ak47.price() {
                return Some(BuyItem::Ak47);
            }
            if player.money >= BuyItem::Mp5.price() {
                return Some(BuyItem::Mp5);
            }
        } else {
            if player.money >= BuyItem::Awp.price() && roll % 5 == 0 {
                return Some(BuyItem::Awp);
            }
            if player.money >= BuyItem::M4a1.price() {
                return Some(BuyItem::M4a1);
            }
            if player.money >= BuyItem::Mp5.price() {
                return Some(BuyItem::Mp5);
            }
        }
    }
    if player.armor < 80 && player.primary_weapon != 0 && player.money >= BuyItem::KevlarHelmet.price() {
        return Some(BuyItem::KevlarHelmet);
    }
    if player.team == TEAM_CT && player.has_defuse_kit == 0 && player.money >= BuyItem::DefuseKit.price() {
        return Some(BuyItem::DefuseKit);
    }
    if player.money >= BuyItem::Deagle.price() + 600 && player.secondary_weapon != WeaponId::Deagle as u8 {
        return Some(BuyItem::Deagle);
    }
    if player.he_count == 0 && player.money >= BuyItem::HeGrenade.price() {
        return Some(BuyItem::HeGrenade);
    }
    if player.flash_count == 0 && player.money >= BuyItem::Flashbang.price() {
        return Some(BuyItem::Flashbang);
    }
    if player.smoke_count == 0 && player.money >= BuyItem::SmokeGrenade.price() {
        return Some(BuyItem::SmokeGrenade);
    }
    brain.bought_this_round = true;
    None
}

fn choose_goal_position(
    map: &ActiveMap,
    match_state: &NetMatch,
    player: &NetPlayer,
    brain: &mut BotBrain,
    rng: u32,
) -> Vec3 {
    if match_state.mode == MODE_DEFUSE {
        if match_state.bomb_state == BOMB_PLANTED {
            return vec3(match_state.bomb_x, match_state.bomb_y, match_state.bomb_z);
        }
        if player.team == TEAM_T && player.has_c4 != 0 {
            return if brain.preferred_site == 1 {
                map.site_a.center()
            } else {
                map.site_b.center()
            };
        }
        if player.team == TEAM_T {
            return if brain.preferred_site == 1 {
                map.site_a.center()
            } else {
                map.site_b.center()
            };
        }
        // CT defends assigned site
        let zone = if brain.preferred_site == 1 {
            WaypointZone::SiteA
        } else {
            WaypointZone::SiteB
        };
        let sites: Vec<Vec3> = map.waypoints.iter().filter(|w| w.zone == zone).map(|w| w.pos).collect();
        if !sites.is_empty() {
            return sites[(brain.target_wp) % sites.len()];
        }
    }

    // Deathmatch / roaming: pick a waypoint and cycle upon arrival
    if brain.path.is_empty() && !map.waypoints.is_empty() {
        brain.target_wp = (rng as usize) % map.waypoints.len();
    }
    map.waypoints.get(brain.target_wp).map(|w| w.pos).unwrap_or(Vec3::ZERO)
}

fn find_path(map: &ActiveMap, start: usize, goal: usize) -> Vec<usize> {
    if start == goal || map.waypoints.is_empty() {
        return vec![goal];
    }
    let n = map.waypoints.len();
    let mut prev = vec![usize::MAX; n];
    let mut visited = vec![false; n];
    let mut q = VecDeque::new();
    visited[start] = true;
    q.push_back(start);

    while let Some(u) = q.pop_front() {
        if u == goal {
            break;
        }
        for &v in &map.waypoints[u].neighbors {
            if !visited[v] {
                visited[v] = true;
                prev[v] = u;
                q.push_back(v);
            }
        }
    }

    if !visited[goal] {
        return vec![goal];
    }
    let mut path = Vec::new();
    let mut cur = goal;
    while cur != start && cur != usize::MAX {
        path.push(cur);
        cur = prev[cur];
    }
    path.reverse();
    path
}

fn smoke_blocks_los(a: Vec3, b: Vec3, smokes: &[Vec3]) -> bool {
    let ab = b - a;
    let len_sq = ab.length_squared().max(1e-6);
    for &s in smokes {
        let t = ((s - a).dot(ab) / len_sq).clamp(0.0, 1.0);
        let closest = a + ab * t;
        if closest.distance_squared(s) < 3.4 * 3.4 {
            return true;
        }
    }
    false
}

fn angle_diff(from: f32, to: f32) -> f32 {
    let mut d = (to - from) % std::f32::consts::TAU;
    if d > std::f32::consts::PI {
        d -= std::f32::consts::TAU;
    } else if d < -std::f32::consts::PI {
        d += std::f32::consts::TAU;
    }
    d
}

fn turn_towards(cur: f32, target: f32, max_step: f32) -> f32 {
    let d = angle_diff(cur, target);
    cur + d.clamp(-max_step, max_step)
}
