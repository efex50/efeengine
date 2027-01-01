//! A "Debug menu" window (a separate OS window). F5 opens or closes it. Not available on the web
//! yet (`create_window` is unsupported there).
//!
//! Built only with the UI API (`view::*`, theme classes), so it looks the same on every backend:
//! a bordered panel with a header (title, FPS readout), a tab bar made of buttons (`tab` and
//! `tab-active` classes; there is no tab widget) and the tab's body.
//!
//! - **Logs**: the latest lines, oldest first and newest at the bottom, one row each, a rule between
//!   rows. The text is a read-only selectable text input (select and Ctrl+C work). A multi-line
//!   line, or one the backend reports does not fit the row (`ellipsize` + `Truncated`), shows cut
//!   with `...` and gets a separate button (`v`, then `^`) that shows all of it, wrapped. The
//!   "Auto scroll" checkbox and "Copy all" button sit in a toolbar row inside the Logs tab, above
//!   the log list. Auto scroll (on by default) keeps the view
//!   at the bottom; scrolling up turns it off, scrolling back to the bottom turns it on; while it
//!   is off nothing above the viewport moves (the ring buffer keeps its oldest lines meanwhile).
//! - **Edits**: [`setting_row`]s. First: the FPS limit (digits only, Enter applies it through
//!   `Commands::set_frame_rate`, 0 = unlimited; empty or invalid text falls back to the old value).
//!   Below it, when a [`efeengine_platform::fs::StorageInfo`] resource exists (`efeengine-storage` keeps one): where the
//!   saves go, whether the system may evict them, and usage / quota.
//! - **Scripts**: the state of scripts and mods, read-only. A summary (configured backend, whether
//!   the JIT is compiled in and how many modules run on it, the stats of the last run: lanes, write
//!   conflicts, spawn overflows, dropped events), then one two-line row per module slot: name
//!   (ellipsized like a log row), version, loaded / unloaded, JIT or interpreter, and a muted detail
//!   line (game module or mod package `id@version`, dependency count, budget used / total, memory
//!   page limit). The Backend row has the buttons Interpreter | Auto | JIT (the current one
//!   highlighted; `DebugMsg::SetBackend`, applied by an Update system through
//!   `Scripting::set_backend` and followed by an immediate refresh); without the `jit` feature it
//!   shows "JIT not compiled in (build with --jit)" instead. A hint line counts loaded mods that stay
//!   interpreted for lack of a `Grant::jit`. The data is a [`ScriptsInfo`] snapshot copied from `engine.scripting()` by an
//!   Update system at most twice a second, and only while the window shows this tab.
//!
//! - **Console**: a Büke REPL tab implemented in [`crate::console`] (input history with Up/Down,
//!   multi-line blocks with `...` prompt, built-in commands and `:` commands).
//!
//! - **Extra tabs**: other plugins add tabs with [`DebugExtraTabs`] (the in-game editor's "Editor"
//!   tab does): a title, a view function returning `El<DebugMsg>` and a wake check that says when
//!   the body must be rebuilt. The tab's widgets send [`DebugMsg::Ext`] messages (a tag plus any
//!   payload the plugin downcasts), read by the plugin's own systems from `cx.events::<DebugMsg>()`.
//!
//! Cost: the view runs only when something it shows changed (`UiView::when`: `DebugState`, the shown
//! FPS value, `ScriptsInfo`, a log tick bumped at most every 0.1 s when lines arrived) or one of its
//! widgets sent a message. With auto scroll on only the last 100 lines get rows.
//!
//! Keyboard: while the FPS field has focus the UI captures the keyboard (`UiCapture`, the engine's
//! input capture), so the game does not see the keys. Enter, Escape, a tab switch, a click
//! elsewhere and closing the window all end the focus (`UiTree::blur_window`).
//!
//! `engine.add_plugin(DebugMenuPlugin)` (after `UiPlugin`) installs a global logger that keeps
//! the last [`MAX_LINES`] lines and still forwards everything to the default logger, so
//! `global_info` and friends show up both in the terminal and in the window.

/// The menu on the fallback backend: the real engine loop (plugin, view, signals, capture) with
/// input events injected into the engine (its input filter feeds the backend), plus screenshots.
#[cfg(all(test, feature = "fallback"))]
mod fallback_tests;
mod log;
mod scripts;
mod shared;
mod systems;
#[cfg(test)]
mod tests;
mod views;

pub use crate::console::{ConsoleEntry, ConsoleState};
pub use crate::debug_types::{DebugMsg, DebugState, DebugTab, ExtMsg};
pub use log::MAX_LINES;
pub use scripts::ScriptsInfo;
pub use shared::{DebugExtraTabs, DebugWindow, ExtraTab, Fps, setting_row};
pub use systems::DebugMenuPlugin;
#[cfg(test)]
pub(crate) use tests::serial;
#[cfg(all(test, feature = "editor"))]
pub(crate) use views::VIEW_RUNS;
