//! CS 1.6 hitscan shooting, recoil/spread, wallbang penetration, headshots, and kill rewards.

use efeengine_core::prelude::*;
use efeengine_physics3d::{Physics3D, QueryFilter3D};

use crate::map::ActiveMap;
use crate::protocol::{
    BOMB_DROPPED, MODE_DEATHMATCH, NetMatch, NetPlayer, PlayerBody, TEAM_T,
};
use crate::sim::{DM_RESPAWN_TICKS, SimState, ray_player_hit};
use crate::weapons::{WeaponId, compute_damage};

#[allow(clippy::too_many_arguments)]
pub fn try_fire_weapon(
    world: &mut World,
    sim: &mut SimState,
    map: &ActiveMap,
    match_state: &mut NetMatch,
    shooter_ent: Entity,
    shooter_slot: u32,
    alt_fire: bool,
    physics: Option<&mut Physics3D>,
) {
    let (weapon, is_knife_stab, team, eye, dir, speed, grounded, crouched, scoped) = {
        let (Ok(mut p), Ok(b)) = (world.get::<&mut NetPlayer>(shooter_ent), world.get::<&PlayerBody>(shooter_ent)) else {
            return;
        };
        if p.alive == 0 || p.fire_cooldown > 0 || p.reload_ticks > 0 {
            return;
        }
        let w = p.weapon_id();
        let spec = w.spec();
        let is_knife_stab = w == WeaponId::Knife && alt_fire;
        if w.is_gun() {
            if p.ammo_mag == 0 {
                return;
            }
            p.ammo_mag -= 1;
        }
        p.fire_cooldown = if is_knife_stab { 52 } else { spec.fire_interval_ticks };
        p.shoot_seq = p.shoot_seq.wrapping_add(1);
        let scoped = p.scope_level;
        // AWP unscopes briefly after a shot (classic CS bolt cycle)
        if w == WeaponId::Awp {
            p.scope_level = 0;
        }
        let horiz_speed = vec2(b.vx, b.vz).length();
        (w, is_knife_stab, p.team, b.eye_pos(), b.forward_dir(), horiz_speed, b.grounded != 0, b.crouched != 0, scoped)
    };

    let spec = weapon.spec();

    // Update spray counter
    let spray = {
        let aux = sim.aux.entry(shooter_slot).or_default();
        if sim.tick.wrapping_sub(aux.last_shot_tick) > 22 {
            aux.spray_count = 0;
        } else {
            aux.spray_count = (aux.spray_count + 1).min(15);
        }
        aux.last_shot_tick = sim.tick;
        aux.spray_count
    };

    // Compute CS 1.6 inaccuracy spread
    let mut spread = spec.base_spread + speed * spec.move_spread;
    if !grounded {
        spread += 0.08;
    } else if crouched {
        spread *= 0.65;
    }
    if weapon == WeaponId::Awp && scoped == 0 {
        spread += 0.055; // unscoped AWP hipfire penalty
    }
    // Spray recoil climb
    let climb_pitch = (spray as f32) * spec.recoil_pitch * 0.55;
    let climb_yaw = if spray > 2 {
        sim.rand_signed() * spec.recoil_yaw * (spray as f32 * 0.35).min(2.5)
    } else {
        0.0
    };

    let rx = sim.rand_signed() * spread + climb_yaw;
    let ry = sim.rand_signed() * spread + climb_pitch;
    let right = dir.cross(Vec3::Y).normalize_or_zero();
    let up = right.cross(dir).normalize_or_zero();
    let shot_dir = (dir + right * rx + up * ry).normalize_or_zero();

    // World raycast with optional 1-wall wood/crate penetration (wallbang!)
    let mut wall_dist = spec.range;
    let mut wall_factor = 1.0_f32;
    let mut pen_dist = spec.range;
    if let Some(hit) = map.raycast(eye, shot_dir, spec.range) {
        wall_dist = hit.dist;
        if hit.penetrable && spec.wall_penetration > 0.1 {
            // Continue ray past thin crate/door (0.65m beyond entry)
            let resume = hit.point + shot_dir * 0.65;
            let rem = (spec.range - hit.dist - 0.65).max(0.0);
            if rem > 0.1 {
                pen_dist = hit.dist
                    + 0.65
                    + map.raycast(resume, shot_dir, rem).map(|h2| h2.dist).unwrap_or(rem);
                wall_factor = spec.wall_penetration * 0.65;
            }
        } else {
            pen_dist = wall_dist;
        }
    }

    // Test enemy player hitboxes
    let mut best_target: Option<(Entity, u32, f32, bool, f32)> = None;
    for (ent, (body, p)) in world.query::<(Entity, (&PlayerBody, &NetPlayer))>().iter() {
        if ent == shooter_ent || p.alive == 0 || p.team == team {
            continue;
        }
        if let Some((dist, headshot)) = ray_player_hit(eye, shot_dir, body.pos(), body.crouched != 0, pen_dist) {
            let factor = if dist <= wall_dist { 1.0 } else { wall_factor };
            if best_target.is_none_or(|b| dist < b.2) {
                best_target = Some((ent, p.slot, dist, headshot, factor));
            }
        }
    }

    // Record tracer endpoint on NetMatch for all clients to render
    let mut end_dist = best_target.map(|b| b.2).unwrap_or(wall_dist);
    if let Some(phys) = physics
        && let Some(hit) = phys.cast_ray(eye, shot_dir, end_dist, true, &QueryFilter3D::new().only_dynamic())
    {
        let target_body = hit.body.unwrap_or(hit.entity);
        let impulse = match weapon {
            WeaponId::Awp => 65.0,
            WeaponId::Deagle => 28.0,
            WeaponId::Ak47 | WeaponId::M4a1 => 22.0,
            WeaponId::Knife if is_knife_stab => 32.0,
            WeaponId::Knife => 16.0,
            WeaponId::Mp5 => 12.0,
            _ => 10.0,
        };
        let _ = phys.apply_impulse_at_point(target_body, shot_dir * impulse, hit.point);
        end_dist = hit.distance;
    }

    let end_pt = eye + shot_dir * end_dist;
    if weapon.is_gun() {
        match_state.tracer_seq = match_state.tracer_seq.wrapping_add(1);
        match_state.tracer_ax = eye.x;
        match_state.tracer_ay = eye.y - 0.08;
        match_state.tracer_az = eye.z;
        match_state.tracer_bx = end_pt.x;
        match_state.tracer_by = end_pt.y;
        match_state.tracer_bz = end_pt.z;
    }

    // Apply damage if we hit an enemy
    let Some((victim_ent, victim_slot, dist, headshot, factor)) = best_target else {
        return;
    };

    let victim_yaw = world.get::<&PlayerBody>(victim_ent).map(|b| b.yaw).unwrap_or(0.0);
    let mut killed = false;
    let mut victim_team = 0u8;
    let mut dropped_c4_pos: Option<Vec3> = None;

    if let Ok(mut v) = world.get::<&mut NetPlayer>(victim_ent) {
        victim_team = v.team;
        let (hp_dmg, armor_dmg) = if is_knife_stab {
            let (v_sy, v_cy) = victim_yaw.sin_cos();
            let victim_fwd = vec3(-v_sy, 0.0, -v_cy);
            let shot_flat = vec3(shot_dir.x, 0.0, shot_dir.z).normalize_or_zero();
            let raw_dmg = if shot_flat.dot(victim_fwd) > 0.35 { 150.0 } else { 65.0 };
            if v.armor > 0 {
                let hp = (raw_dmg * spec.armor_ratio).round().max(1.0) as u16;
                let ar = (((raw_dmg - raw_dmg * spec.armor_ratio) * 0.5).round().max(1.0) as u16).min(v.armor);
                (hp, ar)
            } else {
                (raw_dmg.round() as u16, 0)
            }
        } else {
            compute_damage(weapon, dist, headshot, v.armor, v.helmet != 0, factor)
        };
        v.armor = v.armor.saturating_sub(armor_dmg);
        v.hurt_seq = v.hurt_seq.wrapping_add(1);
        if hp_dmg >= v.hp {
            v.hp = 0;
            v.alive = 0;
            v.deaths += 1;
            v.scope_level = 0;
            v.action_kind = 0;
            v.action_progress = 0;
            if match_state.mode == MODE_DEATHMATCH {
                v.respawn_ticks = DM_RESPAWN_TICKS;
            }
            if v.has_c4 != 0 {
                v.has_c4 = 0;
                if let Ok(vb) = world.get::<&PlayerBody>(victim_ent) {
                    dropped_c4_pos = Some(vb.pos());
                }
            }
            killed = true;
        } else {
            v.hp -= hp_dmg;
        }
    }

    if let Some(dp) = dropped_c4_pos {
        match_state.bomb_state = BOMB_DROPPED;
        match_state.bomb_x = dp.x;
        match_state.bomb_y = dp.y + 0.1;
        match_state.bomb_z = dp.z;
    }

    if let Ok(mut s) = world.get::<&mut NetPlayer>(shooter_ent) {
        s.hit_seq = s.hit_seq.wrapping_add(1);
        if killed {
            s.kills += 1;
            s.money = (s.money + spec.kill_reward).min(16000);
        }
    }

    if killed {
        if match_state.mode == MODE_DEATHMATCH {
            if team == TEAM_T {
                match_state.t_score += 1;
            } else {
                match_state.ct_score += 1;
            }
        }
        match_state.kill_seq = match_state.kill_seq.wrapping_add(1);
        match_state.kill_attacker_slot = shooter_slot;
        match_state.kill_victim_slot = victim_slot;
        match_state.kill_attacker_team = team;
        match_state.kill_victim_team = victim_team;
        match_state.kill_weapon = weapon as u8;
        match_state.kill_headshot = u8::from(headshot);
    }
}
