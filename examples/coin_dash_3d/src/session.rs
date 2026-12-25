//! What the systems share: the running game, the screen shown and the things to draw it with.

use efeengine_audio::{Audio, Bus, ClipHandle, PlayParams};
use efeengine_core::prelude::*;

use crate::rules::Sim;
use crate::settings::Settings;
use crate::sfx::Sfx;
use crate::text::Lang;

/// Where the player is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Main,
    Playing,
    Paused,
}

/// Resource.
#[derive(Clone, Debug)]
pub struct Session {
    pub sim: Sim,
    pub screen: Screen,
    pub lang: Lang,
    pub autoplay: bool,
    pub mute: bool,
    /// Seconds the camera still shakes.
    pub shake: f32,
    /// The round announced, and the seconds the banner still shows.
    pub banner: Option<(u32, f32)>,
}

impl Session {
    pub fn playing(&self) -> bool {
        self.screen == Screen::Playing
    }

    /// Start over.
    pub fn reset(&mut self) {
        self.sim = Sim::new(SEED);
        self.shake = 0.0;
        self.banner = None;
    }
}

pub const SEED: u32 = 0x2545_F491;

/// Safe-area insets in logical pixels: `[left, top, right, bottom]`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SafeInsets(pub [f32; 4]);

/// Logical-pixel safe-area insets `[left, top, right, bottom]` of the main window.
/// Zeros except on Android (cutouts, system bars).
pub fn insets(cx: &Ctx<'_>) -> [f32; 4] {
    let scale = (cx.window.scale_factor as f32).max(0.01);
    cx.window.safe_insets.map(|v| v / scale)
}

/// Play a sound if there is audio, the sounds are registered and the player wants them.
pub fn play(cx: &Ctx<'_>, pick: impl FnOnce(&Sfx) -> ClipHandle) {
    let wanted = !cx.resources.get::<Session>().is_some_and(|s| s.mute) && cx.resources.get::<Settings>().is_none_or(|s| s.sound);
    let (Some(audio), Some(sfx)) = (cx.resources.get::<Audio>(), cx.resources.get::<Sfx>()) else { return };
    if wanted {
        audio.play(pick(&sfx), PlayParams::new().bus(Bus::SFX).volume(0.8));
    }
}
