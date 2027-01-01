//! Systems and plugin wiring for the debug menu.

use efeengine_core::input::{InputEventKind, WindowEvent};
use efeengine_core::log::{NewDefaultLogger, set_global_logger};
use efeengine_core::prelude::*;
use efeengine_core::window::WindowDesc;
use efeengine_platform::fs::StorageInfo;

use super::log::{Capture, HOLD, lines};
use super::scripts::{self, ScriptsInfo, refresh_scripts};
use super::shared::{DebugExtraTabs, DebugWindow, Fps};
use super::views::{extra_wake, view};
use crate::console::{self, ConsoleState, console_update};
use crate::debug_types::{DebugMsg, DebugState};
use crate::view::*;
use crate::{Layer, UiTree, UiViews};

/// `s` without everything that is not an ASCII digit.
pub(super) fn digits_only(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

/// The frame-rate cap a submitted text means: digits only, 0 = unlimited. Empty text, anything
/// else and numbers that do not fit give `None` (the field then falls back to the old value).
pub(super) fn parse_limit(s: &str) -> Option<u32> {
    let t = s.trim();
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    t.parse().ok()
}

fn menu_update(cx: &mut Ctx) {
    let msgs: Vec<DebugMsg> = cx.events::<DebugMsg>().iter().cloned().collect();
    // A backend switch: applied here (between frames, `Ctx` has the scripting), then the snapshot
    // is read at once so the module rows show the new JIT state without waiting for the timer.
    if let Some(b) = msgs.iter().rev().find_map(|m| if let DebugMsg::SetBackend(b) = m { Some(*b) } else { None }) {
        let jit = cx.scripting.jit_config();
        cx.scripting.set_backend(b, jit);
        refresh_scripts(cx);
    }
    // Escape leaves the field even when no widget saw it (the key is captured by the UI while a
    // text input has focus, but the raw input still reports it).
    let escape = cx.input.just_pressed(KeyCode::Escape);
    let mut blur = false;
    let mut apply_fps = None;
    // `get_mut` stamps the resource changed, and that wakes the view: only take it when there is
    // something to write.
    let esc_blur = escape && cx.resources.get::<DebugState>().is_some_and(|s| s.fps_focused);
    if (esc_blur || !msgs.is_empty())
        && let Some(st) = cx.resources.get_mut::<DebugState>()
    {
        if escape && st.fps_focused {
            st.fps_text = st.fps_limit.to_string();
            st.fps_focused = false;
            blur = true;
        }
        for m in msgs {
            match m {
                DebugMsg::Tab(t) => {
                    st.tab = t;
                    // Switching tabs ends any edit: keys go back to the game.
                    st.fps_text = st.fps_limit.to_string();
                    st.fps_focused = false;
                    blur = true;
                }
                DebugMsg::Toggle(id) => {
                    if !st.expanded.remove(&id) {
                        st.expanded.insert(id);
                    } else {
                        // Collapsed again: the new one-line text reports whether it is cut at the
                        // width the window has now.
                        st.truncated.remove(&id);
                    }
                }
                DebugMsg::CopyAll => {
                    let all =
                        lines().lock().map(|s| s.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
                    let _ = efeengine_core::clipboard::set_clipboard_text(&all);
                }
                DebugMsg::AutoScroll(on) | DebugMsg::Scrolled(on) => st.auto_scroll = on,
                DebugMsg::Truncated(id, cut) => {
                    if cut {
                        st.truncated.insert(id);
                    } else {
                        st.truncated.remove(&id);
                    }
                }
                DebugMsg::FpsInput(t) => st.fps_text = digits_only(&t),
                DebugMsg::FpsSubmit(t) => {
                    // Empty or invalid: the old value stays.
                    if let Some(n) = parse_limit(&t) {
                        st.fps_limit = n;
                        apply_fps = Some(n);
                    }
                    st.fps_text = st.fps_limit.to_string();
                    st.fps_focused = false;
                    blur = true;
                }
                DebugMsg::SetBackend(_)
                | DebugMsg::Ext(_)
                | DebugMsg::ConsoleInput(_)
                | DebugMsg::ConsoleSubmit(_)
                | DebugMsg::ConsoleFocus(_) => {} // (console: `console_update`) // applied above / read by the plugin
                DebugMsg::FpsFocus(on) => {
                    st.fps_focused = on;
                    if !on {
                        // Focus lost without Enter (a click elsewhere): the edit is dropped.
                        st.fps_text = st.fps_limit.to_string();
                    }
                }
            }
        }
    }
    if let Some(st) = cx.resources.get::<DebugState>() {
        // Auto scroll off: keep the oldest lines, so nothing above the viewport shifts.
        HOLD.store(!st.auto_scroll, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(oldest) = lines().lock().ok().and_then(|s| s.lines.front().map(|l| l.id))
        && cx.resources.get::<DebugState>().is_some_and(|st| st.truncated.iter().any(|id| *id < oldest))
        && let Some(st) = cx.resources.get_mut::<DebugState>()
    {
        st.truncated.retain(|id| *id >= oldest);
    }
    if let Some(n) = apply_fps {
        // The engine's own frame-rate path; 0 (not a positive rate) removes the cap.
        cx.commands.set_frame_rate(n as f32);
    }
    if blur {
        let window = cx.resources.get::<DebugWindow>().and_then(|w| w.0);
        if let Some(tree) = cx.resources.get_mut::<UiTree>() {
            match window {
                Some(id) => tree.blur_window(u32::from(id)),
                None => tree.blur(),
            }
        }
    }
}

fn fps_update(cx: &mut Ctx) {
    let dt = cx.time.delta();
    if dt <= 0.0 {
        return;
    }
    let k = 1.0 - (-2.0 * dt).exp();
    let Some(avg) = cx.resources.get_mut::<FpsSmooth>() else { return };
    avg.0 = if avg.0 <= 0.0 { 1.0 / dt } else { avg.0 + (1.0 / dt - avg.0) * k };
    let now = avg.0;
    // `Fps` is written only when the shown (rounded) value changes: every write wakes the view.
    if cx.resources.get::<Fps>().is_some_and(|f| f.0.round() != now.round())
        && let Some(f) = cx.resources.get_mut::<Fps>()
    {
        f.0 = now;
    }
}

/// The unrounded smoothed FPS (private; [`Fps`] follows it when the rounded value changes).
#[derive(Default)]
struct FpsSmooth(f32);

/// Bumped when new log lines arrived, at most [`LOG_REFRESH`] seconds apart: the view's wake-up for
/// the log (a burst of lines is one rebuild, not one per line).
#[derive(Default)]
struct LogTick(u64);

/// The shortest time between two log-driven rebuilds of the view.
const LOG_REFRESH: f32 = 0.1;

struct LogWatch {
    /// `Store::next_id` at the last bump.
    seen: u64,
    /// Seconds since the last bump (infinite at the start: the first line shows at once).
    since: f32,
}

fn log_update(cx: &mut Ctx) {
    let dt = cx.time.delta();
    let next = lines().lock().map_or(0, |s| s.next_id);
    let Some(w) = cx.resources.get_mut::<LogWatch>() else { return };
    w.since = (w.since + dt).min(1.0e6);
    if next == w.seen || w.since < LOG_REFRESH {
        return;
    }
    w.seen = next;
    w.since = 0.0;
    if let Some(t) = cx.resources.get_mut::<LogTick>() {
        t.0 += 1;
    }
}

fn set_shown(cx: &mut Ctx, on: bool) {
    if let Some(views) = cx.resources.get_mut::<UiViews>() {
        views.set_enabled("debug_menu", on);
    }
}

/// F5 opens or closes the window (the raw input, so it works behind a modal menu too). A close
/// button on the window itself closes it as well: the engine removes it and sends `Closed`.
fn window_update(cx: &mut Ctx) {
    let Some(open) = cx.resources.get::<DebugWindow>().map(|w| w.0) else { return };
    let closed = open.is_some_and(|id| {
        cx.input.events().iter().any(|e| e.window == id && matches!(e.kind, InputEventKind::Window(WindowEvent::Closed)))
    });
    let mut now = if closed { None } else { open };
    if cx.input.just_pressed(KeyCode::F5) {
        now = match now {
            Some(id) => {
                cx.commands.close_window(id);
                None
            }
            None => Some(cx.commands.create_window(WindowDesc::new("Debug menu").size(640, 600))),
        };
    }
    if now != open {
        if let Some(w) = cx.resources.get_mut::<DebugWindow>() {
            w.0 = now;
        }
        // A closed window takes its focused fields with it: no stale "editing" state.
        if let Some(st) = cx.resources.get_mut::<DebugState>() {
            st.fps_focused = false;
            st.fps_text = st.fps_limit.to_string();
        }
        if cx.resources.get::<ConsoleState>().is_some_and(|c| c.focused)
            && let Some(c) = cx.resources.get_mut::<ConsoleState>()
        {
            c.focused = false;
        }
        set_shown(cx, now.is_some());
    }
}

/// The view rebuilds its layer from the fixed `Layer` every frame, so the window is put on the
/// layer afterwards (after `ui_view`, before `ui_sync`).
fn place(cx: &mut Ctx) {
    let Some(id) = cx.resources.get::<DebugWindow>().and_then(|w| w.0) else { return };
    if let Some(tree) = cx.resources.get_mut::<UiTree>() {
        tree.layer_in(u32::from(id), "debug_menu", layer());
    }
}

fn layer() -> Layer {
    Layer::fill(50)
}

/// Adds the Debug menu window. Add it after `UiPlugin`. Hidden until F5 is pressed.
pub struct DebugMenuPlugin;

impl Plugin for DebugMenuPlugin {
    fn build(&self, engine: &mut Engine) {
        // Once per process: another plugin instance (tests, a second engine) must not wrap the
        // logger again.
        static LOGGER: std::sync::Once = std::sync::Once::new();
        LOGGER.call_once(|| set_global_logger(Box::new(Capture(Box::new(NewDefaultLogger())))));
        // The engine has a logger of its own (`Engine::logger`): script and mod `engine.log`
        // lines, the mod load report and `Message::Say` go through it, not through the global
        // one. Wrap it too, once per engine.
        let previous = std::mem::replace(&mut engine.logger, Box::new(NewDefaultLogger()));
        engine.logger = Box::new(Capture(previous));
        // The FPS field starts at the engine's current cap (None or invalid = unlimited = 0).
        let limit = engine.config().max_fps.filter(|f| f.is_finite() && *f > 0.0).map_or(0, |f| f.round() as u32);
        engine.insert_resource(Fps::default());
        engine.insert_resource(FpsSmooth::default());
        engine.insert_resource(LogTick::default());
        engine.insert_resource(LogWatch { seen: lines().lock().map_or(0, |s| s.next_id), since: f32::INFINITY });
        engine.add_system(Stage::Update, log_update).name("debug_menu_log");
        engine.insert_resource(DebugState::with_limit(limit));
        let console_state = match console::register(engine) {
            Some(host) => ConsoleState::with_host(host),
            None => ConsoleState::default(),
        };
        engine.insert_resource(console_state);
        engine.add_system(Stage::Update, console_update).name("debug_menu_console");
        scripts::install(engine);
        engine.add_system(Stage::Update, menu_update).order(order::EARLY).name("debug_menu_update");
        engine.add_system(Stage::Update, fps_update).name("debug_menu_fps");
        engine.insert_resource(DebugExtraTabs::default());
        engine.insert_resource(DebugWindow::default());
        engine.add_system(Stage::Update, window_update).order(order::EARLY).name("debug_menu_window");
        engine.add_system(Stage::PostUpdate, place).order(order::LATE + 12).name("debug_menu_place");
        engine
            .add_plugin(
                // Only what the view shows wakes it (plus its first run and its own messages).
                UiView::with("debug_menu", view).layer(layer()).enabled(false).when(
                    changed::<DebugState>()
                        .or(changed::<Fps>())
                        .or(changed::<ScriptsInfo>())
                        .or(changed::<ConsoleState>())
                        .or(changed::<LogTick>())
                        .or(changed::<StorageInfo>())
                        .or(extra_wake()),
                ),
            )
            .expect("debug menu view");
    }
}
