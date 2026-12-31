//! The web backend: the [`UiTree`] as DOM elements under the `#ui` layer element (wasm32 only).
//! Design and consequences: `docs/ui/API.md` sections 5, 6, 10 and 12; the pure parts
//! (element mapping, class list, declarations, diff) are in [`crate::dom_plan`].
//!
//! - One element per node, found by the `data-efui-id` attribute (`WidgetId::to_bits`). Inline
//!   style = the resolved normal style; hover, pressed, focus and disabled come from the theme
//!   stylesheet (`<style id="efui-theme">`).
//! - One delegated listener per event type on the layer element (no closure per widget). The
//!   closures live in the backend and are removed again on drop.
//! - Only the DOM thread (main) touches this; the backend is not `Send`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{
    CanvasRenderingContext2d, Document, Element, Event, EventTarget, FontFace, HtmlCanvasElement, HtmlElement, HtmlInputElement,
    HtmlTextAreaElement, ImageData, KeyboardEvent, MouseEvent, PointerEvent, Text, WheelEvent,
};

use crate::backend::ImageIdExt;
use crate::backend::{UiBackend, UiBackendCx};
use crate::capture::UiCapture;
use crate::css;
use crate::dom_plan::{self, Decl};
use crate::id::{Owner, WidgetId};
use crate::journal::UiChange;
use crate::node::{ImageFit, KindTag, NodeKind};
use crate::painter::{UiPainters, ViewTarget};
use crate::signal::{UiSignal, UiSignalKind, UiValue};
use crate::style::FontId;
use crate::theme::Theme;
use crate::tree::UiTree;
use efeengine_core::render::{ExtraSurface, Gpu};

mod nine;

const ID_ATTR: &str = "data-efui-id";
/// Marks the layer element; core's key handling ignores events from inside it.
const LAYER_ATTR: &str = "data-efui-layer";
const DEFAULT_LAYER_ID: &str = "ui";

#[derive(Default)]
struct Shared {
    signals: Vec<UiSignal>,
    kinds: HashMap<u64, KindTag>,
    hover: HashSet<u64>,
    /// The pointer is over something inside the layer element (pointerover / pointerout).
    over: bool,
    /// Element to blur once the listener has released the borrow: `blur()` fires `focusout`
    /// synchronously, which re-enters a listener and would borrow `Shared` again.
    blur: Option<HtmlElement>,
    /// Scroll nodes with `follow_end`, and those that stick to the end (a user scroll away from
    /// it unpins until the end is reached again), by `WidgetId::to_bits`.
    following: HashSet<u64>,
    pinned: HashSet<u64>,
    /// Scroll nodes whose next `scroll` event is our own `scrollTop` write.
    own_scroll: HashSet<u64>,
}

struct Entry {
    el: HtmlElement,
    /// Checkbox: the `<input>`.
    input: Option<HtmlInputElement>,
    /// Checkbox: the label span.
    label_span: Option<HtmlElement>,
    /// Button: the text node shown while the node has no children.
    label_text: Option<Text>,
    /// The inline declarations last written.
    decls: Vec<Decl>,
    /// The resolved direction last used for this node's children.
    dir: crate::style::Direction,
    /// Modal layer root: the full-window backdrop element and its declarations.
    backdrop: Option<(HtmlElement, Vec<Decl>)>,
    /// `GpuView`: painter name and the extra surface of its canvas (API.md section 17.3).
    gpu: Option<GpuViewState>,
}

/// What the web backend keeps for one `GpuView` node.
struct GpuViewState {
    painter: Arc<str>,
    /// Created lazily at render time (needs `&Gpu`); `Err` once creation failed (logged once).
    surface: Option<Result<ExtraSurface, ()>>,
    /// `(physical size, scale bits, format)` the painter's `resize` last got.
    seen: Option<((u32, u32), u32, efeengine_core::wgpu::TextureFormat)>,
}

struct Listener {
    target: EventTarget,
    kind: &'static str,
    closure: Closure<dyn FnMut(Event)>,
    capture: bool,
}

pub struct WebBackend {
    inner: Option<Inner>,
}

struct Inner {
    /// The window this instance shows (`UiBackendCx::window`).
    window: u32,
    document: Document,
    root: HtmlElement,
    theme_style: HtmlElement,
    theme_written: bool,
    entries: HashMap<WidgetId, Entry>,
    /// Ellipsized texts and whether each was last reported cut.
    trunc: HashMap<WidgetId, bool>,
    /// The loaded font faces (kept alive here; also in `document.fonts`), by font id.
    fonts: HashMap<FontId, FontFace>,
    /// Cached object URLs for 9-slice textures (CSS custom properties on `root`).
    nine: nine::NineSliceUrls,
    shared: Rc<RefCell<Shared>>,
    listeners: Vec<Listener>,
    painters: Option<UiPainters>,
    /// Painter names already warned about as missing.
    warned: HashSet<Arc<str>>,
}

impl WebBackend {
    pub fn new() -> Self {
        Self { inner: None }
    }
}

impl Default for WebBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn warn(msg: &str) {
    web_sys::console::warn_1(&format!("efeengine-ui: {msg}").into());
}

/// The layer element of a secondary window: a `div[data-efui-window]` next to the window's canvas
/// (inside the wrapper `Engine::create_window` made, or the parent of an existing canvas).
fn find_or_create_window_root(document: &Document, window: u32) -> Option<HtmlElement> {
    let canvas = efeengine_core::window::canvas_of(window)?;
    let parent = canvas.parent_element()?;
    let sel = format!("[data-efui-window=\"{window}\"]");
    if let Ok(Some(el)) = parent.query_selector(&sel) {
        return el.dyn_into().ok();
    }
    let el: HtmlElement = document.create_element("div").ok()?.dyn_into().ok()?;
    let _ = el.set_attribute("data-efui-window", &window.to_string());
    let _ = el.style().set_property("position", "absolute");
    let _ = el.style().set_property("inset", "0");
    let _ = el.style().set_property("overflow", "hidden");
    let _ = el.style().set_property("pointer-events", "none");
    // The layer is positioned against its parent: make sure the parent is a positioning context.
    if let Some(p) = parent.dyn_ref::<HtmlElement>() {
        let pos =
            web_sys::window().and_then(|w| w.get_computed_style(p).ok().flatten()).and_then(|st| st.get_property_value("position").ok());
        if pos.as_deref() == Some("static") {
            let _ = p.style().set_property("position", "relative");
        }
    }
    parent.append_child(&el).ok()?;
    Some(el)
}

fn find_or_create_root(document: &Document) -> Option<HtmlElement> {
    let cfg = efeengine_core::engine::config::startup_config();
    let id = cfg.ui_layer_id.as_deref().unwrap_or(DEFAULT_LAYER_ID);
    if let Some(el) = document.get_element_by_id(id) {
        return el.dyn_into().ok();
    }
    let el: HtmlElement = document.create_element("div").ok()?.dyn_into().ok()?;
    el.set_id(id);
    let _ = el.style().set_property("position", "absolute");
    let _ = el.style().set_property("inset", "0");
    let _ = el.style().set_property("pointer-events", "none");
    let canvas_id = cfg.canvas_id.as_deref().unwrap_or("canvas");
    let parent = document.get_element_by_id(canvas_id).and_then(|c| c.parent_element()).or_else(|| document.body().map(Into::into))?;
    parent.append_child(&el).ok()?;
    Some(el)
}

fn head_style(document: &Document, id: &str) -> Option<HtmlElement> {
    if let Some(el) = document.get_element_by_id(id) {
        return el.dyn_into().ok();
    }
    let el: HtmlElement = document.create_element("style").ok()?.dyn_into().ok()?;
    el.set_id(id);
    document.head()?.append_child(&el).ok()?;
    Some(el)
}

impl UiBackend for WebBackend {
    fn init(&mut self, cx: &mut UiBackendCx) {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            warn("no document, the web backend does nothing");
            return;
        };
        let window = cx.window;
        let root = if window == 0 { find_or_create_root(&document) } else { find_or_create_window_root(&document, window) };
        let Some(root) = root else {
            warn(&format!("could not find or create the ui layer element of window {window}"));
            return;
        };
        let (Some(base_style), Some(theme_style)) = (head_style(&document, "efui-base"), head_style(&document, "efui-theme")) else {
            warn("could not create the stylesheets");
            return;
        };
        base_style.set_text_content(Some(css::base_stylesheet()));
        let _ = root.set_attribute(LAYER_ATTR, "");
        let shared = Rc::new(RefCell::new(Shared::default()));
        let mut inner = Inner {
            window,
            document,
            root,
            theme_style,
            theme_written: false,
            entries: HashMap::new(),
            trunc: HashMap::new(),
            fonts: HashMap::new(),
            nine: nine::NineSliceUrls::default(),
            shared,
            listeners: Vec::new(),
            painters: None,
            warned: HashSet::new(),
        };
        inner.attach_listeners();
        self.inner = Some(inner);
    }

    fn sync(&mut self, tree: &UiTree, changes: &[UiChange], theme: &Theme, cx: &mut UiBackendCx) {
        if let Some(inner) = &mut self.inner {
            inner.sync(tree, changes, theme, cx);
        }
    }

    fn drain_signals(&mut self, out: &mut Vec<UiSignal>) {
        if let Some(inner) = &mut self.inner {
            inner.follow_scrolls();
            inner.report_truncation();
            out.append(&mut inner.shared.borrow_mut().signals);
        }
    }

    fn set_painters(&mut self, painters: &UiPainters) {
        if let Some(inner) = &mut self.inner {
            inner.painters = Some(painters.clone());
        }
    }

    /// Runs inside the engine's render overlay pass, after the game renderer: paints every
    /// shown GPU view into its own canvas. Never draws into `_target` (the DOM canvases sit
    /// above the main canvas).
    fn render(&mut self, gpu: &Gpu, _target: &efeengine_core::wgpu::TextureView) {
        if let Some(inner) = &mut self.inner {
            inner.paint_gpu_views(gpu);
        }
    }

    fn capture(&self) -> UiCapture {
        let Some(inner) = &self.inner else { return UiCapture::default() };
        let pointer = inner.shared.borrow().over && inner.root.matches(":hover").unwrap_or(true);
        let keyboard = inner.document.active_element().is_some_and(|a| {
            inner.root.contains(Some(&a))
                && matches!(a.tag_name().to_ascii_lowercase().as_str(), "input" | "button" | "textarea" | "select")
        });
        UiCapture { pointer, keyboard }
    }
}

/// The widget element at or above `target` (up to the layer element) whose kind satisfies `pred`.
fn widget_at(shared: &Shared, root: &Element, target: Option<EventTarget>, pred: impl Fn(KindTag) -> bool) -> Option<(WidgetId, Element)> {
    let mut cur = target?.dyn_into::<Element>().ok();
    while let Some(el) = cur {
        if el == *root {
            return None;
        }
        if let Some(bits) = el.get_attribute(ID_ATTR).and_then(|s| s.parse::<u64>().ok())
            && shared.kinds.get(&bits).is_some_and(|k| pred(*k))
        {
            return Some((WidgetId::from_bits(bits), el));
        }
        cur = el.parent_element();
    }
    None
}

fn signal(widget: WidgetId, kind: UiSignalKind) -> UiSignal {
    UiSignal { widget, key: None, owner: Owner::Game, kind }
}

fn input_of(target: Option<EventTarget>) -> Option<HtmlInputElement> {
    target?.dyn_into().ok()
}

impl Inner {
    fn listen(&mut self, kind: &'static str, mut f: impl FnMut(&mut Shared, &Element, Event) -> Option<Vec<UiSignal>> + 'static) {
        let shared = self.shared.clone();
        let root: Element = self.root.clone().into();
        let closure = Closure::<dyn FnMut(Event)>::new(move |e: Event| {
            let blur = {
                let mut sh = shared.borrow_mut();
                if let Some(mut sigs) = f(&mut sh, &root, e) {
                    sh.signals.append(&mut sigs);
                }
                sh.blur.take()
            };
            if let Some(h) = blur {
                let _ = h.blur();
            }
        });
        let target: EventTarget = self.root.clone().into();
        if target.add_event_listener_with_callback(kind, closure.as_ref().unchecked_ref()).is_ok() {
            self.listeners.push(Listener { target, kind, closure, capture: false });
        } else {
            warn(&format!("could not add the {kind} listener"));
        }
    }

    fn attach_listeners(&mut self) {
        use KindTag::*;
        self.listen("click", |sh, root, e| {
            let (id, el) = widget_at(sh, root, e.target(), |k| matches!(k, Button | Checkbox))?;
            // A mouse or touch click (detail > 0) gives the focus back to the page, so the game
            // keeps its keys; a keyboard activation (detail 0) keeps it for keyboard navigation.
            if e.dyn_ref::<web_sys::MouseEvent>().is_some_and(|m| m.detail() > 0)
                && let Some(active) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.active_element())
                && el.contains(Some(&active))
                && let Ok(h) = active.dyn_into::<HtmlElement>()
            {
                sh.blur = Some(h);
            }
            (sh.kinds.get(&id.to_bits()) == Some(&Button)).then(|| vec![signal(id, UiSignalKind::Click)])
        });
        self.listen("change", |sh, root, e| {
            let input = input_of(e.target())?;
            if input.type_() != "checkbox" {
                return None;
            }
            let (id, _) = widget_at(sh, root, e.target(), |k| k == Checkbox)?;
            Some(vec![signal(id, UiSignalKind::Changed(UiValue::Bool(input.checked())))])
        });
        self.listen("input", |sh, root, e| {
            let input = input_of(e.target())?;
            match input.type_().as_str() {
                "range" => {
                    let (id, _) = widget_at(sh, root, e.target(), |k| k == Slider)?;
                    let v = input.value().parse::<f32>().ok()?;
                    Some(vec![signal(id, UiSignalKind::Changed(UiValue::F32(v)))])
                }
                "text" | "password" => {
                    let (id, _) = widget_at(sh, root, e.target(), |k| k == TextInput)?;
                    Some(vec![signal(id, UiSignalKind::Changed(UiValue::Text(input.value())))])
                }
                _ => None,
            }
        });
        self.listen("keydown", |sh, root, e| {
            let ke = e.clone().dyn_into::<KeyboardEvent>().ok()?;
            // Escape leaves a text field (the browser would keep the focus, and the game its
            // keys blocked), like the other backends.
            if ke.key() == "Escape"
                && widget_at(sh, root, e.target(), |k| k == TextInput).is_some()
                && let Some(h) = e.target().and_then(|t| t.dyn_into::<HtmlElement>().ok())
            {
                sh.blur = Some(h);
                return None;
            }
            if ke.key() != "Enter" || ke.is_composing() {
                return None;
            }
            let input = input_of(e.target())?;
            // A read-only input (selectable text) never submits.
            if input.read_only() {
                return None;
            }
            let (id, _) = widget_at(sh, root, e.target(), |k| k == TextInput)?;
            Some(vec![signal(id, UiSignalKind::Submit(input.value()))])
        });
        for (kind, focus) in [("focusin", true), ("focusout", false)] {
            self.listen(kind, move |sh, root, e| {
                let (id, _) = widget_at(sh, root, e.target(), |k| matches!(k, Button | Checkbox | Slider | TextInput))?;
                Some(vec![signal(id, UiSignalKind::Focus(focus))])
            });
        }
        // GPU views: pointer input in view-relative logical px (offsetX / offsetY). A press
        // captures the pointer, so the release (and drags) arrive even after leaving the view.
        // `buttons` is the DOM bitmask (1 left, 2 right, 4 middle), the same as `PointerEvent::LEFT` etc..
        for kind in ["pointerdown", "pointerup", "pointermove"] {
            self.listen(kind, move |sh, root, e| {
                let (id, el) = widget_at(sh, root, e.target(), |k| k == GpuView)?;
                let p = e.dyn_ref::<PointerEvent>()?;
                if kind == "pointerdown" {
                    let _ = el.set_pointer_capture(p.pointer_id());
                }
                let m: &MouseEvent = p.as_ref();
                let pos = (m.offset_x() as f32, m.offset_y() as f32);
                Some(vec![signal(id, UiSignalKind::Pointer { pos, buttons: m.buttons() as u8 & 7, wheel: (0.0, 0.0) })])
            });
        }
        self.listen("wheel", |sh, root, e| {
            let (id, _) = widget_at(sh, root, e.target(), |k| k == GpuView)?;
            let w = e.dyn_ref::<WheelEvent>()?;
            // In a frame the wheel scrolls the host page until the game has been clicked into.
            if let Some(page) = web_sys::window()
                && page.top().ok().flatten().is_some_and(|top| top != page)
                && !page.document().is_some_and(|d| d.has_focus().unwrap_or(true))
            {
                return None;
            }
            e.prevent_default();
            let m: &MouseEvent = w.as_ref();
            // DOM deltaY grows downwards; the signal follows iced (positive = up).
            let wheel = (-w.delta_x() as f32, -w.delta_y() as f32);
            let pos = (m.offset_x() as f32, m.offset_y() as f32);
            Some(vec![signal(id, UiSignalKind::Pointer { pos, buttons: m.buttons() as u8 & 7, wheel })])
        });
        // Hover: pointerover / pointerout bubble; every hover-enabled widget element above the
        // target that the pointer did not already come from (or go to) gets one signal.
        for (kind, enter) in [("pointerover", true), ("pointerout", false)] {
            self.listen(kind, move |sh, root, e| {
                let related = e.dyn_ref::<PointerEvent>().and_then(|p| p.related_target()).and_then(|t| t.dyn_into::<Element>().ok());
                let mut out = Vec::new();
                let mut cur = e.target().and_then(|t| t.dyn_into::<Element>().ok());
                while let Some(el) = cur {
                    if el == *root {
                        break;
                    }
                    if let Some(bits) = el.get_attribute(ID_ATTR).and_then(|s| s.parse::<u64>().ok())
                        && sh.hover.contains(&bits)
                        && !related.as_ref().is_some_and(|r| el.contains(Some(r)))
                    {
                        out.push(signal(WidgetId::from_bits(bits), UiSignalKind::Hover(enter)));
                    }
                    cur = el.parent_element();
                }
                if out.is_empty() { None } else { Some(out) }
            });
        }
        // A user scroll of a scroll node. `scroll` does not bubble, so the root listens in the
        // capture phase. Our own `scrollTop` writes (following the end) are skipped.
        {
            let shared = self.shared.clone();
            let closure = Closure::<dyn FnMut(Event)>::new(move |e: Event| {
                let Some(el) = e.target().and_then(|t| t.dyn_into::<Element>().ok()) else { return };
                let Some(bits) = el.get_attribute(ID_ATTR).and_then(|s| s.parse::<u64>().ok()) else { return };
                let Ok(mut sh) = shared.try_borrow_mut() else { return };
                if sh.kinds.get(&bits) != Some(&KindTag::Scroll) || sh.own_scroll.remove(&bits) {
                    return;
                }
                let at_end = el.scroll_height() - el.scroll_top() - el.client_height() <= 1;
                if !at_end {
                    sh.pinned.remove(&bits);
                } else if sh.following.contains(&bits) {
                    sh.pinned.insert(bits);
                }
                sh.signals.push(signal(WidgetId::from_bits(bits), UiSignalKind::Scrolled { at_end }));
            });
            let target: EventTarget = self.root.clone().into();
            if target.add_event_listener_with_callback_and_bool("scroll", closure.as_ref().unchecked_ref(), true).is_ok() {
                self.listeners.push(Listener { target, kind: "scroll", closure, capture: true });
            }
        }
        // Pointer-over-widget flag for `capture()`.
        let shared = self.shared.clone();
        let root: Element = self.root.clone().into();
        for kind in ["pointerover", "pointerout", "pointerup", "pointercancel"] {
            let shared = shared.clone();
            let root = root.clone();
            let closure = Closure::<dyn FnMut(Event)>::new(move |e: Event| {
                let over = match kind {
                    "pointerover" => e.target().and_then(|t| t.dyn_into::<Element>().ok()).is_some_and(|t| t != root),
                    "pointerout" => {
                        let rel = e.dyn_ref::<PointerEvent>().and_then(|p| p.related_target()).and_then(|t| t.dyn_into::<Element>().ok());
                        rel.is_some_and(|r| r != root && root.contains(Some(&r)))
                    }
                    // A finished touch leaves no pointer behind.
                    _ => {
                        if e.dyn_ref::<PointerEvent>().is_some_and(|p| p.pointer_type() == "touch") {
                            false
                        } else {
                            return;
                        }
                    }
                };
                // The listener only runs from the layer element; borrow failure cannot happen
                // because the other listeners release their borrow before returning.
                if let Ok(mut sh) = shared.try_borrow_mut() {
                    sh.over = over;
                }
            });
            let target: EventTarget = self.root.clone().into();
            if target.add_event_listener_with_callback(kind, closure.as_ref().unchecked_ref()).is_ok() {
                self.listeners.push(Listener { target, kind, closure, capture: false });
            }
        }
    }

    /// Keeps every pinned scroll node at its end (content grew, or the view resized).
    fn follow_scrolls(&mut self) {
        let pinned: Vec<u64> = self.shared.borrow().pinned.iter().copied().collect();
        for bits in pinned {
            let Some(e) = self.entries.get(&WidgetId::from_bits(bits)) else { continue };
            let end = e.el.scroll_height() - e.el.client_height();
            if end > 0 && e.el.scroll_top() < end {
                // The browser answers with a `scroll` event: mark it as ours.
                self.shared.borrow_mut().own_scroll.insert(bits);
                e.el.set_scroll_top(end);
            }
        }
    }

    /// `Truncated` for ellipsized inputs whose text overflows (or stopped overflowing), also after
    /// a resize: checked every frame (reading the sizes costs no layout when nothing changed).
    fn report_truncation(&mut self) {
        let mut out = Vec::new();
        for (id, was) in self.trunc.iter_mut() {
            let Some(e) = self.entries.get(id) else { continue };
            let cut = e.el.scroll_width() > e.el.client_width();
            if cut != *was {
                *was = cut;
                out.push(signal(*id, UiSignalKind::Truncated(cut)));
            }
        }
        self.shared.borrow_mut().signals.append(&mut out);
    }

    // ----- sync ------------------------------------------------------------------------------

    fn sync(&mut self, tree: &UiTree, changes: &[UiChange], theme: &Theme, cx: &mut UiBackendCx) {
        let mut restyle_all = false;
        if !self.theme_written {
            self.theme_style.set_text_content(Some(&css::theme_state_stylesheet(theme)));
            self.theme_written = true;
        }
        self.nine.sync(&self.root, tree, theme, cx);
        let mut dirty_parents: Vec<WidgetId> = Vec::new();
        for ch in changes {
            match *ch {
                UiChange::Created(id) => {
                    if tree.get(id).is_none() || tree.window_of(id) != Some(self.window) {
                        continue;
                    }
                    self.create(tree, id, cx);
                    match tree.parent(id) {
                        Some(p) => dirty_parents.push(p),
                        None => self.attach_layer(tree, id),
                    }
                }
                UiChange::Removed(id) => self.remove(id),
                UiChange::Moved { parent, .. } => {
                    if self.entries.contains_key(&parent) {
                        dirty_parents.push(parent)
                    }
                }
                UiChange::Kind(id) => self.apply_kind(tree, id, cx),
                UiChange::Style(id) | UiChange::Classes(id) => {
                    let old = self.entries.get(&id).map(|e| e.dir);
                    self.restyle(tree, id);
                    // A direction change moves every child's Fill mapping: restyle them too.
                    if old != self.entries.get(&id).map(|e| e.dir) {
                        for c in tree.children(id) {
                            self.restyle(tree, *c);
                        }
                    }
                }
                UiChange::Visible(id) => self.apply_visible(tree, id),
                UiChange::Enabled(id) => {
                    for n in tree.subtree(id) {
                        self.apply_disabled(tree, n);
                        self.restyle(tree, n);
                    }
                }
                UiChange::HoverSignals(id) => {
                    if !self.entries.contains_key(&id) {
                        continue;
                    }
                    let bits = id.to_bits();
                    let mut sh = self.shared.borrow_mut();
                    if tree.get(id).is_some_and(|n| n.hover_signals()) {
                        sh.hover.insert(bits);
                    } else {
                        sh.hover.remove(&bits);
                    }
                }
                UiChange::Layer(id) => {
                    let mine = tree.window_of(id) == Some(self.window);
                    let has = self.entries.contains_key(&id);
                    if mine && !has {
                        // The layer moved into this window: build it.
                        let nodes = tree.subtree(id);
                        for n in &nodes {
                            self.create(tree, *n, cx);
                        }
                        for n in &nodes {
                            self.place_children(tree, *n);
                        }
                        self.attach_layer(tree, id);
                    } else if !mine && has {
                        // The layer moved to another window: drop its elements here.
                        for n in tree.subtree(id) {
                            self.remove(n);
                        }
                    } else if mine {
                        self.restyle(tree, id);
                        self.sync_backdrop(tree, id);
                    }
                }
                UiChange::Theme => {
                    self.theme_style.set_text_content(Some(&css::theme_state_stylesheet(theme)));
                    restyle_all = true;
                }
                UiChange::Font(id) => self.install_font(tree, id),
                UiChange::Blur(w) => {
                    // `UiTree::blur`: the focused element of this backend's root loses focus; the
                    // browser fires `focusout`, which reports `Focus(false)`.
                    if w.is_none_or(|w| w == self.window)
                        && let Some(a) = self.document.active_element()
                        && self.root.contains(Some(&a))
                        && let Ok(h) = a.dyn_into::<HtmlElement>()
                    {
                        let _ = h.blur();
                    }
                }
                UiChange::ScrollTo(id) => {
                    let Some(e) = self.entries.get(&id) else { continue };
                    // Our own programmatic scroll must not read as a user scroll that unpins a
                    // `follow_end` ancestor: mark every ancestor scroll container first.
                    {
                        let mut sh = self.shared.borrow_mut();
                        let mut cur = e.el.parent_element();
                        while let Some(el) = cur {
                            if let Some(bits) = el.get_attribute(ID_ATTR).and_then(|s| s.parse::<u64>().ok())
                                && sh.kinds.get(&bits) == Some(&KindTag::Scroll)
                            {
                                sh.own_scroll.insert(bits);
                            }
                            if el == *self.root {
                                break;
                            }
                            cur = el.parent_element();
                        }
                    }
                    let opts = web_sys::ScrollIntoViewOptions::new();
                    opts.set_block(web_sys::ScrollLogicalPosition::Nearest);
                    e.el.scroll_into_view_with_scroll_into_view_options(&opts);
                }
            }
        }
        // Fonts registered before the first sync (and any the journal missed): load what is not
        // loaded yet. A font loaded in this sync is already in the map, so it is skipped here.
        for i in 0..tree.fonts().len() {
            let id = FontId(i as u32);
            if !self.fonts.contains_key(&id) {
                self.install_font(tree, id);
            }
        }
        if restyle_all {
            let ids: Vec<WidgetId> = self.entries.keys().copied().collect();
            for id in ids {
                self.restyle(tree, id);
            }
        }
        dirty_parents.sort();
        dirty_parents.dedup();
        for p in dirty_parents {
            self.place_children(tree, p);
        }
    }

    /// Paints every shown GPU view into its own canvas (API.md section 17.2 / 17.3).
    fn paint_gpu_views(&mut self, gpu: &Gpu) {
        let Some(painters) = self.painters.clone() else { return };
        let Some(window) = web_sys::window() else { return };
        let dpr = (window.device_pixel_ratio() as f32).max(0.01);
        for (id, e) in self.entries.iter_mut() {
            let (Some(g), Ok(canvas)) = (&mut e.gpu, e.el.clone().dyn_into::<HtmlCanvasElement>()) else { continue };
            // A hidden node (or one under a hidden ancestor) is `display: none`: no client box.
            let size =
                ((e.el.client_width().max(0) as f32 * dpr).round() as u32, (e.el.client_height().max(0) as f32 * dpr).round() as u32);
            if size.0 == 0 || size.1 == 0 {
                continue;
            }
            if !painters.contains(&g.painter) {
                if self.warned.insert(g.painter.clone()) {
                    warn(&format!(
                        "GPU view uses painter \"{}\" but none is registered (add_ui_painter); the view stays transparent",
                        g.painter
                    ));
                }
                continue;
            }
            if g.surface.is_none() {
                g.surface = Some(match ExtraSurface::for_canvas(gpu, canvas) {
                    Ok(s) => Ok(s),
                    Err(err) => {
                        warn(&format!("could not create the surface of a GPU view: {err}"));
                        Err(())
                    }
                });
            }
            let Some(Ok(surface)) = g.surface.as_mut() else { continue };
            let format = surface.format();
            let key = (size, dpr.to_bits(), format);
            if g.seen.is_none_or(|(s, d, _)| (s, d) != (size, dpr.to_bits())) {
                surface.resize(gpu, size);
            }
            let Some(frame) = surface.acquire(gpu) else { continue };
            let target = ViewTarget { view: &frame.view, format, size, scale: dpr, widget: *id };
            let changed = g.seen != Some(key);
            let mut encoder = gpu.device.create_command_encoder(&efeengine_core::wgpu::CommandEncoderDescriptor::default());
            let _ = painters.with(&g.painter, |p| {
                if changed {
                    p.resize(gpu, &target);
                }
                p.paint(gpu, &mut encoder, &target);
            });
            g.seen = Some(key);
            let _ = gpu.queue.submit([encoder.finish()]);
            surface.present(gpu, frame);
        }
    }

    /// Creates the `FontFace` for a registered font, adds it to `document.fonts` and sets
    /// `--efui-font-{id}` on the layer element, which css.rs's `font-family` reads. A font id
    /// loaded again replaces the old face.
    fn install_font(&mut self, tree: &UiTree, id: FontId) {
        let Some(font) = tree.font(id) else { return };
        let family = format!("efui-font-{}", id.0);
        let face = match FontFace::new_with_u8_array(&family, &font.bytes[..]) {
            Ok(face) => face,
            Err(_) => {
                warn(&format!("could not create the font face for {}", font.name));
                return;
            }
        };
        // The promise is not awaited: the face is usable once it resolves, and the fallback
        // font shows until then.
        let _ = face.load();
        let set = self.document.fonts();
        if set.add(&face).is_err() {
            warn("could not add the font to document.fonts");
        }
        if let Some(old) = self.fonts.insert(id, face) {
            let _ = set.delete(&old);
        }
        let value = format!("\"{family}\", sans-serif");
        let _ = self.root.style().set_property(&format!("--efui-font-{}", id.0), &value);
    }

    fn make_element(&self, tag: &str) -> Option<HtmlElement> {
        self.document.create_element(tag).ok()?.dyn_into().ok()
    }

    fn create(&mut self, tree: &UiTree, id: WidgetId, cx: &UiBackendCx) {
        let Some(node) = tree.get(id) else { return };
        let Some(el) = self.make_element(dom_plan::element_tag(node.kind())) else {
            warn("could not create an element");
            return;
        };
        let mut entry = Entry {
            el: el.clone(),
            input: None,
            label_span: None,
            label_text: None,
            decls: Vec::new(),
            dir: crate::style::Direction::Column,
            backdrop: None,
            gpu: None,
        };
        match node.kind() {
            NodeKind::Button { .. } => {
                let _ = el.set_attribute("type", "button");
                // Shown until the button gets tree children (place_children swaps them in).
                let t = self.document.create_text_node("");
                let _ = el.append_child(&t);
                entry.label_text = Some(t);
            }
            NodeKind::Checkbox { .. } => {
                if let (Some(input), Some(span)) = (self.make_element("input"), self.make_element("span")) {
                    let _ = input.set_attribute("type", "checkbox");
                    let _ = el.append_child(&input);
                    let _ = el.append_child(&span);
                    entry.input = input.dyn_into().ok();
                    entry.label_span = Some(span);
                }
            }
            NodeKind::Slider { .. } => {
                let _ = el.set_attribute("type", "range");
            }
            NodeKind::TextInput { multiline: true, .. } => {} // a `<textarea>`, no `type`
            NodeKind::TextInput { .. } => {
                let _ = el.set_attribute("type", "text");
            }
            NodeKind::Image { .. } => {}
            _ => {}
        }
        let bits = id.to_bits();
        let _ = el.set_attribute(ID_ATTR, &bits.to_string());
        {
            let mut sh = self.shared.borrow_mut();
            sh.kinds.insert(bits, node.tag());
            if node.hover_signals() {
                sh.hover.insert(bits);
            }
        }
        self.entries.insert(id, entry);
        self.apply_kind(tree, id, cx);
        self.apply_visible(tree, id);
        self.apply_disabled(tree, id);
        self.restyle(tree, id);
        self.sync_backdrop(tree, id);
    }

    fn attach_layer(&mut self, tree: &UiTree, id: WidgetId) {
        let Some(e) = self.entries.get(&id) else { return };
        let _ = self.root.append_child(&e.el);
        self.sync_backdrop(tree, id);
    }

    fn remove(&mut self, id: WidgetId) {
        if let Some(e) = self.entries.remove(&id) {
            e.el.remove();
            if let Some((b, _)) = e.backdrop {
                b.remove();
            }
        }
        let bits = id.to_bits();
        let mut sh = self.shared.borrow_mut();
        sh.kinds.remove(&bits);
        sh.hover.remove(&bits);
        sh.following.remove(&bits);
        sh.pinned.remove(&bits);
        drop(sh);
        self.trunc.remove(&id);
    }

    /// Orders the DOM children of `parent` like `tree.children(parent)`. A button without
    /// children shows its label text instead; checkboxes, sliders, inputs and images have no
    /// DOM children from the tree.
    fn place_children(&mut self, tree: &UiTree, parent: WidgetId) {
        let Some(pe) = self.entries.get(&parent) else { return };
        let kind = tree.kind(parent);
        if !matches!(kind, Some(NodeKind::Container | NodeKind::Scroll { .. } | NodeKind::Button { .. })) {
            return;
        }
        let mut wanted: Vec<web_sys::Node> =
            tree.children(parent).iter().filter_map(|c| self.entries.get(c)).map(|e| e.el.clone().into()).collect();
        if wanted.is_empty()
            && let Some(t) = &pe.label_text
        {
            wanted.push(t.clone().into());
        }
        let el = pe.el.clone();
        let mut cursor = el.first_child();
        for w in &wanted {
            if cursor.as_ref() == Some(w) {
                cursor = w.next_sibling();
            } else {
                let _ = el.insert_before(w, cursor.as_ref());
            }
        }
        while let Some(c) = cursor {
            cursor = c.next_sibling();
            let _ = el.remove_child(&c);
        }
    }

    fn apply_kind(&mut self, tree: &UiTree, id: WidgetId, cx: &UiBackendCx) {
        let (Some(e), Some(kind)) = (self.entries.get_mut(&id), tree.kind(id)) else { return };
        match kind {
            NodeKind::Text { text } => {
                if e.el.text_content().as_deref() != Some(text) {
                    e.el.set_text_content(Some(text));
                }
            }
            NodeKind::Button { label } => {
                if let Some(t) = &e.label_text
                    && t.data() != *label
                {
                    t.set_data(label);
                }
            }
            NodeKind::Checkbox { label, checked } => {
                if let Some(i) = &e.input {
                    i.set_checked(*checked);
                }
                if let Some(s) = &e.label_span
                    && s.text_content().as_deref() != Some(label)
                {
                    s.set_text_content(Some(label));
                }
            }
            NodeKind::Slider { min, max, step, value } => {
                if let Ok(i) = e.el.clone().dyn_into::<HtmlInputElement>() {
                    i.set_min(&min.to_string());
                    i.set_max(&max.to_string());
                    i.set_step(&if *step > 0.0 { step.to_string() } else { "any".to_string() });
                    i.set_value(&value.to_string());
                }
            }
            NodeKind::TextInput { value, multiline: true, read_only, .. } => {
                if let Ok(t) = e.el.clone().dyn_into::<HtmlTextAreaElement>() {
                    t.set_read_only(*read_only);
                    // Grows with the text (no inner scrollbar, no resize grip).
                    let style = t.style();
                    let _ = style.set_property("field-sizing", "content");
                    let _ = style.set_property("resize", "none");
                    if t.value() != *value {
                        t.set_value(value);
                    }
                }
            }
            NodeKind::TextInput { value, placeholder, max_len, password, read_only, ellipsize, .. } => {
                if let Ok(i) = e.el.clone().dyn_into::<HtmlInputElement>() {
                    i.set_read_only(*read_only);
                    // An unfocused input shows `...` (the browser's ellipsis) where the text is cut.
                    let _ = i.style().set_property("text-overflow", if *ellipsize { "ellipsis" } else { "clip" });
                    if *ellipsize {
                        self.trunc.entry(id).or_insert(false);
                    } else {
                        self.trunc.remove(&id);
                    }
                    i.set_type(if *password { "password" } else { "text" });
                    i.set_placeholder(placeholder);
                    if *max_len > 0 {
                        i.set_max_length(*max_len as i32);
                    } else {
                        let _ = i.remove_attribute("maxlength");
                    }
                    // Not while it already shows the value: a write would move the caret.
                    if i.value() != *value {
                        i.set_value(value);
                    }
                }
            }
            NodeKind::Image { texture, fit } => {
                let style = e.el.style();
                let _ = style.set_property(
                    "object-fit",
                    match fit {
                        ImageFit::Contain => "contain",
                        ImageFit::Cover => "cover",
                        ImageFit::Fill => "fill",
                        ImageFit::None => "none",
                    },
                );
                if let Some((_, img)) = cx.images.iter().find(|(h, _)| *h == texture.texture()) {
                    draw_image(&e.el, img.size(), img.rgba8());
                }
            }
            NodeKind::GpuView { painter, pointer } => {
                match &mut e.gpu {
                    Some(g) => g.painter = painter.clone(),
                    None => e.gpu = Some(GpuViewState { painter: painter.clone(), surface: None, seen: None }),
                }
                // No page gestures (scroll, zoom) on a view that wants the pointer.
                let _ = e.el.style().set_property("touch-action", if *pointer { "none" } else { "auto" });
            }
            NodeKind::Container => {}
            NodeKind::Scroll { follow_end } => {
                // A node that starts following sticks to its end (see `Inner::follow_scrolls`).
                let bits = id.to_bits();
                let mut sh = self.shared.borrow_mut();
                if *follow_end {
                    if sh.following.insert(bits) {
                        sh.pinned.insert(bits);
                    }
                } else {
                    sh.following.remove(&bits);
                    sh.pinned.remove(&bits);
                }
            }
        }
    }

    fn apply_visible(&mut self, tree: &UiTree, id: WidgetId) {
        let (Some(e), Some(n)) = (self.entries.get(&id), tree.get(id)) else { return };
        set_flag(&e.el, "hidden", !n.visible());
        if let Some((b, _)) = &e.backdrop {
            set_flag(b, "hidden", !n.visible());
        }
    }

    fn apply_disabled(&mut self, tree: &UiTree, id: WidgetId) {
        let Some(e) = self.entries.get(&id) else { return };
        let off = dom_plan::effectively_disabled(tree, id);
        set_flag(&e.el, css::DISABLED_ATTR, off);
        match tree.kind(id) {
            Some(NodeKind::Button { .. } | NodeKind::Slider { .. } | NodeKind::TextInput { .. }) => set_flag(&e.el, "disabled", off),
            Some(NodeKind::Checkbox { .. }) => {
                if let Some(i) = &e.input {
                    set_flag(i, "disabled", off);
                }
            }
            _ => {}
        }
    }

    /// Writes the class attribute and the changed inline properties of one node.
    fn restyle(&mut self, tree: &UiTree, id: WidgetId) {
        let Some(e) = self.entries.get_mut(&id) else { return };
        let _ = e.el.set_attribute("class", &dom_plan::class_attr(tree, id));
        let new = dom_plan::node_decls(tree, id);
        apply_decls(&e.el, &e.decls, &new);
        e.decls = new;
        e.dir = dom_plan::direction_of(tree, id);
    }

    /// A modal layer root gets a transparent full-window element below it that takes the
    /// pointer events (a layer root itself lets them through); other layers have none.
    fn sync_backdrop(&mut self, tree: &UiTree, id: WidgetId) {
        let Some(layer) = tree.get(id).and_then(|n| n.layer().copied()) else { return };
        let Some(el) = self.make_element("div") else { return };
        let Some(e) = self.entries.get_mut(&id) else { return };
        if !layer.modal {
            if let Some((b, _)) = e.backdrop.take() {
                b.remove();
            }
            return;
        }
        let new = dom_plan::backdrop_decls(&layer);
        let hidden = tree.get(id).is_some_and(|n| !n.visible());
        match &mut e.backdrop {
            Some((b, old)) => {
                apply_decls(b, old, &new);
                *old = new;
                set_flag(b, "hidden", hidden);
            }
            None => {
                let _ = el.set_attribute("class", "efui efui-backdrop");
                apply_decls(&el, &[], &new);
                set_flag(&el, "hidden", hidden);
                let _ = self.root.insert_before(&el, Some(&e.el));
                e.backdrop = Some((el, new));
            }
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        for l in self.listeners.drain(..) {
            let _ = l.target.remove_event_listener_with_callback_and_bool(l.kind, l.closure.as_ref().unchecked_ref(), l.capture);
        }
        // Secondary windows own their generated `div[data-efui-window]`; the page owns window 0's `#ui`.
        if self.window != 0 {
            self.root.remove();
        }
    }
}

fn set_flag(el: &Element, name: &str, on: bool) {
    if on {
        let _ = el.set_attribute(name, "");
    } else {
        let _ = el.remove_attribute(name);
    }
}

fn apply_decls(el: &HtmlElement, old: &[Decl], new: &[Decl]) {
    let (set, remove) = dom_plan::style_diff(old, new);
    let style = el.style();
    for (k, v) in set {
        let _ = style.set_property(k, &v);
    }
    for k in remove {
        let _ = style.remove_property(k);
    }
}

fn draw_image(el: &HtmlElement, (w, h): (u32, u32), rgba: &[u8]) {
    let Ok(canvas) = el.clone().dyn_into::<HtmlCanvasElement>() else { return };
    canvas.set_width(w);
    canvas.set_height(h);
    let Some(ctx) = canvas.get_context("2d").ok().flatten().and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok()) else {
        return;
    };
    // Copy into a JS-owned array first: with wasm threads the wasm memory is a
    // SharedArrayBuffer, and the ImageData constructor rejects views into shared memory.
    let arr = js_sys::Uint8ClampedArray::new_with_length(rgba.len() as u32);
    arr.copy_from(rgba);
    match ImageData::new_with_js_u8_clamped_array_and_sh(&arr, w, h) {
        Ok(data) => {
            let _ = ctx.put_image_data(&data, 0.0, 0.0);
        }
        Err(_) => warn("could not build ImageData"),
    }
}
