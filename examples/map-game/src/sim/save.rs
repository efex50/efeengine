//! Full simulation save format (version 2), keyed strictly by stable string ids.
//!
//! Refuses old save versions (such as v1 world-only saves) and saves targeting another map id.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::view::NO_COUNTRY;

use super::army::ArmyMove;
use super::combat::Battle;
use super::diplomacy::{WarState, pair_key};
use super::economy::CountryEconomy;
use super::{Difficulty, SimState};

/// Current full simulation save version.
pub const SIM_SAVE_VERSION: u32 = 2;

fn default_true() -> bool {
    true
}

fn default_reserve_pct() -> u8 {
    super::auto_defense::DEFAULT_AUTO_DEFENSE_RESERVE_PCT
}

/// Serialized per-country state keyed by country code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CountrySave {
    pub money: u64,
    pub manpower: u64,
    pub deficit_days: u16,
    pub aggressiveness: u16,
    pub last_war_end_day: Option<u32>,
}

/// Serialized in-flight army movement using province and country string ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveSave {
    pub id: u64,
    pub country: String,
    pub from: String,
    pub to: String,
    pub troops: u32,
    pub days_left: u16,
    pub total_days: u16,
    pub is_sea: bool,
}

/// Serialized active battle using province and country string ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BattleSave {
    pub province: String,
    pub attacker: String,
    pub defender: String,
    pub attackers: u32,
    pub is_sea_landing: bool,
    pub days: u16,
}

/// Serialized active war using country codes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarSave {
    pub a: String,
    pub b: String,
    pub attacker: String,
    pub defender: String,
    pub start_day: u32,
    pub casualties_lo: u64,
    pub casualties_hi: u64,
    pub battles_won_lo: u32,
    pub battles_won_hi: u32,
}

/// Full campaign save stored via `Saves::set_ron` / `Saves::get_ron`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SimSaveData {
    pub version: u32,
    pub map_id: Option<String>,
    pub seed: u64,
    pub rng_state: u64,
    pub day: u32,
    pub difficulty: Difficulty,
    pub player: Option<String>,
    pub victory_dismissed: bool,
    #[serde(default = "default_true")]
    pub auto_defense: bool,
    #[serde(default = "default_reserve_pct")]
    pub auto_defense_reserve_pct: u8,
    pub next_move_id: u64,
    /// Provinces whose owner differs from the map's initial owner (`province_id -> country_code`).
    pub owners: BTreeMap<String, String>,
    /// Currently occupied provinces (`province_id -> occupier_code`).
    pub occupiers: BTreeMap<String, String>,
    /// Non-zero garrisons (`province_id -> troops`).
    pub troops: BTreeMap<String, u32>,
    /// Provinces whose integration is below 100 (`province_id -> 0..=99`).
    pub integration: BTreeMap<String, u8>,
    /// Provinces protected from auto-defence until the given day (`province_id -> day`).
    #[serde(default)]
    pub player_hold_until: BTreeMap<String, u32>,
    /// Per-country reserves and aggressiveness (`country_code -> CountrySave`).
    pub countries: BTreeMap<String, CountrySave>,
    pub moves: Vec<MoveSave>,
    pub battles: Vec<BattleSave>,
    pub wars: Vec<WarSave>,
    /// Active truces `(country_a, country_b, until_day)`.
    pub truces: Vec<(String, String, u32)>,
    /// Defensive coalition alliances `(country_a, country_b)`.
    pub alliances: Vec<(String, String)>,
    /// Non-zero symmetric relations `(country_a, country_b, value)`.
    pub relations: Vec<(String, String, i16)>,
    /// Pending AI peace offers waiting for the player `(from_code, annex_occupied, expires_day)`.
    pub pending_peace: Vec<(String, bool, u32)>,
}

impl Default for SimSaveData {
    fn default() -> Self {
        Self {
            version: 0,
            map_id: None,
            seed: 0,
            rng_state: 0,
            day: 0,
            difficulty: Difficulty::default(),
            player: None,
            victory_dismissed: false,
            auto_defense: true,
            auto_defense_reserve_pct: default_reserve_pct(),
            next_move_id: 0,
            owners: BTreeMap::new(),
            occupiers: BTreeMap::new(),
            troops: BTreeMap::new(),
            integration: BTreeMap::new(),
            player_hold_until: BTreeMap::new(),
            countries: BTreeMap::new(),
            moves: Vec::new(),
            battles: Vec::new(),
            wars: Vec::new(),
            truces: Vec::new(),
            alliances: Vec::new(),
            relations: Vec::new(),
            pending_peace: Vec::new(),
        }
    }
}

/// Summary returned after successfully applying a [`SimSaveData`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SimLoadReport {
    pub warnings: Vec<String>,
    pub provinces_changed: usize,
}

/// Error returned when a save cannot be loaded into the current simulation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimSaveError {
    /// Save format version does not match [`SIM_SAVE_VERSION`].
    VersionMismatch { found: u32, expected: u32 },
    /// Save belongs to a different map id.
    MapMismatch { saved: String, current: String },
}

impl SimState {
    /// Exports the complete deterministic simulation state using string ids only.
    pub fn to_save(&self) -> SimSaveData {
        let map = self.world.map();
        let code = |c: u16| map.countries[c as usize].code.clone();
        let pid = |p: u16| map.provinces[p as usize].id.clone();

        let mut owners = BTreeMap::new();
        let mut occupiers = BTreeMap::new();
        let mut troops = BTreeMap::new();
        let mut integration = BTreeMap::new();
        let mut player_hold_until = BTreeMap::new();

        for (i, prov) in map.provinces.iter().enumerate() {
            if self.world.owners()[i] != prov.country {
                owners.insert(prov.id.clone(), code(self.world.owners()[i]));
            }
            let occ = self.world.occupiers()[i];
            if occ != NO_COUNTRY {
                occupiers.insert(prov.id.clone(), code(occ));
            }
            if self.troops[i] > 0 {
                troops.insert(prov.id.clone(), self.troops[i]);
            }
            if self.integration[i] < 100 {
                integration.insert(prov.id.clone(), self.integration[i]);
            }
            if self.player_hold_until[i] > self.day {
                player_hold_until.insert(prov.id.clone(), self.player_hold_until[i]);
            }
        }

        let mut countries = BTreeMap::new();
        for (i, c) in map.countries.iter().enumerate() {
            let ce = &self.econ[i];
            countries.insert(
                c.code.clone(),
                CountrySave {
                    money: ce.money,
                    manpower: ce.manpower,
                    deficit_days: ce.deficit_days,
                    aggressiveness: self.diplomacy.aggressiveness[i],
                    last_war_end_day: self.diplomacy.last_war_end_day[i],
                },
            );
        }

        let moves = self
            .moves
            .iter()
            .map(|m| MoveSave {
                id: m.id,
                country: code(m.country),
                from: pid(m.from),
                to: pid(m.to),
                troops: m.troops,
                days_left: m.days_left,
                total_days: m.total_days,
                is_sea: m.is_sea,
            })
            .collect();

        let battles = self
            .battles
            .iter()
            .map(|b| BattleSave {
                province: pid(b.province),
                attacker: code(b.attacker),
                defender: code(b.defender),
                attackers: b.attackers,
                is_sea_landing: b.is_sea_landing,
                days: b.days,
            })
            .collect();

        let wars = self
            .diplomacy
            .wars
            .iter()
            .map(|(&(lo, hi), w)| WarSave {
                a: code(lo),
                b: code(hi),
                attacker: code(w.attacker),
                defender: code(w.defender),
                start_day: w.start_day,
                casualties_lo: w.casualties_lo,
                casualties_hi: w.casualties_hi,
                battles_won_lo: w.battles_won_lo,
                battles_won_hi: w.battles_won_hi,
            })
            .collect();

        let truces = self.diplomacy.truces.iter().map(|(&(a, b), &until)| (code(a), code(b), until)).collect();
        let alliances = self.diplomacy.alliances.iter().map(|&(a, b)| (code(a), code(b))).collect();
        let relations = self.diplomacy.nonzero_relations().into_iter().map(|(a, b, v)| (code(a), code(b), v)).collect();
        let pending_peace =
            self.pending_peace.iter().map(|&(c, k, exp)| (code(c), matches!(k, super::PeaceKind::AnnexOccupied), exp)).collect();

        SimSaveData {
            version: SIM_SAVE_VERSION,
            map_id: Some(self.world.map_id().to_string()),
            seed: self.seed,
            rng_state: self.rng.state(),
            day: self.day,
            difficulty: self.difficulty,
            player: map.countries.get(self.player() as usize).map(|c| c.code.clone()),
            victory_dismissed: self.victory_dismissed,
            auto_defense: self.auto_defense,
            auto_defense_reserve_pct: self.auto_defense_reserve_pct,
            next_move_id: self.next_move_id,
            owners,
            occupiers,
            troops,
            integration,
            player_hold_until,
            countries,
            moves,
            battles,
            wars,
            truces,
            alliances,
            relations,
            pending_peace,
        }
    }

    /// Restores the simulation state from `save`, refusing version or map mismatches cleanly.
    pub fn apply_save(&mut self, save: &SimSaveData) -> Result<SimLoadReport, SimSaveError> {
        if save.version != SIM_SAVE_VERSION {
            return Err(SimSaveError::VersionMismatch { found: save.version, expected: SIM_SAVE_VERSION });
        }
        if let Some(saved) = save.map_id.as_deref()
            && saved != self.world.map_id()
        {
            return Err(SimSaveError::MapMismatch { saved: saved.to_string(), current: self.world.map_id().to_string() });
        }

        let map = self.world.map().clone();
        let mut warnings = Vec::new();
        let world_save = crate::world::SaveData {
            version: crate::world::SAVE_VERSION,
            map_id: Some(self.world.map_id().to_string()),
            player: save.player.clone(),
            owners: save.owners.clone(),
            occupiers: save.occupiers.clone(),
        };
        let world_report = self.world.apply_save(&world_save).map_err(|e| match e {
            crate::world::SaveError::MapMismatch { saved, current } => SimSaveError::MapMismatch { saved, current },
        })?;
        warnings.extend(world_report.warnings);

        self.seed = save.seed;
        self.rng = super::rng::Rng::from_state(save.rng_state);
        self.day = save.day;
        self.difficulty = save.difficulty;
        self.victory_dismissed = save.victory_dismissed;
        self.auto_defense = save.auto_defense;
        self.auto_defense_reserve_pct = save.auto_defense_reserve_pct.min(90);
        self.next_move_id = save.next_move_id.max(1);
        self.personalities = map.countries.iter().map(|c| super::ai::Personality::for_country(self.seed, &c.code)).collect();

        let np = map.provinces.len();
        let nc = map.countries.len();
        self.troops = vec![0; np];
        for (pid, &amt) in &save.troops {
            if let Some(p) = map.province_index(pid) {
                self.troops[p as usize] = amt;
            } else {
                warnings.push(format!("unknown province id '{pid}' in troops"));
            }
        }

        self.integration = vec![100; np];
        for (pid, &val) in &save.integration {
            if let Some(p) = map.province_index(pid) {
                self.integration[p as usize] = val.min(100);
            } else {
                warnings.push(format!("unknown province id '{pid}' in integration"));
            }
        }

        self.player_hold_until = vec![0; np];
        for (pid, &until) in &save.player_hold_until {
            if let Some(p) = map.province_index(pid) {
                self.player_hold_until[p as usize] = until;
            } else {
                warnings.push(format!("unknown province id '{pid}' in player_hold_until"));
            }
        }

        self.econ = vec![CountryEconomy::default(); nc];
        let mut diplo = super::diplomacy::Diplomacy::new(nc);
        for (code, cs) in &save.countries {
            if let Some(c) = map.country_index(code) {
                let ci = c as usize;
                self.econ[ci] = CountryEconomy { money: cs.money, manpower: cs.manpower, deficit_days: cs.deficit_days };
                diplo.aggressiveness[ci] = cs.aggressiveness;
                diplo.last_war_end_day[ci] = cs.last_war_end_day;
            } else {
                warnings.push(format!("unknown country code '{code}' in countries"));
            }
        }

        let mut moves = Vec::with_capacity(save.moves.len());
        for ms in &save.moves {
            let (Some(country), Some(from), Some(to)) =
                (map.country_index(&ms.country), map.province_index(&ms.from), map.province_index(&ms.to))
            else {
                warnings.push(format!("unknown id in move {} -> {} ({})", ms.from, ms.to, ms.country));
                continue;
            };
            if ms.troops > 0 {
                moves.push(ArmyMove {
                    id: ms.id,
                    country,
                    from,
                    to,
                    troops: ms.troops,
                    days_left: ms.days_left,
                    total_days: ms.total_days.max(1),
                    is_sea: ms.is_sea,
                });
            }
        }
        self.moves = moves;

        let mut battles = Vec::with_capacity(save.battles.len());
        for bs in &save.battles {
            let (Some(province), Some(attacker), Some(defender)) =
                (map.province_index(&bs.province), map.country_index(&bs.attacker), map.country_index(&bs.defender))
            else {
                warnings.push(format!("unknown id in battle at {}", bs.province));
                continue;
            };
            if bs.attackers > 0 {
                battles.push(Battle {
                    province,
                    attacker,
                    defender,
                    attackers: bs.attackers,
                    is_sea_landing: bs.is_sea_landing,
                    days: bs.days,
                });
            }
        }
        self.battles = battles;

        for ws in &save.wars {
            let (Some(a), Some(b), Some(attacker), Some(defender)) =
                (map.country_index(&ws.a), map.country_index(&ws.b), map.country_index(&ws.attacker), map.country_index(&ws.defender))
            else {
                warnings.push(format!("unknown country in war {} - {}", ws.a, ws.b));
                continue;
            };
            if a == b {
                continue;
            }
            let key = pair_key(a, b);
            let (cas_lo, cas_hi, won_lo, won_hi) = if (a, b) == key {
                (ws.casualties_lo, ws.casualties_hi, ws.battles_won_lo, ws.battles_won_hi)
            } else {
                (ws.casualties_hi, ws.casualties_lo, ws.battles_won_hi, ws.battles_won_lo)
            };
            diplo.wars.insert(
                key,
                WarState {
                    attacker,
                    defender,
                    start_day: ws.start_day,
                    casualties_lo: cas_lo,
                    casualties_hi: cas_hi,
                    battles_won_lo: won_lo,
                    battles_won_hi: won_hi,
                },
            );
        }

        for (ca, cb, until) in &save.truces {
            if let (Some(a), Some(b)) = (map.country_index(ca), map.country_index(cb))
                && a != b
            {
                diplo.truces.insert(pair_key(a, b), *until);
            } else {
                warnings.push(format!("unknown country in truce {ca} - {cb}"));
            }
        }

        for (ca, cb) in &save.alliances {
            if let (Some(a), Some(b)) = (map.country_index(ca), map.country_index(cb))
                && a != b
            {
                diplo.alliances.insert(pair_key(a, b));
            } else {
                warnings.push(format!("unknown country in alliance {ca} - {cb}"));
            }
        }

        for &(ref ca, ref cb, val) in &save.relations {
            if let (Some(a), Some(b)) = (map.country_index(ca), map.country_index(cb))
                && a != b
            {
                diplo.set_relation(a, b, val);
            } else {
                warnings.push(format!("unknown country in relation {ca} - {cb}"));
            }
        }

        self.pending_peace.clear();
        for &(ref c_code, annex, exp) in &save.pending_peace {
            if let Some(c) = map.country_index(c_code) {
                let kind = if annex { super::PeaceKind::AnnexOccupied } else { super::PeaceKind::WhitePeace };
                self.pending_peace.push((c, kind, exp));
            }
        }

        self.diplomacy = diplo;
        self.recompute_outcome();
        self.refresh_rates();
        Ok(SimLoadReport { warnings, provinces_changed: world_report.provinces_changed })
    }
}
