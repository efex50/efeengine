//! Diplomacy state: symmetric relations, aggressiveness (AE), wars, truces, defensive coalition
//! alliances, war score, and transparent AI peace-acceptance rules.

use std::collections::{BTreeMap, BTreeSet};

use crate::view::NO_COUNTRY;
use crate::world::WorldState;

use super::geo::MapGeo;

/// Truce duration after any peace treaty (days).
pub const TRUCE_DAYS: u32 = 360;
/// Minimum aggressiveness before neighbouring countries begin forming defensive coalitions.
pub const COALITION_AE_THRESHOLD: u16 = 45;
/// Aggressiveness below which old coalition pacts can relax and dissolve.
pub const COALITION_RELAX_THRESHOLD: u16 = 22;
/// Relation threshold at or below which two neighbours of an aggressor may ally defensively.
pub const COALITION_RELATION_THRESHOLD: i16 = -35;
/// Aggressiveness added per annexed province.
pub const ANNEX_AE_PER_PROVINCE: u16 = 5;
/// Aggressiveness added on declaring war.
pub const DECLARE_WAR_AE: u16 = 4;
/// Days between -1 aggressiveness decay steps.
pub const AE_DECAY_DAYS: u32 = 28;
/// Days between periodic relation drift and coalition checks.
pub const DIPLOMACY_MONTH_DAYS: u32 = 30;
/// Maximum defensive allies a single country joins into.
pub const MAX_ALLIES_PER_COUNTRY: usize = 2;

/// Active war record stored under the canonical key `(min(a, b), max(a, b))`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarState {
    pub attacker: u16,
    pub defender: u16,
    pub start_day: u32,
    /// Total casualties suffered by `key.0` (the lower country index).
    pub casualties_lo: u64,
    /// Total casualties suffered by `key.1` (the higher country index).
    pub casualties_hi: u64,
    pub battles_won_lo: u32,
    pub battles_won_hi: u32,
}

/// Kind of peace treaty offered between two warring countries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeaceKind {
    /// End war and return every occupied province between the two sides to its owner.
    WhitePeace,
    /// Offeror annexes every province it occupies of the target; target's occupations of the
    /// offeror are liberated.
    AnnexOccupied,
}

/// Pairwise and per-country diplomatic state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diplomacy {
    country_count: usize,
    /// Symmetric flattened `country_count * country_count` matrix in `-100..=100`.
    relations: Vec<i16>,
    /// Aggressive expansion score per country (`0..=200`).
    pub aggressiveness: Vec<u16>,
    /// Day on which each country last ended a war (`None` if never).
    pub last_war_end_day: Vec<Option<u32>>,
    /// Active wars keyed by `(lo, hi)` with `lo < hi`.
    pub wars: BTreeMap<(u16, u16), WarState>,
    /// Truces keyed by `(lo, hi)` mapping to the exclusive `until_day`.
    pub truces: BTreeMap<(u16, u16), u32>,
    /// Defensive pacts / coalition alliances keyed by `(lo, hi)`.
    pub alliances: BTreeSet<(u16, u16)>,
}

/// Canonical ordered country pair.
#[inline]
pub fn pair_key(a: u16, b: u16) -> (u16, u16) {
    if a < b { (a, b) } else { (b, a) }
}

impl Diplomacy {
    /// Initializes neutral relations with no wars, truces, or alliances.
    pub fn new(country_count: usize) -> Self {
        Self {
            country_count,
            relations: vec![0; country_count.saturating_mul(country_count)],
            aggressiveness: vec![0; country_count],
            last_war_end_day: vec![None; country_count],
            wars: BTreeMap::new(),
            truces: BTreeMap::new(),
            alliances: BTreeSet::new(),
        }
    }

    pub fn country_count(&self) -> usize {
        self.country_count
    }

    /// Relation between `a` and `b` in `-100..=100`.
    pub fn relation(&self, a: u16, b: u16) -> i16 {
        if a == b || a as usize >= self.country_count || b as usize >= self.country_count {
            return 0;
        }
        self.relations[a as usize * self.country_count + b as usize]
    }

    /// Sets symmetric relation between `a` and `b`, clamped to `-100..=100`.
    pub fn set_relation(&mut self, a: u16, b: u16, value: i16) {
        if a == b || a as usize >= self.country_count || b as usize >= self.country_count {
            return;
        }
        let v = value.clamp(-100, 100);
        self.relations[a as usize * self.country_count + b as usize] = v;
        self.relations[b as usize * self.country_count + a as usize] = v;
    }

    /// Adds `delta` to symmetric relation between `a` and `b`.
    pub fn adjust_relation(&mut self, a: u16, b: u16, delta: i16) {
        let cur = self.relation(a, b);
        self.set_relation(a, b, cur.saturating_add(delta));
    }

    /// Returns all non-zero upper-triangular relation entries `(lo, hi, value)` for saving.
    pub fn nonzero_relations(&self) -> Vec<(u16, u16, i16)> {
        let mut out = Vec::new();
        for a in 0..self.country_count {
            let row = a * self.country_count;
            for b in (a + 1)..self.country_count {
                let v = self.relations[row + b];
                if v != 0 {
                    out.push((a as u16, b as u16, v));
                }
            }
        }
        out
    }

    pub fn is_at_war(&self, a: u16, b: u16) -> bool {
        if a == b {
            return false;
        }
        self.wars.contains_key(&pair_key(a, b))
    }

    pub fn is_allied(&self, a: u16, b: u16) -> bool {
        if a == b {
            return false;
        }
        self.alliances.contains(&pair_key(a, b))
    }

    /// Returns the exclusive day a truce between `a` and `b` ends if still active on `day`.
    pub fn truce_until(&self, a: u16, b: u16, day: u32) -> Option<u32> {
        if a == b {
            return None;
        }
        let until = *self.truces.get(&pair_key(a, b))?;
        (day < until).then_some(until)
    }

    pub fn war(&self, a: u16, b: u16) -> Option<&WarState> {
        self.wars.get(&pair_key(a, b))
    }

    pub fn war_mut(&mut self, a: u16, b: u16) -> Option<&mut WarState> {
        self.wars.get_mut(&pair_key(a, b))
    }

    /// Sorted list of countries currently at war with `country`.
    pub fn enemies_of(&self, country: u16) -> Vec<u16> {
        let mut out = Vec::new();
        for &(a, b) in self.wars.keys() {
            if a == country {
                out.push(b);
            } else if b == country {
                out.push(a);
            }
        }
        out
    }

    /// Sorted list of defensive allies of `country`.
    pub fn allies_of(&self, country: u16) -> Vec<u16> {
        let mut out = Vec::new();
        for &(a, b) in &self.alliances {
            if a == country {
                out.push(b);
            } else if b == country {
                out.push(a);
            }
        }
        out
    }

    pub fn ally_count(&self, country: u16) -> usize {
        self.alliances.iter().filter(|&&(a, b)| a == country || b == country).count()
    }

    pub fn is_at_any_war(&self, country: u16) -> bool {
        self.wars.keys().any(|&(a, b)| a == country || b == country)
    }

    /// Adds casualties suffered by `loser` in war against `other`.
    pub fn record_casualties(&mut self, loser: u16, other: u16, amount: u64) {
        let key = pair_key(loser, other);
        if let Some(war) = self.wars.get_mut(&key) {
            if loser == key.0 {
                war.casualties_lo = war.casualties_lo.saturating_add(amount);
            } else {
                war.casualties_hi = war.casualties_hi.saturating_add(amount);
            }
        }
    }

    /// Records a battle victory for `winner` against `loser`.
    pub fn record_battle_win(&mut self, winner: u16, loser: u16) {
        let key = pair_key(winner, loser);
        if let Some(war) = self.wars.get_mut(&key) {
            if winner == key.0 {
                war.battles_won_lo = war.battles_won_lo.saturating_add(1);
            } else {
                war.battles_won_hi = war.battles_won_hi.saturating_add(1);
            }
        }
    }

    /// Removes all wars, truces, and alliances referencing a capitulated country.
    pub fn purge_dead_country(&mut self, country: u16, day: u32) {
        self.wars.retain(|&(a, b), _| {
            let keep = a != country && b != country;
            if !keep {
                let other = if a == country { b } else { a };
                if (other as usize) < self.last_war_end_day.len() {
                    self.last_war_end_day[other as usize] = Some(day);
                }
            }
            keep
        });
        self.truces.retain(|&(a, b), _| a != country && b != country);
        self.alliances.retain(|&(a, b)| a != country && b != country);
        if (country as usize) < self.aggressiveness.len() {
            self.aggressiveness[country as usize] = 0;
        }
    }

    /// War score in `-100..=100` from `a`'s perspective against `b`.
    /// Up to ±80 comes from occupied province value; up to ±20 from casualties and battles won.
    pub fn war_score(&self, a: u16, b: u16, world: &WorldState, geo: &MapGeo) -> i32 {
        let Some(war) = self.war(a, b) else {
            return 0;
        };
        let mut total_a = 0u64;
        let mut total_b = 0u64;
        let mut occ_by_a_of_b = 0u64;
        let mut occ_by_b_of_a = 0u64;
        let owners = world.owners();
        let occupiers = world.occupiers();

        for i in 0..owners.len() {
            let own = owners[i];
            let occ = occupiers[i];
            let val = u64::from(geo.value[i]);
            if own == a {
                total_a += val;
                if occ == b {
                    occ_by_b_of_a += val;
                }
            } else if own == b {
                total_b += val;
                if occ == a {
                    occ_by_a_of_b += val;
                }
            }
        }

        let gain_a = (occ_by_a_of_b * 80).checked_div(total_b).unwrap_or(0) as i32;
        let loss_a = (occ_by_b_of_a * 80).checked_div(total_a).unwrap_or(0) as i32;

        let key = pair_key(a, b);
        let (cas_a, cas_b, won_a, won_b) = if a == key.0 {
            (war.casualties_lo, war.casualties_hi, war.battles_won_lo, war.battles_won_hi)
        } else {
            (war.casualties_hi, war.casualties_lo, war.battles_won_hi, war.battles_won_lo)
        };
        let total_cas = cas_a.saturating_add(cas_b);
        let cas_score = if total_cas >= 4 { (((cas_b as i64 - cas_a as i64) * 12) / total_cas as i64) as i32 } else { 0 };
        let battle_score = ((won_a as i32 - won_b as i32) * 3).clamp(-8, 8);

        (gain_a - loss_a + cas_score + battle_score).clamp(-100, 100)
    }

    /// Transparent peace acceptance rule used by AI countries (and shown in the UI).
    #[allow(clippy::too_many_arguments)]
    pub fn ai_accepts_peace(
        &self,
        offeror: u16,
        target: u16,
        kind: PeaceKind,
        day: u32,
        world: &WorldState,
        geo: &MapGeo,
        offeror_army: u32,
        target_army: u32,
    ) -> bool {
        let Some(war) = self.war(offeror, target) else {
            return false;
        };
        let score = self.war_score(offeror, target, world, geo);
        let war_days = day.saturating_sub(war.start_day);

        match kind {
            PeaceKind::WhitePeace => {
                // Target accepts white peace unless it is clearly winning and the war is still young.
                if score >= -15 {
                    return true;
                }
                if war_days >= 360 && score >= -30 {
                    return true;
                }
                target_army.saturating_mul(2) < offeror_army
            }
            PeaceKind::AnnexOccupied => {
                if world.occupied_of_by(target, offeror) == 0 {
                    return false;
                }
                if score >= 40 {
                    return true;
                }
                if score >= 25 && (u64::from(target_army) * 10 <= u64::from(offeror_army) * 8 || war_days >= 180) {
                    return true;
                }
                war_days >= 540 && score >= 15
            }
        }
    }

    /// Periodic decay of aggressiveness, expired truce cleanup, relation drift, and coalition updates.
    pub fn tick(&mut self, day: u32, world: &WorldState) -> Vec<(u16, u16)> {
        if day > 0 && day.is_multiple_of(AE_DECAY_DAYS) {
            for ae in &mut self.aggressiveness {
                *ae = ae.saturating_sub(1);
            }
        }
        if day == 0 || !day.is_multiple_of(DIPLOMACY_MONTH_DAYS) {
            return Vec::new();
        }

        // Remove expired truces.
        self.truces.retain(|_, &mut until| day < until);

        // Drift relations slowly back toward zero.
        let nc = self.country_count;
        for a in 0..nc {
            let row = a * nc;
            for b in (a + 1)..nc {
                let r = self.relations[row + b];
                if r > 0 {
                    let next = r - 1;
                    self.relations[row + b] = next;
                    self.relations[b * nc + a] = next;
                } else if r < 0 && !self.is_at_war(a as u16, b as u16) {
                    let next = r + 1;
                    self.relations[row + b] = next;
                    self.relations[b * nc + a] = next;
                }
            }
        }

        // Build adjacency list of living countries once for coalition evaluation.
        let mut neighbors: Vec<Vec<u16>> = vec![Vec::new(); nc];
        let owners = world.owners();
        let mut alive = vec![false; nc];
        for (i, &o) in owners.iter().enumerate() {
            if (o as usize) >= nc {
                continue;
            }
            alive[o as usize] = true;
            for &nb in &world.map().provinces[i].neighbours {
                let no = owners[nb as usize];
                if no != o && (no as usize) < nc {
                    neighbors[o as usize].push(no);
                }
            }
        }
        for list in &mut neighbors {
            list.sort_unstable();
            list.dedup();
        }

        // Neighbours of very aggressive countries grow hostile and form defensive pacts.
        let mut formed = Vec::new();
        let mut threat_max = 0u16;
        for c in 0..nc {
            if !alive[c] {
                continue;
            }
            let ae = self.aggressiveness[c];
            threat_max = threat_max.max(ae);
            if ae < COALITION_AE_THRESHOLD {
                continue;
            }
            let c_u16 = c as u16;
            let penalty = if ae >= 60 { -6 } else { -3 };
            for &nb in &neighbors[c] {
                self.adjust_relation(c_u16, nb, penalty);
            }
            let nbs = &neighbors[c];
            for i in 0..nbs.len() {
                let a = nbs[i];
                if !alive[a as usize] || self.relation(a, c_u16) > COALITION_RELATION_THRESHOLD {
                    continue;
                }
                if self.ally_count(a) >= MAX_ALLIES_PER_COUNTRY {
                    continue;
                }
                for &b in &nbs[(i + 1)..] {
                    if !alive[b as usize] || self.relation(b, c_u16) > COALITION_RELATION_THRESHOLD {
                        continue;
                    }
                    if self.ally_count(b) >= MAX_ALLIES_PER_COUNTRY || self.is_at_war(a, b) || self.is_allied(a, b) {
                        continue;
                    }
                    self.alliances.insert(pair_key(a, b));
                    formed.push(pair_key(a, b));
                    break;
                }
            }
        }

        // Relax defensive alliances once no major threat remains near the members.
        if threat_max < COALITION_RELAX_THRESHOLD {
            self.alliances.clear();
        } else {
            let mut to_remove = Vec::new();
            for &(a, b) in &self.alliances {
                let shared_threat = neighbors[a as usize].iter().any(|&x| {
                    self.aggressiveness[x as usize] >= COALITION_RELAX_THRESHOLD && self.relation(a, x) <= COALITION_RELATION_THRESHOLD
                }) || neighbors[b as usize].iter().any(|&x| {
                    self.aggressiveness[x as usize] >= COALITION_RELAX_THRESHOLD && self.relation(b, x) <= COALITION_RELATION_THRESHOLD
                });
                if !alive[a as usize] || !alive[b as usize] || self.is_at_war(a, b) || !shared_threat {
                    to_remove.push((a, b));
                }
            }
            for k in to_remove {
                self.alliances.remove(&k);
            }
        }

        formed
    }

    /// Returns whether `country` has any enemy currently occupying a province it owns.
    pub fn country_all_occupied(&self, world: &WorldState, country: u16) -> bool {
        let mut owned = 0usize;
        for (&o, &occ) in world.owners().iter().zip(world.occupiers().iter()) {
            if o == country {
                owned += 1;
                if occ == NO_COUNTRY {
                    return false;
                }
            }
        }
        owned > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::demo;
    use std::sync::Arc;

    #[test]
    fn relations_truces_and_war_score_work_symmetrically() {
        let map = Arc::new(demo());
        let mut w = WorldState::new(map.clone());
        let geo = MapGeo::from_map(&map);
        let aa = map.country_index("AA").unwrap();
        let bb = map.country_index("BB").unwrap();

        let mut d = Diplomacy::new(map.countries.len());
        d.adjust_relation(aa, bb, -40);
        assert_eq!(d.relation(aa, bb), -40);
        assert_eq!(d.relation(bb, aa), -40);

        d.wars.insert(
            pair_key(aa, bb),
            WarState { attacker: aa, defender: bb, start_day: 0, casualties_lo: 0, casualties_hi: 0, battles_won_lo: 0, battles_won_hi: 0 },
        );
        for id in ["BB-01", "BB-02", "BB-03", "BB-04"] {
            w.occupy(map.province_index(id).unwrap(), aa).unwrap();
        }
        let sc = d.war_score(aa, bb, &w, &geo);
        assert_eq!(sc, 40);
        assert_eq!(d.war_score(bb, aa, &w, &geo), -40);
        assert!(d.ai_accepts_peace(aa, bb, PeaceKind::AnnexOccupied, 10, &w, &geo, 20, 20));
        assert!(d.ai_accepts_peace(aa, bb, PeaceKind::WhitePeace, 10, &w, &geo, 20, 20));
    }
}
