//! Diff-based save format keyed by stable string ids (`TR-06`, `TR`) and map id (`"world"`).
//!
//! Only provinces whose owner or occupier differs from the map's start state are written. Loading
//! accepts missing/extra fields (`#[serde(default)]`), refuses saves made for another map id, and
//! skips unknown province/country ids with warnings.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::view::NO_COUNTRY;

use super::{WorldChange, WorldState};

/// Current save format version.
pub const SAVE_VERSION: u32 = 1;
/// Default map id when none is specified explicitly.
pub const DEFAULT_MAP_ID: &str = "world";

/// Serialized campaign diff stored via `Saves::set_ron` / `Saves::get_ron`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SaveData {
    pub version: u32,
    /// Stable map identifier this save belongs to (for example `"world"`).
    pub map_id: Option<String>,
    /// Player country code (e.g. `"TR"`).
    pub player: Option<String>,
    /// Provinces whose current owner differs from the map's start state (`province_id -> country_code`).
    pub owners: BTreeMap<String, String>,
    /// Currently occupied provinces (`province_id -> occupier_code`).
    pub occupiers: BTreeMap<String, String>,
}

/// Summary returned when applying a [`SaveData`] to a [`WorldState`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadReport {
    pub warnings: Vec<String>,
    pub provinces_changed: usize,
}

/// Error returned when a save cannot be applied to the currently loaded map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    /// The save was created on a different map id.
    MapMismatch { saved: String, current: String },
}

impl WorldState {
    /// Exports only what differs from the map's starting ownership and occupation.
    pub fn to_save(&self) -> SaveData {
        let player = self.map.countries.get(self.player as usize).map(|c| c.code.clone());
        let mut owners = BTreeMap::new();
        let mut occupiers = BTreeMap::new();

        for (i, prov) in self.map.provinces.iter().enumerate() {
            if self.owner[i] != prov.country {
                owners.insert(prov.id.clone(), self.map.countries[self.owner[i] as usize].code.clone());
            }
            let occ = self.occupier[i];
            if occ != NO_COUNTRY {
                occupiers.insert(prov.id.clone(), self.map.countries[occ as usize].code.clone());
            }
        }

        SaveData { version: SAVE_VERSION, map_id: Some(self.map_id.clone()), player, owners, occupiers }
    }

    /// Replaces the world state with `save` over the map's initial state, marking only provinces
    /// whose owner or occupier actually changed as dirty. Refuses saves targeting another map id,
    /// and skips unknown province/country ids with warnings.
    pub fn apply_save(&mut self, save: &SaveData) -> Result<LoadReport, SaveError> {
        if let Some(saved) = save.map_id.as_deref()
            && saved != self.map_id
        {
            return Err(SaveError::MapMismatch { saved: saved.to_string(), current: self.map_id.clone() });
        }

        let mut warnings = Vec::new();
        if save.version != 0 && save.version != SAVE_VERSION {
            warnings.push(format!("save version {} differs from expected {SAVE_VERSION}", save.version));
        }

        let n = self.map.provinces.len();
        let mut new_owner: Vec<u16> = self.map.provinces.iter().map(|p| p.country).collect();
        let mut new_occ = vec![NO_COUNTRY; n];

        if let Some(code) = &save.player {
            match self.map.country_index(code) {
                Some(idx) => {
                    let from = self.player;
                    self.player = idx;
                    if from != idx {
                        self.change_log.push(WorldChange::PlayerChanged { from, to: idx });
                    }
                }
                None => warnings.push(format!("unknown player country code '{code}'")),
            }
        }

        for (prov_id, owner_code) in &save.owners {
            let Some(p) = self.map.province_index(prov_id) else {
                warnings.push(format!("unknown province id '{prov_id}' in owners"));
                continue;
            };
            let Some(c) = self.map.country_index(owner_code) else {
                warnings.push(format!("unknown country code '{owner_code}' for owner of '{prov_id}'"));
                continue;
            };
            new_owner[p as usize] = c;
        }

        for (prov_id, occ_code) in &save.occupiers {
            let Some(p) = self.map.province_index(prov_id) else {
                warnings.push(format!("unknown province id '{prov_id}' in occupiers"));
                continue;
            };
            let Some(c) = self.map.country_index(occ_code) else {
                warnings.push(format!("unknown country code '{occ_code}' for occupier of '{prov_id}'"));
                continue;
            };
            if new_owner[p as usize] == c {
                warnings.push(format!("ignoring self-occupation of '{prov_id}' by '{occ_code}'"));
                continue;
            }
            new_occ[p as usize] = c;
        }

        let mut provinces_changed = 0;
        for i in 0..n {
            if new_owner[i] != self.owner[i] || new_occ[i] != self.occupier[i] {
                let old_owner = self.owner[i];
                let old_occ = self.occupier[i];
                self.owner[i] = new_owner[i];
                self.occupier[i] = new_occ[i];
                self.mark_dirty(i as u16);
                provinces_changed += 1;

                if new_owner[i] != old_owner {
                    self.change_log.push(WorldChange::Transferred { province: i as u16, from: old_owner, to: new_owner[i] });
                } else if new_occ[i] != old_occ {
                    if new_occ[i] == NO_COUNTRY {
                        self.change_log.push(WorldChange::Liberated { province: i as u16, previous_occupier: old_occ });
                    } else {
                        self.change_log.push(WorldChange::Occupied { province: i as u16, by: new_occ[i] });
                    }
                }
            }
        }

        Ok(LoadReport { warnings, provinces_changed })
    }
}
