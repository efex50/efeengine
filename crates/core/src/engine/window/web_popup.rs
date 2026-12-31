//! Browser popup windows (`WebTarget::Popup`) backed by a transferred `OffscreenCanvas`.
//!
//! Only used on WebGPU (`window_ops.rs` rejects WebGL2 and pre-graphics calls before reaching here).
//! The popup loads `templates/web/popup.html` + `popup.js`, transfers its canvas via `postMessage`
//! to this opener document, and forwards input as plain structured data.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use wasm_bindgen::{JsCast, JsValue};
use web_sys::{EventTarget, MessageEvent, OffscreenCanvas};

use super::{
    web_impls::now_ns,
    web_input::{Listener, Shared, handle_composition_data, handle_key_data, handle_pointer_data, handle_wheel_data},
    web_popup_proto::{
        ACTIVATION_TIMEOUT_NS, ActivationAction, CLOSED_POLL_INTERVAL_NS, KeyData, POPUP_CHANNEL, PointerData, PointerPhase, PopupMessage,
        SURFACE_TIMEOUT_NS, WheelData, physical_size, popup_features, popup_name, sanitize_dpr, step_activation, validate_popup_origin,
    },
};
use crate::{
    engine::error::EngineError,
    input::{InputEventKind, WindowEvent, WindowId},
    window::{CursorIcon, WindowDesc},
};

const POPUP_URL: &str = "./popup.html";

enum PopupState {
    AwaitingActivation {
        deadline_ns: u64,
        size: (u32, u32),
    },
    AwaitingSurface {
        popup: web_sys::Window,
        deadline_ns: u64,
    },
    Live {
        popup: web_sys::Window,
        offscreen: OffscreenCanvas,
        css: (f64, f64),
        dpr: f64,
        last_size: (u32, u32),
        focused: bool,
        pointer_locked: bool,
    },
}

struct PopupWin {
    state: PopupState,
    title: String,
    fallback: (u32, u32),
    cursor_visible: bool,
    cursor_icon: CursorIcon,
}

impl PopupWin {
    fn cursor_css(&self) -> &'static str {
        if self.cursor_visible { self.cursor_icon.css() } else { "none" }
    }

    fn popup_handle(&self) -> Option<&web_sys::Window> {
        match &self.state {
            PopupState::AwaitingActivation { .. } => None,
            PopupState::AwaitingSurface { popup, .. } | PopupState::Live { popup, .. } => Some(popup),
        }
    }

    fn is_live(&self) -> bool {
        matches!(self.state, PopupState::Live { .. })
    }
}

/// Manages all browser popup windows owned by the opener document.
pub(super) struct PopupManager {
    popups: Rc<RefCell<BTreeMap<u32, PopupWin>>>,
    opener_origin: String,
    listeners: Vec<Listener>,
    last_closed_poll_ns: u64,
}

impl PopupManager {
    pub(super) fn new() -> Self {
        let opener_origin = web_sys::window().map(|w| w.origin()).unwrap_or_default();
        Self { popups: Rc::new(RefCell::new(BTreeMap::new())), opener_origin, listeners: Vec::new(), last_closed_poll_ns: 0 }
    }

    /// Ensure the opener-side `message` and `pagehide` listeners exist (attached lazily on first popup).
    fn ensure_listeners(&mut self, shared: &Rc<Shared>) {
        if !self.listeners.is_empty() {
            return;
        }
        let Some(window) = web_sys::window() else { return };
        let target: EventTarget = window.into();

        let popups = self.popups.clone();
        let shared_c = shared.clone();
        let origin = self.opener_origin.clone();
        if let Some(l) = Listener::add(target.clone(), "message", None, move |ev| {
            let Ok(msg_ev) = ev.dyn_into::<MessageEvent>() else { return };
            handle_popup_message(&popups, &shared_c, &origin, &msg_ev);
        }) {
            self.listeners.push(l);
        }

        // Close every popup when the game tab closes or reloads so no orphans remain.
        let popups = self.popups.clone();
        let origin = self.opener_origin.clone();
        if let Some(l) = Listener::add(target, "pagehide", None, move |_| {
            close_all_handles(&popups, &origin);
        }) {
            self.listeners.push(l);
        }
    }

    pub(super) fn contains(&self, id: u32) -> bool {
        self.popups.borrow().contains_key(&id)
    }

    pub(super) fn is_live(&self, id: u32) -> bool {
        self.popups.borrow().get(&id).is_some_and(PopupWin::is_live)
    }

    pub(super) fn offscreen_canvas(&self, id: u32) -> Option<OffscreenCanvas> {
        let map = self.popups.borrow();
        match &map.get(&id)?.state {
            PopupState::Live { offscreen, .. } => Some(offscreen.clone()),
            _ => None,
        }
    }

    pub(super) fn size(&self, id: u32) -> (u32, u32) {
        let map = self.popups.borrow();
        match map.get(&id).map(|p| &p.state) {
            Some(PopupState::Live { last_size, .. }) => *last_size,
            Some(PopupState::AwaitingSurface { .. } | PopupState::AwaitingActivation { .. }) | None => (0, 0),
        }
    }

    pub(super) fn scale_factor(&self, id: u32) -> Option<f64> {
        let map = self.popups.borrow();
        match &map.get(&id)?.state {
            PopupState::Live { dpr, .. } => Some(*dpr),
            _ => None,
        }
    }

    pub(super) fn create(&mut self, id: u32, desc: &WindowDesc, shared: &Rc<Shared>) -> Result<(), EngineError> {
        self.ensure_listeners(shared);
        let state = if is_user_active() {
            let popup = open_popup_window(id, desc.size, shared).map_err(EngineError::Window)?;
            PopupState::AwaitingSurface { popup, deadline_ns: now_ns().saturating_add(SURFACE_TIMEOUT_NS) }
        } else {
            PopupState::AwaitingActivation { deadline_ns: now_ns().saturating_add(ACTIVATION_TIMEOUT_NS), size: desc.size }
        };
        let win =
            PopupWin { state, title: desc.title.clone(), fallback: desc.size, cursor_visible: true, cursor_icon: CursorIcon::Default };
        self.popups.borrow_mut().insert(id, win);
        Ok(())
    }

    pub(super) fn close(&mut self, id: u32, shared: &Shared) {
        let removed = self.popups.borrow_mut().remove(&id);
        shared.popup_gone(id);
        if let Some(win) = removed
            && let Some(popup) = win.popup_handle()
        {
            send_close(popup, &self.opener_origin);
            let _ = popup.close();
        }
    }

    pub(super) fn close_all(&mut self) {
        for l in self.listeners.drain(..) {
            l.remove();
        }
        close_all_handles(&self.popups, &self.opener_origin);
    }

    pub(super) fn set_title(&mut self, id: u32, title: String) {
        let popup = {
            let mut map = self.popups.borrow_mut();
            let Some(win) = map.get_mut(&id) else { return };
            win.title.clone_from(&title);
            match &win.state {
                PopupState::Live { popup, .. } => Some(popup.clone()),
                _ => None,
            }
        };
        if let Some(popup) = popup {
            send_title(&popup, &self.opener_origin, &title);
        }
    }

    pub(super) fn set_cursor_visible(&mut self, id: u32, visible: bool) -> bool {
        let msg = {
            let mut map = self.popups.borrow_mut();
            let Some(win) = map.get_mut(&id) else { return false };
            win.cursor_visible = visible;
            match &win.state {
                PopupState::Live { popup, .. } => Some((popup.clone(), win.cursor_css())),
                _ => None,
            }
        };
        if let Some((popup, value)) = msg {
            send_cursor(&popup, &self.opener_origin, value);
        }
        true
    }

    pub(super) fn set_cursor_icon(&mut self, id: u32, icon: CursorIcon) -> bool {
        let msg = {
            let mut map = self.popups.borrow_mut();
            let Some(win) = map.get_mut(&id) else { return false };
            win.cursor_icon = icon;
            match &win.state {
                PopupState::Live { popup, .. } => Some((popup.clone(), win.cursor_css())),
                _ => None,
            }
        };
        if let Some((popup, value)) = msg {
            send_cursor(&popup, &self.opener_origin, value);
        }
        true
    }

    pub(super) fn set_fullscreen(&mut self, id: u32, on: bool) -> bool {
        let popup = {
            let map = self.popups.borrow();
            let Some(win) = map.get(&id) else { return false };
            match &win.state {
                PopupState::Live { popup, .. } => Some(popup.clone()),
                _ => None,
            }
        };
        if let Some(popup) = popup {
            send_fullscreen(&popup, &self.opener_origin, on);
        }
        true
    }

    pub(super) fn set_cursor_grab(&mut self, id: u32, grab: bool) -> bool {
        let popup = {
            let map = self.popups.borrow();
            let Some(win) = map.get(&id) else { return false };
            match &win.state {
                PopupState::Live { popup, .. } => Some(popup.clone()),
                _ => None,
            }
        };
        if let Some(popup) = popup {
            send_grab(&popup, &self.opener_origin, grab);
        }
        true
    }

    /// Drive activation retries, surface handshake timeouts, and fallback `popup.closed` polling.
    pub(super) fn poll(&mut self, shared: &Shared) {
        let now = now_ns();
        let poll_closed = now.saturating_sub(self.last_closed_poll_ns) >= CLOSED_POLL_INTERVAL_NS;
        if poll_closed {
            self.last_closed_poll_ns = now;
        }
        let user_active = {
            let map = self.popups.borrow();
            map.values().any(|w| matches!(w.state, PopupState::AwaitingActivation { .. }))
        } && is_user_active();

        let mut to_open = Vec::new();
        let mut failed = Vec::new();
        let mut close_requested = Vec::new();
        {
            let map = self.popups.borrow();
            for (&id, win) in map.iter() {
                match &win.state {
                    PopupState::AwaitingActivation { deadline_ns, size } => match step_activation(user_active, now, *deadline_ns) {
                        ActivationAction::Wait => {}
                        ActivationAction::Open => to_open.push((id, *size)),
                        ActivationAction::Timeout => {
                            failed.push((
                                id,
                                "popup window needs a user gesture (click or key press); timed out waiting for user activation".to_string(),
                            ));
                        }
                    },
                    PopupState::AwaitingSurface { popup, deadline_ns } => {
                        if poll_closed && popup.closed().unwrap_or(true) {
                            failed.push((id, "popup window closed before initializing".to_string()));
                        } else if now >= *deadline_ns {
                            failed.push((id, "popup window did not initialize (is popup.html served?)".to_string()));
                        }
                    }
                    PopupState::Live { popup, .. } => {
                        if poll_closed && popup.closed().unwrap_or(true) {
                            close_requested.push(id);
                        }
                    }
                }
            }
        }

        for (id, size) in to_open {
            match open_popup_window(id, size, shared) {
                Ok(popup) => {
                    if let Some(win) = self.popups.borrow_mut().get_mut(&id) {
                        win.state = PopupState::AwaitingSurface { popup, deadline_ns: now.saturating_add(SURFACE_TIMEOUT_NS) };
                    } else {
                        send_close(&popup, &self.opener_origin);
                        let _ = popup.close();
                    }
                }
                Err(msg) => failed.push((id, msg)),
            }
        }

        for (id, reason) in failed {
            log::error!("window {id}: {reason}");
            self.close(id, shared);
            shared.push_to(id, now, InputEventKind::Window(WindowEvent::Closed));
        }

        for id in close_requested {
            // Live popup closed by user: emit CloseRequested; window_ops drops the surface and emits Closed.
            shared.push_to(id, now, InputEventKind::Window(WindowEvent::CloseRequested));
        }
    }
}

fn close_all_handles(popups: &Rc<RefCell<BTreeMap<u32, PopupWin>>>, origin: &str) {
    let entries = std::mem::take(&mut *popups.borrow_mut());
    for (_, win) in entries {
        if let Some(popup) = win.popup_handle() {
            send_close(popup, origin);
            let _ = popup.close();
        }
    }
}

fn handle_popup_message(popups: &Rc<RefCell<BTreeMap<u32, PopupWin>>>, shared: &Shared, opener_origin: &str, ev: &MessageEvent) {
    if !validate_popup_origin(&ev.origin(), opener_origin) {
        return;
    }
    let Some(source) = ev.source() else { return };
    let id = {
        let map = popups.borrow();
        map.iter().find_map(|(&id, win)| {
            let popup = win.popup_handle()?;
            js_sys::Object::is(popup.as_ref(), source.as_ref()).then_some(id)
        })
    };
    let Some(id) = id else { return };
    let Some((msg, offscreen)) = parse_popup_message(&ev.data()) else { return };
    let now = now_ns();

    match msg {
        PopupMessage::Surface { css, dpr } => {
            let Some(offscreen) = offscreen else {
                log::error!("window {id}: popup surface message lacked an OffscreenCanvas");
                drop_and_emit_closed(popups, shared, opener_origin, id, now);
                return;
            };
            let Some(init) = ({
                let mut map = popups.borrow_mut();
                let Some(win) = map.get_mut(&id) else { return };
                let PopupState::AwaitingSurface { popup, .. } = &win.state else { return };
                let popup = popup.clone();
                let dpr = sanitize_dpr(dpr).unwrap_or(1.0);
                let size = physical_size(css, dpr)
                    .or_else(|| physical_size((win.fallback.0 as f64, win.fallback.1 as f64), dpr))
                    .unwrap_or((1, 1));
                offscreen.set_width(size.0);
                offscreen.set_height(size.1);
                let title = win.title.clone();
                let cursor = win.cursor_css();
                win.state =
                    PopupState::Live { popup: popup.clone(), offscreen, css, dpr, last_size: size, focused: false, pointer_locked: false };
                Some((popup, title, cursor, size, dpr))
            }) else {
                return;
            };
            let (popup, title, cursor, (width, height), dpr) = init;
            send_title(&popup, opener_origin, &title);
            send_cursor(&popup, opener_origin, cursor);
            shared.push_to(id, now, InputEventKind::Window(WindowEvent::Created));
            shared.push_to(id, now, InputEventKind::Window(WindowEvent::Resized { width, height }));
            shared.push_to(id, now, InputEventKind::Window(WindowEvent::ScaleFactorChanged { scale: dpr }));
        }
        PopupMessage::Resized { css, dpr } => {
            let mut size_ev = None;
            let mut scale_ev = None;
            if let Some(win) = popups.borrow_mut().get_mut(&id)
                && let PopupState::Live { offscreen, css: cur_css, dpr: cur_dpr, last_size, .. } = &mut win.state
            {
                *cur_css = css;
                if let Some(new_dpr) = sanitize_dpr(dpr)
                    && new_dpr != *cur_dpr
                {
                    *cur_dpr = new_dpr;
                    scale_ev = Some(new_dpr);
                }
                if let Some((w, h)) = physical_size(css, *cur_dpr)
                    && (w, h) != *last_size
                {
                    *last_size = (w, h);
                    offscreen.set_width(w);
                    offscreen.set_height(h);
                    size_ev = Some((w, h));
                }
            }
            if let Some((width, height)) = size_ev {
                shared.push_to(id, now, InputEventKind::Window(WindowEvent::Resized { width, height }));
            }
            if let Some(scale) = scale_ev {
                shared.push_to(id, now, InputEventKind::Window(WindowEvent::ScaleFactorChanged { scale }));
            }
        }
        PopupMessage::Pointer(mut data) => {
            data.time_ns = now;
            if data.phase == PointerPhase::Down {
                shared.key_window.set(id);
            }
            handle_pointer_data(shared, id, &data);
        }
        PopupMessage::Wheel(mut data) => {
            data.time_ns = now;
            handle_wheel_data(shared, id, &data);
        }
        PopupMessage::Key(mut data) => {
            data.time_ns = now;
            handle_key_data(shared, id, &data);
        }
        PopupMessage::Composition { end, data, .. } => {
            handle_composition_data(shared, id, end, data, now);
        }
        PopupMessage::Focus(focused) => {
            if let Some(win) = popups.borrow_mut().get_mut(&id)
                && let PopupState::Live { focused: f, .. } = &mut win.state
            {
                *f = focused;
            }
            shared.set_popup_focused(id, focused);
        }
        PopupMessage::Fullscreen(on) => {
            shared.push_to(id, now, InputEventKind::Window(WindowEvent::FullscreenChanged(on)));
        }
        PopupMessage::PointerLock(locked) => {
            if let Some(win) = popups.borrow_mut().get_mut(&id)
                && let PopupState::Live { pointer_locked, .. } = &mut win.state
            {
                *pointer_locked = locked;
            }
            shared.push_to(id, now, InputEventKind::Window(WindowEvent::PointerLockChanged(locked)));
        }
        PopupMessage::Closed => {
            let live = popups.borrow().get(&id).is_some_and(PopupWin::is_live);
            if live {
                shared.push_to(id, now, InputEventKind::Window(WindowEvent::CloseRequested));
            } else {
                drop_and_emit_closed(popups, shared, opener_origin, id, now);
            }
        }
        PopupMessage::Error(message) => {
            log::error!("window {id}: popup error: {message}");
            drop_and_emit_closed(popups, shared, opener_origin, id, now);
        }
    }
}

fn drop_and_emit_closed(popups: &Rc<RefCell<BTreeMap<u32, PopupWin>>>, shared: &Shared, origin: &str, id: u32, now: u64) {
    let removed = popups.borrow_mut().remove(&id);
    shared.popup_gone(id);
    if let Some(win) = removed
        && let Some(popup) = win.popup_handle()
    {
        send_close(popup, origin);
        let _ = popup.close();
    }
    shared.push_to(id, now, InputEventKind::Window(WindowEvent::Closed));
}

fn is_user_active() -> bool {
    let Some(nav) = web_sys::window().map(|w| w.navigator()) else { return true };
    match js_sys::Reflect::get(&nav, &JsValue::from_str("userActivation")) {
        Ok(ua) if !ua.is_undefined() && !ua.is_null() => ua.unchecked_into::<web_sys::UserActivation>().is_active(),
        _ => true,
    }
}

fn open_popup_window(id: u32, size: (u32, u32), shared: &Shared) -> Result<web_sys::Window, String> {
    let window = web_sys::window().ok_or_else(|| "no global `window` object".to_string())?;
    let name = popup_name(id);
    let features = popup_features(size);
    match window.open_with_url_and_target_and_features(POPUP_URL, &name, &features) {
        Ok(Some(popup)) => {
            // The popup takes the focus before its script runs: the keyup of the key that opened it
            // reaches neither page, and the key would stay held.
            shared.release_all_held_keys(shared.in_page_key_window.get(), now_ns());
            Ok(popup)
        }
        Ok(None) | Err(_) => Err("popup blocked; open windows from a click or key press".into()),
    }
}

fn get_prop(obj: &JsValue, key: &str) -> JsValue {
    js_sys::Reflect::get(obj, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
}

fn get_str(obj: &JsValue, key: &str) -> String {
    get_prop(obj, key).as_string().unwrap_or_default()
}

fn get_f64(obj: &JsValue, key: &str, default: f64) -> f64 {
    get_prop(obj, key).as_f64().unwrap_or(default)
}

fn get_bool(obj: &JsValue, key: &str) -> bool {
    get_prop(obj, key).as_bool().unwrap_or(false)
}

fn get_css(obj: &JsValue) -> (f64, f64) {
    let arr = get_prop(obj, "css");
    let w = js_sys::Reflect::get_u32(&arr, 0).ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    let h = js_sys::Reflect::get_u32(&arr, 1).ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    (w, h)
}

fn parse_popup_message(val: &JsValue) -> Option<(PopupMessage, Option<OffscreenCanvas>)> {
    if !val.is_object() || get_str(val, "channel") != POPUP_CHANNEL {
        return None;
    }
    let kind = get_str(val, "type");
    let msg = match kind.as_str() {
        "surface" => {
            let canvas = get_prop(val, "canvas").dyn_into::<OffscreenCanvas>().ok();
            return Some((PopupMessage::Surface { css: get_css(val), dpr: get_f64(val, "dpr", 1.0) }, canvas));
        }
        "resized" => PopupMessage::Resized { css: get_css(val), dpr: get_f64(val, "dpr", 1.0) },
        "pointer" => {
            let phase = match get_str(val, "phase").as_str() {
                "down" => PointerPhase::Down,
                "move" => PointerPhase::Move,
                "up" => PointerPhase::Up,
                "cancel" => PointerPhase::Cancel,
                "leave" => PointerPhase::Leave,
                _ => return None,
            };
            PopupMessage::Pointer(PointerData {
                phase,
                pointer_type: get_str(val, "pointerType"),
                pointer_id: get_f64(val, "pointerId", 0.0) as i32,
                x: get_f64(val, "x", 0.0),
                y: get_f64(val, "y", 0.0),
                dx: get_f64(val, "dx", 0.0),
                dy: get_f64(val, "dy", 0.0),
                buttons: get_f64(val, "buttons", 0.0).max(0.0) as u16,
                dpr: get_f64(val, "dpr", 1.0),
                locked: get_bool(val, "locked"),
                time_ns: 0,
            })
        }
        "wheel" => PopupMessage::Wheel(WheelData {
            dx: get_f64(val, "dx", 0.0),
            dy: get_f64(val, "dy", 0.0),
            mode: get_f64(val, "mode", 0.0).max(0.0) as u32,
            dpr: get_f64(val, "dpr", 1.0),
            time_ns: 0,
        }),
        "key" => PopupMessage::Key(KeyData {
            down: get_bool(val, "down"),
            code: get_str(val, "code"),
            key: get_str(val, "key"),
            location: get_f64(val, "location", 0.0).max(0.0) as u32,
            repeat: get_bool(val, "repeat"),
            shift: get_bool(val, "shift"),
            ctrl: get_bool(val, "ctrl"),
            alt: get_bool(val, "alt"),
            meta: get_bool(val, "meta"),
            caps_lock: get_bool(val, "capsLock"),
            num_lock: get_bool(val, "numLock"),
            alt_graph: get_bool(val, "altGraph"),
            composing: get_bool(val, "composing"),
            time_ns: 0,
        }),
        "composition" => PopupMessage::Composition { end: get_bool(val, "end"), data: get_str(val, "data"), time_ns: 0 },
        "focus" => PopupMessage::Focus(get_bool(val, "focused")),
        "fullscreen" => PopupMessage::Fullscreen(get_bool(val, "on")),
        "pointerlock" => PopupMessage::PointerLock(get_bool(val, "locked")),
        "closed" => PopupMessage::Closed,
        "error" => PopupMessage::Error(get_str(val, "message")),
        _ => return None,
    };
    Some((msg, None))
}

fn post_msg(popup: &web_sys::Window, origin: &str, kind: &str, field: Option<(&str, JsValue)>) {
    if origin.is_empty() || origin == "null" {
        return;
    }
    let obj = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&obj, &JsValue::from_str("channel"), &JsValue::from_str(POPUP_CHANNEL));
    let _ = js_sys::Reflect::set(&obj, &JsValue::from_str("type"), &JsValue::from_str(kind));
    if let Some((k, v)) = field {
        let _ = js_sys::Reflect::set(&obj, &JsValue::from_str(k), &v);
    }
    let _ = popup.post_message(&obj, origin);
}

fn send_title(popup: &web_sys::Window, origin: &str, title: &str) {
    post_msg(popup, origin, "title", Some(("title", JsValue::from_str(title))));
}

fn send_cursor(popup: &web_sys::Window, origin: &str, value: &str) {
    post_msg(popup, origin, "cursor", Some(("value", JsValue::from_str(value))));
}

fn send_fullscreen(popup: &web_sys::Window, origin: &str, on: bool) {
    post_msg(popup, origin, "fullscreen", Some(("on", JsValue::from_bool(on))));
}

fn send_grab(popup: &web_sys::Window, origin: &str, on: bool) {
    post_msg(popup, origin, "grab", Some(("on", JsValue::from_bool(on))));
}

fn send_close(popup: &web_sys::Window, origin: &str) {
    post_msg(popup, origin, "close", None);
}
