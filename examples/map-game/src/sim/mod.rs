//! Pure deterministic grand-strategy simulation over [`MapData`].
//!
//! Zero engine types and pure integer tick math (with static geometry precomputed once in
//! [`geo::MapGeo`]), giving identical results on native and wasm32.

pub mod ai;
pub mod army;
pub mod combat;
pub mod diplomacy;
pub mod economy;
pub mod geo;
pub mod rng;
pub mod save;
#[cfg(test)]
mod tests;
pub mod types;

use std::sync::Arc;

use crate::map::MapData;
use crate::view::{MapView, NO_COUNTRY};
use crate::world::WorldState;

pub use ai::Personality;
pub use army::ArmyMove;
pub use combat::{Battle, BattleOutcome};
pub use diplomacy::{Diplomacy, PeaceKind, TRUCE_DAYS, WarState};
pub use economy::{
    CountryEconomy, DailyRates, MANPOWER_SCALE, MONEY_SCALE, RECRUIT_MANPOWER_COST, RECRUIT_MANPOWER_COST_UNITS, RECRUIT_MONEY_COST,
    RECRUIT_MONEY_COST_UNITS,
};
pub use geo::MapGeo;
pub use rng::Rng;
pub use save::{SIM_SAVE_VERSION, SimLoadReport, SimSaveData, SimSaveError};
pub use types::{Difficulty, GameDate, GameOutcome, START_YEAR, SimCommand, SimError, SimEvent};

/// Share of total world province value required for Victory (percent).
pub const VICTORY_SHARE_PCT: u32 = 40;
/// Default campaign seed when none is selected.
pub const DEFAULT_SEED: u64 = 2026_0101;

/// Complete deterministic strategy simulation state.
#[derive(Debug, Clone)]
pub struct SimState {
    world: WorldState,
    geo: Arc<MapGeo>,
    seed: u64,
    rng: Rng,
    day: u32,
    difficulty: Difficulty,
    observer: bool,
    outcome: GameOutcome,
    victory_dismissed: bool,
    troops: Vec<u32>,
    integration: Vec<u8>,
    econ: Vec<CountryEconomy>,
    rates: Vec<DailyRates>,
    diplomacy: Diplomacy,
    personalities: Vec<Personality>,
    moves: Vec<ArmyMove>,
    battles: Vec<Battle>,
    pending_peace: Vec<(u16, PeaceKind, u32)>,
    next_move_id: u64,
}

impl SimState {
    /// Creates a new simulation on `map` with `player_code`, `difficulty`, and `seed`.
    pub fn new(map: Arc<MapData>, map_id: impl Into<String>, player_code: &str, difficulty: Difficulty, seed: u64) -> Self {
        let geo = Arc::new(MapGeo::from_map(&map));
        Self::with_geo(map, geo, map_id, player_code, difficulty, seed)
    }

    /// Creates a new simulation reusing a precomputed [`MapGeo`].
    pub fn with_geo(
        map: Arc<MapData>,
        geo: Arc<MapGeo>,
        map_id: impl Into<String>,
        player_code: &str,
        difficulty: Difficulty,
        seed: u64,
    ) -> Self {
        let world = WorldState::with_map_and_player(map.clone(), map_id, player_code);
        let np = map.provinces.len();
        let nc = map.countries.len();

        let mut troops = Vec::with_capacity(np);
        let mut start_value = vec![0u64; nc];
        for (i, p) in map.provinces.iter().enumerate() {
            let v = geo.value[i];
            troops.push(economy::initial_garrison(v));
            start_value[p.country as usize] += u64::from(v);
        }

        let econ: Vec<CountryEconomy> = start_value.into_iter().map(economy::initial_economy).collect();
        let personalities: Vec<Personality> = map.countries.iter().map(|c| Personality::for_country(seed, &c.code)).collect();
        let diplomacy = Diplomacy::new(nc);
        let integration = vec![100u8; np];

        let mut sim = Self {
            world,
            geo,
            seed,
            rng: Rng::new(seed),
            day: 0,
            difficulty,
            observer: false,
            outcome: GameOutcome::Playing,
            victory_dismissed: false,
            troops,
            integration,
            econ,
            rates: vec![DailyRates::default(); nc],
            diplomacy,
            personalities,
            moves: Vec::new(),
            battles: Vec::new(),
            pending_peace: Vec::new(),
            next_move_id: 1,
        };
        sim.refresh_rates();
        sim
    }

    /// Enables or disables observer mode (when `true`, AI also plays the player country).
    pub fn set_observer(&mut self, observer: bool) {
        self.observer = observer;
    }

    pub fn world(&self) -> &WorldState {
        &self.world
    }

    pub fn world_mut(&mut self) -> &mut WorldState {
        &mut self.world
    }

    pub fn geo(&self) -> &Arc<MapGeo> {
        &self.geo
    }

    pub fn diplomacy(&self) -> &Diplomacy {
        &self.diplomacy
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn day(&self) -> u32 {
        self.day
    }

    pub fn date(&self) -> GameDate {
        GameDate::from_day(self.day)
    }

    pub fn difficulty(&self) -> Difficulty {
        self.difficulty
    }

    pub fn set_difficulty(&mut self, diff: Difficulty) {
        self.difficulty = diff;
        self.refresh_rates();
    }

    pub fn player(&self) -> u16 {
        self.world.player()
    }

    /// Selects the player country (used on the start screen before unpausing).
    pub fn set_player(&mut self, country: u16) -> Result<(), SimError> {
        self.world.set_player(country).map_err(|_| SimError::InvalidCountry(country))?;
        self.recompute_outcome();
        self.refresh_rates();
        Ok(())
    }

    pub fn outcome(&self) -> GameOutcome {
        self.outcome
    }

    pub fn victory_dismissed(&self) -> bool {
        self.victory_dismissed
    }

    /// Dismisses the victory overlay so the player can keep playing indefinitely.
    pub fn continue_after_victory(&mut self) {
        self.victory_dismissed = true;
        if self.outcome == GameOutcome::Victory {
            self.outcome = GameOutcome::Playing;
        }
    }

    pub fn troops(&self, province: u16) -> u32 {
        self.troops.get(province as usize).copied().unwrap_or(0)
    }

    pub fn troops_all(&self) -> &[u32] {
        &self.troops
    }

    pub fn integration(&self, province: u16) -> u8 {
        self.integration.get(province as usize).copied().unwrap_or(100)
    }

    pub fn econ(&self) -> &[CountryEconomy] {
        &self.econ
    }

    pub fn rates(&self, country: u16) -> DailyRates {
        self.rates.get(country as usize).copied().unwrap_or_default()
    }

    pub fn personalities(&self) -> &[Personality] {
        &self.personalities
    }

    pub fn moves(&self) -> &[ArmyMove] {
        &self.moves
    }

    pub fn battles(&self) -> &[Battle] {
        &self.battles
    }

    /// Pending AI peace offers waiting for the player: `(from_country, kind, expires_day)`.
    pub fn pending_peace(&self) -> &[(u16, PeaceKind, u32)] {
        &self.pending_peace
    }

    /// Dismisses a pending peace offer from `from` (rejected by player).
    pub fn reject_peace_offer(&mut self, from: u16) {
        self.pending_peace.retain(|&(c, _, _)| c != from);
    }

    /// Accepts a pending AI peace offer addressed to the player.
    pub fn accept_peace_offer(&mut self, from: u16) -> Result<Vec<SimEvent>, SimError> {
        let Some(pos) = self.pending_peace.iter().position(|&(c, _, _)| c == from) else {
            return Err(SimError::PeaceRefused);
        };
        let (_, kind, _) = self.pending_peace.remove(pos);
        let player = self.world.player();
        if !self.diplomacy.is_at_war(from, player) {
            return Err(SimError::NotAtWar);
        }
        let mut events = Vec::new();
        self.execute_peace(from, player, kind, &mut events);
        Ok(events)
    }

    pub fn rng_mut(&mut self) -> &mut Rng {
        &mut self.rng
    }

    pub fn money_display(&self, country: u16) -> u64 {
        self.econ.get(country as usize).map_or(0, |e| e.money / MONEY_SCALE)
    }

    pub fn manpower_display(&self, country: u16) -> u64 {
        self.econ.get(country as usize).map_or(0, |e| e.manpower / MANPOWER_SCALE)
    }

    pub fn max_affordable_recruit(&self, country: u16) -> u32 {
        self.econ.get(country as usize).map_or(0, economy::max_affordable_troops)
    }

    /// Total stationed + in-transit + attacking troops for every country.
    pub fn army_totals(&self) -> Vec<u32> {
        let nc = self.world.map().countries.len();
        let mut totals = vec![0u32; nc];
        let owners = self.world.owners();
        let occupiers = self.world.occupiers();
        for i in 0..owners.len() {
            let ctrl = if occupiers[i] == NO_COUNTRY { owners[i] } else { occupiers[i] };
            if (ctrl as usize) < nc {
                totals[ctrl as usize] = totals[ctrl as usize].saturating_add(self.troops[i]);
            }
        }
        for m in &self.moves {
            if (m.country as usize) < nc {
                totals[m.country as usize] = totals[m.country as usize].saturating_add(m.troops);
            }
        }
        for b in &self.battles {
            if (b.attacker as usize) < nc {
                totals[b.attacker as usize] = totals[b.attacker as usize].saturating_add(b.attackers);
            }
        }
        totals
    }

    pub fn army_total(&self, country: u16) -> u32 {
        self.army_totals().get(country as usize).copied().unwrap_or(0)
    }

    pub fn war_score(&self, a: u16, b: u16) -> i32 {
        self.diplomacy.war_score(a, b, &self.world, &self.geo)
    }

    pub fn would_accept_peace(&self, offeror: u16, target: u16, kind: PeaceKind, army_totals: &[u32]) -> bool {
        let oa = army_totals.get(offeror as usize).copied().unwrap_or(0);
        let ta = army_totals.get(target as usize).copied().unwrap_or(0);
        self.diplomacy.ai_accepts_peace(offeror, target, kind, self.day, &self.world, &self.geo, oa, ta)
    }

    /// Number of countries owning at least one province.
    pub fn alive_country_count(&self) -> usize {
        let nc = self.world.map().countries.len();
        let mut seen = vec![false; nc];
        for &o in self.world.owners() {
            if (o as usize) < nc {
                seen[o as usize] = true;
            }
        }
        seen.into_iter().filter(|&x| x).count()
    }

    /// Largest living country index and its share of total world value (integer percent).
    pub fn largest_country_share_pct(&self) -> (u16, u32) {
        let nc = self.world.map().countries.len();
        let mut vals = vec![0u64; nc];
        for (i, &o) in self.world.owners().iter().enumerate() {
            if (o as usize) < nc {
                vals[o as usize] += u64::from(self.geo.value[i]);
            }
        }
        let mut best_c = NO_COUNTRY;
        let mut best_v = 0u64;
        for (c, &v) in vals.iter().enumerate() {
            if v > best_v {
                best_v = v;
                best_c = c as u16;
            }
        }
        let pct = (best_v * 100).checked_div(self.geo.total_value).unwrap_or(0) as u32;
        (best_c, pct)
    }

    /// Share of total world province value owned by `country` (integer percent).
    pub fn country_value_share_pct(&self, country: u16) -> u32 {
        let v = self.rates(country).owned_value;
        (v * 100).checked_div(self.geo.total_value).unwrap_or(0) as u32
    }

    /// Pushes dirty province ownership/occupation changes to [`MapView`].
    pub fn apply_to(&mut self, view: &mut MapView) -> usize {
        self.world.apply_to(view)
    }

    pub fn refresh_rates(&mut self) {
        let moving = army::moving_troops_per_country(&self.moves, self.world.map().countries.len());
        self.rates =
            economy::compute_all_rates(&self.world, &self.geo, &self.integration, &self.troops, &moving, self.player(), self.difficulty);
    }

    /// Executes one validated command (identical rules for player and AI).
    pub fn apply_command(&mut self, cmd: SimCommand) -> Result<Vec<SimEvent>, SimError> {
        let mut events = Vec::new();
        let nc = self.world.map().countries.len();
        let np = self.world.map().provinces.len();

        match cmd {
            SimCommand::Recruit { country, province, amount } => {
                if country as usize >= nc {
                    return Err(SimError::InvalidCountry(country));
                }
                if province as usize >= np {
                    return Err(SimError::InvalidProvince(province));
                }
                if amount == 0 {
                    return Err(SimError::ZeroAmount);
                }
                if self.world.owner(province) != Some(country) || self.world.occupier(province).is_some() {
                    return Err(SimError::NotOwnerOrOccupied);
                }
                let ce = &mut self.econ[country as usize];
                let m_cost = u64::from(amount).saturating_mul(RECRUIT_MONEY_COST);
                let p_cost = u64::from(amount).saturating_mul(RECRUIT_MANPOWER_COST);
                if ce.money < m_cost {
                    return Err(SimError::InsufficientFunds);
                }
                if ce.manpower < p_cost {
                    return Err(SimError::InsufficientManpower);
                }
                ce.money -= m_cost;
                ce.manpower -= p_cost;
                self.troops[province as usize] = self.troops[province as usize].saturating_add(amount);
            }
            SimCommand::Move { country, from, to, amount } => {
                if country as usize >= nc {
                    return Err(SimError::InvalidCountry(country));
                }
                if from as usize >= np {
                    return Err(SimError::InvalidProvince(from));
                }
                if to as usize >= np {
                    return Err(SimError::InvalidProvince(to));
                }
                if amount == 0 {
                    return Err(SimError::ZeroAmount);
                }
                if self.world.controller(from) != Some(country) {
                    return Err(SimError::NotController);
                }
                let have = self.troops[from as usize];
                if have < amount {
                    return Err(SimError::InsufficientTroops { have, need: amount });
                }
                let Some((days, is_sea)) = self.geo.edge(from, to) else {
                    return Err(SimError::NotAdjacent);
                };
                let Some(dest_ctrl) = self.world.controller(to) else {
                    return Err(SimError::InvalidProvince(to));
                };
                if dest_ctrl != country && !self.diplomacy.is_at_war(country, dest_ctrl) {
                    return Err(SimError::NotAtWar);
                }
                self.troops[from as usize] -= amount;
                let id = self.next_move_id;
                self.next_move_id = self.next_move_id.saturating_add(1);
                self.moves.push(ArmyMove { id, country, from, to, troops: amount, days_left: days, total_days: days, is_sea });
            }
            SimCommand::DeclareWar { by, target } => {
                if by as usize >= nc {
                    return Err(SimError::InvalidCountry(by));
                }
                if target as usize >= nc {
                    return Err(SimError::InvalidCountry(target));
                }
                if by == target {
                    return Err(SimError::SameCountry);
                }
                if self.rates[by as usize].owned_provinces == 0 {
                    return Err(SimError::CountryDead(by));
                }
                if self.rates[target as usize].owned_provinces == 0 {
                    return Err(SimError::CountryDead(target));
                }
                if self.diplomacy.is_at_war(by, target) {
                    return Err(SimError::AlreadyAtWar);
                }
                if self.diplomacy.is_allied(by, target) {
                    return Err(SimError::Allied);
                }
                if let Some(until_day) = self.diplomacy.truce_until(by, target, self.day) {
                    return Err(SimError::TruceActive { until_day });
                }
                self.start_war(by, target, false, &mut events);
                // Defensive allies / coalition members join the defender if eligible.
                let allies = self.diplomacy.allies_of(target);
                for ally in allies {
                    if ally == by
                        || self.rates[ally as usize].owned_provinces == 0
                        || self.diplomacy.is_at_war(by, ally)
                        || self.diplomacy.truce_until(by, ally, self.day).is_some()
                    {
                        continue;
                    }
                    self.start_war(ally, by, true, &mut events);
                }
            }
            SimCommand::OfferPeace { by, target, kind } => {
                if by as usize >= nc {
                    return Err(SimError::InvalidCountry(by));
                }
                if target as usize >= nc {
                    return Err(SimError::InvalidCountry(target));
                }
                if !self.diplomacy.is_at_war(by, target) {
                    return Err(SimError::NotAtWar);
                }
                if kind == PeaceKind::AnnexOccupied && self.world.occupied_of_by(target, by) == 0 {
                    return Err(SimError::NothingToAnnex);
                }
                // AI targets evaluate acceptance transparently; human player targets receive an offer
                // they must explicitly accept (never auto-signed against the player's will).
                let armies = self.army_totals();
                if target == self.player() && !self.observer {
                    self.pending_peace.retain(|&(c, _, _)| c != by);
                    self.pending_peace.push((by, kind, self.day.saturating_add(30)));
                    events.push(SimEvent::PeaceOffered { by, target, kind });
                    return Ok(events);
                }
                if !self.would_accept_peace(by, target, kind, &armies) {
                    return Err(SimError::PeaceRefused);
                }
                self.pending_peace.retain(|&(c, _, _)| c != target);
                self.execute_peace(by, target, kind, &mut events);
            }
        }
        Ok(events)
    }

    fn start_war(&mut self, attacker: u16, defender: u16, via_alliance: bool, events: &mut Vec<SimEvent>) {
        let key = diplomacy::pair_key(attacker, defender);
        self.diplomacy.wars.insert(
            key,
            WarState { attacker, defender, start_day: self.day, casualties_lo: 0, casualties_hi: 0, battles_won_lo: 0, battles_won_hi: 0 },
        );
        self.diplomacy.adjust_relation(attacker, defender, -50);
        if !via_alliance {
            let ae = &mut self.diplomacy.aggressiveness[attacker as usize];
            *ae = ae.saturating_add(diplomacy::DECLARE_WAR_AE).min(200);
        }
        events.push(SimEvent::WarDeclared { attacker, defender, via_alliance });
    }

    fn execute_peace(&mut self, by: u16, target: u16, kind: PeaceKind, events: &mut Vec<SimEvent>) {
        let mut annexed = 0u16;
        match kind {
            PeaceKind::WhitePeace => {
                // Return all mutual occupations to their owners.
                let np = self.world.map().provinces.len();
                for i in 0..np {
                    let p = i as u16;
                    let own = self.world.owners()[i];
                    let occ = self.world.occupiers()[i];
                    if (own == by && occ == target) || (own == target && occ == by) {
                        let stranded = self.troops[i];
                        self.troops[i] = 0;
                        let _ = self.world.liberate(p, own);
                        army::return_or_refund(
                            &self.world,
                            &self.geo,
                            &mut self.troops,
                            &mut self.econ[occ as usize].manpower,
                            occ,
                            p,
                            stranded,
                        );
                    }
                }
            }
            PeaceKind::AnnexOccupied => {
                if let Ok(list) = self.world.annex_country(target, by) {
                    annexed = list.len() as u16;
                    for &p in &list {
                        self.integration[p as usize] = economy::ANNEX_INTEGRATION_START;
                    }
                    let ae = &mut self.diplomacy.aggressiveness[by as usize];
                    let gain = annexed.saturating_mul(diplomacy::ANNEX_AE_PER_PROVINCE);
                    *ae = ae.saturating_add(gain).min(200);
                }
                // Liberate any reverse occupation of `by` held by `target`.
                let np = self.world.map().provinces.len();
                for i in 0..np {
                    let p = i as u16;
                    if self.world.owners()[i] == by && self.world.occupiers()[i] == target {
                        let stranded = self.troops[i];
                        self.troops[i] = 0;
                        let _ = self.world.liberate(p, by);
                        army::return_or_refund(
                            &self.world,
                            &self.geo,
                            &mut self.troops,
                            &mut self.econ[target as usize].manpower,
                            target,
                            p,
                            stranded,
                        );
                    }
                }
            }
        }

        let key = diplomacy::pair_key(by, target);
        self.diplomacy.wars.remove(&key);
        self.diplomacy.truces.insert(key, self.day.saturating_add(TRUCE_DAYS));
        self.diplomacy.last_war_end_day[by as usize] = Some(self.day);
        self.diplomacy.last_war_end_day[target as usize] = Some(self.day);

        // Cancel in-flight attacks and active battles between the two now-peaceful countries.
        let mut kept_moves = Vec::with_capacity(self.moves.len());
        for m in std::mem::take(&mut self.moves) {
            let involves_pair = (m.country == by && self.world.controller(m.to) == Some(target))
                || (m.country == target && self.world.controller(m.to) == Some(by));
            if involves_pair {
                army::return_or_refund(
                    &self.world,
                    &self.geo,
                    &mut self.troops,
                    &mut self.econ[m.country as usize].manpower,
                    m.country,
                    m.from,
                    m.troops,
                );
            } else {
                kept_moves.push(m);
            }
        }
        self.moves = kept_moves;

        let mut kept_battles = Vec::with_capacity(self.battles.len());
        for b in std::mem::take(&mut self.battles) {
            if (b.attacker == by && b.defender == target) || (b.attacker == target && b.defender == by) {
                army::return_or_refund(
                    &self.world,
                    &self.geo,
                    &mut self.troops,
                    &mut self.econ[b.attacker as usize].manpower,
                    b.attacker,
                    b.province,
                    b.attackers,
                );
            } else {
                kept_battles.push(b);
            }
        }
        self.battles = kept_battles;

        events.push(SimEvent::PeaceSigned { by, target, kind, annexed });
        self.refresh_rates();
        self.recompute_outcome();
    }

    fn check_capitulations(&mut self, candidates: &[u16], events: &mut Vec<SimEvent>) {
        let mut unique: Vec<u16> = candidates.to_vec();
        unique.sort_unstable();
        unique.dedup();
        for c in unique {
            if !self.diplomacy.country_all_occupied(&self.world, c) {
                continue;
            }
            let np = self.world.map().provinces.len();
            let mut annexed_any = false;
            for i in 0..np {
                if self.world.owners()[i] == c {
                    let occ = self.world.occupiers()[i];
                    if occ != NO_COUNTRY && self.world.annex(i as u16, occ).is_ok() {
                        self.integration[i] = economy::ANNEX_INTEGRATION_START;
                        let ae = &mut self.diplomacy.aggressiveness[occ as usize];
                        *ae = ae.saturating_add(diplomacy::ANNEX_AE_PER_PROVINCE).min(200);
                        annexed_any = true;
                    }
                }
            }
            if annexed_any {
                // Liberate any foreign provinces still occupied by the capitulated country so no
                // ghost occupations remain after it ceases to exist.
                for i in 0..np {
                    if self.world.occupiers()[i] == c {
                        let owner = self.world.owners()[i];
                        self.troops[i] = 0;
                        let _ = self.world.liberate(i as u16, owner);
                    }
                }
                self.diplomacy.purge_dead_country(c, self.day);
                self.moves.retain(|m| m.country != c);
                self.battles.retain(|b| b.attacker != c && b.defender != c);
                self.pending_peace.retain(|&(pc, _, _)| pc != c);
                self.econ[c as usize] = CountryEconomy::default();
                events.push(SimEvent::CountryCapitulated { country: c });
            }
        }
        self.refresh_rates();
        self.recompute_outcome();
    }

    fn recompute_outcome(&mut self) -> Option<GameOutcome> {
        let player = self.player();
        let prev = self.outcome;
        let next = if self.world.owners().iter().all(|&o| o != player) {
            GameOutcome::Defeat
        } else if !self.victory_dismissed && self.country_value_share_pct(player) >= VICTORY_SHARE_PCT {
            GameOutcome::Victory
        } else {
            GameOutcome::Playing
        };
        self.outcome = next;
        (next != prev).then_some(next)
    }

    /// Advances the simulation by exactly one deterministic day tick.
    pub fn step_day(&mut self) -> Vec<SimEvent> {
        let prev_date = self.date();
        self.day = self.day.saturating_add(1);
        let mut events = Vec::new();
        let nc = self.world.map().countries.len();

        // 1. Economy tick (income, upkeep, integration, bankruptcy attrition).
        let player = self.world.player();
        let moving = army::moving_troops_per_country(&self.moves, nc);
        let rates = economy::tick_economy(
            self.day,
            &self.world,
            &self.geo,
            &mut self.integration,
            &mut self.troops,
            &mut self.econ,
            &moving,
            player,
            self.difficulty,
        );
        self.rates = rates;

        // 2. Advance movement orders.
        let mut cap_check = Vec::new();
        let mut next_moves = Vec::with_capacity(self.moves.len());
        let pending_moves = std::mem::take(&mut self.moves);
        for mut m in pending_moves {
            if m.days_left > 1 {
                m.days_left -= 1;
                next_moves.push(m);
                continue;
            }
            let Some(dest_ctrl) = self.world.controller(m.to) else {
                continue;
            };
            if dest_ctrl == m.country {
                self.troops[m.to as usize] = self.troops[m.to as usize].saturating_add(m.troops);
            } else if self.diplomacy.is_at_war(m.country, dest_ctrl) {
                if self.troops[m.to as usize] == 0 {
                    let owner_before = self.world.owner(m.to).unwrap_or(dest_ctrl);
                    if let Some(bo) = combat::capture_province(
                        &mut self.world,
                        &mut self.troops,
                        &mut self.diplomacy,
                        m.to,
                        m.country,
                        dest_ctrl,
                        m.troops,
                    ) {
                        match bo {
                            BattleOutcome::Occupied { province, attacker, defender, .. } => {
                                events.push(SimEvent::ProvinceOccupied { province, attacker, owner: owner_before });
                                cap_check.push(owner_before);
                                cap_check.push(defender);
                            }
                            BattleOutcome::Liberated { province, attacker, previous_occupier } => {
                                events.push(SimEvent::ProvinceLiberated { province, liberator: attacker, previous_occupier });
                            }
                            BattleOutcome::Repelled { .. } => {}
                        }
                    }
                } else {
                    combat::join_or_start_battle(&mut self.battles, m.to, m.country, dest_ctrl, m.troops, m.is_sea);
                }
            } else {
                army::return_or_refund(
                    &self.world,
                    &self.geo,
                    &mut self.troops,
                    &mut self.econ[m.country as usize].manpower,
                    m.country,
                    m.from,
                    m.troops,
                );
            }
        }
        self.moves = next_moves;

        // 3. Resolve active battles in deterministic order.
        let player = self.world.player();
        let outcomes = combat::resolve_battles(
            &mut self.world,
            &mut self.troops,
            &mut self.diplomacy,
            &mut self.battles,
            &mut self.rng,
            player,
            self.difficulty,
        );
        for bo in outcomes {
            match bo {
                BattleOutcome::Occupied { province, attacker, defender, .. } => {
                    let owner = self.world.owner(province).unwrap_or(defender);
                    events.push(SimEvent::ProvinceOccupied { province, attacker, owner });
                    cap_check.push(owner);
                }
                BattleOutcome::Liberated { province, attacker, previous_occupier } => {
                    events.push(SimEvent::ProvinceLiberated { province, liberator: attacker, previous_occupier });
                }
                BattleOutcome::Repelled { .. } => {}
            }
        }

        // 4. Capitulation checks.
        if !cap_check.is_empty() {
            self.check_capitulations(&cap_check, &mut events);
            self.refresh_rates();
        }

        // 5. Periodic diplomacy & coalition tick.
        for (a, b) in self.diplomacy.tick(self.day, &self.world) {
            events.push(SimEvent::CoalitionFormed { a, b });
        }

        // 6. Staggered AI decisions executed through standard `apply_command`.
        let armies = self.army_totals();
        let rates_snap = self.rates.clone();
        let ai_cmds = ai::plan_ai_commands(self, &armies, &rates_snap, self.observer);
        for cmd in ai_cmds {
            if let Ok(mut evs) = self.apply_command(cmd) {
                events.append(&mut evs);
            }
        }

        // 7. Outcome check & monthly autosave signal.
        if let Some(next) = self.recompute_outcome() {
            events.push(SimEvent::OutcomeChanged(next));
        }
        let day = self.day;
        self.pending_peace.retain(|&(c, _, exp)| day < exp && self.diplomacy.is_at_war(c, self.world.player()));
        let cur_date = self.date();
        if cur_date.month != prev_date.month {
            events.push(SimEvent::MonthChanged { year: cur_date.year, month: cur_date.month });
        }
        events
    }

    /// Deterministic 64-bit hash of the full simulation state for equality/determinism checks.
    pub fn state_hash(&self) -> u64 {
        let mut h = rng::Hasher::new();
        h.write_u32(self.day);
        h.write_u64(self.rng.state());
        h.write_u64(self.next_move_id);
        h.write_bool(self.victory_dismissed);
        for &o in self.world.owners() {
            h.write_u16(o);
        }
        for &occ in self.world.occupiers() {
            h.write_u16(occ);
        }
        for &t in &self.troops {
            h.write_u32(t);
        }
        for &ig in &self.integration {
            h.write_u8(ig);
        }
        for ce in &self.econ {
            h.write_u64(ce.money);
            h.write_u64(ce.manpower);
            h.write_u16(ce.deficit_days);
        }
        for &ae in &self.diplomacy.aggressiveness {
            h.write_u16(ae);
        }
        for m in &self.moves {
            h.write_u64(m.id);
            h.write_u16(m.country);
            h.write_u16(m.from);
            h.write_u16(m.to);
            h.write_u32(m.troops);
            h.write_u16(m.days_left);
            h.write_bool(m.is_sea);
        }
        for b in &self.battles {
            h.write_u16(b.province);
            h.write_u16(b.attacker);
            h.write_u16(b.defender);
            h.write_u32(b.attackers);
            h.write_bool(b.is_sea_landing);
            h.write_u16(b.days);
        }
        for (&(a, b), w) in &self.diplomacy.wars {
            h.write_u16(a);
            h.write_u16(b);
            h.write_u32(w.start_day);
            h.write_u64(w.casualties_lo);
            h.write_u64(w.casualties_hi);
        }
        for (&(a, b), &until) in &self.diplomacy.truces {
            h.write_u16(a);
            h.write_u16(b);
            h.write_u32(until);
        }
        for &(a, b) in &self.diplomacy.alliances {
            h.write_u16(a);
            h.write_u16(b);
        }
        for (a, b, v) in self.diplomacy.nonzero_relations() {
            h.write_u16(a);
            h.write_u16(b);
            h.write_i16(v);
        }
        for &(c, k, exp) in &self.pending_peace {
            h.write_u16(c);
            h.write_u8(u8::from(matches!(k, PeaceKind::AnnexOccupied)));
            h.write_u32(exp);
        }
        h.finish()
    }
}
