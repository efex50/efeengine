//! Cutscene skipping: which input skips a video, and after how long.
//!
//! Start a clip with [`Videos::play_cutscene`](crate::Videos::play_cutscene); [`VideoPlugin`](crate::VideoPlugin)
//! then watches the input every frame and, when a skip trigger fires, stops the player and emits
//! [`VideoEvent::Skipped`](crate::VideoEvent::Skipped) (a clip that plays to its end emits
//! `Finished` as usual, never both). [`Videos::skip`](crate::Videos::skip) does the same without
//! any input, for an on-screen "Skip" button or a script.

use efeengine_core::input::{
    ElementState, GamepadButton, GamepadState, InputEventKind, InputState, KeyCode, TouchPhase,
};

/// Skip rules of one cutscene. [`Cutscene::new`] allows skipping with any key, mouse button,
/// touch or gamepad button once the clip has played `min_secs` (0 by default).
#[derive(Debug, Clone, PartialEq)]
pub struct Cutscene {
    min_secs: f64,
    keys: Vec<KeyCode>,
    any_key: bool,
    pointer: bool,
    gamepad: bool,
}

impl Default for Cutscene {
    fn default() -> Self {
        Self::new()
    }
}

impl Cutscene {
    /// Skippable by any key, mouse button, touch or gamepad button, from the first frame on.
    pub const fn new() -> Self {
        Self { min_secs: 0.0, keys: Vec::new(), any_key: true, pointer: true, gamepad: true }
    }

    /// A cutscene that input cannot skip (only [`Videos::skip`](crate::Videos::skip) can).
    pub const fn unskippable() -> Self {
        Self { min_secs: 0.0, keys: Vec::new(), any_key: false, pointer: false, gamepad: false }
    }

    /// Input only counts once the video has played this many seconds (negative or NaN = 0), e.g.
    /// to force a legal notice to show for a moment.
    pub fn min_secs(mut self, secs: f64) -> Self {
        self.min_secs = if secs.is_finite() && secs > 0.0 { secs } else { 0.0 };
        self
    }

    /// Only these keys skip (instead of any key).
    pub fn keys(mut self, keys: impl IntoIterator<Item = KeyCode>) -> Self {
        self.keys = keys.into_iter().collect();
        self.any_key = false;
        self
    }

    /// Whether any key skips.
    pub fn any_key(mut self, on: bool) -> Self {
        self.any_key = on;
        self
    }

    /// Whether a mouse button press or a touch skips.
    pub fn pointer(mut self, on: bool) -> Self {
        self.pointer = on;
        self
    }

    /// Whether any gamepad button skips.
    pub fn gamepad(mut self, on: bool) -> Self {
        self.gamepad = on;
        self
    }

    /// Seconds of playback before input is accepted.
    pub fn min_secs_value(&self) -> f64 {
        self.min_secs
    }

    /// Whether this frame's input contains a skip trigger. Fresh presses only (no key repeats, no
    /// held buttons), and events a UI consumed (`captured`) are ignored.
    pub fn triggered(&self, input: &InputState, pads: &GamepadState) -> bool {
        let key_hit = input.events().iter().filter(|e| !e.captured).any(|e| match &e.kind {
            InputEventKind::Key { physical, state: ElementState::Pressed, repeat: false, .. } => {
                self.any_key || self.keys.contains(physical)
            }
            InputEventKind::MouseButton { state: ElementState::Pressed, .. } => self.pointer,
            InputEventKind::Touch { phase: TouchPhase::Started, .. } => self.pointer,
            _ => false,
        });
        key_hit || (self.gamepad && pads.pads().any(|p| GamepadButton::ALL.iter().any(|&b| p.just_pressed(b))))
    }
}

/// A running cutscene: its rules and how many frames the watcher has seen it.
#[derive(Debug, Clone)]
pub(crate) struct CutsceneState {
    pub rules: Cutscene,
    /// Frames checked so far. Input of the frame that started the clip (the press that opened it
    /// from a menu) must not skip it, so the first check never fires.
    pub frames: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use efeengine_core::input::{GamepadId, InputEvent, MouseButton};

    fn key(state: &mut InputState, code: KeyCode, repeat: bool) {
        state.apply(&InputEvent::new(InputEventKind::key(
            code,
            efeengine_core::input::Key::Unidentified,
            ElementState::Pressed,
            repeat,
            efeengine_core::input::Modifiers::NONE,
        )));
    }

    #[test]
    fn default_accepts_any_key_mouse_and_touch_but_not_repeats() {
        let pads = GamepadState::new();
        let c = Cutscene::new();
        let mut input = InputState::new();
        assert!(!c.triggered(&input, &pads));
        key(&mut input, KeyCode::A, true);
        assert!(!c.triggered(&input, &pads), "a key repeat is not a press");
        key(&mut input, KeyCode::A, false);
        assert!(c.triggered(&input, &pads));

        let mut input = InputState::new();
        input.apply(&InputEvent::new(InputEventKind::MouseButton {
            button: MouseButton::Left,
            state: ElementState::Pressed,
            pos: (1.0, 1.0),
        }));
        assert!(c.triggered(&input, &pads));
        assert!(!Cutscene::new().pointer(false).triggered(&input, &pads));

        let mut input = InputState::new();
        input.apply(&InputEvent::new(InputEventKind::Touch { id: 1, phase: TouchPhase::Started, pos: (0.0, 0.0) }));
        assert!(c.triggered(&input, &pads));
    }

    #[test]
    fn listed_keys_only_and_captured_events_are_ignored() {
        let pads = GamepadState::new();
        let c = Cutscene::new().keys([KeyCode::Escape]);
        let mut input = InputState::new();
        key(&mut input, KeyCode::A, false);
        assert!(!c.triggered(&input, &pads));
        key(&mut input, KeyCode::Escape, false);
        assert!(c.triggered(&input, &pads));

        let mut input = InputState::new();
        let mut ev = InputEvent::new(InputEventKind::key_pressed(KeyCode::Escape));
        ev.captured = true;
        input.apply(&ev);
        assert!(!c.triggered(&input, &pads), "a UI consumed it");

        let mut input = InputState::new();
        key(&mut input, KeyCode::Escape, false);
        assert!(!Cutscene::unskippable().triggered(&input, &pads));
    }

    #[test]
    fn gamepad_buttons_trigger_on_the_frame_they_go_down() {
        let mut pads = GamepadState::new();
        let id = GamepadId(0);
        pads.connect(id, "pad");
        let input = InputState::new();
        let c = Cutscene::new();
        assert!(!c.triggered(&input, &pads));
        pads.set_button(id, GamepadButton::South, true);
        assert!(c.triggered(&input, &pads));
        assert!(!Cutscene::new().gamepad(false).triggered(&input, &pads));
        pads.begin_frame();
        assert!(!c.triggered(&input, &pads), "held is not a new press");
    }

    #[test]
    fn min_secs_is_sanitized() {
        assert_eq!(Cutscene::new().min_secs(2.5).min_secs_value(), 2.5);
        assert_eq!(Cutscene::new().min_secs(-1.0).min_secs_value(), 0.0);
        assert_eq!(Cutscene::new().min_secs(f64::NAN).min_secs_value(), 0.0);
    }
}
