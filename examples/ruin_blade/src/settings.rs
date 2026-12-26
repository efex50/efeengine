//! The player's settings, kept in the `sound` slot of `efeengine-storage` across restarts.

use efeengine_core::prelude::*;
use efeengine_platform::ErrorKind;
use efeengine_storage::{Saves, StorageEvent, Target};

const SOUND_SLOT: &str = "sound";

/// Resource. Without the storage plugin (headless tests, a page that could not boot its stores)
/// the values last for this run only.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub sound: bool,
    /// The stored value arrived, or the player chose one in the meantime.
    loaded: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { sound: true, loaded: false }
    }
}

impl Settings {
    pub fn sound_label(&self) -> &'static str {
        if self.sound { "Sound: On" } else { "Sound: Off" }
    }
}

/// Flips the sound setting and queues it to be saved.
pub fn toggle_sound(cx: &mut Ctx<'_>) {
    let Some(settings) = cx.resources.get_mut::<Settings>() else { return };
    settings.sound = !settings.sound;
    settings.loaded = true;
    let sound = settings.sound;
    if let Some(saves) = cx.resources.get::<Saves>()
        && let Err(e) = saves.set_ron(SOUND_SLOT, &sound)
    {
        global_warn(&format!("[ruin_blade] settings not saved: {e}"));
    }
}

fn settings_system(cx: &mut Ctx<'_>) {
    for event in cx.events::<StorageEvent>().iter() {
        match event {
            StorageEvent::Saved(Target::Slot(slot)) if slot == SOUND_SLOT => global_info("[ruin_blade] settings saved"),
            StorageEvent::Failed { reason, .. } => global_warn(&format!("[ruin_blade] settings not saved: {reason}")),
            _ => {}
        }
    }
    if cx.resources.get::<Settings>().is_none_or(|s| s.loaded) {
        return;
    }
    let Some(stored) = cx.resources.get::<Saves>().map(|s| s.get_ron::<bool>(SOUND_SLOT)) else { return };
    let value = match stored {
        Err(e) if e.kind == ErrorKind::NotReady => return,
        Err(e) => {
            global_warn(&format!("[ruin_blade] stored setting ignored: {e}"));
            None
        }
        Ok(value) => value,
    };
    if let Some(settings) = cx.resources.get_mut::<Settings>() {
        settings.sound = value.unwrap_or(settings.sound);
        settings.loaded = true;
    }
}

pub(crate) fn setup(engine: &mut Engine) {
    engine.insert_resource(Settings::default());
    engine.add_system(Stage::PreUpdate, settings_system).name("ruin_blade_settings");
}
