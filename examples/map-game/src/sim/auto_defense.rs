//! Automatic defence for the human player: recruits within a treasury reserve, spreads troops to
//! threatened borders using the same helpers as the AI, and retakes own occupied provinces.
//!
//! Strictly defensive: never declares war, never signs peace, never attacks foreign-owned land,
//! never moves stacks standing in occupied foreign land, and leaves provinces touched by the
//! player within the last [`AUTO_DEFENSE_HOLD_DAYS`] days alone.

use crate::view::NO_COUNTRY;

use super::ai::{self, MAX_ORDERS_PER_COUNTRY};
use super::economy::{DailyRates, RECRUIT_MONEY_COST, UPKEEP_PER_TROOP_DAY, max_affordable_troops};
use super::{Difficulty, SimCommand, SimState};

/// Days between automatic defence passes for the player country.
pub const AUTO_DEFENSE_INTERVAL_DAYS: u32 = 3;
/// Days after a player recruit or move order during which auto-defence will not relocate that tile.
pub const AUTO_DEFENSE_HOLD_DAYS: u32 = 30;
/// Default percentage of the treasury kept in reserve (spend at most ~half).
pub const DEFAULT_AUTO_DEFENSE_RESERVE_PCT: u8 = 50;
/// Peacetime upkeep cap as a percentage of gross daily income.
const PEACE_UPKEEP_CAP_PCT: u64 = 75;
/// Wartime upkeep cap as a percentage of gross daily income.
const WAR_UPKEEP_CAP_PCT: u64 = 115;

/// Plans deterministic defensive [`SimCommand`]s for the player country on `sim.day()`.
/// Emits only `Recruit` and `Move` orders obeying every defensive invariant.
pub fn plan_auto_defense(sim: &SimState, army_totals: &[u32], rates: &[DailyRates]) -> Vec<SimCommand> {
    if !sim.auto_defense() || sim.observer() {
        return Vec::new();
    }
    let day = sim.day();
    if day == 0 || !day.is_multiple_of(AUTO_DEFENSE_INTERVAL_DAYS) {
        return Vec::new();
    }
    let player = sim.player();
    let ci = player as usize;
    if ci >= sim.world().map().countries.len() || rates[ci].owned_provinces == 0 {
        return Vec::new();
    }

    let world = sim.world();
    let owners = world.owners();
    let occupiers = world.occupiers();
    let mut controlled = Vec::new();
    let mut own_occupied_count = 0usize;
    for i in 0..owners.len() {
        let own = owners[i];
        let occ = occupiers[i];
        let ctrl = if occ == NO_COUNTRY { own } else { occ };
        if own == player && occ != NO_COUNTRY {
            own_occupied_count += 1;
        }
        if ctrl == player {
            controlled.push(i as u16);
        }
    }
    if controlled.is_empty() {
        return Vec::new();
    }

    let at_war = !sim.diplomacy().enemies_of(player).is_empty();
    let under_threat = at_war || own_occupied_count > 0;
    let borders = ai::analyze_borders(sim, player, &controlled, at_war, army_totals);

    let mut out = Vec::new();

    // 1. Recruit across threatened/front own unoccupied provinces while respecting treasury reserve.
    let ce = &sim.econ()[ci];
    let r = rates[ci];
    let reserve_pct = u64::from(sim.auto_defense_reserve_pct().min(90));
    let reserve_by_pct = ce.money.saturating_mul(reserve_pct) / 100;
    let reserve_money = if under_threat { reserve_by_pct } else { reserve_by_pct.max(r.gross_money.saturating_mul(18)) };
    let upkeep_cap_pct = if under_threat { WAR_UPKEEP_CAP_PCT } else { PEACE_UPKEEP_CAP_PCT };
    let max_sustainable_upkeep = r.gross_money.saturating_mul(upkeep_cap_pct) / 100;
    let can_grow = r.upkeep < max_sustainable_upkeep || under_threat;

    if can_grow && ce.money >= reserve_money.saturating_add(RECRUIT_MONEY_COST) {
        let spendable = ce.money.saturating_sub(reserve_money);
        let max_by_budget = spendable / RECRUIT_MONEY_COST;
        let max_by_upkeep = if under_threat {
            u64::from(max_affordable_troops(ce))
        } else {
            max_sustainable_upkeep.saturating_sub(r.upkeep) / UPKEEP_PER_TROOP_DAY
        };
        let affordable = u64::from(max_affordable_troops(ce)).min(max_by_budget).min(max_by_upkeep);
        let max_batch = if under_threat { ((borders.front_provs.len() + own_occupied_count).max(2) as u64 * 4).clamp(16, 64) } else { 12 };
        let want = affordable.min(max_batch) as u32;
        if want > 0 {
            let candidates = ai::collect_recruit_candidates(sim, player, &controlled, &borders);
            ai::spread_recruits(player, want, &candidates, |p| sim.troops(p), &mut out);
        }
    }

    // 2. Movement: only from own land (never occupied foreign land) not held by a recent player order.
    let owned_sources: Vec<u16> =
        controlled.iter().copied().filter(|&p| world.owner(p) == Some(player) && day >= sim.player_hold_until(p)).collect();

    if under_threat {
        plan_defensive_war_moves(sim, player, &owned_sources, &borders, &mut out);
    } else {
        ai::plan_peace_moves_filtered(
            sim,
            player,
            &owned_sources,
            &borders.border_provs,
            8,
            |nb| world.owner(nb) == Some(player) && world.occupier(nb).is_none(),
            &mut out,
        );
    }

    out
}

fn plan_defensive_war_moves(sim: &SimState, player: u16, owned_sources: &[u16], borders: &ai::BorderAnalysis, out: &mut Vec<SimCommand>) {
    let world = sim.world();
    let geo = sim.geo();
    let diplo = sim.diplomacy();
    let ratio_pct = Difficulty::Normal.ai_attack_ratio_pct();
    let mut sent = 0usize;

    let mut seeds: Vec<u16> = borders.front_provs.iter().copied().filter(|&p| world.owner(p) == Some(player)).collect();
    if seeds.is_empty() {
        for &(p, _, _) in &borders.sea_front_provs {
            if world.owner(p) == Some(player) && !seeds.contains(&p) {
                seeds.push(p);
            }
        }
    }
    let next_hop = if !seeds.is_empty() {
        ai::build_front_flow_filtered(geo, &seeds, |nb| world.owner(nb) == Some(player) && world.occupier(nb).is_none())
    } else {
        std::collections::HashMap::new()
    };

    for &p in owned_sources {
        if sent >= MAX_ORDERS_PER_COUNTRY {
            break;
        }
        let avail = sim.troops(p);
        if avail == 0 {
            continue;
        }

        // Withdraw a hopelessly outnumbered garrison to a safe owned interior province.
        if let Some(b) = sim.battles().iter().find(|b| b.province == p && b.defender == player)
            && u64::from(b.attackers) > u64::from(avail).saturating_mul(2)
            && let Some(&(safe, _)) = geo.land_edges[p as usize]
                .iter()
                .find(|&&(nb, _)| world.owner(nb) == Some(player) && world.occupier(nb).is_none() && !borders.front_provs.contains(&nb))
        {
            out.push(SimCommand::Move { country: player, from: p, to: safe, amount: avail });
            sent += 1;
            continue;
        }

        // Only ever attack an enemy-occupied province OWNED BY THE PLAYER (never foreign land).
        let mut best_liberate: Option<(u16, u32, bool)> = None;
        for &(nb, _) in &geo.land_edges[p as usize] {
            if world.owner(nb) == Some(player)
                && let Some(occ) = world.occupier(nb)
                && diplo.is_at_war(player, occ)
            {
                let et = sim.troops(nb);
                if best_liberate.is_none_or(|(_, bt, _)| et < bt || (et == bt && nb < best_liberate.unwrap().0)) {
                    best_liberate = Some((nb, et, false));
                }
            }
        }
        if best_liberate.is_none() {
            for &(nb, _) in &geo.sea_edges[p as usize] {
                if world.owner(nb) == Some(player)
                    && let Some(occ) = world.occupier(nb)
                    && diplo.is_at_war(player, occ)
                {
                    let et = sim.troops(nb);
                    if best_liberate.is_none_or(|(_, bt, _)| et < bt || (et == bt && nb < best_liberate.unwrap().0)) {
                        best_liberate = Some((nb, et, true));
                    }
                }
            }
        }

        if let Some((target, enemy_troops, is_sea)) = best_liberate {
            let need_ratio = if is_sea { ratio_pct + 40 } else { ratio_pct };
            let threshold = (u64::from(enemy_troops) * need_ratio).div_ceil(100);
            let can_retake = if enemy_troops == 0 { avail >= 1 } else { u64::from(avail) >= threshold.max(2) };
            if can_retake {
                let send = if avail >= 4 && enemy_troops == 0 { avail / 2 } else { avail };
                out.push(SimCommand::Move { country: player, from: p, to: target, amount: send });
                sent += 1;
            }
            continue;
        }

        // Front province facing foreign land holds its position instead of marching away.
        if borders.front_provs.contains(&p) {
            continue;
        }

        // Interior province marches toward the active front through owned unoccupied land.
        if avail >= 2
            && let Some(&hop) = next_hop.get(&p)
            && world.owner(hop) == Some(player)
            && world.occupier(hop).is_none()
        {
            out.push(SimCommand::Move { country: player, from: p, to: hop, amount: avail });
            sent += 1;
        }
    }
}
