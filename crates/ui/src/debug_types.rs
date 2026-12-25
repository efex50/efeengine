//! Shared types between `debug_menu` and `console`, kept in a lower module so the crate's
//! internal module graph stays acyclic (`debug_types` <- `console` <- `debug_menu`).

use std::any::Any;
use std::collections::HashSet;
use std::sync::Arc;

use efeengine_core::scripting::ScriptBackend;

/// Name of the Debug menu `UiView`.
pub(crate) const DEBUG_MENU_VIEW: &str = "debug_menu";

/// The tabs of the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DebugTab {
    /// The captured log lines.
    #[default]
    Logs,
    /// Settings, one `setting_row` each.
    Edits,
    /// Scripts, mods and the JIT (read-only, a `ScriptsInfo` snapshot).
    Scripts,
    /// The Büke REPL: input line, multi-line prompt and scrollable history (`ConsoleState`).
    Console,
    /// A tab added through `DebugExtraTabs`, by its id.
    Extra(&'static str),
}

/// A message from an extra tab: a tag naming the plugin and a payload only that plugin knows.
/// Two messages are equal when they are the same message value (`Arc` identity), which is all the
/// view layer needs to tell "unchanged" apart.
#[derive(Clone)]
pub struct ExtMsg {
    pub tag: &'static str,
    payload: Arc<dyn Any + Send + Sync>,
}

impl ExtMsg {
    pub fn new<T: Any + Send + Sync>(tag: &'static str, payload: T) -> Self {
        ExtMsg { tag, payload: Arc::new(payload) }
    }
    /// The payload as `T`, if that is what it is.
    pub fn payload<T: Any>(&self) -> Option<&T> {
        self.payload.downcast_ref::<T>()
    }
}

impl std::fmt::Debug for ExtMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ExtMsg({})", self.tag)
    }
}

impl PartialEq for ExtMsg {
    fn eq(&self, other: &Self) -> bool {
        self.tag == other.tag && Arc::ptr_eq(&self.payload, &other.payload)
    }
}

/// What the widgets send.
#[derive(Clone, Debug, PartialEq)]
pub enum DebugMsg {
    Tab(DebugTab),
    /// Expand or collapse a long log line.
    Toggle(u64),
    CopyAll,
    /// The Auto scroll checkbox.
    AutoScroll(bool),
    /// The user scrolled the log: `true` at the bottom. Away from the bottom turns auto scroll off,
    /// back to the bottom turns it on.
    Scrolled(bool),
    /// A collapsed line does not fit its row (`true`) or fits.
    Truncated(u64, bool),
    /// The FPS limit field changed (every edit; the update keeps digits only).
    FpsInput(String),
    /// Enter in the FPS limit field.
    FpsSubmit(String),
    /// The FPS limit field gained or lost keyboard focus.
    FpsFocus(bool),
    /// The Console input line changed (every edit).
    ConsoleInput(String),
    /// Enter in the Console input line.
    ConsoleSubmit(String),
    /// The Console input line gained or lost keyboard focus.
    ConsoleFocus(bool),
    /// A backend button of the Scripts tab: switch the scripting backend (applied by `menu_update`).
    SetBackend(ScriptBackend),
    /// A widget of an extra tab (see `DebugExtraTabs`); the owning plugin reads it.
    Ext(ExtMsg),
}

/// What the window remembers. A resource.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugState {
    pub expanded: HashSet<u64>,
    pub tab: DebugTab,
    /// The log view stays at the bottom while lines arrive. On by default.
    pub auto_scroll: bool,
    /// Log lines (by id) whose one-line text is cut: they get an expand button.
    pub truncated: HashSet<u64>,
    /// The text of the FPS limit field (digits only).
    pub fps_text: String,
    /// The frame-rate cap last applied (0 = unlimited). The engine's own value when the plugin
    /// was built (60 by default).
    pub fps_limit: u32,
    /// The FPS limit field has keyboard focus (so Escape means "leave it").
    pub fps_focused: bool,
}

impl Default for DebugState {
    fn default() -> Self {
        DebugState {
            expanded: HashSet::new(),
            tab: DebugTab::Logs,
            auto_scroll: true,
            truncated: HashSet::new(),
            fps_text: "60".into(),
            fps_limit: 60,
            fps_focused: false,
        }
    }
}

impl DebugState {
    /// A state whose FPS field starts at `limit` (0 = unlimited).
    pub fn with_limit(limit: u32) -> Self {
        DebugState { fps_text: limit.to_string(), fps_limit: limit, ..Default::default() }
    }
}
