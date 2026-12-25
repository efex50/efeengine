//! Synthesized sound effects.

use efeengine_audio::{ClipHandle, Clips};

/// Handles to every sound effect (a resource).
#[derive(Clone, Copy)]
pub struct Sfx {
    pub coin: ClipHandle,
    pub hit: ClipHandle,
    pub round: ClipHandle,
    pub click: ClipHandle,
}

impl Sfx {
    pub fn register(clips: &mut Clips) -> Self {
        let mut silent = || clips.add_pcm(vec![0.0; 441], 44_100, 1);
        Self { coin: silent(), hit: silent(), round: silent(), click: silent() }
    }
}
