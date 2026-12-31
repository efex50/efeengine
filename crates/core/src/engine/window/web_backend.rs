use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use wasm_bindgen::JsCast;
use web_sys::{
    CompositionEvent, Event, EventTarget, FocusOptions, HtmlCanvasElement, HtmlElement, KeyboardEvent, PointerEvent, WheelEvent,
};

use super::{
    web_gamepad::poll_gamepads,
    web_impls::{call_tolerated, embedded, event_ns, is_editable_target, keyboard_event, now_ns, should_prevent_default, text_for_key},
    web_input::{
        Listener, Shared, device_pixel_ratio, document_focused, document_hidden, handle_pointer, handle_wheel, is_pointer_locked,
        locked_canvas_window,
    },
    web_popup::PopupManager,
    web_popup_proto::{PointerPhase, canvas_resize_event, physical_key},
};
use crate::{
    debug_warn,
    engine::error::EngineError,
    input::{GamepadState, InputEvent, InputEventKind, KeyCode, WindowEvent, WindowId},
    window::{CursorIcon, InnerWindow, WebTarget, WindowDesc},
};

const DEFAULT_CANVAS_ID: &str = "canvas";

thread_local! {
    /// The canvas of every open in-page window by id, for page-side code that lives next to it
    /// (the UI web backend puts a window's layer element beside its canvas). Popups are excluded.
    static CANVASES: RefCell<HashMap<u32, HtmlCanvasElement>> = RefCell::new(HashMap::new());
}

/// The canvas a window draws to (`None` before it is resolved, for popups, or after it closed).
pub fn canvas_of(window: u32) -> Option<HtmlCanvasElement> {
    CANVASES.with(|c| c.borrow().get(&window).cloned())
}

fn register_canvas(window: u32, canvas: Option<&HtmlCanvasElement>) {
    CANVASES.with(|c| match canvas {
        Some(canvas) => {
            c.borrow_mut().insert(window, canvas.clone());
        }
        None => {
            c.borrow_mut().remove(&window);
        }
    });
}

fn canvas_already_used(canvas: &HtmlCanvasElement) -> Option<u32> {
    CANVASES.with(|c| c.borrow().iter().find_map(|(&id, existing)| (existing == canvas).then_some(id)))
}

fn current_locked_window() -> Option<u32> {
    CANVASES.with(|c| locked_canvas_window(&c.borrow()))
}

/// Where an in-page window's canvas comes from.
enum Source {
    /// The main window: an element looked up by id (re-resolved when it disappears or the id changes).
    Id(String),
    /// A secondary canvas window. `wrapper` is removed on close; `web_canvas` has none.
    Own { canvas: HtmlCanvasElement, wrapper: Option<HtmlElement> },
}

/// One in-page canvas that is a window.
struct CanvasWin {
    source: Source,
    /// Cached lookup (main window).
    canvas: Option<HtmlCanvasElement>,
    /// Pointer, wheel, contextmenu and focus listeners on the canvas (replaced when the canvas changes).
    listeners: Vec<Listener>,
    /// Last size sent as `Resized`, in physical pixels.
    last_size: (u32, u32),
    /// `Resized` and `ScaleFactorChanged` sent once for this window.
    sent_initial: bool,
    /// Logical size from the `WindowDesc`, used while the canvas has no layout.
    fallback: (u32, u32),
    /// Remembered so it is re-applied when the canvas is re-resolved.
    cursor_visible: bool,
    cursor_icon: CursorIcon,
}

impl CanvasWin {
    fn new(source: Source, fallback: (u32, u32)) -> Self {
        Self {
            source,
            canvas: None,
            listeners: Vec::new(),
            last_size: (0, 0),
            sent_initial: false,
            fallback,
            cursor_visible: true,
            cursor_icon: CursorIcon::Default,
        }
    }

    fn canvas(&mut self) -> Option<HtmlCanvasElement> {
        match &self.source {
            Source::Own { canvas, .. } => Some(canvas.clone()),
            Source::Id(id) => {
                if self.canvas.is_none() {
                    self.canvas = find_canvas(id);
                }
                self.canvas.clone()
            }
        }
    }
}

/// The web counterpart of `SdlWindowManager`: `<canvas>`es (and WebGPU popups) instead of OS
/// windows, and DOM listeners / `postMessage` feeding a local queue instead of an SDL event pump.
pub struct WebWindow {
    canvas_id: String,
    title: String,
    shared: Rc<Shared>,
    /// Every in-page window's canvas by engine id (0 = main).
    wins: BTreeMap<u32, CanvasWin>,
    /// Separate browser popup windows (WebGPU only, OffscreenCanvas transport).
    popups: PopupManager,
    /// Listeners on `window`/`document`.
    listeners: Vec<Listener>,
    /// `change` listener on the current `(resolution: Ndppx)` media query.
    dpr_listener: Option<Listener>,
    /// The devicePixelRatio the media query listener was armed for.
    dpr_armed: f64,
    /// `getGamepads()` failure already logged.
    gamepad_warned: bool,
    /// Gamepad indices already reported as non-standard-mapping (logged once).
    gamepad_ignored: HashSet<u32>,
}

impl WebWindow {
    /// `canvas_id: None` means `"canvas"`.
    pub fn new(title: &str, canvas_id: Option<String>) -> Result<Self, EngineError> {
        let Some(window) = web_sys::window() else {
            return Err(EngineError::Window("no `window` object (not running in a browser main thread)".into()));
        };
        if window.document().is_none() {
            return Err(EngineError::Window("no `document` object".into()));
        }
        let id = canvas_id.unwrap_or_else(|| DEFAULT_CANVAS_ID.to_string());
        let mut w = Self {
            canvas_id: id.clone(),
            title: title.to_string(),
            shared: Rc::new(Shared::new()),
            wins: BTreeMap::from([(0, CanvasWin::new(Source::Id(id), (0, 0)))]),
            popups: PopupManager::new(),
            listeners: Vec::new(),
            dpr_listener: None,
            dpr_armed: 0.0,
            gamepad_warned: false,
            gamepad_ignored: HashSet::new(),
        };
        w.apply_title();
        w.shared.focused.set(document_focused());
        w.attach_keyboard_listeners();
        w.attach_focus_listeners();
        w.attach_composition_listener();
        w.attach_pointer_lock_listeners();
        w.attach_fullscreen_listener();
        w.setup_canvas(0);
        // Size the drawing buffer now, so the surface is created at the right size.
        w.sync_canvas_size();
        Ok(w)
    }

    fn canvas_of(&mut self, window: u32) -> Option<HtmlCanvasElement> {
        let c = self.wins.get_mut(&window)?.canvas();
        register_canvas(window, c.as_ref());
        c
    }

    fn apply_title(&self) {
        if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
            doc.set_title(&self.title);
        }
    }

    fn add_listener(&mut self, target: EventTarget, kind: &'static str, f: impl FnMut(Event) + 'static) {
        if let Some(l) = Listener::add(target, kind, None, f) {
            self.listeners.push(l);
        }
    }

    /// Key events are listened for on `window`, so the canvas does not need focus.
    fn attach_keyboard_listeners(&mut self) {
        let Some(window) = web_sys::window() else { return };
        let target: EventTarget = window.into();
        for (kind, down) in [("keydown", true), ("keyup", false)] {
            let shared = self.shared.clone();
            self.add_listener(target.clone(), kind, move |e: Event| {
                let Ok(e) = e.dyn_into::<KeyboardEvent>() else { return };
                let physical = physical_key(&e.code());
                let held = physical != KeyCode::Unknown && shared.held.borrow().contains(&physical);
                if down {
                    if e.is_composing() || is_editable_target(&e) {
                        return;
                    }
                } else if is_editable_target(&e) && !held {
                    return;
                }
                if should_prevent_default(&e) {
                    e.prevent_default();
                }
                if !down && physical != KeyCode::Unknown && !held {
                    return;
                }
                let target_win = shared.in_page_key_window.get();
                let mut event = keyboard_event(&e, down);
                event.window = WindowId(target_win);
                let time = event.timestamp_ns;
                shared.track_key(&event);
                shared.queue.borrow_mut().push_back(event);
                if !down && (matches!(physical, KeyCode::LMeta | KeyCode::RMeta) || e.key() == "Meta") {
                    shared.release_non_modifiers(target_win, time);
                }
                if down
                    && shared.text_input.get()
                    && let Some(text) = text_for_key(&e)
                {
                    shared.push_to(target_win, time, InputEventKind::Text(text));
                }
            });
        }
    }

    /// IME on `window`: `compositionupdate` gives `TextEditing`, `compositionend` clears it and emits `Text`.
    fn attach_composition_listener(&mut self) {
        let Some(window) = web_sys::window() else { return };
        let shared = self.shared.clone();
        self.add_listener(window.clone().into(), "compositionupdate", move |e: Event| {
            if !shared.text_input.get() || is_editable_target(&e) {
                return;
            }
            let time = event_ns(&e);
            let Ok(e) = e.dyn_into::<CompositionEvent>() else { return };
            let text = e.data().unwrap_or_default();
            let cursor = text.chars().count() as i32;
            shared.push_to(shared.in_page_key_window.get(), time, InputEventKind::TextEditing { text, cursor, len: 0 });
        });
        let shared = self.shared.clone();
        self.add_listener(window.into(), "compositionend", move |e: Event| {
            if !shared.text_input.get() || is_editable_target(&e) {
                return;
            }
            let time = event_ns(&e);
            let Ok(e) = e.dyn_into::<CompositionEvent>() else { return };
            let target_win = shared.in_page_key_window.get();
            shared.push_to(target_win, time, InputEventKind::TextEditing { text: String::new(), cursor: 0, len: 0 });
            if let Some(data) = e.data().filter(|d| !d.is_empty()) {
                shared.push_to(target_win, time, InputEventKind::Text(data));
            }
        });
    }

    /// `focus`/`blur` on window and `visibilitychange` on document (a hidden tab is unfocused).
    fn attach_focus_listeners(&mut self) {
        let Some(window) = web_sys::window() else { return };
        let document = window.document();
        let target: EventTarget = window.into();
        for (kind, focused) in [("focus", true), ("blur", false)] {
            let shared = self.shared.clone();
            self.add_listener(target.clone(), kind, move |_| {
                shared.set_focused(focused && !document_hidden());
            });
        }
        if let Some(document) = document {
            let shared = self.shared.clone();
            self.add_listener(document.into(), "visibilitychange", move |_| {
                shared.set_focused(document_focused());
                shared.push_to(WindowId::MAIN.0, now_ns(), InputEventKind::Window(WindowEvent::Hidden(document_hidden())));
            });
            if document_hidden() {
                self.shared.push_to(WindowId::MAIN.0, now_ns(), InputEventKind::Window(WindowEvent::Hidden(true)));
            }
        }
    }

    fn attach_pointer_lock_listeners(&mut self) {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
        let shared = self.shared.clone();
        self.add_listener(document.clone().into(), "pointerlockchange", move |_| {
            for p in shared.pointers.borrow_mut().values_mut() {
                p.last_pos = None;
            }
            shared.sync_pointer_lock(current_locked_window());
        });
        let shared = self.shared.clone();
        self.add_listener(document.into(), "pointerlockerror", move |_| {
            log::warn!("pointer lock request failed");
            shared.sync_pointer_lock(current_locked_window());
        });
    }

    fn attach_fullscreen_listener(&mut self) {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
        let shared = self.shared.clone();
        let doc = document.clone();
        self.add_listener(document.into(), "fullscreenchange", move |_| {
            let on = doc.fullscreen_element().is_some();
            shared.push_to(shared.fs_window.get(), now_ns(), InputEventKind::Window(WindowEvent::FullscreenChanged(on)));
        });
    }

    /// Make the canvas of `window` focusable, attach input listeners and re-apply cursor style.
    fn setup_canvas(&mut self, window: u32) {
        let Some(w) = self.wins.get_mut(&window) else { return };
        for l in w.listeners.drain(..) {
            l.remove();
        }
        let Some(canvas) = self.canvas_of(window) else { return };
        if !canvas.has_attribute("tabindex") {
            let _ = canvas.set_attribute("tabindex", "0");
        }
        self.apply_cursor(window);
        let target: EventTarget = canvas.clone().into();
        let mut added = Vec::new();

        let shared = self.shared.clone();
        let el: HtmlElement = canvas.clone().into();
        added.extend(Listener::add(target.clone(), "pointerdown", None, move |e: Event| {
            shared.set_key_window(window);
            let opts = FocusOptions::new();
            opts.set_prevent_scroll(true);
            let _ = el.focus_with_options(&opts);
            let Ok(e) = e.dyn_into::<PointerEvent>() else { return };
            if shared.want_grab.get() && !is_pointer_locked(&el) {
                call_tolerated(&el, "requestPointerLock");
            }
            if let Err(err) = el.set_pointer_capture(e.pointer_id()) {
                debug_warn(&format!("setPointerCapture failed: {err:?}"));
            }
            handle_pointer(&shared, window, &e, PointerPhase::Down);
        }));
        let shared = self.shared.clone();
        added.extend(Listener::add(target.clone(), "focus", None, move |_| shared.set_key_window(window)));
        for (kind, phase) in [("pointermove", PointerPhase::Move), ("pointerup", PointerPhase::Up), ("pointercancel", PointerPhase::Cancel)]
        {
            let shared = self.shared.clone();
            added.extend(Listener::add(target.clone(), kind, None, move |e: Event| {
                let Ok(e) = e.dyn_into::<PointerEvent>() else { return };
                handle_pointer(&shared, window, &e, phase);
            }));
        }
        let shared = self.shared.clone();
        added.extend(Listener::add(target.clone(), "pointerleave", None, move |_| {
            shared.with_pointer(window, |p| p.last_pos = None);
        }));
        // wheel must be non-passive, or preventDefault is ignored and the page scrolls.
        let shared = self.shared.clone();
        let framed = embedded();
        added.extend(Listener::add(target.clone(), "wheel", Some(false), move |e: Event| {
            if framed && !document_focused() {
                return;
            }
            e.prevent_default();
            let Ok(e) = e.dyn_into::<WheelEvent>() else { return };
            handle_wheel(&shared, window, &e);
        }));
        added.extend(Listener::add(target, "contextmenu", None, |e: Event| e.prevent_default()));
        if let Some(w) = self.wins.get_mut(&window) {
            w.listeners = added;
        }
    }

    fn apply_cursor(&mut self, window: u32) {
        let Some(w) = self.wins.get(&window) else { return };
        let value = if w.cursor_visible { w.cursor_icon.css() } else { "none" };
        let Some(canvas) = self.canvas_of(window) else { return };
        if canvas.style().set_property("cursor", value).is_err() {
            debug_warn("could not set canvas cursor style");
        }
    }

    fn sync_scale_factor(&mut self) {
        let scale = device_pixel_ratio();
        self.shared.set_scale(scale);
        if scale != self.dpr_armed {
            self.arm_dpr_listener(scale);
        }
    }

    fn arm_dpr_listener(&mut self, dpr: f64) {
        if let Some(l) = self.dpr_listener.take() {
            l.remove();
        }
        self.dpr_armed = dpr;
        let Some(window) = web_sys::window() else { return };
        let Ok(Some(mql)) = window.match_media(&format!("(resolution: {dpr}dppx)")) else {
            debug_warn("matchMedia(resolution) unavailable; relying on per-frame DPR polling");
            return;
        };
        let shared = self.shared.clone();
        self.dpr_listener = Listener::add(mql.into(), "change", None, move |_| {
            shared.set_scale(device_pixel_ratio());
        });
    }

    fn sync_canvas_size(&mut self) {
        self.sync_scale_factor();
        let ids: Vec<u32> = self.wins.keys().copied().collect();
        for id in ids {
            self.sync_one(id);
        }
    }

    fn sync_one(&mut self, id: u32) {
        let Some(w) = self.wins.get_mut(&id) else { return };
        if matches!(w.source, Source::Id(_)) && w.canvas.as_ref().is_some_and(|c| !c.is_connected()) {
            w.canvas = None;
            w.last_size = (0, 0);
            self.shared.with_pointer(id, |p| p.last_pos = None);
            self.setup_canvas(id);
        } else if w.listeners.is_empty() && self.canvas_of(id).is_some() {
            self.setup_canvas(id);
        }
        let Some(canvas) = self.canvas_of(id) else { return };
        let Some(w) = self.wins.get_mut(&id) else { return };
        let dpr = device_pixel_ratio();
        let mut width = (canvas.client_width().max(0) as f64 * dpr).round() as u32;
        let mut height = (canvas.client_height().max(0) as f64 * dpr).round() as u32;
        if (width == 0 || height == 0) && id != 0 && w.last_size == (0, 0) {
            width = (w.fallback.0 as f64 * dpr).round() as u32;
            height = (w.fallback.1 as f64 * dpr).round() as u32;
        }
        if width == 0 || height == 0 {
            if let Some((w, h)) = canvas_resize_event(&mut w.last_size, width, height) {
                self.shared.push_to(id, now_ns(), InputEventKind::Window(WindowEvent::Resized { width: w, height: h }));
            }
            return;
        }
        if canvas.width() != width {
            canvas.set_width(width);
        }
        if canvas.height() != height {
            canvas.set_height(height);
        }
        if let Some((w, h)) = canvas_resize_event(&mut w.last_size, width, height) {
            self.shared.push_to(id, now_ns(), InputEventKind::Window(WindowEvent::Resized { width: w, height: h }));
        }
    }

    fn fullscreen_element(&mut self, window: u32) -> Option<web_sys::Element> {
        if window == 0 {
            return web_sys::window()?.document()?.document_element();
        }
        match &self.wins.get(&window)?.source {
            Source::Own { wrapper: Some(w), .. } => Some(w.clone().into()),
            Source::Own { canvas, .. } => Some(canvas.clone().into()),
            Source::Id(_) => None,
        }
    }

    fn make_canvas(&self, desc: &WindowDesc) -> Result<(HtmlCanvasElement, Option<HtmlElement>), EngineError> {
        let err = |m: String| EngineError::Window(m);
        let document = web_sys::window().and_then(|w| w.document()).ok_or_else(|| err("no document".into()))?;
        let new_canvas = || -> Result<HtmlCanvasElement, EngineError> {
            document
                .create_element("canvas")
                .map_err(|e| err(format!("{e:?}")))?
                .dyn_into::<HtmlCanvasElement>()
                .map_err(|_| err("not a canvas".into()))
        };
        let style = |el: &HtmlElement, css: &str| {
            let _ = el.set_attribute("style", css);
        };
        match &desc.web {
            WebTarget::Canvas(sel) => {
                let el = document
                    .query_selector(sel)
                    .map_err(|e| err(format!("bad selector {sel:?}: {e:?}")))?
                    .ok_or_else(|| err(format!("no element matches {sel:?}")))?;
                let canvas = el.dyn_into::<HtmlCanvasElement>().map_err(|_| err(format!("{sel:?} is not a <canvas>")))?;
                if let Some(existing) = canvas_already_used(&canvas) {
                    return Err(err(format!("canvas {sel:?} is already used by window {existing}")));
                }
                Ok((canvas, None))
            }
            WebTarget::Element(sel) => {
                let host = document
                    .query_selector(sel)
                    .map_err(|e| err(format!("bad selector {sel:?}: {e:?}")))?
                    .ok_or_else(|| err(format!("no element matches {sel:?}")))?;
                let wrapper = document
                    .create_element("div")
                    .map_err(|e| err(format!("{e:?}")))?
                    .dyn_into::<HtmlElement>()
                    .map_err(|_| err("not an element".into()))?;
                let min_h = if host.client_height() == 0 { format!("min-height:{}px;", desc.size.1) } else { String::new() };
                style(&wrapper, &format!("position:relative;width:100%;height:100%;{min_h}"));
                let canvas = new_canvas()?;
                canvas.style().set_css_text(
                    "display:block;width:100%;height:100%;outline:none;touch-action:none;user-select:none;-webkit-user-select:none;",
                );
                wrapper.append_child(&canvas).map_err(|e| err(format!("{e:?}")))?;
                host.append_child(&wrapper).map_err(|e| err(format!("{e:?}")))?;
                Ok((canvas, Some(wrapper)))
            }
            WebTarget::Popup => Err(err("popup windows are handled by PopupManager".into())),
            WebTarget::Body => {
                let body = document.body().ok_or_else(|| err("no <body>".into()))?;
                let wrapper = document
                    .create_element("div")
                    .map_err(|e| err(format!("{e:?}")))?
                    .dyn_into::<HtmlElement>()
                    .map_err(|_| err("not an element".into()))?;
                style(&wrapper, &format!("position:relative;width:{}px;height:{}px;", desc.size.0, desc.size.1));
                let canvas = new_canvas()?;
                canvas.style().set_css_text(
                    "display:block;width:100%;height:100%;outline:none;touch-action:none;user-select:none;-webkit-user-select:none;",
                );
                wrapper.append_child(&canvas).map_err(|e| err(format!("{e:?}")))?;
                body.append_child(&wrapper).map_err(|e| err(format!("{e:?}")))?;
                Ok((canvas, Some(wrapper)))
            }
        }
    }
}

fn find_canvas(id: &str) -> Option<HtmlCanvasElement> {
    web_sys::window()?.document()?.get_element_by_id(id)?.dyn_into::<HtmlCanvasElement>().ok()
}

impl Drop for WebWindow {
    fn drop(&mut self) {
        self.popups.close_all();
        for l in self.listeners.drain(..) {
            l.remove();
        }
        for w in self.wins.values_mut() {
            for l in w.listeners.drain(..) {
                l.remove();
            }
        }
        if let Some(l) = self.dpr_listener.take() {
            l.remove();
        }
        CANVASES.with(|c| c.borrow_mut().clear());
    }
}

impl InnerWindow for WebWindow {
    fn set_canvas_id(&mut self, canvas_id: String) {
        self.canvas_id.clone_from(&canvas_id);
        if let Some(w) = self.wins.get_mut(&0) {
            w.source = Source::Id(canvas_id);
            w.canvas = None;
            w.last_size = (0, 0);
        }
        self.shared.with_pointer(0, |p| p.last_pos = None);
        self.setup_canvas(0);
    }

    fn canvas(&self, window: WindowId) -> Option<HtmlCanvasElement> {
        if self.popups.contains(window.0) {
            return None;
        }
        canvas_of(window.0).or_else(|| match &self.wins.get(&window.0)?.source {
            Source::Own { canvas, .. } => Some(canvas.clone()),
            Source::Id(id) => find_canvas(id),
        })
    }

    fn offscreen_canvas(&self, window: WindowId) -> Option<web_sys::OffscreenCanvas> {
        self.popups.offscreen_canvas(window.0)
    }

    fn has_surface_target(&self, window: WindowId) -> bool {
        if self.popups.contains(window.0) { self.popups.is_live(window.0) } else { self.canvas(window).is_some() }
    }

    fn defers_created(&self, window: WindowId) -> bool {
        self.popups.contains(window.0)
    }

    fn canvas_id(&self) -> &str {
        &self.canvas_id
    }

    fn create_window(&mut self, window: WindowId, desc: &WindowDesc) -> Result<(), EngineError> {
        if desc.web == WebTarget::Popup {
            return self.popups.create(window.0, desc, &self.shared);
        }
        let (canvas, wrapper) = self.make_canvas(desc)?;
        let id = window.0;
        let _ = canvas.set_attribute("aria-label", &desc.title);
        let cw = CanvasWin::new(Source::Own { canvas: canvas.clone(), wrapper }, desc.size);
        self.wins.insert(id, cw);
        self.shared.windows.borrow_mut().push(id);
        register_canvas(id, Some(&canvas));
        self.setup_canvas(id);
        self.sync_one(id);
        Ok(())
    }

    fn close_window(&mut self, window: WindowId) {
        let id = window.0;
        if id == 0 {
            return;
        }
        if self.popups.contains(id) {
            self.popups.close(id, &self.shared);
        } else if let Some(mut w) = self.wins.remove(&id) {
            for l in w.listeners.drain(..) {
                l.remove();
            }
            if let Source::Own { wrapper: Some(wrapper), .. } = &w.source {
                wrapper.remove();
            }
            register_canvas(id, None);
            self.shared.windows.borrow_mut().retain(|w| *w != id);
        }
        self.shared.pointers.borrow_mut().remove(&id);
        if self.shared.locked_window.get() == Some(id) {
            self.shared.locked_window.set(None);
            self.shared.want_grab.set(false);
        }
        if self.shared.fs_window.get() == id {
            self.shared.fs_window.set(0);
        }
        if self.shared.in_page_key_window.get() == id {
            self.shared.in_page_key_window.set(0);
        }
        if self.shared.key_window.get() == id {
            self.shared.key_window.set(self.shared.in_page_key_window.get());
        }
        self.shared.queue.borrow_mut().retain(|e| e.window.0 != id);
    }

    fn set_title(&mut self, window: WindowId, title: String) {
        if window.is_main() {
            self.title = title;
            self.apply_title();
        } else if self.popups.contains(window.0) {
            self.popups.set_title(window.0, title);
        } else if let Some(c) = self.canvas_of(window.0) {
            let _ = c.set_attribute("aria-label", &title);
        }
    }

    fn size(&self, window: WindowId) -> (u32, u32) {
        if self.popups.contains(window.0) {
            self.popups.size(window.0)
        } else {
            self.canvas(window).map_or((0, 0), |c| (c.width(), c.height()))
        }
    }

    fn scale_factor(&self, window: WindowId) -> f64 {
        self.popups.scale_factor(window.0).unwrap_or_else(device_pixel_ratio)
    }

    fn poll_events(&mut self, out: &mut Vec<InputEvent>) {
        self.sync_canvas_size();
        self.popups.poll(&self.shared);
        let mut initial = Vec::new();
        for (id, w) in &mut self.wins {
            if !w.sent_initial && w.last_size != (0, 0) {
                w.sent_initial = true;
                initial.push(*id);
            }
        }
        let events = std::mem::take(&mut *self.shared.queue.borrow_mut());
        out.extend(events);
        for id in initial {
            if id != 0 {
                out.push(InputEvent::with_time(
                    InputEventKind::Window(WindowEvent::ScaleFactorChanged { scale: device_pixel_ratio() }),
                    now_ns(),
                    WindowId(id),
                ));
            }
        }
    }

    fn set_text_input(&mut self, _window: WindowId, enabled: bool) {
        self.shared.text_input.set(enabled);
    }

    fn set_cursor_visible(&mut self, window: WindowId, visible: bool) {
        if self.popups.set_cursor_visible(window.0, visible) {
            return;
        }
        if let Some(w) = self.wins.get_mut(&window.0) {
            w.cursor_visible = visible;
            self.apply_cursor(window.0);
        }
    }

    fn set_cursor_icon(&mut self, window: WindowId, icon: CursorIcon) {
        if self.popups.set_cursor_icon(window.0, icon) {
            return;
        }
        if let Some(w) = self.wins.get_mut(&window.0) {
            w.cursor_icon = icon;
            self.apply_cursor(window.0);
        }
    }

    fn set_fullscreen(&mut self, window: WindowId, on: bool) {
        if self.popups.set_fullscreen(window.0, on) {
            return;
        }
        let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return };
        if on {
            self.shared.fs_window.set(window.0);
            if let Some(el) = self.fullscreen_element(window.0) {
                call_tolerated(&el, "requestFullscreen");
            }
        } else if doc.fullscreen_element().is_some() {
            call_tolerated(&doc, "exitFullscreen");
        }
    }

    fn set_cursor_grab(&mut self, window: WindowId, grab: bool) {
        if self.popups.set_cursor_grab(window.0, grab) {
            return;
        }
        if grab {
            if self.shared.locked_window.get() == Some(window.0) {
                return;
            }
            self.shared.want_grab.set(true);
            match self.canvas_of(window.0) {
                Some(canvas) => call_tolerated(&canvas, "requestPointerLock"),
                None => {
                    self.shared.want_grab.set(false);
                    debug_warn("set_cursor_grab: canvas not found");
                }
            }
        } else {
            self.shared.want_grab.set(false);
            if current_locked_window().is_some()
                && let Some(doc) = web_sys::window().and_then(|w| w.document())
            {
                doc.exit_pointer_lock();
            }
        }
    }

    fn poll_gamepads(&mut self, state: &mut GamepadState) {
        poll_gamepads(state, &mut self.gamepad_warned, &mut self.gamepad_ignored);
    }
}

impl HasWindowHandle for WebWindow {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        Err(raw_window_handle::HandleError::NotSupported)
    }
}

impl HasDisplayHandle for WebWindow {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        Ok(raw_window_handle::DisplayHandle::web())
    }
}
