//! `WebBackend` implementation of [`UiBackend`] and layer element setup.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use efeengine_core::render::Gpu;
use wasm_bindgen::JsCast;
use web_sys::{Document, HtmlElement};

use super::nine;
use super::state::{DEFAULT_LAYER_ID, Inner, LAYER_ATTR, Shared, warn};
use crate::backend::{UiBackend, UiBackendCx};
use crate::capture::UiCapture;
use crate::css;
use crate::journal::UiChange;
use crate::painter::UiPainters;
use crate::signal::UiSignal;
use crate::theme::Theme;
use crate::tree::UiTree;

pub struct WebBackend {
    inner: Option<Inner>,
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
