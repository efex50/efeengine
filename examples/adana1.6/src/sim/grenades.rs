//! HE Grenade, Flashbang, and Smoke Grenade ballistics, bounces, and detonation effects.

use efeengine_core::prelude::*;
use efeengine_multiplayer::Replicated;
use efeengine_physics3d::{Physics3D, QueryFilter3D};

use crate::map::ActiveMap;
use crate::protocol::{
    BOMB_DROPPED, MODE_DEATHMATCH, NetGrenade, NetMatch, NetPlayer, PlayerBody, TEAM_T,
};
use crate::sim::{DM_RESPAWN_TICKS, SimState};
use crate::weapons::WeaponId;

pub const GREN_HE: u8 = 0;
pub const GREN_FLASH: u8 = 1;
pub const GREN_SMOKE: u8 = 2;

pub fn try_throw_grenade(
    world: &mut World,
    sim: &mut SimState,
    ent: Entity,
    slot: u32,
    weapon: WeaponId,
) {
    let (kind, origin, throw_vel) = {
        let (Ok(mut p), Ok(b)) = (world.get::<&mut NetPlayer>(ent), world.get::<&PlayerBody>(ent)) else {
            return;
        };
        if p.alive == 0 || p.fire_cooldown > 0 {
            return;
        }
        let kind = match weapon {
            WeaponId::HeGrenade if p.he_count > 0 => {
                p.he_count -= 1;
                GREN_HE
            }
            WeaponId::Flashbang if p.flash_count > 0 => {
                p.flash_count -= 1;
                GREN_FLASH
            }
            WeaponId::SmokeGrenade if p.smoke_count > 0 => {
                p.smoke_count -= 1;
                GREN_SMOKE
            }
            _ => return,
        };
        p.fire_cooldown = 36;
        p.shoot_seq = p.shoot_seq.wrapping_add(1);
        // Switch back to primary or secondary after throwing and restore its saved magazine/reserve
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
        let dir = b.forward_dir();
        let origin = b.eye_pos() + dir * 0.55;
        let throw_vel = dir * 15.5 + vec3(0.0, 2.8, 0.0) + b.vel() * 0.35;
        (kind, origin, throw_vel)
    };

    let fuse = match kind {
        GREN_HE => 96,    // 1.6s
        GREN_FLASH => 84, // 1.4s
        _ => 90,          // 1.5s then 14s smoke cloud
    };

    world.spawn((
        Replicated,
        NetGrenade {
            kind,
            x: origin.x,
            y: origin.y,
            z: origin.z,
            vx: throw_vel.x,
            vy: throw_vel.y,
            vz: throw_vel.z,
            owner_slot: slot,
            fuse_ticks: fuse,
            smoke_ticks: 0,
            _pad: [0; 3],
        },
    ));
}

pub fn step_grenades(
    world: &mut World,
    _sim: &mut SimState,
    map: &ActiveMap,
    match_state: &mut NetMatch,
    dt: f32,
    mut physics: Option<&mut Physics3D>,
) {
    let list: Vec<Entity> = world.query::<(Entity, &NetGrenade)>().iter().map(|(e, _)| e).collect();
    let mut to_despawn: Vec<Entity> = Vec::new();
    let mut detonations: Vec<(u8, Vec3, u32)> = Vec::new();

    for ent in list {
        let Ok(mut g) = world.get::<&mut NetGrenade>(ent) else { continue };
        if g.smoke_ticks > 0 {
            g.smoke_ticks -= 1;
            if g.smoke_ticks == 0 {
                to_despawn.push(ent);
            }
            continue;
        }

        let (np, nv, _) = map.move_grenade(vec3(g.x, g.y, g.z), vec3(g.vx, g.vy, g.vz), dt);
        g.x = np.x;
        g.y = np.y;
        g.z = np.z;
        g.vx = nv.x;
        g.vy = nv.y;
        g.vz = nv.z;

        if g.fuse_ticks > 0 {
            g.fuse_ticks -= 1;
        }
        if g.fuse_ticks == 0 {
            if g.kind == GREN_SMOKE {
                g.vx = 0.0;
                g.vy = 0.0;
                g.vz = 0.0;
                g.smoke_ticks = 14 * 60; // 14s smoke cloud
                detonations.push((GREN_SMOKE, np, g.owner_slot));
            } else {
                detonations.push((g.kind, np, g.owner_slot));
                to_despawn.push(ent);
            }
        }
    }

    for ent in to_despawn {
        let _ = world.despawn(ent);
    }

    for (kind, pos, owner_slot) in detonations {
        match_state.blast_seq = match_state.blast_seq.wrapping_add(1);
        match_state.blast_kind = kind;
        match_state.blast_x = pos.x;
        match_state.blast_y = pos.y;
        match_state.blast_z = pos.z;

        match kind {
            GREN_HE => {
                if let Some(phys) = physics.as_deref_mut() {
                    let _ = phys.explosion_occluded(
                        pos + vec3(0.0, 0.35, 0.0),
                        11.0,
                        165.0,
                        &QueryFilter3D::new().only_dynamic(),
                        &QueryFilter3D::new().only_fixed(),
                    );
                }
                detonate_he(world, map, match_state, pos, owner_slot);
            }
            GREN_FLASH => detonate_flash(world, map, pos),
            _ => {}
        }
    }
}

fn detonate_he(
    world: &mut World,
    map: &ActiveMap,
    match_state: &mut NetMatch,
    pos: Vec3,
    owner_slot: u32,
) {
    let owner_team = world
        .query::<&NetPlayer>()
        .iter()
        .find(|p| p.slot == owner_slot)
        .map(|p| p.team)
        .unwrap_or(0);

    let mut kills_awarded = 0u16;
    let mut dropped_c4: Option<Vec3> = None;

    for (body, p) in world.query::<(&PlayerBody, &mut NetPlayer)>().iter() {
        if p.alive == 0 {
            continue;
        }
        let target = body.pos() + vec3(0.0, 0.9, 0.0);
        let dist = target.distance(pos);
        if dist > 7.5 {
            continue;
        }
        let blocked = !map.line_of_sight(pos + vec3(0.0, 0.2, 0.0), target);
        let falloff = (1.0_f32 - dist / 7.5).powf(1.25) * if blocked { 0.35 } else { 1.0 };
        let mut dmg: f32 = 96.0 * falloff;
        if p.armor > 0 {
            dmg *= 0.65;
            p.armor = p.armor.saturating_sub((dmg * 0.3) as u16);
        }
        let hp_dmg = dmg.round() as u16;
        if hp_dmg == 0 {
            continue;
        }
        p.hurt_seq = p.hurt_seq.wrapping_add(1);
        if hp_dmg >= p.hp {
            p.hp = 0;
            p.alive = 0;
            p.deaths += 1;
            if match_state.mode == MODE_DEATHMATCH {
                p.respawn_ticks = DM_RESPAWN_TICKS;
            }
            if p.has_c4 != 0 {
                p.has_c4 = 0;
                dropped_c4 = Some(body.pos());
            }
            if p.team != owner_team {
                kills_awarded += 1;
                match_state.kill_seq = match_state.kill_seq.wrapping_add(1);
                match_state.kill_attacker_slot = owner_slot;
                match_state.kill_victim_slot = p.slot;
                match_state.kill_attacker_team = owner_team;
                match_state.kill_victim_team = p.team;
                match_state.kill_weapon = WeaponId::HeGrenade as u8;
                match_state.kill_headshot = 0;
            }
        } else {
            p.hp -= hp_dmg;
        }
    }

    if let Some(dp) = dropped_c4 {
        match_state.bomb_state = BOMB_DROPPED;
        match_state.bomb_x = dp.x;
        match_state.bomb_y = dp.y + 0.1;
        match_state.bomb_z = dp.z;
    }

    if kills_awarded > 0 {
        if match_state.mode == MODE_DEATHMATCH {
            if owner_team == TEAM_T {
                match_state.t_score += kills_awarded;
            } else {
                match_state.ct_score += kills_awarded;
            }
        }
        for p in world.query::<&mut NetPlayer>().iter() {
            if p.slot == owner_slot {
                p.kills += kills_awarded;
                p.money = (p.money + 300 * kills_awarded as u32).min(16000);
                break;
            }
        }
    }
}

fn detonate_flash(world: &mut World, map: &ActiveMap, pos: Vec3) {
    let flash_pt = pos + vec3(0.0, 0.25, 0.0);
    for (body, p) in world.query::<(&PlayerBody, &mut NetPlayer)>().iter() {
        if p.alive == 0 {
            continue;
        }
        let eye = body.eye_pos();
        let to_flash = flash_pt - eye;
        let dist = to_flash.length();
        if dist > 24.0 || !map.line_of_sight(eye, flash_pt) {
            continue;
        }
        let facing = body.forward_dir().dot(to_flash.normalize_or_zero());
        // Looking at flash = full 255 blind; facing away = mild brief flash
        let angle_factor = if facing > 0.35 {
            1.0
        } else if facing > -0.1 {
            0.55
        } else {
            0.22
        };
        let dist_factor = (1.0 - dist / 28.0).clamp(0.2, 1.0);
        let intensity = (255.0 * angle_factor * dist_factor).round().clamp(0.0, 255.0) as u8;
        p.flash_alpha = p.flash_alpha.max(intensity);
    }
}
