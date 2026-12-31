//! Integer-based economy rules: province value yields, occupation shares, integration recovery,
//! army upkeep, and bankruptcy attrition.

use crate::view::NO_COUNTRY;
use crate::world::WorldState;

use super::Difficulty;
use super::geo::MapGeo;

/// Internal fixed-point scale for money (100 internal units = 1 displayed gold).
pub const MONEY_SCALE: u64 = 100;
/// Internal fixed-point scale for manpower (100 internal units = 1 displayed manpower).
pub const MANPOWER_SCALE: u64 = 100;

/// Gold cost (in displayed units) to recruit one troop.
pub const RECRUIT_MONEY_COST_UNITS: u64 = 10;
/// Manpower cost (in displayed units) to recruit one troop.
pub const RECRUIT_MANPOWER_COST_UNITS: u64 = 1;
/// Internal money cost to recruit one troop.
pub const RECRUIT_MONEY_COST: u64 = RECRUIT_MONEY_COST_UNITS * MONEY_SCALE;
/// Internal manpower cost to recruit one troop.
pub const RECRUIT_MANPOWER_COST: u64 = RECRUIT_MANPOWER_COST_UNITS * MANPOWER_SCALE;

/// Internal money produced per day per point of province value (0.10 gold/value/day).
pub const DAILY_MONEY_PER_VALUE: u64 = 10;
/// Internal manpower produced per day per point of province value (0.02 manpower/value/day).
pub const DAILY_MANPOWER_PER_VALUE: u64 = 2;
/// Small base value granted to every living country so micro-states remain playable.
pub const BASE_COUNTRY_VALUE: u64 = 10;
/// Daily upkeep cost per active troop in internal money units (0.10 gold/troop/day).
pub const UPKEEP_PER_TROOP_DAY: u64 = 10;

/// Share of money income received by an occupier (percent).
pub const OCCUPIED_MONEY_PCT: u64 = 35;
/// Share of manpower income received by an occupier (percent).
pub const OCCUPIED_MANPOWER_PCT: u64 = 15;

/// Starting integration percentage of a newly annexed province.
pub const ANNEX_INTEGRATION_START: u8 = 30;
/// Days between +1% integration recovery steps (30% -> 100% takes 280 days).
pub const INTEGRATION_STEP_DAYS: u32 = 4;

/// Multiplier from a country's owned unoccupied value to its maximum displayed manpower pool.
pub const MANPOWER_CAP_MULT: u64 = 2;
/// Minimum displayed manpower cap for any living country.
pub const MIN_MANPOWER_CAP_UNITS: u64 = 50;
/// Days between attrition ticks when a country has zero money and cannot pay upkeep.
pub const BANKRUPT_ATTRITION_DAYS: u32 = 10;
/// Cap on money stored internally to avoid overflow on long runs.
pub const MAX_MONEY: u64 = u64::MAX / 4;

/// Per-country economic reserves and tracking.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CountryEconomy {
    /// Money in internal hundredths (`MONEY_SCALE`).
    pub money: u64,
    /// Manpower in internal hundredths (`MANPOWER_SCALE`).
    pub manpower: u64,
    /// Days spent unable to cover full army upkeep (resets when solvent).
    pub deficit_days: u16,
}

/// Summary of daily economy rates for one country (all internal hundredths).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DailyRates {
    pub gross_money: u64,
    pub upkeep: u64,
    pub net_money: i64,
    pub manpower: u64,
    pub manpower_cap: u64,
    pub owned_provinces: u32,
    pub owned_value: u64,
    pub owned_unocc_value: u64,
    pub occupied_count: u32,
}

/// Computes starting treasury, manpower, and initial garrison count from a country's starting value.
pub fn initial_economy(starting_value: u64) -> CountryEconomy {
    let eff = starting_value.saturating_add(BASE_COUNTRY_VALUE);
    let daily_money = eff.saturating_mul(DAILY_MONEY_PER_VALUE);
    let daily_mp = eff.saturating_mul(DAILY_MANPOWER_PER_VALUE);
    let cap = manpower_cap_from_value(starting_value);
    CountryEconomy { money: daily_money.saturating_mul(20), manpower: daily_mp.saturating_mul(40).min(cap), deficit_days: 0 }
}

/// Initial garrison for a province of economic `value`.
pub fn initial_garrison(value: u32) -> u32 {
    (value / 8).max(2)
}

/// Maximum manpower reserve (in internal hundredths) for a country with `owned_unocc_value`.
pub fn manpower_cap_from_value(owned_unocc_value: u64) -> u64 {
    owned_unocc_value.saturating_mul(MANPOWER_CAP_MULT).max(MIN_MANPOWER_CAP_UNITS).saturating_mul(MANPOWER_SCALE)
}

/// Computes daily income/upkeep rates for every country in a single O(provinces + moves) pass.
pub fn compute_all_rates(
    world: &WorldState,
    geo: &MapGeo,
    integration: &[u8],
    troops: &[u32],
    moving_troops_per_country: &[u64],
    player: u16,
    difficulty: Difficulty,
) -> Vec<DailyRates> {
    let nc = world.map().countries.len();
    let mut rates = vec![DailyRates::default(); nc];
    let owners = world.owners();
    let occupiers = world.occupiers();

    for i in 0..owners.len() {
        let own = owners[i];
        let occ = occupiers[i];
        let val = u64::from(geo.value[i]);
        let integ = u64::from(integration[i]);

        if (own as usize) < nc {
            let r = &mut rates[own as usize];
            r.owned_provinces += 1;
            r.owned_value += val;
            if occ == NO_COUNTRY {
                r.owned_unocc_value += val;
                r.gross_money += val.saturating_mul(DAILY_MONEY_PER_VALUE).saturating_mul(integ) / 100;
                r.manpower += val.saturating_mul(DAILY_MANPOWER_PER_VALUE).saturating_mul(integ) / 100;
            }
        }
        if occ != NO_COUNTRY && (occ as usize) < nc {
            let r = &mut rates[occ as usize];
            r.occupied_count += 1;
            r.gross_money += val.saturating_mul(DAILY_MONEY_PER_VALUE).saturating_mul(OCCUPIED_MONEY_PCT) / 100;
            r.manpower += val.saturating_mul(DAILY_MANPOWER_PER_VALUE).saturating_mul(OCCUPIED_MANPOWER_PCT) / 100;
        }

        let ctrl = if occ == NO_COUNTRY { own } else { occ };
        if (ctrl as usize) < nc {
            rates[ctrl as usize].upkeep += u64::from(troops[i]).saturating_mul(UPKEEP_PER_TROOP_DAY);
        }
    }

    for (c, r) in rates.iter_mut().enumerate() {
        if r.owned_provinces > 0 {
            r.gross_money += BASE_COUNTRY_VALUE.saturating_mul(DAILY_MONEY_PER_VALUE);
            r.manpower += BASE_COUNTRY_VALUE.saturating_mul(DAILY_MANPOWER_PER_VALUE);
            if c as u16 != player {
                let pct = difficulty.ai_income_pct();
                r.gross_money = r.gross_money.saturating_mul(pct) / 100;
                r.manpower = r.manpower.saturating_mul(pct) / 100;
            }
            r.manpower_cap = manpower_cap_from_value(r.owned_unocc_value);
        }
        let moving = moving_troops_per_country.get(c).copied().unwrap_or(0);
        r.upkeep += moving.saturating_mul(UPKEEP_PER_TROOP_DAY);
        r.net_money = r.gross_money as i64 - r.upkeep as i64;
    }

    rates
}

/// Applies one daily economy tick: integration recovery, income, upkeep, manpower cap, and
/// gentle attrition if a country remains bankrupt.
#[allow(clippy::too_many_arguments)]
pub fn tick_economy(
    day: u32,
    world: &WorldState,
    geo: &MapGeo,
    integration: &mut [u8],
    troops: &mut [u32],
    econ: &mut [CountryEconomy],
    moving_troops_per_country: &[u64],
    player: u16,
    difficulty: Difficulty,
) -> Vec<DailyRates> {
    if day > 0 && day.is_multiple_of(INTEGRATION_STEP_DAYS) {
        let occupiers = world.occupiers();
        for (i, integ) in integration.iter_mut().enumerate() {
            if occupiers[i] == NO_COUNTRY && *integ < 100 {
                *integ = integ.saturating_add(1).min(100);
            }
        }
    }

    let rates = compute_all_rates(world, geo, integration, troops, moving_troops_per_country, player, difficulty);
    let nc = econ.len();
    let owners = world.owners();
    let occupiers = world.occupiers();

    // Track each country's largest garrison for bankruptcy attrition.
    let mut largest_prov = vec![(u16::MAX, 0u32); nc];
    for i in 0..owners.len() {
        let ctrl = if occupiers[i] == NO_COUNTRY { owners[i] } else { occupiers[i] };
        let t = troops[i];
        if (ctrl as usize) < nc && t > largest_prov[ctrl as usize].1 {
            largest_prov[ctrl as usize] = (i as u16, t);
        }
    }

    for (c, ce) in econ.iter_mut().enumerate() {
        let r = rates[c];
        if r.owned_provinces == 0 {
            ce.money = 0;
            ce.manpower = 0;
            ce.deficit_days = 0;
            continue;
        }

        let added = ce.money.saturating_add(r.gross_money).min(MAX_MONEY);
        if added >= r.upkeep {
            ce.money = added - r.upkeep;
            ce.deficit_days = 0;
        } else {
            ce.money = 0;
            ce.deficit_days = ce.deficit_days.saturating_add(1);
            if u32::from(ce.deficit_days).is_multiple_of(BANKRUPT_ATTRITION_DAYS) {
                let (p, t) = largest_prov[c];
                if p != u16::MAX && t > 1 {
                    let loss = (t / 30).max(1).min(t - 1);
                    troops[p as usize] -= loss;
                }
            }
        }

        ce.manpower = ce.manpower.saturating_add(r.manpower).min(r.manpower_cap);
    }

    rates
}

/// Returns how many troops `ce` can currently afford to recruit.
pub fn max_affordable_troops(ce: &CountryEconomy) -> u32 {
    let by_money = ce.money / RECRUIT_MONEY_COST;
    let by_mp = ce.manpower / RECRUIT_MANPOWER_COST;
    by_money.min(by_mp).min(u32::MAX as u64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::demo;
    use std::sync::Arc;

    #[test]
    fn economy_never_goes_negative_and_recovers_integration() {
        let map = Arc::new(demo());
        let world = WorldState::new(map.clone());
        let geo = MapGeo::from_map(&map);
        let nc = map.countries.len();
        let np = map.provinces.len();
        let mut integ = vec![100u8; np];
        integ[0] = ANNEX_INTEGRATION_START;
        let mut troops = vec![2u32; np];
        troops[0] = 500; // Huge army forces bankruptcy on country 0.
        let mut econ = vec![CountryEconomy::default(); nc];
        let moving = vec![0u64; nc];

        for d in 1..=40 {
            tick_economy(d, &world, &geo, &mut integ, &mut troops, &mut econ, &moving, 0, Difficulty::Normal);
        }
        assert!(integ[0] > ANNEX_INTEGRATION_START, "integration should recover");
        assert_eq!(econ[0].money, 0, "treasury floors at zero instead of underflowing");
        assert!(troops[0] < 500, "bankrupt army suffers attrition");
        assert!(econ[1].money > 0);
        assert!(econ[1].manpower > 0);
    }
}
