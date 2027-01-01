//! View functions and tab layouts for the debug menu.

use efeengine_platform::fs::{Persistence, StorageInfo};

use super::log::{Line, collapsed, is_multiline, lines};
use super::scripts::{ScriptsInfo, scripts_tab};
use super::shared::{DebugExtraTabs, ExtraTab, Fps, setting_row, tab_button};
use crate::console::{ConsoleState, console_tab};
use crate::debug_types::{DebugMsg, DebugState, DebugTab};
use crate::view::*;
use crate::{Align, Edges, Size, TextAlign, column, row};

/// One log row: the selectable text and, for a long line, the expand button beside it. The text
/// and the button are separate widgets, so selecting text never toggles the row.
fn log_row(l: &Line, open: bool, truncated: bool) -> El<DebugMsg> {
    let id = l.id;
    let multi = is_multiline(&l.text);
    // Open: the whole text, wrapped over several lines. Collapsed: one line, cut by the backend to
    // the row's width (a multi-line text shows its first line and `...`).
    // An open row is long by definition (it was opened with the button).
    let long = multi || truncated || open;
    let body = if open {
        selectable_text(l.text.clone(), true).key("text_open")
    } else {
        let shown = if multi { collapsed(&l.text) } else { l.text.clone() };
        selectable_text(shown, false).ellipsize(true).on_truncated(move |cut| DebugMsg::Truncated(id, cut)).key("text")
    };
    // The button column is always there (same width with or without the button), so the text
    // width does not depend on whether the button shows.
    let mut slot = container().width(Size::Px(40.0));
    if long {
        slot = slot.child(button(if open { "^" } else { "v" }).key("expand").width(Size::Fill).on_click(DebugMsg::Toggle(id)));
    }
    let r = row()
        .class("wire-row")
        .align(Align::Start)
        .width(Size::Fill)
        .key("row")
        .child(body.class("wire-text").width(Size::Fill))
        .child(slot);
    column![r, container().class("separator").key("sep")].width(Size::Fill)
}

fn logs_tab(recent: &[Line], state: &DebugState) -> El<DebugMsg> {
    let toolbar = row![
        checkbox("Auto scroll", state.auto_scroll).key("auto_scroll").on_toggle(DebugMsg::AutoScroll),
        container().width(Size::Fill),
        button("Copy all").key("copy_all").class("tab").padding(Edges::symmetric(12.0, 5.0)).on_click(DebugMsg::CopyAll),
    ]
    .class("wire-row")
    .align(Align::Center)
    .width(Size::Fill);
    let mut log = column![].width(Size::Fill);
    if recent.is_empty() {
        log = log.child(text("(no log lines yet)").class("muted").class("wire-row").key("log_empty"));
    }
    for l in recent {
        log = log.child(log_row(l, state.expanded.contains(&l.id), state.truncated.contains(&l.id)).key(format!("log{}", l.id)));
    }
    column![
        toolbar,
        container().class("separator").key("sep_logs_toolbar"),
        scroll()
            .width(Size::Fill)
            .height(Size::Fill)
            .key("log_scroll")
            .follow_end(state.auto_scroll)
            .on_scroll(DebugMsg::Scrolled)
            .child(log),
    ]
    .width(Size::Fill)
    .height(Size::Fill)
}

fn bytes_text(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..0x10_0000 => format!("{:.1} KiB", n as f64 / 1024.0),
        0x10_0000..0x4000_0000 => format!("{:.1} MiB", n as f64 / 1_048_576.0),
        _ => format!("{:.1} GiB", n as f64 / 1_073_741_824.0),
    }
}

fn storage_rows(info: &StorageInfo) -> [El<DebugMsg>; 2] {
    let kind = match info.persistence {
        Persistence::NativeDisk => "disk",
        Persistence::Opfs => "OPFS",
        Persistence::IndexedDb => "IndexedDB",
        Persistence::Memory => "memory only (lost on exit)",
    };
    let eviction = match info.persistence {
        Persistence::Memory => "",
        _ if info.eviction_protected => ", protected",
        _ => ", may be evicted",
    };
    let usage = match info.estimate {
        Some(e) => match e.quota {
            Some(quota) => format!("{} of {}", bytes_text(e.used), bytes_text(quota)),
            None => bytes_text(e.used),
        },
        None => "unknown".to_string(),
    };
    [
        setting_row("storage", "Storage", text(format!("{kind}{eviction}")).key("value")),
        setting_row("usage", "Storage used", text(usage).key("value")),
    ]
}

fn edits_tab(state: &DebugState, storage: Option<&StorageInfo>) -> El<DebugMsg> {
    let field = text_input(state.fps_text.clone())
        .class("wire-field")
        .key("input")
        .max_len(9)
        .on_input(DebugMsg::FpsInput)
        .on_submit(DebugMsg::FpsSubmit)
        .on_focus(DebugMsg::FpsFocus);
    let mut col = column![setting_row("fps", "Fps limit here (0=infinite)", field)].width(Size::Fill);
    for row in storage.map(storage_rows).into_iter().flatten() {
        col = col.child(row);
    }
    scroll().width(Size::Fill).height(Size::Fill).key("edits").child(col)
}

/// The whole window. `recent`: log lines, newest first.
fn menu_view(
    fps: f32,
    state: &DebugState,
    console: &ConsoleState,
    recent: &[Line],
    scripts: &ScriptsInfo,
    storage: Option<&StorageInfo>,
    // The added tabs, and the body of the shown one.
    (extras, extra_body): (&[ExtraTab], Option<El<DebugMsg>>),
) -> El<DebugMsg> {
    let header = row![
        text(format!("{fps:.0} fps")).class("muted").key("fps").width(Size::Px(90.0)),
        text("Debug Menu").key("title").width(Size::Fill).text_align(TextAlign::Center).font_size(18.0).bold(true),
        container().width(Size::Px(90.0)),
    ]
    .class("wire-header")
    .width(Size::Fill);
    let mut tabs = row![
        tab_button("Logs", "tab_logs", DebugTab::Logs, state.tab),
        container().class("separator-v").key("tab_sep1"),
        tab_button("Edits", "tab_edits", DebugTab::Edits, state.tab),
        container().class("separator-v").key("tab_sep2"),
        tab_button("Scripts", "tab_scripts", DebugTab::Scripts, state.tab),
        container().class("separator-v").key("tab_sep3"),
        tab_button("Console", "tab_console", DebugTab::Console, state.tab),
        container().class("separator-v").key("tab_sep4"),
    ]
    .align(Align::Center)
    .width(Size::Fill);
    for t in extras {
        tabs = tabs
            .child(tab_button(t.title, &format!("tab_{}", t.id), DebugTab::Extra(t.id), state.tab))
            .child(container().class("separator-v").key(format!("tab_sep_{}", t.id)));
    }
    tabs = tabs.child(container().width(Size::Fill));
    column![
        header,
        container().class("separator").key("sep_header"),
        tabs,
        container().class("separator").key("sep_tabs"),
        match state.tab {
            DebugTab::Logs => logs_tab(recent, state),
            DebugTab::Edits => edits_tab(state, storage),
            DebugTab::Scripts => scripts_tab(scripts),
            DebugTab::Console => console_tab(console),
            DebugTab::Extra(_) => extra_body.unwrap_or_else(|| container().key("extra_missing").width(Size::Fill).height(Size::Fill)),
        },
    ]
    .class("wire-panel")
    .width(Size::Fill)
    .height(Size::Fill)
}

/// True when the shown extra tab says its body is stale (or the tab list changed).
pub(super) fn extra_wake() -> RunCondition {
    RunCondition::custom(|cx| {
        if cx.res_changed::<DebugExtraTabs>() {
            return true;
        }
        let Some(DebugTab::Extra(id)) = cx.resources.get::<DebugState>().map(|s| s.tab) else { return false };
        cx.resources.get::<DebugExtraTabs>().and_then(|t| t.0.iter().find(|t| t.id == id).map(|t| (t.wake)(cx))).unwrap_or(false)
    })
}

/// How many log rows the view builds while auto scroll is on.
pub(super) const PINNED_ROWS: usize = 100;

/// How often the view function ran (tests).
#[cfg(test)]
pub(crate) static VIEW_RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(super) fn view(cx: &ViewCx) -> El<DebugMsg> {
    let fps = cx.res::<Fps>().map_or(0.0, |f| f.0);
    #[cfg(test)]
    VIEW_RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let state = cx.res::<DebugState>().map(|s| s.clone()).unwrap_or_default();
    // Oldest first, newest at the bottom, like a terminal. With auto scroll on the view is pinned to
    // the bottom, so only the last `PINNED_ROWS` lines get rows (the ring keeps more); with it off
    // all the held lines are shown, so what the user reads does not move.
    let recent: Vec<Line> = lines()
        .lock()
        .map(|s| {
            let skip = if state.auto_scroll { s.lines.len().saturating_sub(PINNED_ROWS) } else { 0 };
            s.lines.iter().skip(skip).cloned().collect()
        })
        .unwrap_or_default();
    let scripts = cx.res::<ScriptsInfo>().map(|s| s.clone()).unwrap_or_default();
    let extras = cx.res::<DebugExtraTabs>().map(|t| t.0.clone()).unwrap_or_default();
    let extra_body = match state.tab {
        DebugTab::Extra(id) => extras.iter().find(|t| t.id == id).map(|t| (t.view)(cx)),
        _ => None,
    };
    let console = cx.res::<ConsoleState>();
    let empty = ConsoleState::default();
    let storage = cx.res::<StorageInfo>().map(|s| *s);
    menu_view(fps, &state, console.as_deref().unwrap_or(&empty), &recent, &scripts, storage.as_ref(), (&extras, extra_body))
}
