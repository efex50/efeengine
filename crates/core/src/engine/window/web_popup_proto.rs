//! Pure popup-window protocol, input-data conversion, and activation rules for the web backend.
//!
//! Kept free of `web_sys` so every rule and conversion is unit-tested natively.

use crate::input::{ElementState, InputEventKind, Key, KeyCode, Modifiers, MouseButton, NamedKey, TouchPhase, WheelUnit};

/// How long a popup request waits for transient user activation (`navigator.userActivation.isActive`).
pub(crate) const ACTIVATION_TIMEOUT_NS: u64 = 2_000_000_000;
/// How long an opened popup may take to send its transferred `OffscreenCanvas`.
pub(crate) const SURFACE_TIMEOUT_NS: u64 = 10_000_000_000;
/// How often the opener polls `popup.closed` as a fallback when `pagehide` is missed.
pub(crate) const CLOSED_POLL_INTERVAL_NS: u64 = 500_000_000;
/// Message tag sent by `templates/web/popup.js` and accepted by `web_popup.rs`.
pub(crate) const POPUP_CHANNEL: &str = "efe-popup";
/// Longest multi-char `key` string still treated as one (composed) character.
const MAX_CHARACTER_KEY_CHARS: usize = 8;

/// Unique `window.open` target name so reopening never reuses a closed popup handle.
pub(crate) fn popup_name(id: u32) -> String {
    format!("efe-window-{id}")
}

/// `window.open` features string (never includes `noopener` or `noreferrer`: we need `window.opener`).
pub(crate) fn popup_features(size: (u32, u32)) -> String {
    format!("popup=yes,width={},height={}", size.0.max(1), size.1.max(1))
}

/// Physical pixel size for a popup's CSS size and `devicePixelRatio`; `None` when zero or non-finite.
pub(crate) fn physical_size(css: (f64, f64), dpr: f64) -> Option<(u32, u32)> {
    let dpr = sanitize_dpr(dpr)?;
    if !css.0.is_finite() || !css.1.is_finite() || css.0 <= 0.0 || css.1 <= 0.0 {
        return None;
    }
    let w = (css.0 * dpr).round();
    let h = (css.1 * dpr).round();
    if w < 1.0 || h < 1.0 || w > u32::MAX as f64 || h > u32::MAX as f64 {
        return None;
    }
    Some((w as u32, h as u32))
}

/// Finite positive DPR, or `None`.
pub(crate) fn sanitize_dpr(dpr: f64) -> Option<f64> {
    (dpr.is_finite() && dpr > 0.0).then_some(dpr)
}

/// Pure resize event transition for an in-page web canvas.
///
/// Shrinking from a non-zero size to zero emits `(0, 0)` once so the GPU surface suspends without
/// clearing the canvas backing buffer; repeat zeros are suppressed; returning to any non-zero size
/// (including the previous size) emits it so the surface reconfigures.
pub(crate) fn canvas_resize_event(last: &mut (u32, u32), width: u32, height: u32) -> Option<(u32, u32)> {
    let next = if width == 0 || height == 0 { (0, 0) } else { (width, height) };
    if *last == next {
        return None;
    }
    *last = next;
    Some(next)
}

/// Only accept popup messages from the opener's exact origin (rejecting empty and opaque `"null"`).
pub(crate) fn validate_popup_origin(msg_origin: &str, opener_origin: &str) -> bool {
    !opener_origin.is_empty() && opener_origin != "null" && msg_origin == opener_origin
}

/// Outcome of polling a popup request that is waiting for user activation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivationAction {
    Wait,
    Open,
    Timeout,
}

/// Evaluate whether a deferred popup request should wait, open now, or fail with a timeout.
pub(crate) fn step_activation(user_active: bool, now_ns: u64, deadline_ns: u64) -> ActivationAction {
    if user_active {
        ActivationAction::Open
    } else if now_ns >= deadline_ns {
        ActivationAction::Timeout
    } else {
        ActivationAction::Wait
    }
}

/// Pointer event phase shared by in-page canvases and popup messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerPhase {
    Down,
    Move,
    Up,
    Cancel,
    Leave,
}

/// Plain pointer data built from either a DOM `PointerEvent` or a popup `postMessage`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PointerData {
    pub phase: PointerPhase,
    pub pointer_type: String,
    pub pointer_id: i32,
    /// CSS pixels relative to the target canvas top-left.
    pub x: f64,
    pub y: f64,
    /// CSS pixel movement deltas (used while pointer-locked).
    pub dx: f64,
    pub dy: f64,
    pub buttons: u16,
    pub dpr: f64,
    pub locked: bool,
    pub time_ns: u64,
}

/// Convert CSS-pixel pointer data into physical-pixel `(pos, locked_delta)`.
pub(crate) fn pointer_coords(data: &PointerData) -> ((f32, f32), (f32, f32)) {
    let dpr = sanitize_dpr(data.dpr).unwrap_or(1.0);
    let pos = ((data.x * dpr) as f32, (data.y * dpr) as f32);
    let delta = ((data.dx * dpr) as f32, (data.dy * dpr) as f32);
    (pos, delta)
}

/// Map a DOM `MouseEvent.buttons` bit index (`0..=4`) to [`MouseButton`].
pub(crate) fn mouse_button_for_bit(bit: u16) -> MouseButton {
    match bit {
        0 => MouseButton::Left,
        1 => MouseButton::Right,
        2 => MouseButton::Middle,
        3 => MouseButton::Back,
        _ => MouseButton::Forward,
    }
}

/// Map a [`PointerPhase`] for touch input to [`TouchPhase`] (`Leave` is ignored for touch).
pub(crate) fn touch_phase(phase: PointerPhase) -> Option<TouchPhase> {
    match phase {
        PointerPhase::Down => Some(TouchPhase::Started),
        PointerPhase::Move => Some(TouchPhase::Moved),
        PointerPhase::Up => Some(TouchPhase::Ended),
        PointerPhase::Cancel => Some(TouchPhase::Cancelled),
        PointerPhase::Leave => None,
    }
}

/// Plain wheel data built from either a DOM `WheelEvent` or a popup `postMessage`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WheelData {
    pub dx: f64,
    pub dy: f64,
    /// DOM `WheelEvent.deltaMode`: `0` pixel, `1` line, `2` page.
    pub mode: u32,
    pub dpr: f64,
    pub time_ns: u64,
}

/// Convert a DOM wheel event into [`InputEventKind::MouseWheel`] (`+y` is up/away in the engine).
pub(crate) fn wheel_event_kind(data: &WheelData) -> InputEventKind {
    let dpr = sanitize_dpr(data.dpr).unwrap_or(1.0);
    let (unit, scale) = match data.mode {
        1 => (WheelUnit::Line, 1.0),
        2 => (WheelUnit::Page, 1.0),
        _ => (WheelUnit::Pixel, dpr),
    };
    let delta = ((data.dx * scale) as f32, (-data.dy * scale) as f32);
    InputEventKind::MouseWheel { delta, unit }
}

/// Plain keyboard data built from either a DOM `KeyboardEvent` or a popup `postMessage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeyData {
    pub down: bool,
    pub code: String,
    pub key: String,
    pub location: u32,
    pub repeat: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
    pub alt_graph: bool,
    pub composing: bool,
    pub time_ns: u64,
}

impl KeyData {
    /// Whether this event releases a Meta key (`LMeta` / `RMeta` or `key == "Meta"`).
    pub(crate) fn is_meta_release(&self, physical: KeyCode) -> bool {
        !self.down && (matches!(physical, KeyCode::LMeta | KeyCode::RMeta) || self.key == "Meta")
    }
}

/// Convert modifier booleans from a keyboard event into engine [`Modifiers`].
pub(crate) fn modifiers_from_data(data: &KeyData) -> Modifiers {
    const DOM_KEY_LOCATION_RIGHT: u32 = 2;
    let right = data.location == DOM_KEY_LOCATION_RIGHT;
    let mut m = Modifiers::NONE;
    let mut side = |down: bool, name: &str, l: Modifiers, r: Modifiers| {
        if down {
            m |= if right && data.key == name { r } else { l };
        }
    };
    side(data.shift, "Shift", Modifiers::LSHIFT, Modifiers::RSHIFT);
    side(data.ctrl, "Control", Modifiers::LCTRL, Modifiers::RCTRL);
    side(data.alt, "Alt", Modifiers::LALT, Modifiers::RALT);
    side(data.meta, "Meta", Modifiers::LMETA, Modifiers::RMETA);
    if data.caps_lock {
        m |= Modifiers::CAPS_LOCK;
    }
    if data.num_lock {
        m |= Modifiers::NUM_LOCK;
    }
    if data.alt_graph {
        m |= Modifiers::ALT_GRAPH;
    }
    m
}

/// Printable text emitted by a keydown, if any (mirrors `web_impls::text_for_key`).
pub(crate) fn text_for_key_data(data: &KeyData) -> Option<String> {
    if !data.down {
        return None;
    }
    if data.key != " " {
        character_key(&data.key)?;
    }
    if !data.alt_graph && (data.ctrl || data.meta) {
        return None;
    }
    Some(data.key.clone())
}

/// Whether `key` is a printable character (or short composed grapheme) rather than a named key.
pub(crate) fn character_key(key: &str) -> Option<&str> {
    if key.is_empty() || key == "Unidentified" || named_key(key).is_some() {
        return None;
    }
    let n = key.chars().count();
    if n == 1 {
        return Some(key);
    }
    let looks_named = key.chars().all(|c| c.is_ascii_alphanumeric());
    (n <= MAX_CHARACTER_KEY_CHARS && !looks_named).then_some(key)
}

/// Physical key from `KeyboardEvent.code` (layout-independent).
pub(crate) fn physical_key(code: &str) -> KeyCode {
    use KeyCode::*;
    if code.is_empty() || code == "Unidentified" {
        return Unknown;
    }
    if let Some(c) = code.strip_prefix("Key").and_then(single_char) {
        return letter(c);
    }
    if let Some(c) = code.strip_prefix("Digit").and_then(single_char) {
        return digit(c);
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        return KeyCode::function_key(n).unwrap_or(Unknown);
    }
    if let Some(rest) = code.strip_prefix("Numpad") {
        return match rest {
            "Add" => NumpadAdd,
            "Subtract" => NumpadSubtract,
            "Multiply" | "Star" => NumpadMultiply,
            "Divide" => NumpadDivide,
            "Enter" => NumpadEnter,
            "Decimal" => NumpadDecimal,
            "Equal" => NumpadEqual,
            "Comma" => NumpadComma,
            _ => single_char(rest).filter(char::is_ascii_digit).map_or(Unknown, numpad_digit),
        };
    }
    if let Some(n) = code.strip_prefix("Lang").and_then(|n| n.parse::<u8>().ok()) {
        return match n {
            1 => Lang1,
            2 => Lang2,
            3 => Lang3,
            4 => Lang4,
            5 => Lang5,
            _ => Unknown,
        };
    }
    match code {
        "ArrowUp" => Up,
        "ArrowDown" => Down,
        "ArrowLeft" => Left,
        "ArrowRight" => Right,
        "ShiftLeft" => LShift,
        "ShiftRight" => RShift,
        "ControlLeft" => LCtrl,
        "ControlRight" => RCtrl,
        "AltLeft" => LAlt,
        "AltRight" => RAlt,
        "MetaLeft" | "OSLeft" => LMeta,
        "MetaRight" | "OSRight" => RMeta,
        "Escape" => Escape,
        "Space" => Space,
        "Enter" => Enter,
        "Backspace" => Backspace,
        "Tab" => Tab,
        "Delete" => Delete,
        "Insert" => Insert,
        "Home" => Home,
        "End" => End,
        "PageUp" => PageUp,
        "PageDown" => PageDown,
        "CapsLock" => CapsLock,
        "ScrollLock" => ScrollLock,
        "NumLock" => NumLock,
        "Pause" => Pause,
        "Minus" => Minus,
        "Equal" => Equal,
        "BracketLeft" => LeftBracket,
        "BracketRight" => RightBracket,
        "Backslash" => Backslash,
        "Semicolon" => Semicolon,
        "Quote" => Apostrophe,
        "Comma" => Comma,
        "Period" => Period,
        "Slash" => Slash,
        "Backquote" => Grave,
        "IntlBackslash" => IntlBackslash,
        "IntlRo" => IntlRo,
        "IntlYen" => IntlYen,
        "PrintScreen" => PrintScreen,
        "ContextMenu" => ContextMenu,
        "Power" => Power,
        "Sleep" => Sleep,
        "WakeUp" => WakeUp,
        "Help" => Help,
        "MediaPlayPause" => MediaPlayPause,
        "MediaStop" => MediaStop,
        "MediaTrackNext" => MediaTrackNext,
        "MediaTrackPrevious" => MediaTrackPrevious,
        "MediaSelect" => MediaSelect,
        "Eject" => Eject,
        "AudioVolumeMute" | "VolumeMute" => AudioVolumeMute,
        "AudioVolumeUp" | "VolumeUp" => AudioVolumeUp,
        "AudioVolumeDown" | "VolumeDown" => AudioVolumeDown,
        "BrowserBack" => BrowserBack,
        "BrowserForward" => BrowserForward,
        "BrowserRefresh" => BrowserRefresh,
        "BrowserStop" => BrowserStop,
        "BrowserSearch" => BrowserSearch,
        "BrowserFavorites" => BrowserFavorites,
        "BrowserHome" => BrowserHome,
        "Undo" => Undo,
        "Cut" => Cut,
        "Copy" => Copy,
        "Paste" => Paste,
        "Find" => Find,
        "Again" => Again,
        "Select" => Select,
        "Fn" => Fn,
        _ => Unknown,
    }
}

/// Logical key from `KeyboardEvent.key`.
pub(crate) fn logical_key(key: &str) -> Key {
    if let Some(named) = named_key(key) {
        return Key::Named(named);
    }
    match character_key(key) {
        Some(c) => Key::character(c),
        None => Key::Unidentified,
    }
}

/// Build an [`InputEventKind::Key`] from plain [`KeyData`].
pub(crate) fn key_event_kind(data: &KeyData) -> (KeyCode, InputEventKind) {
    let physical = physical_key(&data.code);
    let kind = InputEventKind::Key {
        physical,
        logical: logical_key(&data.key),
        state: if data.down { ElementState::Pressed } else { ElementState::Released },
        repeat: data.down && data.repeat,
        mods: modifiers_from_data(data),
    };
    (physical, kind)
}

/// Decoded popup-to-opener message (minus the transferable `OffscreenCanvas`, carried separately).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PopupMessage {
    Surface { css: (f64, f64), dpr: f64 },
    Resized { css: (f64, f64), dpr: f64 },
    Pointer(PointerData),
    Wheel(WheelData),
    Key(KeyData),
    Composition { end: bool, data: String, time_ns: u64 },
    Focus(bool),
    Fullscreen(bool),
    PointerLock(bool),
    Closed,
    Error(String),
}

fn named_key(key: &str) -> Option<NamedKey> {
    use NamedKey::*;
    if let Some(n) = key.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        return NamedKey::function_key(n);
    }
    Some(match key {
        " " => Space,
        "Alt" => Alt,
        "AltGraph" => AltGraph,
        "CapsLock" => CapsLock,
        "Control" => Control,
        "Fn" => Fn,
        "OS" | "Meta" | "Super" | "Hyper" => Meta,
        "NumLock" => NumLock,
        "ScrollLock" => ScrollLock,
        "Shift" => Shift,
        "Enter" => Enter,
        "Tab" => Tab,
        "ArrowDown" => ArrowDown,
        "ArrowLeft" => ArrowLeft,
        "ArrowRight" => ArrowRight,
        "ArrowUp" => ArrowUp,
        "End" => End,
        "Home" => Home,
        "PageDown" => PageDown,
        "PageUp" => PageUp,
        "Backspace" => Backspace,
        "Delete" => Delete,
        "Insert" => Insert,
        "Clear" => Clear,
        "Escape" => Escape,
        "Pause" => Pause,
        "PrintScreen" => PrintScreen,
        "ContextMenu" => ContextMenu,
        "Help" => Help,
        "Copy" => Copy,
        "Cut" => Cut,
        "Paste" => Paste,
        "Undo" => Undo,
        "Redo" => Redo,
        "Find" => Find,
        "Select" => Select,
        "MediaPlayPause" => MediaPlayPause,
        "MediaStop" => MediaStop,
        "MediaTrackNext" => MediaTrackNext,
        "MediaTrackPrevious" => MediaTrackPrevious,
        "Eject" => Eject,
        "AudioVolumeMute" => AudioVolumeMute,
        "AudioVolumeUp" => AudioVolumeUp,
        "AudioVolumeDown" => AudioVolumeDown,
        "BrowserBack" => BrowserBack,
        "BrowserForward" => BrowserForward,
        "BrowserRefresh" => BrowserRefresh,
        "BrowserStop" => BrowserStop,
        "BrowserSearch" => BrowserSearch,
        "BrowserFavorites" => BrowserFavorites,
        "BrowserHome" => BrowserHome,
        "Power" => Power,
        "Sleep" => Sleep,
        "WakeUp" => WakeUp,
        "Dead" => Dead,
        "Process" => Process,
        _ => return None,
    })
}

fn single_char(s: &str) -> Option<char> {
    let mut it = s.chars();
    let c = it.next()?;
    it.next().is_none().then_some(c)
}

fn letter(c: char) -> KeyCode {
    use KeyCode::*;
    const LETTERS: [KeyCode; 26] = [A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z];
    let c = c.to_ascii_uppercase();
    if c.is_ascii_uppercase() { LETTERS[(c as u8 - b'A') as usize] } else { Unknown }
}

fn digit(c: char) -> KeyCode {
    use KeyCode::*;
    const DIGITS: [KeyCode; 10] = [Key0, Key1, Key2, Key3, Key4, Key5, Key6, Key7, Key8, Key9];
    c.to_digit(10).map_or(Unknown, |d| DIGITS[d as usize])
}

fn numpad_digit(c: char) -> KeyCode {
    use KeyCode::*;
    const DIGITS: [KeyCode; 10] = [Numpad0, Numpad1, Numpad2, Numpad3, Numpad4, Numpad5, Numpad6, Numpad7, Numpad8, Numpad9];
    c.to_digit(10).map_or(Unknown, |d| DIGITS[d as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_name_and_features_are_unique_and_keep_opener() {
        assert_eq!(popup_name(1), "efe-window-1");
        assert_eq!(popup_name(42), "efe-window-42");
        assert_ne!(popup_name(1), popup_name(2));
        let f = popup_features((320, 240));
        assert!(f.contains("width=320") && f.contains("height=240"), "{f}");
        assert!(!f.contains("noopener") && !f.contains("noreferrer"), "{f}");
        assert_eq!(popup_features((0, 0)), "popup=yes,width=1,height=1");
    }

    #[test]
    fn physical_size_scales_and_rejects_invalid_values() {
        assert_eq!(physical_size((320.0, 240.0), 1.0), Some((320, 240)));
        assert_eq!(physical_size((320.0, 240.0), 1.5), Some((480, 360)));
        assert_eq!(physical_size((100.4, 50.6), 2.0), Some((201, 101)));
        assert_eq!(physical_size((0.0, 240.0), 1.0), None);
        assert_eq!(physical_size((320.0, -1.0), 1.0), None);
        assert_eq!(physical_size((320.0, 240.0), 0.0), None);
        assert_eq!(physical_size((f64::NAN, 240.0), 1.0), None);
        assert_eq!(physical_size((320.0, 240.0), f64::INFINITY), None);
    }

    #[test]
    fn origin_validation_requires_exact_non_null_match() {
        assert!(validate_popup_origin("http://localhost:8080", "http://localhost:8080"));
        assert!(!validate_popup_origin("http://evil.example", "http://localhost:8080"));
        assert!(!validate_popup_origin("null", "null"));
        assert!(!validate_popup_origin("", ""));
        assert!(!validate_popup_origin("https://localhost:8080", "http://localhost:8080"));
    }

    #[test]
    fn activation_state_waits_opens_and_times_out() {
        assert_eq!(step_activation(false, 100, 1000), ActivationAction::Wait);
        assert_eq!(step_activation(true, 100, 1000), ActivationAction::Open);
        assert_eq!(step_activation(true, 2000, 1000), ActivationAction::Open);
        assert_eq!(step_activation(false, 1000, 1000), ActivationAction::Timeout);
        assert_eq!(step_activation(false, 1500, 1000), ActivationAction::Timeout);
    }

    #[test]
    fn pointer_conversion_scales_by_popup_dpr() {
        let data = PointerData {
            phase: PointerPhase::Move,
            pointer_type: "mouse".into(),
            pointer_id: 1,
            x: 10.5,
            y: 20.0,
            dx: -2.0,
            dy: 4.5,
            buttons: 1,
            dpr: 2.0,
            locked: true,
            time_ns: 99,
        };
        assert_eq!(pointer_coords(&data), ((21.0, 40.0), (-4.0, 9.0)));
        assert_eq!(mouse_button_for_bit(0), MouseButton::Left);
        assert_eq!(mouse_button_for_bit(1), MouseButton::Right);
        assert_eq!(mouse_button_for_bit(2), MouseButton::Middle);
        assert_eq!(mouse_button_for_bit(3), MouseButton::Back);
        assert_eq!(mouse_button_for_bit(4), MouseButton::Forward);
        assert_eq!(touch_phase(PointerPhase::Down), Some(TouchPhase::Started));
        assert_eq!(touch_phase(PointerPhase::Move), Some(TouchPhase::Moved));
        assert_eq!(touch_phase(PointerPhase::Up), Some(TouchPhase::Ended));
        assert_eq!(touch_phase(PointerPhase::Cancel), Some(TouchPhase::Cancelled));
        assert_eq!(touch_phase(PointerPhase::Leave), None);
    }

    #[test]
    fn wheel_conversion_flips_y_and_scales_pixel_mode_only() {
        let px = WheelData { dx: 10.0, dy: 20.0, mode: 0, dpr: 2.0, time_ns: 0 };
        assert_eq!(wheel_event_kind(&px), InputEventKind::MouseWheel { delta: (20.0, -40.0), unit: WheelUnit::Pixel });
        let line = WheelData { dx: 1.0, dy: -3.0, mode: 1, dpr: 2.0, time_ns: 0 };
        assert_eq!(wheel_event_kind(&line), InputEventKind::MouseWheel { delta: (1.0, 3.0), unit: WheelUnit::Line });
        let page = WheelData { dx: 0.0, dy: 1.0, mode: 2, dpr: 2.0, time_ns: 0 };
        assert_eq!(wheel_event_kind(&page), InputEventKind::MouseWheel { delta: (0.0, -1.0), unit: WheelUnit::Page });
    }

    #[test]
    fn key_conversion_and_text_rules_match_dom_semantics() {
        let key = KeyData {
            down: true,
            code: "KeyA".into(),
            key: "A".into(),
            location: 0,
            repeat: false,
            shift: true,
            ctrl: false,
            alt: false,
            meta: false,
            caps_lock: false,
            num_lock: true,
            alt_graph: false,
            composing: false,
            time_ns: 10,
        };
        let (phys, kind) = key_event_kind(&key);
        assert_eq!(phys, KeyCode::A);
        assert_eq!(
            kind,
            InputEventKind::Key {
                physical: KeyCode::A,
                logical: Key::character("A"),
                state: ElementState::Pressed,
                repeat: false,
                mods: Modifiers::LSHIFT | Modifiers::NUM_LOCK,
            }
        );
        assert_eq!(text_for_key_data(&key), Some("A".into()));

        let shortcut = KeyData { ctrl: true, ..key.clone() };
        assert_eq!(text_for_key_data(&shortcut), None);
        let altgr = KeyData { ctrl: true, alt_graph: true, key: "@".into(), ..key.clone() };
        assert_eq!(text_for_key_data(&altgr), Some("@".into()));
        let right_shift = KeyData { code: "ShiftRight".into(), key: "Shift".into(), location: 2, ..key.clone() };
        assert_eq!(modifiers_from_data(&right_shift), Modifiers::RSHIFT | Modifiers::NUM_LOCK);
        assert_eq!(text_for_key_data(&right_shift), None);
        let meta_up = KeyData { down: false, code: "MetaLeft".into(), key: "Meta".into(), ..key };
        assert!(meta_up.is_meta_release(KeyCode::LMeta));
    }

    #[test]
    fn canvas_resize_event_suspends_on_zero_and_reconfigures_on_restore() {
        let mut last = (0, 0);
        // Before the first non-zero layout, zero emits nothing.
        assert_eq!(canvas_resize_event(&mut last, 0, 0), None);
        assert_eq!(canvas_resize_event(&mut last, 0, 480), None);
        assert_eq!(canvas_resize_event(&mut last, 640, 480), Some((640, 480)));
        assert_eq!(canvas_resize_event(&mut last, 640, 480), None);
        // Collapsing to zero emits (0, 0) once and suppresses repeats.
        assert_eq!(canvas_resize_event(&mut last, 0, 480), Some((0, 0)));
        assert_eq!(canvas_resize_event(&mut last, 0, 0), None);
        // Restoring the exact previous size still emits so the surface reconfigures.
        assert_eq!(canvas_resize_event(&mut last, 640, 480), Some((640, 480)));
        assert_eq!(last, (640, 480));
    }
}
