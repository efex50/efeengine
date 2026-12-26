//! The sound switch and the best score, kept in the `settings` slot of `efeengine-storage`.

use efeengine_core::prelude::*;
use efeengine_platform::ErrorKind;
use efeengine_storage::{Saves, StorageEvent};

const SLOT: &str = "settings";

/// Resource. Without the storage plugin (headless tests, a page that could not boot its stores)
/// the values last for this run only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub sound: bool,
    pub best: u32,
    /// The stored values arrived.
    loaded: bool,
    /// The player chose the sound switch before they did.
    chosen: bool,
    dirty: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { sound: true, best: 0, loaded: false, chosen: false, dirty: false }
    }
}

impl Settings {
    pub fn toggle_sound(&mut self) {
        self.sound = !self.sound;
        self.chosen = true;
        self.dirty = true;
    }

    pub fn scored(&mut self, score: u32) {
        if score > self.best {
            self.best = score;
            self.dirty = true;
        }
    }

    /// Take in what was stored, keeping what happened in the meantime.
    pub fn restore(&mut self, (sound, best): (bool, u32)) {
        if !self.chosen {
            self.sound = sound;
        }
        self.best = self.best.max(best);
        self.loaded = true;
    }
}

fn settings_system(cx: &mut Ctx<'_>) {
    for event in cx.events::<StorageEvent>().iter() {
        if let StorageEvent::Failed { reason, .. } = event {
            global_warn(&format!("[coin_dash_3d] settings not saved: {reason}"));
        }
    }
    let Some(mut settings) = cx.resources.get::<Settings>().map(|s| *s) else { return };
    let Some(saves) = cx.resources.get::<Saves>() else { return };
    if !settings.loaded {
        match saves.get_ron::<(bool, u32)>(SLOT) {
            Err(e) if e.kind == ErrorKind::NotReady => return,
            Err(e) => {
                global_warn(&format!("[coin_dash_3d] stored settings ignored: {e}"));
                settings.loaded = true;
            }
            Ok(Some(stored)) => settings.restore(stored),
            Ok(None) => settings.loaded = true,
        }
    }
    if settings.dirty {
        if let Err(e) = saves.set_ron(SLOT, &(settings.sound, settings.best)) {
            global_warn(&format!("[coin_dash_3d] settings not saved: {e}"));
        }
        settings.dirty = false;
    }
    drop(saves);
    if let Some(stored) = cx.resources.get_mut::<Settings>() {
        *stored = settings;
    }
}

pub(crate) fn setup(engine: &mut Engine) {
    engine.insert_resource(Settings::default());
    engine.add_system(Stage::PostUpdate, settings_system).name("coin_dash_3d_settings");
}
