//! Platform-neutral input events.
//!
//! Conventions (identical on every backend):
//! - Positions and deltas are physical pixels, origin top-left of the
//!   window/canvas, y down.
//! - Wheel: `+y` = scroll up / away from the user, `+x` = right.
//! - `repeat` is always `false` for `Released`.
//! - `timestamp_ns` is monotonic nanoseconds with a platform-defined origin
//!   (never wall-clock); comparable only within one run.

use super::keys::{ElementState, Key, KeyCode, Modifiers, MouseButton};

/// Identifies a window of the engine. `WindowId::MAIN` (0) is the window the engine was created
/// with; others come from `Engine::create_window` / `Commands::create_window` (1, 2, ...,
/// never reused).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct WindowId(pub u32);

impl WindowId {
    /// The main window. Events without a window (touch) use this.
    pub const MAIN: WindowId = WindowId(0);

    pub fn is_main(self) -> bool {
        self.0 == 0
    }
}

impl From<WindowId> for u32 {
    fn from(w: WindowId) -> u32 {
        w.0
    }
}

impl From<u32> for WindowId {
    fn from(w: u32) -> WindowId {
        WindowId(w)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InputEvent {
    pub timestamp_ns: u64,
    pub window: WindowId,
    pub kind: InputEventKind,
    /// Set by the engine when an [`InputFilter`](super::InputFilter) answered `Captured`
    /// (a UI consumed it). Captured events still reach `InputState` (raw queries), but
    /// `game_input()` ignores them. Always `false` from backends and `new` / `with_time`.
    pub captured: bool,
}

impl InputEvent {
    /// Timestamp 0, main window. Mostly for tests.
    pub fn new(kind: InputEventKind) -> Self {
        Self { timestamp_ns: 0, window: WindowId::MAIN, kind, captured: false }
    }

    pub fn with_time(kind: InputEventKind, timestamp_ns: u64, window: WindowId) -> Self {
        Self { timestamp_ns, window, kind, captured: false }
    }
}

impl From<InputEventKind> for InputEvent {
    fn from(kind: InputEventKind) -> Self {
        InputEvent::new(kind)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputEventKind {
    Key {
        physical: KeyCode,
        logical: Key,
        state: ElementState,
        repeat: bool,
        mods: Modifiers,
    },
    Text(String),
    /// IME composition in progress (`text` is the preedit string, empty when the composition
    /// ended or was cancelled; `cursor` / `len` select the part being edited, in characters).
    /// The committed text arrives as `Text`. Not folded into `InputState::text()`.
    TextEditing {
        text: String,
        cursor: i32,
        len: i32,
    },
    MouseMotion {
        pos: (f32, f32),
        delta: (f32, f32),
    },
    MouseButton {
        button: MouseButton,
        state: ElementState,
        pos: (f32, f32),
    },
    MouseWheel {
        delta: (f32, f32),
        unit: WheelUnit,
    },
    Touch {
        id: u64,
        phase: TouchPhase,
        pos: (f32, f32),
    },
    Window(WindowEvent),
}

impl InputEventKind {
    pub fn key(physical: KeyCode, logical: Key, state: ElementState, repeat: bool, mods: Modifiers) -> Self {
        InputEventKind::Key { physical, logical, state, repeat, mods }
    }

    /// Non-repeat press with unidentified logical key and no modifiers.
    pub fn key_pressed(physical: KeyCode) -> Self {
        Self::key(physical, Key::Unidentified, ElementState::Pressed, false, Modifiers::NONE)
    }

    /// Release with unidentified logical key and no modifiers.
    pub fn key_released(physical: KeyCode) -> Self {
        Self::key(physical, Key::Unidentified, ElementState::Released, false, Modifiers::NONE)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowEvent {
    /// Physical pixels.
    Resized {
        width: u32,
        height: u32,
    },
    ScaleFactorChanged {
        scale: f64,
    },
    Focused(bool),
    /// The user asked to close the window. For the main window the engine shuts down; a
    /// secondary window is removed by the engine right after (a `Closed` event follows).
    CloseRequested,
    /// A window was opened (`Engine::create_window` / `Commands::create_window`). The event's
    /// `window` is the new id; `Resized` and `ScaleFactorChanged` follow on the first poll.
    Created,
    /// A secondary window was removed (closed by the user or by `close_window`). Its camera
    /// and UI layers no longer render anywhere.
    Closed,
    /// The window entered or left fullscreen (also when the user left it with the browser's Esc
    /// or the window manager, not only through `set_fullscreen`).
    FullscreenChanged(bool),
    /// The window was minimized or hidden (`true`), or restored / shown again (`false`). On the web: the tab's
    /// `document.visibilitychange`.
    Hidden(bool),
    /// Pointer lock (relative mouse mode natively, `requestPointerLock` on the web) was actually
    /// entered (`true`) or left (`false`) on this event's `window`. Fired once per real change,
    /// including browser Esc release (no key event on the web) and native focus loss, and never
    /// echoed for a no-op request. The request of `set_cursor_grab(true)` stays: the next click (web) or
    /// the return of focus (native) locks again, unless the game calls `set_cursor_grab(false)`.
    PointerLockChanged(bool),
    /// Insets of cutouts and system bars changed (`[left, top, right, bottom]` in physical pixels).
    /// Emitted on Android only.
    SafeAreaChanged {
        insets: [f32; 4],
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WheelUnit {
    Line,
    Pixel,
    Page,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TouchPhase {
    Started,
    Moved,
    Ended,
    Cancelled,
}
