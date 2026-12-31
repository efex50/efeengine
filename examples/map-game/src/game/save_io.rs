//! Quick save (F5), quick load (F9), monthly autosave, and start-screen Continue probing.

use efeengine_core::engine::resources::Resources;
use efeengine_core::prelude::global_warn;
use efeengine_platform::ErrorKind;
use efeengine_storage::Saves;

use crate::country_names::country_display_name;
use crate::map::MapData;
use crate::sim::{GameDate, SIM_SAVE_VERSION, SimSaveData, SimSaveError};
use crate::text::Lang;
use crate::ui::ContinueSummary;

use super::MapGame;

/// Save slot used by quick save (F5) and quick load (F9).
pub const QUICK_SAVE_SLOT: &str = "quicksave";
/// Save slot overwritten automatically at the start of every new game month.
pub const AUTO_SAVE_SLOT: &str = "autosave";

pub(super) fn save_to_slot(resources: &Resources, game: &mut MapGame, slot: &str, silent_toast: bool) -> bool {
    let data = game.sim.to_save();
    let Some(saves) = resources.get::<Saves>() else {
        if !silent_toast {
            game.set_toast(game.lang.msg_storage_unavailable());
        }
        return false;
    };
    match saves.set_ron(slot, &data) {
        Ok(()) => {
            if !silent_toast {
                game.set_toast(game.lang.msg_saved(game.is_touch));
            }
            game.has_save = true;
            true
        }
        Err(e) if e.kind == ErrorKind::NotReady => {
            if !silent_toast {
                game.set_toast(game.lang.msg_storage_unavailable());
            }
            false
        }
        Err(e) => {
            let msg = game.lang.msg_save_failed(&e.to_string());
            global_warn(&format!("[map_game] {msg}"));
            if !silent_toast {
                game.set_toast(msg);
            }
            false
        }
    }
}

pub(super) fn load_from_slot(resources: &Resources, game: &mut MapGame, slot: &str) -> bool {
    let Some(saves) = resources.get::<Saves>() else {
        game.set_toast(game.lang.msg_storage_unavailable());
        return false;
    };
    match saves.get_ron::<SimSaveData>(slot) {
        Ok(Some(data)) => match game.sim.apply_save(&data) {
            Ok(report) => {
                for w in &report.warnings {
                    global_warn(&format!("[map_game] save warning: {w}"));
                }
                game.clear_multi_selection();
                game.move_mode = false;
                game.action_error = None;
                game.day_accum = 0.0;
                game.autosave_sign_left = 0.0;
                game.in_start_screen = false;
                game.show_help = false;
                game.paused = true;
                game.flush_world(true);
                game.focus_player_country();
                game.troops_dirty = true;
                game.hud_dirty = true;
                game.has_save = true;
                game.set_toast(game.lang.msg_loaded(report.warnings.len(), game.is_touch));
                true
            }
            Err(SimSaveError::VersionMismatch { found, expected }) => {
                let msg = game.lang.msg_save_version_mismatch(found, expected);
                global_warn(&format!("[map_game] {msg}"));
                game.set_toast(msg);
                false
            }
            Err(SimSaveError::MapMismatch { saved, current }) => {
                let msg = game.lang.msg_save_map_mismatch(&saved, &current);
                global_warn(&format!("[map_game] {msg}"));
                game.set_toast(msg);
                false
            }
        },
        Ok(None) => {
            game.set_toast(game.lang.msg_no_save());
            false
        }
        Err(e) if e.kind == ErrorKind::NotReady => {
            game.set_toast(game.lang.msg_storage_unavailable());
            false
        }
        Err(e) => {
            let msg = game.lang.msg_load_failed(&e.to_string());
            global_warn(&format!("[map_game] {msg}"));
            game.set_toast(msg);
            false
        }
    }
}

/// Inspects `autosave` and `quicksave` to find the most recent valid v2 save for `map_id`.
pub(super) fn probe_continue_save(resources: &Resources, map: &MapData, map_id: &str, lang: Lang) -> Option<ContinueSummary> {
    let saves = resources.get::<Saves>()?;
    let mut best: Option<(u32, &'static str, String)> = None;
    for slot in [AUTO_SAVE_SLOT, QUICK_SAVE_SLOT] {
        let Ok(Some(data)) = saves.get_ron::<SimSaveData>(slot) else { continue };
        if data.version != SIM_SAVE_VERSION {
            continue;
        }
        if data.map_id.as_deref() != Some(map_id) {
            continue;
        }
        let code = data.player.as_deref().unwrap_or("");
        let name = map
            .country_index(code)
            .and_then(|i| map.countries.get(i as usize))
            .map_or_else(|| code.to_string(), |c| country_display_name(lang, &c.code, &c.name).to_string());
        if best.as_ref().is_none_or(|(d, _, _)| data.day >= *d) {
            best = Some((data.day, slot, name));
        }
    }
    let (day, slot, country_name) = best?;
    Some(ContinueSummary { country_name, date: lang.format_date(GameDate::from_day(day)), slot })
}
