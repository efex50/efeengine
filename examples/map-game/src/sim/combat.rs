//! Deterministic multi-day combat resolution with defender bonus, sea landing penalty,
//! difficulty modifiers, and seeded rolls.

use crate::world::{OccupyOutcome, WorldState};

use super::Difficulty;
use super::diplomacy::Diplomacy;
use super::rng::Rng;

/// Defense strength multiplier in percent (+20% advantage for defenders).
pub const DEFENDER_BONUS_PCT: u64 = 120;
/// Attack strength multiplier in percent for overseas sea landings (-25% penalty).
pub const SEA_LANDING_PCT: u64 = 75;
/// Daily casualty scaling factor (percentage of effective combat power).
pub const COMBAT_LOSS_FACTOR: u64 = 18;
/// Lower inclusive bound of daily combat roll (percent).
pub const ROLL_MIN_PCT: u32 = 85;
/// Upper exclusive bound of daily combat roll (percent, so 85..=115).
pub const ROLL_MAX_PCT: u32 = 116;

/// Active ongoing battle in a single province.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Battle {
    pub province: u16,
    pub attacker: u16,
    pub defender: u16,
    pub attackers: u32,
    pub is_sea_landing: bool,
    pub days: u16,
}

/// Outcome produced by resolving a battle (or an unopposed occupation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BattleOutcome {
    Occupied { province: u16, attacker: u16, defender: u16, previous_occupier: Option<u16> },
    Liberated { province: u16, attacker: u16, previous_occupier: u16 },
    Repelled { province: u16, attacker: u16, defender: u16 },
}

/// Merges arriving attacking troops into an existing battle on `(province, attacker)` or creates one.
pub fn join_or_start_battle(battles: &mut Vec<Battle>, province: u16, attacker: u16, defender: u16, amount: u32, is_sea: bool) {
    if let Some(b) = battles.iter_mut().find(|b| b.province == province && b.attacker == attacker) {
        b.attackers = b.attackers.saturating_add(amount);
        // Land reinforcements clear the amphibious penalty for the combined assault.
        if !is_sea {
            b.is_sea_landing = false;
        }
        b.defender = defender;
        return;
    }
    battles.push(Battle { province, attacker, defender, attackers: amount, is_sea_landing: is_sea, days: 0 });
}

/// Immediately occupies or liberates an undefended province.
pub fn capture_province(
    world: &mut WorldState,
    troops: &mut [u32],
    diplomacy: &mut Diplomacy,
    province: u16,
    attacker: u16,
    defender: u16,
    survivors: u32,
) -> Option<BattleOutcome> {
    let outcome = world.occupy_from_combat(province, attacker).ok()?;
    troops[province as usize] = survivors;
    diplomacy.record_battle_win(attacker, defender);
    match outcome {
        OccupyOutcome::Occupied { previous_occupier } => Some(BattleOutcome::Occupied { province, attacker, defender, previous_occupier }),
        OccupyOutcome::Liberated { previous_occupier } => Some(BattleOutcome::Liberated { province, attacker, previous_occupier }),
    }
}

/// Resolves one day of every active battle in deterministic `(province, attacker)` order.
pub fn resolve_battles(
    world: &mut WorldState,
    troops: &mut [u32],
    diplomacy: &mut Diplomacy,
    battles: &mut Vec<Battle>,
    rng: &mut Rng,
    player: u16,
    difficulty: Difficulty,
) -> Vec<BattleOutcome> {
    battles.sort_by_key(|b| (b.province, b.attacker));
    let mut outcomes = Vec::new();
    let mut keep = Vec::with_capacity(battles.len());

    for mut b in battles.drain(..) {
        let Some(ctrl) = world.controller(b.province) else {
            continue;
        };
        if ctrl == b.attacker {
            // Friendly capture occurred earlier today (e.g. another stack): merge survivors.
            troops[b.province as usize] = troops[b.province as usize].saturating_add(b.attackers);
            continue;
        }
        if !diplomacy.is_at_war(b.attacker, ctrl) {
            continue;
        }
        b.defender = ctrl;
        let def_str = troops[b.province as usize];
        if def_str == 0 {
            if let Some(ev) = capture_province(world, troops, diplomacy, b.province, b.attacker, ctrl, b.attackers) {
                outcomes.push(ev);
            }
            continue;
        }

        let atk_str = b.attackers;
        let mut atk_mod = if b.is_sea_landing { SEA_LANDING_PCT } else { 100 };
        let mut def_mod = DEFENDER_BONUS_PCT;
        if b.attacker != player {
            atk_mod = atk_mod * difficulty.ai_combat_pct() / 100;
        }
        if ctrl != player {
            def_mod = def_mod * difficulty.ai_combat_pct() / 100;
        }

        let atk_roll = u64::from(rng.range_u32(ROLL_MIN_PCT, ROLL_MAX_PCT));
        let def_roll = u64::from(rng.range_u32(ROLL_MIN_PCT, ROLL_MAX_PCT));
        let atk_power = u64::from(atk_str) * atk_mod * atk_roll / 10_000;
        let def_power = u64::from(def_str) * def_mod * def_roll / 10_000;

        let def_loss = ((atk_power * COMBAT_LOSS_FACTOR) / 100).max(1).min(u64::from(def_str)) as u32;
        let atk_loss = ((def_power * COMBAT_LOSS_FACTOR) / 100).max(1).min(u64::from(atk_str)) as u32;

        troops[b.province as usize] -= def_loss;
        b.attackers -= atk_loss;
        diplomacy.record_casualties(ctrl, b.attacker, u64::from(def_loss));
        diplomacy.record_casualties(b.attacker, ctrl, u64::from(atk_loss));

        if troops[b.province as usize] == 0 && b.attackers > 0 {
            if let Some(ev) = capture_province(world, troops, diplomacy, b.province, b.attacker, ctrl, b.attackers) {
                outcomes.push(ev);
            }
        } else if b.attackers == 0 {
            diplomacy.record_battle_win(ctrl, b.attacker);
            outcomes.push(BattleOutcome::Repelled { province: b.province, attacker: b.attacker, defender: ctrl });
        } else {
            b.days = b.days.saturating_add(1);
            keep.push(b);
        }
    }

    *battles = keep;
    outcomes
}
