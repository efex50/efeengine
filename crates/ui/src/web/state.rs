//! Shared DOM state, entries, listeners and small DOM helpers for the web backend.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use efeengine_core::render::ExtraSurface;
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{
    CanvasRenderingContext2d, Document, Element, Event, EventTarget, FontFace, HtmlCanvasElement, HtmlElement, HtmlInputElement, ImageData,
    Text,
};

use super::nine;
use crate::dom_plan::{self, Decl};
use crate::id::{Owner, WidgetId};
use crate::node::KindTag;
use crate::painter::UiPainters;
use crate::signal::{UiSignal, UiSignalKind};
use crate::style::FontId;

pub(super) const ID_ATTR: &str = "data-efui-id";
/// Marks the layer element; core's key handling ignores events from inside it.
pub(super) const LAYER_ATTR: &str = "data-efui-layer";
pub(super) const DEFAULT_LAYER_ID: &str = "ui";

#[derive(Default)]
pub(super) struct Shared {
    pub(super) signals: Vec<UiSignal>,
    pub(super) kinds: HashMap<u64, KindTag>,
    pub(super) hover: HashSet<u64>,
    /// The pointer is over something inside the layer element (pointerover / pointerout).
    pub(super) over: bool,
    /// Element to blur once the listener has released the borrow: `blur()` fires `focusout`
    /// synchronously, which re-enters a listener and would borrow `Shared` again.
    pub(super) blur: Option<HtmlElement>,
    /// Scroll nodes with `follow_end`, and those that stick to the end (a user scroll away from
    /// it unpins until the end is reached again), by `WidgetId::to_bits`.
    pub(super) following: HashSet<u64>,
    pub(super) pinned: HashSet<u64>,
    /// Scroll nodes whose next `scroll` event is our own `scrollTop` write.
    pub(super) own_scroll: HashSet<u64>,
}

pub(super) struct Entry {
    pub(super) el: HtmlElement,
    /// Checkbox: the `<input>`.
    pub(super) input: Option<HtmlInputElement>,
    /// Checkbox: the label span.
    pub(super) label_span: Option<HtmlElement>,
    /// Button: the text node shown while the node has no children.
    pub(super) label_text: Option<Text>,
    /// The inline declarations last written.
    pub(super) decls: Vec<Decl>,
    /// The resolved direction last used for this node's children.
    pub(super) dir: crate::style::Direction,
    /// Modal layer root: the full-window backdrop element and its declarations.
    pub(super) backdrop: Option<(HtmlElement, Vec<Decl>)>,
    /// `GpuView`: painter name and the extra surface of its canvas (API.md section 17.3).
    pub(super) gpu: Option<GpuViewState>,
}

/// What the web backend keeps for one `GpuView` node.
pub(super) struct GpuViewState {
    pub(super) painter: Arc<str>,
    /// Created lazily at render time (needs `&Gpu`); `Err` once creation failed (logged once).
    pub(super) surface: Option<Result<ExtraSurface, ()>>,
    /// `(physical size, scale bits, format)` the painter's `resize` last got.
    pub(super) seen: Option<((u32, u32), u32, efeengine_core::wgpu::TextureFormat)>,
}

pub(super) struct Listener {
    pub(super) target: EventTarget,
    pub(super) kind: &'static str,
    pub(super) closure: Closure<dyn FnMut(Event)>,
    pub(super) capture: bool,
}

pub(super) struct Inner {
    /// The window this instance shows (`UiBackendCx::window`).
    pub(super) window: u32,
    pub(super) document: Document,
    pub(super) root: HtmlElement,
    pub(super) theme_style: HtmlElement,
    pub(super) theme_written: bool,
    pub(super) entries: HashMap<WidgetId, Entry>,
    /// Ellipsized texts and whether each was last reported cut.
    pub(super) trunc: HashMap<WidgetId, bool>,
    /// The loaded font faces (kept alive here; also in `document.fonts`), by font id.
    pub(super) fonts: HashMap<FontId, FontFace>,
    /// Cached object URLs for 9-slice textures (CSS custom properties on `root`).
    pub(super) nine: nine::NineSliceUrls,
    pub(super) shared: Rc<RefCell<Shared>>,
    pub(super) listeners: Vec<Listener>,
    pub(super) painters: Option<UiPainters>,
    /// Painter names already warned about as missing.
    pub(super) warned: HashSet<Arc<str>>,
}

pub(super) fn warn(msg: &str) {
    web_sys::console::warn_1(&format!("efeengine-ui: {msg}").into());
}

/// The widget element at or above `target` (up to the layer element) whose kind satisfies `pred`.
pub(super) fn widget_at(
    shared: &Shared,
    root: &Element,
    target: Option<EventTarget>,
    pred: impl Fn(KindTag) -> bool,
) -> Option<(WidgetId, Element)> {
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

pub(super) fn signal(widget: WidgetId, kind: UiSignalKind) -> UiSignal {
    UiSignal { widget, key: None, owner: Owner::Game, kind }
}

pub(super) fn input_of(target: Option<EventTarget>) -> Option<HtmlInputElement> {
    target?.dyn_into().ok()
}

pub(super) fn set_flag(el: &Element, name: &str, on: bool) {
    if on {
        let _ = el.set_attribute(name, "");
    } else {
        let _ = el.remove_attribute(name);
    }
}

pub(super) fn apply_decls(el: &HtmlElement, old: &[Decl], new: &[Decl]) {
    let (set, remove) = dom_plan::style_diff(old, new);
    let style = el.style();
    for (k, v) in set {
        let _ = style.set_property(k, &v);
    }
    for k in remove {
        let _ = style.remove_property(k);
    }
}

pub(super) fn draw_image(el: &HtmlElement, (w, h): (u32, u32), rgba: &[u8]) {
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
