//! Unit tests for the debug menu.

use efeengine_core::input::{InputEventKind, WindowId};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{ScriptBackend, Scripting};
use efeengine_platform::fs::{Persistence, StorageInfo};

use super::log::{HOLD, MAX_LINES, lines, push};
use super::scripts::ScriptsInfo;
use super::shared::setting_row;
use super::systems::{DebugMenuPlugin, digits_only, parse_limit};
use super::views::{PINNED_ROWS, VIEW_RUNS};
use crate::debug_types::{DebugMsg, DebugState, DebugTab};
use crate::view::{El, button};
use crate::{Layer, UiTree, UiViews};

/// The log store is one global: tests that look at it take this lock (kept until the test thread
/// ends) and start from an empty store.
pub(crate) fn serial() {
    use std::sync::{Mutex, MutexGuard};
    static LOCK: Mutex<()> = Mutex::new(());
    thread_local! {
        static GUARD: std::cell::RefCell<Option<MutexGuard<'static, ()>>> = const { std::cell::RefCell::new(None) };
    }
    GUARD.with(|g| {
        let mut g = g.borrow_mut();
        if g.is_none() {
            *g = Some(LOCK.lock().unwrap_or_else(|e| e.into_inner()));
            HOLD.store(false, std::sync::atomic::Ordering::Relaxed);
            if let Ok(mut s) = lines().lock() {
                s.lines.clear();
            }
        }
    });
}

/// A tiny module (one exported function), for the Scripts tab tests.
pub(super) fn tiny_module() -> Vec<u8> {
    use efeengine_core::efevm::ValType::I64;
    use efeengine_core::efevm::{FuncType, FunctionBuilder, ModuleBuilder};
    let mut mb = ModuleBuilder::new();
    let mut f = FunctionBuilder::new(4);
    f.const_i64(1, 7);
    f.ret(1);
    let id = mb.add_func(FuncType::new([], [I64]), f);
    mb.export_func("entry", id);
    mb.finish().unwrap().encode()
}

use crate::testing::UiTest;
use crate::{NodeKind, UiSignalKind, UiValue};
use efeengine_core::input::{ElementState, InputEvent, Key, Modifiers, NamedKey};

const FPS_INPUT: &str = "debug_menu/edits/fps/input";

fn menu() -> UiTest {
    serial();
    let mut t = UiTest::new(|e| {
        e.add_plugin(DebugMenuPlugin).expect("debug menu");
    });
    t.resource_mut::<UiViews>().set_enabled("debug_menu", true);
    t.step(2);
    t
}

fn view_runs() -> usize {
    VIEW_RUNS.load(std::sync::atomic::Ordering::Relaxed)
}

#[test]
fn an_idle_window_does_not_run_the_view() {
    let mut t = menu();
    log("one line");
    t.step(30);
    let before = view_runs();
    t.step(180);
    assert_eq!(view_runs(), before, "no new lines, no state change: the view stays asleep");
    // ... and wakes for a change of state or a new line
    edits(&mut t);
    assert!(view_runs() > before);
    let b = view_runs();
    log("a new line");
    t.step(10);
    assert!(view_runs() > b);
    assert!(t.ui().find("debug_menu/log_scroll").is_none() || t.ui().find("debug_menu/edits").is_some());
}

#[test]
fn a_burst_of_lines_is_a_few_rebuilds_a_second() {
    let mut t = menu();
    log("first");
    t.step(30);
    let before = view_runs();
    for f in 0..60 {
        for i in 0..50 {
            push("", &format!("burst {f}/{i}"));
        }
        t.step(1);
    }
    let runs = view_runs() - before;
    assert!((1..=11).contains(&runs), "60 frames (1 s) of 50 lines each: {runs} rebuilds");
    // the last line shows up once the burst ends
    t.step(10);
    let last = lines().lock().unwrap().lines.back().unwrap().id;
    assert!(t.ui().find(&key(last, "text")).is_some());
}

#[test]
fn auto_scroll_builds_only_the_last_rows_and_off_shows_all_held_lines() {
    let mut t = menu();
    for i in 0..150 {
        push("", &format!("row {i}"));
    }
    t.step(10);
    let (first, end) = {
        let s = lines().lock().unwrap();
        (s.lines.front().unwrap().id, s.next_id)
    };
    let rows = |t: &UiTest| (first..end).filter(|i| t.ui().find(&key(*i, "text")).is_some()).count();
    assert!(rows(&t) <= PINNED_ROWS, "{} rows", rows(&t));
    assert!(t.ui().find(&key(first, "text")).is_none());
    t.set_checked("debug_menu/auto_scroll", false);
    t.step(3);
    assert_eq!(rows(&t), 150);
}

/// Milliseconds per frame of `run_frames` with the window open on the Logs tab, `fill` lines in
/// the log, `per_frame` new lines every frame, 300 frames (`open` false: the window is closed, the
/// engine's own floor).
fn bench(fill: usize, per_frame: usize, open: bool) -> f64 {
    serial();
    let mut t = UiTest::new(|e| {
        e.add_plugin(DebugMenuPlugin).expect("debug menu");
    });
    t.resource_mut::<UiViews>().set_enabled("debug_menu", open);
    for i in 0..fill {
        push("", &format!("fill line {i} with some text to make it a realistic log row"));
    }
    t.step(10);
    let start = std::time::Instant::now();
    for f in 0..300 {
        for i in 0..per_frame {
            push("", &format!("spam {f}/{i} with some text to make it a realistic log row"));
        }
        t.step(1);
    }
    start.elapsed().as_secs_f64() * 1000.0 / 300.0
}

#[test]
#[ignore = "benchmark: run in release with --nocapture"]
fn bench_the_log_view() {
    let floor = bench(200, 0, false);
    println!("closed window (engine floor): {floor:.3} ms/frame");
    for (fill, n) in [(200, 0), (200, 5), (200, 50), (1000, 0), (1000, 5), (1000, 50)] {
        println!("fill {fill:4} new/frame {n:2}: {:.3} ms/frame", bench(fill, n, true));
    }
}

/// Pushes a unique log line and returns its id.
fn log(text: &str) -> u64 {
    push("", text);
    lines().lock().unwrap().lines.iter().rev().find(|l| l.text.ends_with(text)).expect("line").id
}

fn key(id: u64, leaf: &str) -> String {
    format!("debug_menu/log_scroll/log{id}/row/{leaf}")
}

fn edits(t: &mut UiTest) {
    t.click("debug_menu/tab_edits");
    t.step(2);
}

fn focus_fps(t: &mut UiTest) {
    t.focus(FPS_INPUT, true);
    t.step(1);
    assert!(t.capture().keyboard, "a focused field captures the keyboard");
    assert!(t.resource::<DebugState>().fps_focused);
}

#[test]
fn storage_is_shown_when_something_keeps_it() {
    use efeengine_platform::fs::Estimate;
    let mut t = menu();
    edits(&mut t);
    assert!(t.ui().find("debug_menu/edits/storage").is_none());
    let mut info = StorageInfo { persistence: Persistence::Opfs, eviction_protected: false, estimate: None };
    t.engine.insert_resource(info);
    t.step(2);
    assert_eq!(t.text("debug_menu/edits/storage/value"), "OPFS, may be evicted");
    assert_eq!(t.text("debug_menu/edits/usage/value"), "unknown");
    info.eviction_protected = true;
    info.estimate = Some(Estimate { used: 3 << 19, quota: Some(10 << 30) });
    *t.resource_mut::<StorageInfo>() = info;
    t.step(2);
    assert_eq!(t.text("debug_menu/edits/storage/value"), "OPFS, protected");
    assert_eq!(t.text("debug_menu/edits/usage/value"), "1.5 MiB of 10.0 GiB");
}

#[test]
fn the_view_builds_for_both_tabs() {
    let mut t = menu();
    // header, tab bar, rule lines
    assert_eq!(t.text("debug_menu/title"), "Debug Menu");
    assert!(t.text("debug_menu/fps").ends_with(" fps"));
    for k in ["tab_logs", "tab_edits", "copy_all", "sep_header", "sep_tabs", "log_scroll"] {
        assert!(t.ui().find(&format!("debug_menu/{k}")).is_some(), "Logs tab has `{k}`");
    }
    let logs = t.id("debug_menu/tab_logs");
    let edits_tab = t.id("debug_menu/tab_edits");
    assert!(t.ui().has_class(logs, "tab-active") && t.ui().has_class(logs, "tab"));
    assert!(t.ui().has_class(edits_tab, "tab") && !t.ui().has_class(edits_tab, "tab-active"));
    assert!(t.ui().find("debug_menu/edits").is_none());

    edits(&mut t);
    assert_eq!(t.resource::<DebugState>().tab, DebugTab::Edits);
    assert!(t.ui().has_class(t.id("debug_menu/tab_edits"), "tab-active"));
    assert!(!t.ui().has_class(t.id("debug_menu/tab_logs"), "tab-active"));
    assert_eq!(t.text("debug_menu/edits/fps/label"), "Fps limit here (0=infinite)");
    assert_eq!(t.text(FPS_INPUT), t.resource::<DebugState>().fps_limit.to_string());
    assert!(t.ui().find("debug_menu/log_scroll").is_none() && t.ui().find("debug_menu/copy_all").is_none());
    assert!(t.ui().has_class(t.id(FPS_INPUT), "wire-field"));

    t.click("debug_menu/tab_logs");
    t.step(2);
    assert!(t.ui().find("debug_menu/log_scroll").is_some() && t.ui().find(FPS_INPUT).is_none());
}

#[test]
fn logs_toolbar_is_in_logs_tab_not_in_tab_bar() {
    let mut t = menu();
    let tabs_bar = t.ui().parent(t.id("debug_menu/tab_logs")).expect("main tab bar");
    let auto_scroll = t.id("debug_menu/auto_scroll");
    let copy_all = t.id("debug_menu/copy_all");
    let sep_toolbar = t.id("debug_menu/sep_logs_toolbar");
    let log_scroll = t.id("debug_menu/log_scroll");

    // Main tab bar holds only the tabs, vertical separators, and trailing fill spacer.
    let bar_children: Vec<_> = t.ui().children(tabs_bar).to_vec();
    assert!(bar_children.contains(&t.id("debug_menu/tab_logs")));
    assert!(bar_children.contains(&t.id("debug_menu/tab_edits")));
    assert!(bar_children.contains(&t.id("debug_menu/tab_scripts")));
    assert!(!bar_children.contains(&auto_scroll));
    assert!(!bar_children.contains(&copy_all));
    assert_eq!(bar_children.len(), 9);

    // Auto scroll and Copy all sit together in the Logs toolbar row above the separator and log_scroll.
    let toolbar = t.ui().parent(auto_scroll).expect("logs toolbar");
    assert_eq!(t.ui().parent(copy_all), Some(toolbar));
    assert_ne!(toolbar, tabs_bar);
    assert!(t.ui().has_class(toolbar, "wire-row"));
    let logs_body = t.ui().parent(toolbar).expect("logs body column");
    assert_eq!(t.ui().children(logs_body), [toolbar, sep_toolbar, log_scroll].as_slice());

    // Absent on the Edits tab.
    edits(&mut t);
    assert!(t.ui().find("debug_menu/auto_scroll").is_none());
    assert!(t.ui().find("debug_menu/copy_all").is_none());
    assert!(t.ui().find("debug_menu/sep_logs_toolbar").is_none());

    // Present again when returning to Logs, still outside the main tab bar.
    t.click("debug_menu/tab_logs");
    t.step(2);
    let tabs_bar = t.ui().parent(t.id("debug_menu/tab_logs")).expect("main tab bar");
    let auto_scroll = t.id("debug_menu/auto_scroll");
    let copy_all = t.id("debug_menu/copy_all");
    assert!(!t.ui().children(tabs_bar).contains(&auto_scroll));
    assert!(!t.ui().children(tabs_bar).contains(&copy_all));
}

fn scripts(t: &mut UiTest) {
    t.click("debug_menu/tab_scripts");
    t.step(2);
}

#[test]
fn the_scripts_tab_builds_and_the_three_tabs_switch() {
    let mut t = menu();
    assert!(t.ui().find("debug_menu/tab_scripts").is_some());
    scripts(&mut t);
    assert_eq!(t.resource::<DebugState>().tab, DebugTab::Scripts);
    let tab = t.id("debug_menu/tab_scripts");
    assert!(t.ui().has_class(tab, "tab") && t.ui().has_class(tab, "tab-active"));
    assert!(!t.ui().has_class(t.id("debug_menu/tab_logs"), "tab-active"));
    assert!(!t.ui().has_class(t.id("debug_menu/tab_edits"), "tab-active"));
    for k in [
        "scripts",
        "scripts/backend",
        "scripts/jit",
        "scripts/lanes",
        "scripts/conflicts",
        "scripts/overflows",
        "scripts/dropped",
        "scripts/modules_title",
    ] {
        assert!(t.ui().find(&format!("debug_menu/{k}")).is_some(), "Scripts tab has `{k}`");
    }
    assert!(
        t.ui().find("debug_menu/log_scroll").is_none()
            && t.ui().find("debug_menu/edits").is_none()
            && t.ui().find("debug_menu/copy_all").is_none()
    );
    assert!(t.ui().has_class(t.id("debug_menu/scripts/backend/sep"), "separator"));
    let want = efeengine_core::scripting::ScriptBackend::default();
    assert_eq!(t.text("debug_menu/scripts/backend/label"), "Backend");
    assert_eq!(t.resource::<ScriptsInfo>().backend, want);
    assert!(t.resource::<ScriptsInfo>().read);
    // back to the others
    edits(&mut t);
    assert!(t.ui().find(FPS_INPUT).is_some() && t.ui().find("debug_menu/scripts").is_none());
    t.click("debug_menu/tab_logs");
    t.step(2);
    assert!(t.ui().find("debug_menu/log_scroll").is_some());
}

/// A test request: sent as a `DebugMsg` on the next step, like a button click would.
struct Req(Option<ScriptBackend>);

fn send_req(cx: &mut Ctx) {
    let b = cx.resources.get_mut::<Req>().and_then(|r| r.0.take());
    if let Some(b) = b {
        cx.send(DebugMsg::SetBackend(b));
    }
}

#[test]
fn a_backend_request_switches_the_backend_and_refreshes_the_snapshot_at_once() {
    let mut t = menu();
    scripts(&mut t);
    t.engine.insert_resource(Req(None));
    t.engine.add_system(Stage::Update, send_req).name("test_send_req");
    let id = t.engine.load_module("switch_mod", &tiny_module()).expect("module");
    t.step(3);
    let jit = Scripting::jit_available();
    assert_eq!(t.resource::<ScriptsInfo>().jit_available, jit);
    let has_buttons = t.ui().find("debug_menu/scripts/backend/control/b_auto").is_some();
    assert_eq!(has_buttons, jit, "the switch shows only when the JIT is compiled in");
    assert_eq!(t.ui().find("debug_menu/scripts/backend/control/no_jit").is_some(), !jit);
    // Interpreter, then Auto (the choices that work with and without the jit feature).
    for want in [ScriptBackend::Interpreter, ScriptBackend::Auto] {
        t.resource_mut::<Req>().0 = Some(want);
        t.step(3); // far below the 0.5 s refresh: the switch refreshes by itself
        assert_eq!(t.engine.scripting().backend(), want);
        assert_eq!(t.resource::<ScriptsInfo>().backend, want);
    }
    let info = t.resource::<ScriptsInfo>().clone();
    let m = info.modules.iter().find(|m| m.id == id).expect("module row");
    assert_eq!(m.jit, t.engine.scripting().runs_on_jit(id));
    if jit {
        // The buttons are real: a click on the current backend's button keeps it highlighted.
        t.click("debug_menu/scripts/backend/control/b_interp");
        t.step(3);
        assert_eq!(t.engine.scripting().backend(), ScriptBackend::Interpreter);
        assert!(t.ui().has_class(t.id("debug_menu/scripts/backend/control/b_interp"), "tab-active"));
        assert!(!t.ui().has_class(t.id("debug_menu/scripts/backend/control/b_auto"), "tab-active"));
    }
}

#[test]
fn the_scripts_tab_is_empty_without_modules_and_lists_a_loaded_one() {
    let mut t = menu();
    scripts(&mut t);
    assert_eq!(t.text("debug_menu/scripts/empty"), "(no scripts or mods loaded)");
    assert!(t.ui().has_class(t.id("debug_menu/scripts/empty"), "muted"));

    let id = t.engine.load_module("tiny_mod", &tiny_module()).expect("module");
    // read within half a second, not at once (the snapshot is throttled)
    t.step(40);
    assert!(t.ui().find("debug_menu/scripts/empty").is_none());
    let m = format!("debug_menu/scripts/m{}", id.0);
    assert_eq!(t.text(&format!("{m}/head/name")), "tiny_mod");
    assert_eq!(t.text(&format!("{m}/head/version")), "v1");
    assert_eq!(t.text(&format!("{m}/head/state")), "loaded");
    assert!(t.text(&format!("{m}/detail")).contains("game module"));
    assert!(t.text(&format!("{m}/detail")).contains("pages max"));
    assert!(t.ui().find(&format!("{m}/sep")).is_some());
    assert!(t.text("debug_menu/scripts/modules_title").contains("1 loaded of 1"));
    let jit = t.text(&format!("{m}/head/jit"));
    assert!(jit == "JIT" || jit == "interp", "{jit}");
    // The jit row follows the build.
    let line = t.text("debug_menu/scripts/jit/label");
    assert_eq!(line, "JIT");

    // unloaded slots stay listed
    t.engine.unload_module(id).expect("unload");
    t.step(40);
    assert_eq!(t.text(&format!("{m}/head/state")), "unloaded");
    assert_eq!(t.text(&format!("{m}/head/jit")), "-");
}

#[test]
fn the_scripts_snapshot_is_throttled() {
    let mut t = menu();
    scripts(&mut t);
    let a = t.engine.load_module("late_mod", &tiny_module()).expect("module");
    // two frames (about 0.03 s) after the read: not refreshed yet
    t.step(2);
    assert!(t.ui().find(&format!("debug_menu/scripts/m{}", a.0)).is_none(), "not read every frame");
    t.step(40);
    assert!(t.ui().find(&format!("debug_menu/scripts/m{}", a.0)).is_some());
    // not on the tab: the engine is not read at all
    edits(&mut t);
    let b = t.engine.load_module("unseen_mod", &tiny_module()).expect("module");
    t.step(40);
    assert!(t.resource::<ScriptsInfo>().modules.iter().all(|m| m.id != b));
    scripts(&mut t);
    assert!(t.resource::<ScriptsInfo>().modules.iter().any(|m| m.id == b), "opening the tab reads at once");
}

#[test]
fn a_long_module_name_is_ellipsized_like_a_log_row() {
    let mut t = menu();
    scripts(&mut t);
    let long = format!("module_{}", "n".repeat(120));
    let id = t.engine.load_module(&long, &tiny_module()).expect("module");
    t.step(40);
    let name = format!("debug_menu/scripts/m{}/head/name", id.0);
    assert_eq!(t.text(&name), long);
    assert!(matches!(t.ui().kind(t.id(&name)), Some(NodeKind::TextInput { read_only: true, ellipsize: true, .. })));
    assert!(t.ui().has_class(t.id(&name), "wire-text"));
    let detail = format!("debug_menu/scripts/m{}/detail", id.0);
    assert!(matches!(t.ui().kind(t.id(&detail)), Some(NodeKind::TextInput { ellipsize: true, .. })));
}

#[test]
fn switching_through_the_scripts_tab_releases_the_focus() {
    let mut t = menu();
    edits(&mut t);
    focus_fps(&mut t);
    t.set_text(FPS_INPUT, "77");
    t.step(1);
    scripts(&mut t);
    assert!(!t.capture().keyboard, "keys go back to the game");
    assert_eq!(t.backend().focused(), None);
    assert!(!t.resource::<DebugState>().fps_focused);
    t.click("debug_menu/tab_logs");
    t.step(2);
    scripts(&mut t);
    edits(&mut t);
    assert_eq!(t.text(FPS_INPUT), "60", "the unsent edit did not survive");
    focus_fps(&mut t);
    scripts(&mut t);
    assert!(!t.capture().keyboard);
    assert_eq!(t.resource::<DebugState>().tab, DebugTab::Scripts);
}

#[test]
fn the_fps_field_starts_at_the_engines_cap() {
    let t = menu();
    let want = t.engine.config().max_fps.filter(|f| f.is_finite() && *f > 0.0).map_or(0, |f| f.round() as u32);
    assert_eq!(t.resource::<DebugState>().fps_limit, want);
    assert_eq!(DebugState::default().fps_limit, 60, "the engine default is a 60 fps cap");
    assert_eq!(DebugState::with_limit(0).fps_text, "0");
}

#[test]
fn short_lines_show_as_is_long_ones_collapse_and_expand() {
    let mut t = menu();
    let short = log("short line for the menu test");
    let long_text = format!("long line {}", "x".repeat(200));
    let long = log(&long_text);
    let multi = log("multi first\nmulti second\nmulti third");
    t.step(2);

    // short: the text as is, one line, no button
    assert_eq!(t.text(&key(short, "text")), "short line for the menu test");
    assert!(t.ui().find(&key(short, "expand")).is_none());
    assert!(matches!(t.ui().kind(t.id(&key(short, "text"))), Some(NodeKind::TextInput { read_only: true, multiline: false, .. })));

    // A one-line text is long only when the backend says it does not fit (`Truncated`): until
    // then the whole text is the value and there is no button.
    assert_eq!(t.text(&key(long, "text")), long_text);
    assert!(t.ui().find(&key(long, "expand")).is_none());
    assert!(matches!(t.ui().kind(t.id(&key(long, "text"))), Some(NodeKind::TextInput { ellipsize: true, .. })));
    t.signal(&key(long, "text"), UiSignalKind::Truncated(true));
    t.step(2);
    assert_eq!(t.text(&key(long, "expand")), "v");
    assert!(t.ui().find(&key(short, "expand")).is_none(), "a line that fits never gets the button");
    // multi-line: first line then `...`
    assert_eq!(t.text(&key(multi, "text")), "multi first...");

    // expand: the whole text, multi-line, wrapped; the button shows `^`
    t.click(&key(long, "expand"));
    t.step(2);
    assert!(t.resource::<DebugState>().expanded.contains(&long));
    assert_eq!(t.text(&key(long, "text_open")), long_text);
    assert!(matches!(t.ui().kind(t.id(&key(long, "text_open"))), Some(NodeKind::TextInput { read_only: true, multiline: true, .. })));
    assert!(t.ui().find(&key(long, "text")).is_none());
    assert_eq!(t.text(&key(long, "expand")), "^");

    t.click(&key(multi, "expand"));
    t.step(2);
    assert_eq!(t.text(&key(multi, "text_open")), "multi first\nmulti second\nmulti third");

    // collapse again
    t.click(&key(long, "expand"));
    t.step(2);
    assert!(!t.resource::<DebugState>().expanded.contains(&long));
    assert_eq!(t.text(&key(long, "text")), long_text, "the backend cuts it again at the current width");
    assert!(t.ui().find(&key(long, "expand")).is_none(), "until the new text reports that it is cut");
    t.signal(&key(long, "text"), UiSignalKind::Truncated(true));
    t.step(2);
    assert_eq!(t.text(&key(long, "expand")), "v");
    assert!(t.resource::<DebugState>().expanded.contains(&multi), "the other row is untouched");
}

fn child_pos(t: &UiTest, id: u64) -> usize {
    let col = t.ui().children(t.id("debug_menu/log_scroll"))[0];
    let w = t.id(&format!("debug_menu/log_scroll/log{id}"));
    t.ui().children(col).iter().position(|c| *c == w).expect("row")
}

#[test]
fn lines_are_oldest_first_newest_at_the_bottom() {
    let mut t = menu();
    let a = log("order A");
    let b = log("order B");
    let c = log("order C");
    t.step(2);
    assert!(child_pos(&t, a) < child_pos(&t, b) && child_pos(&t, b) < child_pos(&t, c));
    // a new line goes to the end
    let d = log("order D");
    // log-driven rebuilds are at most 0.1 s apart
    t.step(8);
    assert!(child_pos(&t, c) < child_pos(&t, d));
    assert_eq!(child_pos(&t, d), t.ui().children(t.ui().children(t.id("debug_menu/log_scroll"))[0]).len() - 1);
}

#[test]
fn auto_scroll_is_on_by_default_and_follows_the_checkbox() {
    let mut t = menu();
    let follows = |t: &UiTest| matches!(t.ui().kind(t.id("debug_menu/log_scroll")), Some(NodeKind::Scroll { follow_end: true }));
    assert!(t.resource::<DebugState>().auto_scroll);
    assert!(follows(&t));
    assert_eq!(t.value("debug_menu/auto_scroll"), Some(UiValue::Bool(true)));
    t.set_checked("debug_menu/auto_scroll", false);
    t.step(2);
    assert!(!t.resource::<DebugState>().auto_scroll);
    assert!(!follows(&t));
    t.set_checked("debug_menu/auto_scroll", true);
    t.step(2);
    assert!(follows(&t));
    // the checkbox lives in the tab bar of the Logs tab only
    edits(&mut t);
    assert!(t.ui().find("debug_menu/auto_scroll").is_none());
}

#[test]
fn scrolling_up_turns_auto_scroll_off_and_back_to_the_bottom_turns_it_on() {
    let mut t = menu();
    t.signal("debug_menu/log_scroll", UiSignalKind::Scrolled { at_end: false });
    t.step(2);
    assert!(!t.resource::<DebugState>().auto_scroll);
    assert_eq!(t.value("debug_menu/auto_scroll"), Some(UiValue::Bool(false)), "the checkbox follows");
    assert!(matches!(t.ui().kind(t.id("debug_menu/log_scroll")), Some(NodeKind::Scroll { follow_end: false })));
    t.signal("debug_menu/log_scroll", UiSignalKind::Scrolled { at_end: true });
    t.step(2);
    assert!(t.resource::<DebugState>().auto_scroll);
    assert_eq!(t.value("debug_menu/auto_scroll"), Some(UiValue::Bool(true)));
    assert!(matches!(t.ui().kind(t.id("debug_menu/log_scroll")), Some(NodeKind::Scroll { follow_end: true })));
}

#[test]
fn while_auto_scroll_is_off_the_oldest_lines_are_kept() {
    let mut t = menu();
    t.set_checked("debug_menu/auto_scroll", false);
    t.step(2);
    let first = log("held first");
    for i in 0..MAX_LINES + 50 {
        push("", &format!("held {i}"));
    }
    let (n, oldest) = {
        let s = lines().lock().unwrap();
        (s.lines.len(), s.lines.front().unwrap().id)
    };
    assert_eq!(oldest, first, "nothing above the viewport was dropped");
    assert!(n > MAX_LINES);
    // back on: the buffer is trimmed to its usual size by the next line
    t.set_checked("debug_menu/auto_scroll", true);
    t.step(2);
    push("", "trim");
    assert_eq!(lines().lock().unwrap().lines.len(), MAX_LINES);
}

#[test]
fn the_expand_button_is_not_the_text() {
    let mut t = menu();
    let long = log(&format!("separate widgets {}", "y".repeat(150)));
    t.step(2);
    t.signal(&key(long, "text"), UiSignalKind::Truncated(true));
    t.step(2);
    let (text, button) = (t.id(&key(long, "text")), t.id(&key(long, "expand")));
    assert_ne!(text, button);
    // the text and the button column are siblings in the row
    let col = t.ui().parent(button).unwrap();
    assert_eq!(t.ui().parent(text), t.ui().parent(col), "separate children of the row");
    assert_eq!(t.ui().get(button).unwrap().tag(), crate::KindTag::Button);
    assert_eq!(t.ui().get(text).unwrap().tag(), crate::KindTag::TextInput);
    // Working with the text (focus, selection edits, a click on it) never toggles the row.
    t.focus(&key(long, "text"), true);
    t.signal(&key(long, "text"), UiSignalKind::Changed(UiValue::Text("typed".into())));
    t.click(&key(long, "text"));
    t.step(2);
    assert!(t.resource::<DebugState>().expanded.is_empty());
    assert!(t.text(&key(long, "text")).starts_with("separate widgets"), "typing into a log changes nothing");
    // Only the button toggles.
    t.click(&key(long, "expand"));
    t.step(1);
    assert!(t.resource::<DebugState>().expanded.contains(&long));
}

#[test]
fn the_fps_field_takes_digits_only() {
    assert_eq!(digits_only("6a0 b-1.5"), "6015");
    assert_eq!(parse_limit("144"), Some(144));
    assert_eq!(parse_limit(" 30 "), Some(30));
    assert_eq!(parse_limit("0"), Some(0));
    for bad in ["", "  ", "abc", "-5", "1.5", "1e3", "99999999999999999999"] {
        assert_eq!(parse_limit(bad), None, "{bad:?}");
    }

    let mut t = menu();
    edits(&mut t);
    focus_fps(&mut t);
    t.type_text(FPS_INPUT, "x");
    t.step(2);
    assert_eq!(t.text(FPS_INPUT), "60", "a letter is refused and the field is put back");
    t.type_text(FPS_INPUT, "5");
    t.step(2);
    assert_eq!(t.text(FPS_INPUT), "605");
    assert_eq!(t.resource::<DebugState>().fps_text, "605");
    assert_eq!(t.resource::<DebugState>().fps_limit, 60, "nothing is applied before Enter");
}

#[test]
fn submit_applies_the_limit_and_releases_the_keyboard() {
    let mut t = menu();
    edits(&mut t);
    focus_fps(&mut t);
    t.set_text(FPS_INPUT, "144");
    t.step(1);
    t.submit(FPS_INPUT);
    t.step(1);
    assert_eq!(t.resource::<DebugState>().fps_limit, 144);
    assert_eq!(t.text(FPS_INPUT), "144");
    t.step(1);
    assert!(!t.capture().keyboard, "keys go back to the game");
    assert_eq!(t.backend().focused(), None);
    assert!(!t.resource::<DebugState>().fps_focused);
}

#[test]
fn zero_means_unlimited() {
    let mut t = menu();
    edits(&mut t);
    focus_fps(&mut t);
    t.set_text(FPS_INPUT, "0");
    t.step(1);
    t.submit(FPS_INPUT);
    t.step(2);
    // 0 is kept as the applied value; `set_frame_rate(0.0)` is "no cap" in the engine
    // (`sanitize_fps` maps a non-positive rate to `None`).
    assert_eq!(t.resource::<DebugState>().fps_limit, 0);
    assert_eq!(t.text(FPS_INPUT), "0");
    assert!(!t.capture().keyboard);
}

#[test]
fn an_empty_or_invalid_submit_falls_back_to_the_old_value() {
    let mut t = menu();
    edits(&mut t);
    for bad in ["", "abc", "12x", "99999999999999999999"] {
        focus_fps(&mut t);
        t.signal(FPS_INPUT, UiSignalKind::Submit(bad.to_string()));
        t.step(3);
        let s = t.resource::<DebugState>().clone();
        assert_eq!(s.fps_limit, 60, "{bad:?}");
        assert_eq!(s.fps_text, "60", "{bad:?}");
        assert_eq!(t.text(FPS_INPUT), "60", "{bad:?}");
        assert!(!t.capture().keyboard, "{bad:?}: the focus is released anyway");
    }
    // an empty field shown to the user, then Enter
    focus_fps(&mut t);
    t.set_text(FPS_INPUT, "");
    t.step(1);
    assert_eq!(t.text(FPS_INPUT), "");
    t.submit(FPS_INPUT);
    t.step(3);
    assert_eq!(t.text(FPS_INPUT), "60");
    assert_eq!(t.resource::<DebugState>().fps_limit, 60);
}

#[test]
fn escape_releases_the_focus_and_drops_the_edit() {
    let mut t = menu();
    edits(&mut t);
    focus_fps(&mut t);
    t.set_text(FPS_INPUT, "75");
    t.step(1);
    t.engine.inject(InputEvent::with_time(
        InputEventKind::key(KeyCode::Escape, Key::Named(NamedKey::Escape), ElementState::Pressed, false, Modifiers::NONE),
        0,
        WindowId::MAIN,
    ));
    t.step(3);
    assert!(!t.capture().keyboard);
    assert_eq!(t.backend().focused(), None);
    assert_eq!(t.resource::<DebugState>().fps_limit, 60);
    assert_eq!(t.text(FPS_INPUT), "60", "the edit is dropped");
}

#[test]
fn switching_tabs_releases_the_focus() {
    let mut t = menu();
    edits(&mut t);
    focus_fps(&mut t);
    t.set_text(FPS_INPUT, "90");
    t.step(1);
    t.click("debug_menu/tab_logs");
    t.step(3);
    assert!(!t.capture().keyboard);
    assert_eq!(t.backend().focused(), None);
    assert_eq!(t.resource::<DebugState>().tab, DebugTab::Logs);
    edits(&mut t);
    assert_eq!(t.text(FPS_INPUT), "60", "the unsent edit did not survive the tab switch");
}

#[test]
fn losing_the_focus_elsewhere_releases_the_keyboard() {
    // What every backend reports when the user clicks outside the field.
    let mut t = menu();
    edits(&mut t);
    focus_fps(&mut t);
    t.set_text(FPS_INPUT, "33");
    t.step(1);
    t.focus(FPS_INPUT, false);
    t.step(2);
    assert!(!t.capture().keyboard);
    assert!(!t.resource::<DebugState>().fps_focused);
    assert_eq!(t.text(FPS_INPUT), "60");
}

#[test]
fn setting_rows_are_one_call() {
    // The helper alone: label left, control right, a rule below, keys as given.
    let el: El<DebugMsg> = setting_row("vsync", "V-sync", button("on").key("toggle").on_click(DebugMsg::CopyAll));
    let mut ui = UiTree::new();
    let root = ui.layer("v", Layer::fill(0));
    let mut table = Default::default();
    crate::view::reconcile::reconcile_root(&mut ui, root, "v", el, &mut table);
    assert_eq!(ui.text_of(ui.find("v/vsync/label").unwrap()), Some("V-sync"));
    assert!(ui.find("v/vsync/toggle").is_some() && ui.find("v/vsync/sep").is_some());
    assert!(ui.has_class(ui.find("v/vsync/sep").unwrap(), "separator"));
}

#[test]
fn the_engine_logger_is_captured_too() {
    // Script and mod `engine.log` lines go through `Engine::logger`, not the global logger.
    let mut e = menu();
    let msg = "logged through the engine logger";
    e.engine.logger.info(msg);
    assert_eq!(lines().lock().unwrap().lines.iter().filter(|l| l.text == msg).count(), 1);
}

#[test]
fn only_one_logger_is_installed_per_process() {
    // Building the plugin twice must not wrap the logger twice (it would double every line).
    let _a = menu();
    let _b = menu();
    let msg = "logged once through the global logger";
    global_info(msg);
    // The global logger runs on its own thread: wait for the line, then for any duplicate.
    let count = || lines().lock().unwrap().lines.iter().filter(|l| l.text == msg).count();
    for _ in 0..200 {
        if count() > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(count(), 1);
}
