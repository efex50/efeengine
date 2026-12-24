//! The native backend: the `UiTree` drawn by iced (`iced_wgpu`) on the engine's own device,
//! queue and surface texture (roadmap Phase 0 / Phase 3, API.md sections 5, 7, 10, 12, 13).
//!
//! No iced windowing: the engine owns the window, the surface and the event loop. What this
//! module does:
//! - `sync`: when the journal is not empty, rebuilds a [`Model`] (an owned copy of the visible
//!   tree with styles resolved against the theme). The model is the only thing iced's `Element`
//!   tree is built from, so iced keeps its own model (`UserInterface` + `Cache`) and the tree
//!   stays the source of truth.
//! - `input` (called from the engine's `InputFilter`): converts the event to iced events, builds
//!   the `UserInterface`, runs `update`, applies the produced messages to the model (so typing
//!   and dragging never wait a frame) and queues the `UiSignal`s. The verdict is iced's event
//!   status, or "the pointer is over a blocking node" / "a text input has focus".
//! - `render` (the engine's `RenderOverlay`): builds, updates (`RedrawRequested`), draws and
//!   presents into the engine's target view with `LoadOp::Load`.
//!
//! RefCell rule (see `plugin.rs`): the backend never calls back into the engine or the plugin;
//! signals and the text-input request are queued and picked up by the plugin's systems.

mod assets;
mod convert;
mod gpuview;
mod keyed;
mod model;
pub mod offscreen;
mod view;

pub use offscreen::{Screenshot, encode_png, render_offscreen, render_offscreen_represented};

use std::collections::HashSet;
use std::sync::Arc;

use efeengine_core::input::{Filter, InputEvent, InputEventKind, WindowEvent};
use efeengine_core::render::Gpu;
use efeengine_platform::time::Instant as HostInstant;
use iced_core::clipboard;
use iced_core::event::Status;
// iced's own type (`std::time::Instant` natively): its redraw events and requests carry it.
use iced_core::time::Instant;
use iced_core::widget::Operation;
use iced_core::widget::operation::{Focusable, Outcome, focusable};
use iced_core::{Color, Event, Rectangle, Size, Theme, mouse, renderer, shell, window};
use iced_runtime::user_interface::{self, UserInterface};
use iced_wgpu::graphics::{Shell, Viewport};
use iced_wgpu::{Engine, Renderer, wgpu};

use efeengine_core::window::CursorIcon;

use crate::backend::{TextInputArea, UiBackend, UiBackendCx};
use crate::capture::UiCapture;
use crate::id::{Owner, WidgetId};
use crate::journal::UiChange;
use crate::node::NodeKind;
use crate::signal::{UiSignal, UiSignalKind, UiValue};
use crate::theme::Theme as UiTheme;
use crate::tree::UiTree;

use assets::Assets;
use convert::Converter;
use gpuview::ViewPainter;
use model::Model;
use view::{Msg, iced_id};

struct GpuState {
    renderer: Renderer,
    viewport: Viewport,
}

/// Cost counters for `EFE_UI_STATS=1` (average CPU time of the overlay pass).
#[derive(Default)]
struct Stats {
    /// Frames that rebuilt, laid out and drew the interface.
    active: u32,
    active_total: std::time::Duration,
    /// Of `active_total`: build + layout + update + draw (everything before `present`).
    active_build: std::time::Duration,
    /// Frames that only presented the previous frame's primitives again.
    idle: u32,
    idle_total: std::time::Duration,
}

/// Keyboard focus navigation requested by a key press.
#[derive(Clone, Copy)]
enum Nav {
    Next,
    Previous,
    Blur,
}

pub struct IcedBackend {
    /// The window this instance draws (`UiBackendCx::window`).
    window: u32,
    gpu: Option<GpuState>,
    /// The overlay could not be set up (no adapter): the backend stays inert.
    broken: bool,
    model: Model,
    cache: user_interface::Cache,
    conv: Converter,
    cursor: mouse::Cursor,
    /// Logical size from `UiBackendCx` / the viewport.
    logical: Size,
    signals: Vec<UiSignal>,
    /// Blocking nodes the pointer is inside (from `mouse_area` enter / exit messages).
    over: HashSet<WidgetId>,
    /// `hover_signals` nodes the pointer is inside.
    hovering: HashSet<WidgetId>,
    /// The text input with keyboard focus.
    focused: Option<WidgetId>,
    /// Scroll nodes with `follow_end` as of the last sync, and those of them that stick to the end.
    following: HashSet<WidgetId>,
    pinned: HashSet<WidgetId>,
    /// New followers: snap them to the end in the next update.
    snap_pending: Vec<WidgetId>,
    /// Nodes `UiChange::ScrollTo` asked to scroll into view (applied in the next update).
    scroll_pending: Vec<WidgetId>,
    /// `UiTree::blur` asked for the focus to go: the next update unfocuses the widget.
    blur_pending: bool,
    assets: Assets,
    /// GPU-view painters (from the plugin) and the painting state.
    painters: Option<crate::painter::UiPainters>,
    view_painter: ViewPainter,
    /// The model, a message or an event changed something: rebuild, lay out and draw next frame.
    dirty: bool,
    /// What the last `update` asked for (caret blink, animations).
    redraw: window::RedrawRequest,
    /// The renderer holds a drawn frame that can be presented again.
    drawn: bool,
    /// Frames that rebuilt and drew the interface (see [`IcedBackend::rebuild_count`]).
    rebuilds: u64,
    /// Mouse cursor the UI wants, and the last one reported to the plugin.
    icon: CursorIcon,
    icon_sent: CursorIcon,
    icon_request: Option<CursorIcon>,
    /// Latest IME cursor rectangle (logical px) of the focused text input.
    ime_area: Option<Rectangle>,
    /// Text-input request not yet picked up by the plugin.
    text_request: Option<Option<TextInputArea>>,
    /// What the plugin was last told.
    text_sent: Option<TextInputArea>,
    stats: Stats,
    stats_t0: HostInstant,
    stats_on: bool,
}

impl IcedBackend {
    /// How many rendered frames rebuilt the interface; the others only presented the last one.
    #[doc(hidden)]
    pub fn rebuild_count(&self) -> u64 {
        self.rebuilds
    }

    pub fn new() -> Self {
        Self {
            window: 0,
            gpu: None,
            broken: false,
            model: Model::default(),
            cache: user_interface::Cache::new(),
            conv: Converter::new(),
            cursor: mouse::Cursor::Unavailable,
            logical: Size::new(0.0, 0.0),
            signals: Vec::new(),
            over: HashSet::new(),
            hovering: HashSet::new(),
            focused: None,
            following: HashSet::new(),
            pinned: HashSet::new(),
            snap_pending: Vec::new(),
            scroll_pending: Vec::new(),
            blur_pending: false,
            assets: Assets::new(),
            painters: None,
            view_painter: ViewPainter::default(),
            dirty: true,
            redraw: window::RedrawRequest::NextFrame,
            drawn: false,
            rebuilds: 0,
            icon: CursorIcon::Default,
            icon_sent: CursorIcon::Default,
            icon_request: None,
            ime_area: None,
            text_request: None,
            text_sent: None,
            stats: Stats::default(),
            stats_t0: HostInstant::now(),
            stats_on: matches!(efeengine_platform::env::var_os("EFE_UI_STATS"), Ok(Some(_))),
        }
    }

    fn push(&mut self, widget: WidgetId, kind: UiSignalKind) {
        self.signals.push(UiSignal { widget, key: None, owner: Owner::Game, kind });
    }

    /// Builds the interface, feeds `events`, returns the statuses; applies produced messages
    /// and refreshes the focus. Draws when `draw` is given. `nav` runs a focus operation after
    /// the events (Tab / Shift+Tab / Escape).
    fn update(&mut self, events: &[Event], draw: Option<(&Gpu, &wgpu::TextureView)>, nav: Option<Nav>) -> Vec<Status> {
        let cursor = self.cursor;
        let Some(g) = self.gpu.as_mut() else { return Vec::new() };
        let mut bus = shell::Bus::new();
        let mut ui =
            UserInterface::build(view::view(&self.model, &self.assets), self.logical, std::mem::take(&mut self.cache), &mut g.renderer);
        let (mut state, statuses) = ui.update(&window::Headless, &shell::Waker::noop(), events, self.cursor, &mut g.renderer, &mut bus);
        // Clipboard requests: writes go out, reads are answered with a follow-up event.
        if let user_interface::State::Updated { clipboard, .. } = &mut state {
            if let Some(clipboard::Content::Text(t)) = clipboard.write.take() {
                let _ = efeengine_core::clipboard::set_clipboard_text(&t);
            }
            if !clipboard.reads.is_empty() {
                let answer = match efeengine_core::clipboard::clipboard_text() {
                    Some(t) => Ok(Arc::new(clipboard::Content::Text(t))),
                    None => Err(clipboard::Error::ContentNotAvailable),
                };
                let reply = [Event::Clipboard(clipboard::Event::Read(answer))];
                let (s2, _) = ui.update(&window::Headless, &shell::Waker::noop(), &reply, self.cursor, &mut g.renderer, &mut bus);
                state = s2;
            }
        }
        let snaps: Vec<WidgetId> = std::mem::take(&mut self.snap_pending);
        let scrolls: Vec<WidgetId> = std::mem::take(&mut self.scroll_pending);
        let nav = if std::mem::take(&mut self.blur_pending) { Some(Nav::Blur) } else { nav };
        let nav_op: Option<Box<dyn Operation>> = match nav {
            Some(Nav::Next) => Some(Box::new(focusable::focus_next::<()>())),
            Some(Nav::Previous) => Some(Box::new(focusable::focus_previous::<()>())),
            Some(Nav::Blur) => Some(Box::new(focusable::unfocus::<()>())),
            None => None,
        };
        // `focus_next` / `focus_previous` count first and then focus: follow the chain.
        if let Some(mut op) = nav_op {
            loop {
                ui.operate(&g.renderer, op.as_mut());
                match op.finish() {
                    Outcome::Chain(next) => op = next,
                    _ => break,
                }
            }
        }
        for id in snaps {
            let mut op = iced_core::widget::operation::scrollable::snap_to::<()>(
                iced_id(id),
                iced_core::widget::operation::scrollable::RelativeOffset { x: None, y: Some(1.0) },
                iced_core::widget::operation::Animation::Instant,
            );
            ui.operate(&g.renderer, &mut op);
        }
        // `UiChange::ScrollTo`: locate the node and its enclosing scrollable, then scroll it.
        for id in scrolls {
            let mut op = ScrollToOp::new(iced_id(id));
            ui.operate(&g.renderer, &mut op);
            if let Some((scroll_id, offset)) = op.result {
                let mut scroll_op = iced_core::widget::operation::scrollable::scroll_to::<()>(
                    scroll_id,
                    offset,
                    iced_core::widget::operation::Animation::Instant,
                );
                ui.operate(&g.renderer, &mut scroll_op);
            }
        }
        let mut probe = FocusProbe { focus: None, bounds: Vec::new() };
        ui.operate(&g.renderer, &mut probe);
        if let Some((gpu, target)) = draw {
            self.assets.views.begin_draw();
            ui.draw(&mut g.renderer, &Theme::Dark, &renderer::Style { text_color: Color::WHITE }, cursor);
            self.cache = ui.into_cache();
            self.stats.active_build += self.stats_t0.elapsed();
            self.view_painter.paint(&self.assets.views, self.painters.as_ref(), gpu);
            let Some(g) = self.gpu.as_mut() else { return statuses };
            let _ = g.renderer.present(None, gpu.surface_format, target, &g.viewport);
        } else {
            self.cache = ui.into_cache();
        }
        let focus_id = probe.focus.clone();
        let input_bounds = std::mem::take(&mut probe.bounds);
        if let user_interface::State::Updated { input_method, redraw_request, mouse_interaction, .. } = state {
            self.ime_area = match input_method {
                iced_core::InputMethod::Enabled { cursor, .. } => Some(cursor),
                iced_core::InputMethod::Disabled => None,
            };
            self.redraw = redraw_request;
            self.set_icon(mouse_interaction);
        } else {
            // Outdated: the widgets want a rebuild.
            self.dirty = true;
        }
        for m in bus {
            self.apply(m);
            self.dirty = true;
        }
        self.set_focus(focus_id.and_then(|id| self.model.text_inputs().into_iter().find(|n| iced_id(*n) == id)));
        self.update_ellipsis(&input_bounds);
        statuses
    }

    fn set_icon(&mut self, i: mouse::Interaction) {
        use mouse::Interaction as I;
        self.icon = match i {
            I::Pointer | I::Alias | I::Copy | I::ContextMenu | I::Help | I::Cell | I::ZoomIn | I::ZoomOut => CursorIcon::Pointer,
            I::Text => CursorIcon::Text,
            I::Crosshair => CursorIcon::Crosshair,
            I::Grab => CursorIcon::Grab,
            I::Grabbing => CursorIcon::Grabbing,
            I::NotAllowed | I::NoDrop => CursorIcon::NotAllowed,
            I::Wait | I::Progress => CursorIcon::Wait,
            I::Move | I::AllScroll => CursorIcon::Move,
            I::ResizingHorizontally | I::ResizingColumn => CursorIcon::ResizeEw,
            I::ResizingVertically | I::ResizingRow => CursorIcon::ResizeNs,
            I::ResizingDiagonallyUp => CursorIcon::ResizeNesw,
            I::ResizingDiagonallyDown => CursorIcon::ResizeNwse,
            I::None | I::Idle | I::Hidden => CursorIcon::Default,
        };
        if self.icon != self.icon_sent {
            self.icon_sent = self.icon;
            self.icon_request = Some(self.icon);
        }
    }

    fn set_focus(&mut self, now: Option<WidgetId>) {
        if now == self.focused {
            return;
        }
        if let Some(old) = self.focused {
            self.push(old, UiSignalKind::Focus(false));
        }
        if let Some(new) = now {
            self.push(new, UiSignalKind::Focus(true));
        }
        self.focused = now;
        self.assets.focus = now;
        self.dirty = true;
        if now.is_none() {
            self.ime_area = None;
        }
        self.refresh_text_request();
    }

    /// Reads the `follow_end` flags of a new model: a node that starts following snaps to its end;
    /// the model then follows only the pinned nodes (a user scroll away unpins until the end is
    /// reached again).
    fn follow_flags(&mut self) {
        let mut now = HashSet::new();
        self.model.walk_mut(&mut |n| {
            if matches!(n.kind, NodeKind::Scroll { follow_end: true }) {
                now.insert(n.id);
            }
        });
        for id in &now {
            if !self.following.contains(id) {
                self.pinned.insert(*id);
                self.snap_pending.push(*id);
            }
        }
        self.pinned.retain(|id| now.contains(id));
        self.following = now;
        self.apply_follow();
    }

    fn apply_follow(&mut self) {
        let pinned = &self.pinned;
        self.model.walk_mut(&mut |n| {
            if let NodeKind::Scroll { follow_end } = &mut n.kind {
                *follow_end = pinned.contains(&n.id);
            }
        });
    }

    /// Cuts the one-line `ellipsize` texts that do not fit the width iced gave them and reports
    /// `Truncated` when that changes. The width comes from the bounds of the last built interface
    /// (so a resize is covered), the text width from iced's own paragraph shaping.
    fn update_ellipsis(&mut self, bounds: &[(iced_core::widget::Id, Rectangle)]) {
        use iced_core::text::Paragraph as _;
        let mut jobs = Vec::new();
        for id in self.model.text_inputs() {
            let Some(n) = self.model.find(id) else { continue };
            let NodeKind::TextInput { value, read_only: true, multiline: false, ellipsize: true, .. } = &n.kind else { continue };
            let Some((_, b)) = bounds.iter().find(|(i, _)| *i == iced_id(id)) else { continue };
            let pad = n.style().padding.unwrap_or(crate::style::Edges::ZERO);
            jobs.push((id, value.clone(), (b.width - pad.left - pad.right - 2.0).max(1.0), *n.style()));
        }
        let alive: HashSet<WidgetId> = jobs.iter().map(|j| j.0).collect();
        self.assets.ellipsis.retain(|id, _| alive.contains(id));
        for (id, value, avail, style) in jobs {
            if self.assets.ellipsis.get(&id).is_some_and(|e| e.value == value && e.avail == avail.to_bits()) {
                continue;
            }
            let assets = &self.assets;
            let width = |s: &str| {
                iced_wgpu::graphics::text::Paragraph::with_text(iced_core::text::Text {
                    content: s,
                    bounds: Size::INFINITE,
                    size: iced_core::Pixels(view::font_size(&style)),
                    line_height: iced_core::text::LineHeight::default(),
                    font: view::font(&style, assets),
                    align_x: iced_core::text::Alignment::Default,
                    align_y: iced_core::alignment::Vertical::Top,
                    shaping: iced_core::text::Shaping::Advanced,
                    wrapping: iced_core::text::Wrapping::None,
                    ellipsis: iced_core::text::Ellipsis::None,
                    hint_factor: None,
                })
                .min_width()
            };
            let shown = if width(&value) <= avail {
                None
            } else {
                let base: Vec<char> = value.strip_suffix("...").unwrap_or(&value).chars().collect();
                let (mut lo, mut hi) = (0usize, base.len());
                while lo < hi {
                    let mid = (lo + hi).div_ceil(2);
                    let cand: String = base[..mid].iter().collect::<String>() + "...";
                    if width(&cand) <= avail {
                        lo = mid;
                    } else {
                        hi = mid - 1;
                    }
                }
                Some(base[..lo].iter().collect::<String>() + "...")
            };
            let cut = shown.is_some();
            let was = self.assets.ellipsis.get(&id).is_some_and(|e| e.shown.is_some());
            if cut != was {
                self.push(id, UiSignalKind::Truncated(cut));
            }
            self.assets.ellipsis.insert(id, assets::Ellipsis { value, avail: avail.to_bits(), shown });
            self.dirty = true;
        }
    }

    /// Queues `SetTextInput` / area when the wanted state differs from what was sent.
    fn refresh_text_request(&mut self) {
        let want = self.focused.map(|_| {
            let r = self.ime_area.unwrap_or(Rectangle::new(iced_core::Point::ORIGIN, Size::ZERO));
            TextInputArea { x: r.x as i32, y: r.y as i32, w: r.width.ceil() as i32, h: r.height.ceil() as i32, cursor: 0 }
        });
        if want != self.text_sent {
            self.text_sent = want;
            self.text_request = Some(want);
        }
    }

    /// Applies one widget message to the model and queues its signal (value write-back
    /// semantics of API.md section 7: edit locally, report, the plugin writes the tree).
    fn apply(&mut self, msg: Msg) {
        match msg {
            Msg::Click(id) => {
                if self.model.find(id).is_some_and(|n| n.enabled) {
                    self.push(id, UiSignalKind::Click);
                }
            }
            Msg::Toggle(id, v) => {
                let Some(n) = self.model.find_mut(id).filter(|n| n.enabled) else { return };
                if let NodeKind::Checkbox { checked, .. } = &mut n.kind
                    && *checked != v
                {
                    *checked = v;
                    self.push(id, UiSignalKind::Changed(UiValue::Bool(v)));
                }
            }
            Msg::Slide(id, v) => {
                let Some(n) = self.model.find_mut(id).filter(|n| n.enabled) else { return };
                if let NodeKind::Slider { min, max, value, .. } = &mut n.kind {
                    let v = v.clamp(*min, *max);
                    if v != *value {
                        *value = v;
                        self.push(id, UiSignalKind::Changed(UiValue::F32(v)));
                    }
                }
            }
            Msg::Input(id, mut s) => {
                let Some(n) = self.model.find_mut(id).filter(|n| n.enabled) else { return };
                if let NodeKind::TextInput { value, max_len, read_only: false, .. } = &mut n.kind {
                    if *max_len > 0 && s.chars().count() > *max_len as usize {
                        s = s.chars().take(*max_len as usize).collect();
                    }
                    if s != *value {
                        value.clone_from(&s);
                        self.push(id, UiSignalKind::Changed(UiValue::Text(s)));
                    }
                }
            }
            Msg::Submit(id) => {
                let Some(n) = self.model.find(id).filter(|n| n.enabled) else { return };
                if let NodeKind::TextInput { value, read_only: false, .. } = &n.kind {
                    let v = value.clone();
                    self.push(id, UiSignalKind::Submit(v));
                }
            }
            Msg::Scrolled(id, at_end) => {
                // A user scroll away from the end stops following; back to the end resumes it.
                if !at_end {
                    self.pinned.remove(&id);
                } else if self.following.contains(&id) {
                    self.pinned.insert(id);
                }
                self.apply_follow();
                self.push(id, UiSignalKind::Scrolled { at_end });
            }
            Msg::Edit(id, action) => {
                if !action.is_edit()
                    && let Some((_, content)) = self.assets.editors.get_mut(&id)
                {
                    content.perform(action);
                }
            }
            Msg::Enter(id) => {
                let Some(n) = self.model.find(id) else { return };
                let (blocking, hover) = (n.blocking, n.hover_signals);
                if blocking {
                    let _ = self.over.insert(id);
                }
                if hover && self.hovering.insert(id) {
                    self.push(id, UiSignalKind::Hover(true));
                }
            }
            Msg::Pointer(id, ev) => {
                if self.model.find(id).is_some_and(|n| n.enabled && matches!(n.kind, NodeKind::GpuView { pointer: true, .. })) {
                    self.push(id, UiSignalKind::Pointer { pos: ev.pos, buttons: ev.buttons, wheel: ev.wheel });
                }
            }
            Msg::Exit(id) => {
                let _ = self.over.remove(&id);
                if self.hovering.remove(&id) {
                    self.push(id, UiSignalKind::Hover(false));
                }
            }
        }
    }

    /// Tab / Shift+Tab move the focus between text inputs, Escape blurs the focused one.
    fn nav_for(&self, ev: &InputEvent) -> Option<Nav> {
        use efeengine_core::input::{ElementState, Key as EKey, NamedKey};
        let InputEventKind::Key { logical: EKey::Named(k), state: ElementState::Pressed, mods, .. } = &ev.kind else { return None };
        match k {
            NamedKey::Tab if !self.model.text_inputs().is_empty() => Some(if mods.shift() { Nav::Previous } else { Nav::Next }),
            NamedKey::Escape if self.focused.is_some() => Some(Nav::Blur),
            _ => None,
        }
    }

    fn pointer_over(&self) -> bool {
        !self.over.is_empty() || self.model.modal()
    }

    fn clear_hover(&mut self) {
        self.over.clear();
        let left: Vec<WidgetId> = self.hovering.drain().collect();
        for id in left {
            self.push(id, UiSignalKind::Hover(false));
        }
    }

    fn set_viewport(&mut self, gpu: &Gpu) {
        let scale = gpu.scale_factor.max(0.01);
        let vp = Viewport::with_physical_size(
            Size::new(gpu.size.0.max(1), gpu.size.1.max(1)),
            renderer::Scale { window: scale, application: 1.0 },
        );
        self.logical = vp.logical_size();
        self.conv.scale = scale;
        self.dirty = true;
        if let Some(g) = self.gpu.as_mut() {
            g.viewport = vp;
        }
    }
}

impl Default for IcedBackend {
    fn default() -> Self {
        Self::new()
    }
}

/// Finds the focused widget that has an id (text inputs; their ids come from `iced_id`).
struct FocusProbe {
    focus: Option<iced_core::widget::Id>,
    /// Every focusable widget with an id and its bounds (the text inputs).
    bounds: Vec<(iced_core::widget::Id, Rectangle)>,
}

impl Operation for FocusProbe {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(&mut self, id: Option<&iced_core::widget::Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if state.is_focused() && id.is_some() {
            self.focus = id.cloned();
        }
        if let Some(id) = id {
            self.bounds.push((id.clone(), bounds));
        }
    }

    fn finish(&self) -> Outcome<()> {
        Outcome::None
    }
}

/// One enclosing `scrollable`, found while traversing the widget tree.
#[derive(Clone)]
struct ScrollInfo {
    id: iced_core::widget::Id,
    /// The scrollable's viewport, in layout (untranslated) coordinates.
    bounds: Rectangle,
    /// The current scroll translation.
    translation: iced_core::Vector,
    /// Where the content is laid out (filled in from the scrollable's `container` report).
    content_origin: iced_core::Point,
}

/// Finds the target widget and its nearest enclosing scrollable, computing the [`AbsoluteOffset`]
/// that brings the target minimally into view. The result is applied afterwards with
/// `operation::scrollable::scroll_to`.
struct ScrollToOp {
    target: iced_core::widget::Id,
    /// Enclosing scrollables, outer to inner.
    stack: Vec<ScrollInfo>,
    /// A scrollable whose `scrollable` ran and whose content is traversed next.
    pending: Option<ScrollInfo>,
    /// `(scrollable id, offset)` once the target is located.
    result: Option<(iced_core::widget::Id, iced_core::widget::operation::scrollable::AbsoluteOffset<Option<f32>>)>,
}

impl ScrollToOp {
    fn new(target: iced_core::widget::Id) -> Self {
        Self { target, stack: Vec::new(), pending: None, result: None }
    }

    fn try_scroll(&mut self, target_bounds: Rectangle, enclosing: Option<ScrollInfo>) {
        if self.result.is_some() {
            return;
        }
        let Some(enclosing) = enclosing else { return };
        let cx = target_bounds.x - enclosing.content_origin.x;
        let cy = target_bounds.y - enclosing.content_origin.y;
        let (tx, ty) = (enclosing.translation.x, enclosing.translation.y);
        let (bw, bh) = (enclosing.bounds.width, enclosing.bounds.height);

        let nx = if cx < tx {
            cx
        } else if cx + target_bounds.width > tx + bw {
            cx + target_bounds.width - bw
        } else {
            tx
        };
        let ny = if cy < ty {
            cy
        } else if cy + target_bounds.height > ty + bh {
            cy + target_bounds.height - bh
        } else {
            ty
        };

        self.result = Some((enclosing.id.clone(), iced_core::widget::operation::scrollable::AbsoluteOffset { x: Some(nx), y: Some(ny) }));
    }
}

impl Operation for ScrollToOp {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if let Some(info) = self.pending.take() {
            self.stack.push(info);
            operate(self);
            self.stack.pop();
        } else {
            operate(self);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&iced_core::widget::Id>,
        bounds: Rectangle,
        _content: Size,
        translation: iced_core::Vector,
        _state: &mut dyn iced_core::widget::operation::Scrollable,
    ) {
        if let Some(id) = id {
            if *id == self.target {
                // The target is itself a scrollable: bring its viewport into view in its parent.
                let enclosing = self.stack.last().cloned();
                self.try_scroll(bounds, enclosing);
                return;
            }
            self.pending = Some(ScrollInfo { id: id.clone(), bounds, translation, content_origin: bounds.position() });
        }
    }

    fn container(&mut self, id: Option<&iced_core::widget::Id>, bounds: Rectangle, _viewport: &Rectangle) {
        // A scrollable reports its content bounds as a `container` with its own id right after
        // `scrollable`; that is where its content origin lives.
        if let (Some(info), Some(id)) = (&mut self.pending, id)
            && *id == info.id
        {
            info.content_origin = bounds.position();
        }
    }

    fn text_input(
        &mut self,
        id: Option<&iced_core::widget::Id>,
        bounds: Rectangle,
        _state: &mut dyn iced_core::widget::operation::TextInput,
    ) {
        if let Some(id) = id
            && *id == self.target
        {
            let enclosing = self.stack.last().cloned();
            self.try_scroll(bounds, enclosing);
        }
    }
}

impl UiBackend for IcedBackend {
    fn init(&mut self, cx: &mut UiBackendCx) {
        self.window = cx.window;
        self.conv.scale = cx.scale_factor.max(0.01);
        self.logical = Size::new(cx.logical_size.0, cx.logical_size.1);
    }

    fn set_painters(&mut self, painters: &crate::painter::UiPainters) {
        self.painters = Some(painters.clone());
    }

    fn input(&mut self, ev: &InputEvent) -> Filter {
        if self.broken {
            return Filter::Pass;
        }
        let mut events = Vec::new();
        if let Some(p) = self.conv.convert(ev, &mut events) {
            self.cursor = mouse::Cursor::Available(p);
        }
        let unfocused = matches!(ev.kind, InputEventKind::Window(WindowEvent::Focused(false)));
        if unfocused {
            self.cursor = mouse::Cursor::Unavailable;
        }
        if events.is_empty() || self.model.is_empty() || self.gpu.is_none() {
            if unfocused {
                self.clear_hover();
            }
            return Filter::Pass;
        }
        let nav = self.nav_for(ev);
        self.dirty = true;
        let statuses = self.update(&events, None, nav);
        if unfocused {
            self.clear_hover();
        }
        let used = statuses.contains(&Status::Captured);
        let captured = match &ev.kind {
            InputEventKind::MouseMotion { .. }
            | InputEventKind::MouseButton { .. }
            | InputEventKind::MouseWheel { .. }
            | InputEventKind::Touch { .. } => used || self.pointer_over(),
            InputEventKind::Key { .. } | InputEventKind::Text(_) | InputEventKind::TextEditing { .. } => {
                used || nav.is_some() || self.focused.is_some() || self.model.modal()
            }
            InputEventKind::Window(_) => false,
        };
        if captured { Filter::Captured } else { Filter::Pass }
    }

    fn sync(&mut self, tree: &UiTree, changes: &[UiChange], _theme: &UiTheme, cx: &mut UiBackendCx) {
        for (h, img) in &cx.images {
            self.assets.set_image(*h, img);
        }
        for ch in changes {
            if let UiChange::Font(id) = ch
                && let Some(f) = tree.font(*id)
                && self.assets.load_font(*id, &f.bytes).is_none()
            {
                efeengine_core::prelude::global_warn(&format!("[efeengine-ui] font \"{}\" has no usable face", f.name));
            }
        }
        self.dirty = true;
        self.model = Model::build(tree, self.window);
        self.assets.refresh_editors(&self.model);
        self.follow_flags();
        // `UiTree::scroll_into_view` / `scroll_to_key`: scroll on the next update.
        self.scroll_pending.extend(changes.iter().filter_map(|c| match c {
            UiChange::ScrollTo(id) => Some(*id),
            _ => None,
        }));
        // `UiTree::blur`: unfocus on the next update, and report it right away.
        if changes.iter().any(|c| matches!(c, UiChange::Blur(w) if w.is_none_or(|w| w == self.window))) && self.focused.is_some() {
            self.blur_pending = true;
            self.set_focus(None);
        }
        // Forget ids that are gone or no longer interesting; a surviving widget keeps its state
        // in iced's cache, so its enter / exit pairs stay consistent.
        let m = &self.model;
        self.over.retain(|id| m.find(*id).is_some_and(|n| n.blocking));
        self.hovering.retain(|id| m.find(*id).is_some_and(|n| n.hover_signals));
        if self.focused.is_some_and(|f| m.find(f).is_none()) {
            self.focused = None;
            self.ime_area = None;
            self.refresh_text_request();
        }
    }

    fn drain_signals(&mut self, out: &mut Vec<UiSignal>) {
        out.append(&mut self.signals);
    }

    fn capture(&self) -> UiCapture {
        UiCapture { pointer: self.pointer_over(), keyboard: self.focused.is_some() || self.model.modal() }
    }

    fn resize(&mut self, logical: (f32, f32), scale: f32) {
        self.conv.scale = scale.max(0.01);
        self.logical = Size::new(logical.0, logical.1);
        self.dirty = true;
    }

    fn gpu_init(&mut self, gpu: &Gpu) {
        let engine = Engine::new(gpu.adapter, gpu.device.clone(), gpu.queue.clone(), gpu.surface_format, None, Shell::headless());
        let renderer = Renderer::new(engine, renderer::Settings::default());
        let viewport = Viewport::with_physical_size(Size::new(1, 1), renderer::Scale { window: 1.0, application: 1.0 });
        self.gpu = Some(GpuState { renderer, viewport });
        self.set_viewport(gpu);
    }

    fn gpu_resize(&mut self, gpu: &Gpu) {
        self.set_viewport(gpu);
    }

    fn render(&mut self, gpu: &Gpu, target: &wgpu::TextureView) {
        if self.model.is_empty() || self.gpu.is_none() {
            return;
        }
        let t0 = HostInstant::now();
        self.stats_t0 = t0;
        #[cfg_attr(
            not(target_arch = "wasm32"),
            expect(clippy::disallowed_methods, reason = "iced redraw events and requests carry iced's own `Instant`")
        )]
        let due = match self.redraw {
            window::RedrawRequest::NextFrame => true,
            window::RedrawRequest::At(t) => Instant::now() >= t,
            window::RedrawRequest::Wait => false,
        };
        let active = self.dirty || due || !self.drawn;
        if active {
            // `RedrawRequested` lets widgets refresh their status and request the input method
            // and the next redraw; the same interface is then drawn.
            self.dirty = false;
            self.redraw = window::RedrawRequest::Wait;
            #[cfg_attr(
                not(target_arch = "wasm32"),
                expect(clippy::disallowed_methods, reason = "iced redraw events and requests carry iced's own `Instant`")
            )]
            let _ = self.update(&[Event::Window(window::Event::RedrawRequested(Instant::now()))], Some((gpu, target)), None);
            self.drawn = true;
            self.rebuilds += 1;
            self.refresh_text_request();
        } else if self.gpu.is_some() {
            // Nothing changed: no rebuild, no layout, no draw; the renderer still holds the
            // primitives of the last frame, the engine cleared the target, so present again.
            // GPU views are repainted every frame (they animate); the rest is the old frame.
            self.view_painter.paint(&self.assets.views, self.painters.as_ref(), gpu);
            if let Some(g) = self.gpu.as_mut() {
                let _ = g.renderer.present(None, gpu.surface_format, target, &g.viewport);
            }
        }
        if self.stats_on {
            let el = t0.elapsed();
            if active {
                self.stats.active += 1;
                self.stats.active_total += el;
            } else {
                self.stats.idle += 1;
                self.stats.idle_total += el;
            }
            if self.stats.active + self.stats.idle == 300 {
                let s = &self.stats;
                let avg = |t: std::time::Duration, n: u32| if n == 0 { 0.0 } else { t.as_secs_f64() * 1000.0 / n as f64 };
                let (a, i) = (avg(s.active_total, s.active), avg(s.idle_total, s.idle));
                let build = avg(s.active_build, s.active);
                efeengine_core::prelude::global_info(&format!(
                    "[efeengine-ui] iced overlay over 300 frames: active {a:.3} ms ({} frames, {build:.3} build+layout+update+draw, {:.3} present), idle {i:.3} ms ({} frames)",
                    s.active,
                    a - build,
                    s.idle
                ));
                self.stats = Stats::default();
            }
        }
    }

    fn take_text_input(&mut self) -> Option<Option<TextInputArea>> {
        self.text_request.take()
    }

    fn take_cursor_icon(&mut self) -> Option<CursorIcon> {
        self.icon_request.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Layer;

    #[test]
    fn focus_loss_clears_hover_and_cursor() {
        let mut be = IcedBackend::new();
        let mut cx = UiBackendCx::new((400.0, 300.0), 1.0);
        be.init(&mut cx);
        let mut tree = UiTree::new();
        let l = tree.layer("root", Layer::fill(0));
        let b = tree.button(l, "ok").hover_signals().id();
        let changes = tree.take_changes();
        be.sync(&tree, &changes, tree.theme(), &mut cx);
        be.cursor = mouse::Cursor::Available(iced_core::Point::new(10.0, 10.0));
        be.over.insert(b);
        be.hovering.insert(b);
        assert!(be.capture().pointer);

        let f = be.input(&InputEvent::new(InputEventKind::Window(WindowEvent::Focused(false))));
        assert_eq!(f, Filter::Pass);
        assert_eq!(be.cursor, mouse::Cursor::Unavailable);
        assert!(!be.capture().pointer);
        assert!(be.hovering.is_empty());
        let mut sigs = Vec::new();
        be.drain_signals(&mut sigs);
        assert_eq!(sigs.len(), 1);
        assert_eq!(sigs[0].widget, b);
        assert_eq!(sigs[0].kind, UiSignalKind::Hover(false));
    }
}
