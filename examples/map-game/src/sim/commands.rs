//! Command validation, war/peace execution, capitulation, outcome updates, and bulk orders
//! (recruit along a country's border, attack along a war front).

use crate::view::NO_COUNTRY;

use super::army::{self, ArmyMove};
use super::auto_defense::AUTO_DEFENSE_HOLD_DAYS;
use super::diplomacy::{self, PeaceKind, TRUCE_DAYS, WarState};
use super::economy::{self, CountryEconomy, RECRUIT_MANPOWER_COST, RECRUIT_MONEY_COST};
use super::types::{GameOutcome, SimCommand, SimError, SimEvent};
use super::{SimState, VICTORY_SHARE_PCT};

/// Strength ratio (`my * 100 / enemy`) required by [`SimState::attack_along_front`].
pub const FRONT_ATTACK_RATIO_PCT: u64 = 140;

impl SimState {
    /// Executes one validated command (identical rules for player and AI).
    /// Commands submitted for the human player mark the affected provinces as player-held so
    /// automatic defence will not immediately rearrange them.
    pub fn apply_command(&mut self, cmd: SimCommand) -> Result<Vec<SimEvent>, SimError> {
        let player = self.world.player();
        let from_player = !self.observer
            && match cmd {
                SimCommand::Recruit { country, .. } | SimCommand::Move { country, .. } => country == player,
                SimCommand::DeclareWar { .. } | SimCommand::OfferPeace { .. } => false,
            };
        self.apply_command_inner(cmd, from_player)
    }

    /// Internal command entry point that lets automatic defence skip setting player holds.
    pub(super) fn apply_command_inner(&mut self, cmd: SimCommand, mark_player_hold: bool) -> Result<Vec<SimEvent>, SimError> {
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
                if mark_player_hold {
                    self.mark_player_hold(province, self.day.saturating_add(AUTO_DEFENSE_HOLD_DAYS));
                }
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
                if mark_player_hold {
                    self.mark_player_hold(from, self.day.saturating_add(AUTO_DEFENSE_HOLD_DAYS));
                    self.mark_player_hold(to, self.day.saturating_add(u32::from(days)).saturating_add(AUTO_DEFENSE_HOLD_DAYS));
                }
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

    /// Returns own unoccupied provinces of `country` that border `enemy` by land (or by sea when
    /// no land border exists), sorted deterministically weakest garrison first.
    pub fn border_recruit_provinces(&self, country: u16, enemy: u16) -> Vec<u16> {
        let mut land = Vec::new();
        let mut sea = Vec::new();
        let np = self.world.map().provinces.len();
        for i in 0..np {
            let p = i as u16;
            if self.world.owner(p) != Some(country) || self.world.occupier(p).is_some() {
                continue;
            }
            if self.geo.land_edges[i].iter().any(|&(nb, _)| self.world.controller(nb) == Some(enemy)) {
                land.push(p);
            } else if land.is_empty() && self.geo.sea_edges[i].iter().any(|&(nb, _)| self.world.controller(nb) == Some(enemy)) {
                sea.push(p);
            }
        }
        let mut out = if !land.is_empty() { land } else { sea };
        out.sort_unstable_by_key(|&p| (self.troops(p), p));
        out
    }

    /// Spreads all affordable recruits for `country` evenly over its provinces bordering `enemy`.
    /// Returns `(troops_recruited, provinces_used)`.
    pub fn recruit_along_border(&mut self, country: u16, enemy: u16) -> Result<(u32, usize), SimError> {
        let targets = self.border_recruit_provinces(country, enemy);
        if targets.is_empty() {
            return Err(SimError::NotAdjacent);
        }
        let total = self.max_affordable_recruit(country);
        if total == 0 {
            let ce = self.econ.get(country as usize).ok_or(SimError::InvalidCountry(country))?;
            return if ce.money < RECRUIT_MONEY_COST { Err(SimError::InsufficientFunds) } else { Err(SimError::InsufficientManpower) };
        }
        let n = targets.len();
        let base = total / n as u32;
        let rem = (total % n as u32) as usize;
        let mut recruited = 0u32;
        let mut used = 0usize;
        for (idx, p) in targets.into_iter().enumerate() {
            let amt = base + u32::from(idx < rem);
            if amt == 0 {
                continue;
            }
            self.apply_command(SimCommand::Recruit { country, province: p, amount: amt })?;
            recruited = recruited.saturating_add(amt);
            used += 1;
        }
        self.refresh_rates();
        Ok((recruited, used))
    }

    /// Plans favourable land front attacks from `country`-controlled provinces against `enemy`.
    fn front_attack_orders(&self, country: u16, enemy: u16) -> Vec<(u16, u16, u32)> {
        if !self.diplomacy.is_at_war(country, enemy) {
            return Vec::new();
        }
        let mut orders = Vec::new();
        let np = self.world.map().provinces.len();
        for i in 0..np {
            let p = i as u16;
            if self.world.controller(p) != Some(country) {
                continue;
            }
            let avail = self.troops(p);
            if avail == 0 {
                continue;
            }
            let mut best: Option<(u16, u32)> = None;
            for &(nb, _) in &self.geo.land_edges[i] {
                if self.world.controller(nb) == Some(enemy) {
                    let et = self.troops(nb);
                    if best.is_none_or(|(_, bt)| et < bt || (et == bt && nb < best.unwrap().0)) {
                        best = Some((nb, et));
                    }
                }
            }
            let Some((target, enemy_troops)) = best else { continue };
            let can_attack = if enemy_troops == 0 {
                avail >= 1
            } else {
                let threshold = (u64::from(enemy_troops) * FRONT_ATTACK_RATIO_PCT).div_ceil(100);
                u64::from(avail) >= threshold.max(2)
            };
            if can_attack {
                let send = if avail >= 4 && enemy_troops == 0 { avail / 2 } else { avail };
                orders.push((p, target, send));
            }
        }
        orders
    }

    /// Number of stacks controlled by `country` ready to attack `enemy` along the land front.
    pub fn count_front_attacks(&self, country: u16, enemy: u16) -> usize {
        self.front_attack_orders(country, enemy).len()
    }

    /// Orders every controlled border stack of `country` that is clearly stronger than the enemy
    /// province in front of it to attack. Returns `(troops_sent, attacks_launched)`.
    pub fn attack_along_front(&mut self, country: u16, enemy: u16) -> Result<(u32, usize), SimError> {
        if !self.diplomacy.is_at_war(country, enemy) {
            return Err(SimError::NotAtWar);
        }
        let orders = self.front_attack_orders(country, enemy);
        let mut sent_troops = 0u32;
        let mut launched = 0usize;
        for (from, to, amount) in orders {
            if self.apply_command(SimCommand::Move { country, from, to, amount }).is_ok() {
                sent_troops = sent_troops.saturating_add(amount);
                launched += 1;
            }
        }
        Ok((sent_troops, launched))
    }

    pub(super) fn start_war(&mut self, attacker: u16, defender: u16, via_alliance: bool, events: &mut Vec<SimEvent>) {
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

    pub(super) fn execute_peace(&mut self, by: u16, target: u16, kind: PeaceKind, events: &mut Vec<SimEvent>) {
        let mut annexed = 0u16;
        match kind {
            PeaceKind::WhitePeace => {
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

    pub(super) fn check_capitulations(&mut self, candidates: &[u16], events: &mut Vec<SimEvent>) {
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

    pub(super) fn recompute_outcome(&mut self) -> Option<GameOutcome> {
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
}
