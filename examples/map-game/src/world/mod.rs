//! Pure strategy game rules over [`MapData`]: province ownership, occupation, liberation,
//! annexation, peace treaties, transfers, adjacency queries, dirty tracking, and diff saves.
//!
//! No engine types are used here so rules can be tested standalone.

mod save;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use crate::map::MapData;
use crate::view::{MapView, NO_COUNTRY, ProvinceLook};

pub use save::{DEFAULT_MAP_ID, LoadReport, SAVE_VERSION, SaveData, SaveError};

/// Typed rule rejection errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleError {
    InvalidProvince(u16),
    InvalidCountry(u16),
    /// The province is not adjacent to any province the attacker controls.
    NotReachable {
        province: u16,
        by: u16,
    },
    /// The country already owns this province and nobody occupies it.
    AlreadyOwned {
        province: u16,
        by: u16,
    },
    /// The country already occupies this province.
    AlreadyOccupied {
        province: u16,
        by: u16,
    },
    /// Attempted to liberate or annex a province that is not occupied.
    NotOccupied {
        province: u16,
    },
    /// Attempted to liberate a province neither owned nor occupied by `by`.
    CannotLiberate {
        province: u16,
        by: u16,
    },
    /// Attempted to annex a province not occupied by `by`.
    NotOccupier {
        province: u16,
        by: u16,
    },
    /// Peace/annexation requested, but `by` occupies no provinces of `country`.
    NothingToAnnex {
        country: u16,
        by: u16,
    },
}

/// Result of [`WorldState::occupy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccupyOutcome {
    /// Occupied a province owned by another country.
    Occupied { previous_occupier: Option<u16> },
    /// Occupied one's own occupied province, liberating it.
    Liberated { previous_occupier: u16 },
}

/// One change recorded by [`WorldState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldChange {
    Occupied { province: u16, by: u16 },
    Liberated { province: u16, previous_occupier: u16 },
    Annexed { province: u16, from: u16, to: u16 },
    Transferred { province: u16, from: u16, to: u16 },
    PlayerChanged { from: u16, to: u16 },
}

/// Aggregate numbers for one country.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CountryTotals {
    /// Provinces owned by the country.
    pub provinces: usize,
    /// Total area of provinces owned by the country, in km².
    pub area_km2: f32,
    /// Provinces owned by other countries that this country currently occupies.
    pub occupied_by: usize,
    /// Provinces owned by this country that are currently occupied by another country.
    pub lost_to_occupation: usize,
}

/// Mutable province ownership and occupation state with a dirty list for incremental view updates.
#[derive(Debug, Clone)]
pub struct WorldState {
    map: Arc<MapData>,
    map_id: String,
    owner: Vec<u16>,
    occupier: Vec<u16>,
    player: u16,
    dirty: Vec<u16>,
    dirty_flag: Vec<bool>,
    change_log: Vec<WorldChange>,
}

impl WorldState {
    /// Starts a campaign from `map`'s initial owners with map id [`DEFAULT_MAP_ID`]. Selects `"TR"`
    /// as the player country when present, otherwise the first country (or [`NO_COUNTRY`]).
    pub fn new(map: Arc<MapData>) -> Self {
        Self::with_map_and_player(map, DEFAULT_MAP_ID, "TR")
    }

    /// Starts a campaign for `map_id` choosing `player_code` when present, otherwise the first
    /// country (or [`NO_COUNTRY`] for an empty map).
    pub fn with_map_and_player(map: Arc<MapData>, map_id: impl Into<String>, player_code: &str) -> Self {
        let n = map.provinces.len();
        let owner = map.provinces.iter().map(|p| p.country).collect();
        let player = map.country_index(player_code).unwrap_or_else(|| if map.countries.is_empty() { NO_COUNTRY } else { 0 });
        Self {
            map,
            map_id: map_id.into(),
            owner,
            occupier: vec![NO_COUNTRY; n],
            player,
            dirty: Vec::new(),
            dirty_flag: vec![false; n],
            change_log: Vec::new(),
        }
    }

    /// Stable identifier of the loaded map (stored in saves).
    pub fn map_id(&self) -> &str {
        &self.map_id
    }

    /// Sets the map identifier stored in saves.
    pub fn set_map_id(&mut self, id: impl Into<String>) {
        self.map_id = id.into();
    }

    pub fn map(&self) -> &Arc<MapData> {
        &self.map
    }

    pub fn owners(&self) -> &[u16] {
        &self.owner
    }

    pub fn occupiers(&self) -> &[u16] {
        &self.occupier
    }

    /// Current player country index (or [`NO_COUNTRY`] if the map has no countries).
    pub fn player(&self) -> u16 {
        self.player
    }

    /// Changes which country the player controls.
    pub fn set_player(&mut self, country: u16) -> Result<(), RuleError> {
        self.check_country(country)?;
        let from = self.player;
        if from != country {
            self.player = country;
            self.change_log.push(WorldChange::PlayerChanged { from, to: country });
        }
        Ok(())
    }

    pub fn owner(&self, province: u16) -> Option<u16> {
        self.owner.get(province as usize).copied()
    }

    /// Current occupier of `province`, or `None` when unoccupied or out of bounds.
    pub fn occupier(&self, province: u16) -> Option<u16> {
        self.occupier.get(province as usize).copied().filter(|&c| c != NO_COUNTRY)
    }

    /// Current effective controller of `province`: the occupier if occupied, otherwise the owner.
    pub fn controller(&self, province: u16) -> Option<u16> {
        let idx = province as usize;
        let own = *self.owner.get(idx)?;
        let occ = *self.occupier.get(idx)?;
        Some(if occ == NO_COUNTRY { own } else { occ })
    }

    /// Occupies `province` on behalf of `by`. Occupying one's own occupied province liberates it.
    pub fn occupy(&mut self, province: u16, by: u16) -> Result<OccupyOutcome, RuleError> {
        self.check_province(province)?;
        self.check_country(by)?;
        let idx = province as usize;
        let cur_owner = self.owner[idx];
        let cur_occ = self.occupier[idx];

        if cur_owner == by {
            if cur_occ != NO_COUNTRY {
                self.occupier[idx] = NO_COUNTRY;
                self.mark_dirty(province);
                self.change_log.push(WorldChange::Liberated { province, previous_occupier: cur_occ });
                return Ok(OccupyOutcome::Liberated { previous_occupier: cur_occ });
            }
            return Err(RuleError::AlreadyOwned { province, by });
        }
        if cur_occ == by {
            return Err(RuleError::AlreadyOccupied { province, by });
        }
        if !self.is_reachable(province, by) {
            return Err(RuleError::NotReachable { province, by });
        }

        let previous_occupier = (cur_occ != NO_COUNTRY).then_some(cur_occ);
        self.occupier[idx] = by;
        self.mark_dirty(province);
        self.change_log.push(WorldChange::Occupied { province, by });
        Ok(OccupyOutcome::Occupied { previous_occupier })
    }

    /// Occupies (or liberates, if `by` owns it) `province` as the outcome of combat that already
    /// validated movement (including overseas sea landings that have no land border).
    pub fn occupy_from_combat(&mut self, province: u16, by: u16) -> Result<OccupyOutcome, RuleError> {
        self.check_province(province)?;
        self.check_country(by)?;
        let idx = province as usize;
        let cur_owner = self.owner[idx];
        let cur_occ = self.occupier[idx];

        if cur_owner == by {
            if cur_occ != NO_COUNTRY {
                self.occupier[idx] = NO_COUNTRY;
                self.mark_dirty(province);
                self.change_log.push(WorldChange::Liberated { province, previous_occupier: cur_occ });
                return Ok(OccupyOutcome::Liberated { previous_occupier: cur_occ });
            }
            return Err(RuleError::AlreadyOwned { province, by });
        }
        if cur_occ == by {
            return Err(RuleError::AlreadyOccupied { province, by });
        }

        let previous_occupier = (cur_occ != NO_COUNTRY).then_some(cur_occ);
        self.occupier[idx] = by;
        self.mark_dirty(province);
        self.change_log.push(WorldChange::Occupied { province, by });
        Ok(OccupyOutcome::Occupied { previous_occupier })
    }

    /// Ends the occupation of `province` on behalf of `by`. Only the province's owner or its
    /// current occupier may liberate it. Returns the previous occupier.
    pub fn liberate(&mut self, province: u16, by: u16) -> Result<u16, RuleError> {
        self.check_province(province)?;
        self.check_country(by)?;
        let idx = province as usize;
        let own = self.owner[idx];
        let prev = self.occupier[idx];
        if prev == NO_COUNTRY {
            return Err(RuleError::NotOccupied { province });
        }
        if prev != by && own != by {
            return Err(RuleError::CannotLiberate { province, by });
        }
        self.occupier[idx] = NO_COUNTRY;
        self.mark_dirty(province);
        self.change_log.push(WorldChange::Liberated { province, previous_occupier: prev });
        Ok(prev)
    }

    /// Transfers ownership of an occupied province to `by` and clears the occupation. Only the
    /// country currently occupying `province` may annex it. Returns `(previous_owner, new_owner)`.
    pub fn annex(&mut self, province: u16, by: u16) -> Result<(u16, u16), RuleError> {
        self.check_province(province)?;
        self.check_country(by)?;
        let idx = province as usize;
        let occ = self.occupier[idx];
        if occ == NO_COUNTRY {
            return Err(RuleError::NotOccupied { province });
        }
        if occ != by {
            return Err(RuleError::NotOccupier { province, by });
        }
        let from = self.owner[idx];
        self.owner[idx] = occ;
        self.occupier[idx] = NO_COUNTRY;
        self.mark_dirty(province);
        self.change_log.push(WorldChange::Annexed { province, from, to: occ });
        Ok((from, occ))
    }

    /// Peace treaty: annexes every province owned by `country` that is currently occupied by `by`.
    /// Returns the annexed province indices.
    pub fn annex_country(&mut self, country: u16, by: u16) -> Result<Vec<u16>, RuleError> {
        self.check_country(country)?;
        self.check_country(by)?;
        let targets: Vec<u16> =
            (0..self.owner.len()).filter(|&i| self.owner[i] == country && self.occupier[i] == by).map(|i| i as u16).collect();
        if targets.is_empty() {
            return Err(RuleError::NothingToAnnex { country, by });
        }
        for &p in &targets {
            let idx = p as usize;
            self.owner[idx] = by;
            self.occupier[idx] = NO_COUNTRY;
            self.mark_dirty(p);
            self.change_log.push(WorldChange::Annexed { province: p, from: country, to: by });
        }
        Ok(targets)
    }

    /// Directly assigns ownership of `province` to `new_owner` and clears any occupation.
    /// Returns the previous owner.
    pub fn transfer(&mut self, province: u16, new_owner: u16) -> Result<u16, RuleError> {
        self.check_province(province)?;
        self.check_country(new_owner)?;
        let idx = province as usize;
        let from = self.owner[idx];
        let had_occ = self.occupier[idx] != NO_COUNTRY;
        if from == new_owner && !had_occ {
            return Ok(from);
        }
        self.owner[idx] = new_owner;
        self.occupier[idx] = NO_COUNTRY;
        self.mark_dirty(province);
        self.change_log.push(WorldChange::Transferred { province, from, to: new_owner });
        Ok(from)
    }

    /// All provinces currently owned by `country`, sorted by index.
    pub fn provinces_of(&self, country: u16) -> Vec<u16> {
        self.owner.iter().enumerate().filter_map(|(i, &o)| (o == country).then_some(i as u16)).collect()
    }

    /// Whether `province` borders at least one province that `by` currently controls
    /// (owns unoccupied, or occupies). Own provinces occupied by an enemy do not count.
    pub fn is_reachable(&self, province: u16, by: u16) -> bool {
        let Some(p) = self.map.provinces.get(province as usize) else { return false };
        if by as usize >= self.map.countries.len() {
            return false;
        }
        p.neighbours.iter().any(|&n| self.controller(n) == Some(by))
    }

    /// Sorted, unique countries that own a province adjacent to a province owned by `country`.
    pub fn bordering_countries(&self, country: u16) -> Vec<u16> {
        let mut out = Vec::new();
        for (i, &o) in self.owner.iter().enumerate() {
            if o != country {
                continue;
            }
            for &nb in &self.map.provinces[i].neighbours {
                let nb_owner = self.owner[nb as usize];
                if nb_owner != country {
                    out.push(nb_owner);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Count of provinces owned by `owner` that are currently occupied by `occupier`.
    pub fn occupied_of_by(&self, owner: u16, occupier: u16) -> usize {
        self.owner.iter().zip(self.occupier.iter()).filter(|&(&o, &occ)| o == owner && occ == occupier).count()
    }

    /// Province count, total area, and occupation counts for `country`.
    pub fn country_totals(&self, country: u16) -> CountryTotals {
        let mut totals = CountryTotals { provinces: 0, area_km2: 0.0, occupied_by: 0, lost_to_occupation: 0 };
        for (i, (&o, &occ)) in self.owner.iter().zip(self.occupier.iter()).enumerate() {
            if o == country {
                totals.provinces += 1;
                totals.area_km2 += self.map.provinces[i].area_km2;
                if occ != NO_COUNTRY {
                    totals.lost_to_occupation += 1;
                }
            }
            if occ == country {
                totals.occupied_by += 1;
            }
        }
        totals
    }

    /// Number of provinces waiting to be pushed to [`MapView`].
    pub fn dirty_count(&self) -> usize {
        self.dirty.len()
    }

    /// Updates only the provinces modified since the last call, preserving hover and selection flags.
    /// Returns how many provinces were flushed.
    pub fn apply_to(&mut self, view: &mut MapView) -> usize {
        let count = self.dirty.len();
        for p in self.dirty.drain(..) {
            let idx = p as usize;
            self.dirty_flag[idx] = false;
            let prev = view.looks()[idx];
            view.set(
                p,
                ProvinceLook { owner: self.owner[idx], occupier: self.occupier[idx], hovered: prev.hovered, selected: prev.selected },
            );
        }
        count
    }

    /// Recorded changes since the last [`take_changes`](Self::take_changes).
    pub fn changes(&self) -> &[WorldChange] {
        &self.change_log
    }

    /// Drains and returns the recorded changes.
    pub fn take_changes(&mut self) -> Vec<WorldChange> {
        std::mem::take(&mut self.change_log)
    }

    pub(super) fn mark_dirty(&mut self, province: u16) {
        let idx = province as usize;
        if !self.dirty_flag[idx] {
            self.dirty_flag[idx] = true;
            self.dirty.push(province);
        }
    }

    fn check_province(&self, province: u16) -> Result<(), RuleError> {
        if (province as usize) < self.owner.len() { Ok(()) } else { Err(RuleError::InvalidProvince(province)) }
    }

    fn check_country(&self, country: u16) -> Result<(), RuleError> {
        if (country as usize) < self.map.countries.len() { Ok(()) } else { Err(RuleError::InvalidCountry(country)) }
    }
}
