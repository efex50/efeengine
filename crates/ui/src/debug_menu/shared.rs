//! Shared types and row widgets for the debug menu.

use std::sync::Arc;

use efeengine_core::input::WindowId;
use efeengine_core::prelude::Ctx;
use efeengine_core::scripting::ModuleInfo;

use crate::debug_types::{DebugMsg, DebugTab};
use crate::view::*;
use crate::{Align, Size, column, row};

/// Smoothed frames per second (about half a second). A resource.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fps(pub f32);

type ExtraView = Arc<dyn Fn(&ViewCx) -> El<DebugMsg> + Send + Sync>;
type ExtraWake = Arc<dyn for<'a> Fn(&Ctx<'a>) -> bool + Send + Sync>;

/// One tab added by another plugin.
#[derive(Clone)]
pub struct ExtraTab {
    pub id: &'static str,
    pub title: &'static str,
    pub(super) view: ExtraView,
    pub(super) wake: ExtraWake,
}

/// The tabs other plugins add to the window, in the order they were added. A resource (inserted by
/// `DebugMenuPlugin`, which must come first).
#[derive(Default, Clone)]
pub struct DebugExtraTabs(pub Vec<ExtraTab>);

impl DebugExtraTabs {
    /// Adds a tab (an existing id is replaced). `view` builds the body (keys under
    /// `debug_menu/<id>/...`: the tab's own root should be keyed `id`); `wake` says when the body
    /// is stale: it is evaluated every frame the tab shows, so keep it a resource-changed check
    /// (`cx.res_changed::<T>()`), never a rebuild trigger of its own.
    pub fn add(
        &mut self,
        id: &'static str,
        title: &'static str,
        view: impl Fn(&ViewCx) -> El<DebugMsg> + Send + Sync + 'static,
        wake: impl for<'a> Fn(&Ctx<'a>) -> bool + Send + Sync + 'static,
    ) {
        self.0.retain(|t| t.id != id);
        self.0.push(ExtraTab { id, title, view: Arc::new(view), wake: Arc::new(wake) });
    }
}

/// The OS window the menu lives in, while it is open. A resource.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DebugWindow(pub Option<WindowId>);

/// A settings row: `label` on the left, `control` on the right, a rule below. New settings are
/// one call. `key` names the row (the control keeps its own key inside it).
///
/// ```ignore
/// setting_row("fps", "Fps limit here (0=infinite)", text_input(&s.text).class("wire-field").key("input"))
/// ```
pub fn setting_row<Msg>(key: &str, label: &str, control: El<Msg>) -> El<Msg> {
    column![
        row![text(label).key("label").width(Size::Fill), control].class("wire-row").align(Align::Center).width(Size::Fill),
        container().class("separator").key("sep"),
    ]
    .key(key)
    .width(Size::Fill)
}

pub(super) fn tab_button(label: &str, key: &str, tab: DebugTab, current: DebugTab) -> El<DebugMsg> {
    let b = button(label).key(key).class("tab").on_click(DebugMsg::Tab(tab));
    if tab == current { b.class("tab-active") } else { b }
}

/// One module slot: a line with the name, version, state and engine, and a muted detail line.
/// Both texts are read-only selectable inputs that ellipsize like a log row.
pub(super) fn module_row(m: &ModuleInfo) -> El<DebugMsg> {
    let state = if m.loaded { "loaded" } else { "unloaded" };
    let engine = match (m.loaded, m.jit, m.jit_allowed) {
        (false, ..) => "-",
        (true, true, _) => "JIT",
        (true, false, _) => "interp",
    };
    let kind = match &m.package {
        Some((id, ver)) => format!("mod {id}@{ver}, {} deps", m.dependencies),
        None => "game module / bare mod".to_string(),
    };
    let jit_note = if m.jit_allowed { "" } else { ", no jit grant" };
    let used = m.budget.saturating_sub(m.budget_left);
    let detail = format!("{kind}{jit_note}, budget {used}/{}, {} pages max", m.budget, m.memory_pages);
    let head = row![
        selectable_text(m.name.clone(), false).ellipsize(true).key("name").class("wire-text").width(Size::Fill),
        text(format!("v{}", m.version)).key("version").width(Size::Px(44.0)),
        text(state).key("state").width(Size::Px(76.0)),
        text(engine).key("jit").width(Size::Px(52.0)),
    ]
    .class("wire-row")
    .align(Align::Center)
    .width(Size::Fill)
    .key("head");
    let info = selectable_text(detail, false).ellipsize(true).key("detail").class("wire-text").class("muted").width(Size::Fill);
    column![head, info, container().class("separator").key("sep")].width(Size::Fill)
}
