//! Shared web input queue, DOM listener guard, and plain-data input handlers used by both
//! in-page canvases (`web_backend.rs`) and popup windows (`web_popup.rs`).

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
};

use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{AddEventListenerOptions, Event, EventTarget, HtmlCanvasElement, PointerEvent, WheelEvent};

use super::{
    web_impls::{event_ns, now_ns},
    web_popup_proto::{
        KeyData, PointerData, PointerPhase, WheelData, key_event_kind, mouse_button_for_bit, pointer_coords, text_for_key_data,
        touch_phase, wheel_event_kind,
    },
};
use crate::{
    debug_warn,
    input::{ElementState, InputEvent, InputEventKind, Key, KeyCode, TouchPhase, WindowEvent, WindowId},
};

/// Pointer state of one window (in-page canvas or popup).
#[derive(Default)]
pub(super) struct Pointer {
    /// Last mouse/pen position, for deltas while the pointer is not locked.
    pub last_pos: Option<(f32, f32)>,
    /// Mouse/pen buttons currently held, as a `PointerEvent.buttons` mask.
    pub buttons: u16,
    /// Active touch pointer ids with their last position.
    pub touches: HashMap<u64, (f32, f32)>,
}

/// State shared between DOM listeners, popup message routing, and `WebWindow`.
/// The web build is single-threaded (`requestAnimationFrame`), so `Rc` + cells are enough.
pub(super) struct Shared {
    /// Events collected between two `poll_events` calls.
    pub queue: RefCell<VecDeque<InputEvent>>,
    /// Physical keys currently held down (`Unknown` is never tracked).
    pub held: RefCell<HashSet<KeyCode>>,
    /// Last focus state of the opener document (used to drop duplicate focus events).
    pub focused: Cell<bool>,
    /// Last in-page canvas window that held keyboard focus (restored when the opener regains focus).
    pub in_page_key_window: Cell<u32>,
    /// The window keyboard input currently belongs to (an in-page canvas or a focused popup).
    pub key_window: Cell<u32>,
    /// Popups that currently have focus.
    pub popup_focused: RefCell<HashSet<u32>>,
    /// Whether keydown/compositionend produce `Text` events.
    pub text_input: Cell<bool>,
    /// Last opener `devicePixelRatio` sent as `ScaleFactorChanged` (0.0 = none yet).
    pub last_scale: Cell<f64>,
    /// Pointer state per window id.
    pub pointers: RefCell<HashMap<u32, Pointer>>,
    /// Open in-page canvas windows (main included), so opener-wide events apply only to them.
    pub windows: RefCell<Vec<u32>>,
    /// Pointer lock wanted by `set_cursor_grab`; re-requested from a pointerdown (user activation).
    pub want_grab: Cell<bool>,
    /// The in-page window that actually holds pointer lock (`document.pointerLockElement`), if any.
    pub locked_window: Cell<Option<u32>>,
    /// The in-page window that is fullscreen (or was, when fullscreen ended).
    pub fs_window: Cell<u32>,
}

impl Shared {
    pub(super) fn new() -> Self {
        Self {
            queue: RefCell::default(),
            held: RefCell::default(),
            focused: Cell::new(true),
            in_page_key_window: Cell::new(0),
            key_window: Cell::new(0),
            popup_focused: RefCell::default(),
            text_input: Cell::new(true),
            last_scale: Cell::new(0.0),
            pointers: RefCell::default(),
            windows: RefCell::new(vec![0]),
            want_grab: Cell::new(false),
            locked_window: Cell::new(None),
            fs_window: Cell::new(0),
        }
    }

    /// An event of the window that currently has keyboard focus.
    pub(super) fn push(&self, timestamp_ns: u64, kind: InputEventKind) {
        self.push_to(self.key_window.get(), timestamp_ns, kind);
    }

    pub(super) fn push_to(&self, window: u32, timestamp_ns: u64, kind: InputEventKind) {
        self.queue.borrow_mut().push_back(InputEvent::with_time(kind, timestamp_ns, WindowId(window)));
    }

    pub(super) fn with_pointer<R>(&self, window: u32, f: impl FnOnce(&mut Pointer) -> R) -> R {
        f(self.pointers.borrow_mut().entry(window).or_default())
    }

    pub(super) fn track_key(&self, event: &InputEvent) {
        if let InputEventKind::Key { physical, state, .. } = &event.kind {
            if *physical == KeyCode::Unknown {
                return;
            }
            match state {
                ElementState::Pressed => {
                    self.held.borrow_mut().insert(*physical);
                }
                ElementState::Released => {
                    self.held.borrow_mut().remove(physical);
                }
            }
        }
    }

    /// Diff `new` (a `buttons` mask) against the pressed mask of `window` and emit `MouseButton` events.
    pub(super) fn sync_buttons(&self, window: u32, time: u64, new: u16, pos: (f32, f32)) {
        let new = new & 0x1f;
        let old = self.with_pointer(window, |p| std::mem::replace(&mut p.buttons, new));
        for bit in 0..5u16 {
            let m = 1 << bit;
            if (old ^ new) & m == 0 {
                continue;
            }
            let button = mouse_button_for_bit(bit);
            let state = if new & m != 0 { ElementState::Pressed } else { ElementState::Released };
            self.push_to(window, time, InputEventKind::MouseButton { button, state, pos });
        }
    }

    /// Release every held non-modifier key (macOS sends no keyup for them while Meta is held).
    pub(super) fn release_non_modifiers(&self, window: u32, time: u64) {
        let keys: Vec<KeyCode> = {
            let mut held = self.held.borrow_mut();
            let keys: Vec<KeyCode> = held.iter().copied().filter(|k| !is_modifier_code(*k)).collect();
            for k in &keys {
                held.remove(k);
            }
            keys
        };
        for physical in keys {
            self.push_to(window, time, InputEventKind::key(physical, Key::Unidentified, ElementState::Released, false, Default::default()));
        }
    }

    pub(super) fn release_all_held_keys(&self, window: u32, now: u64) {
        let held: Vec<KeyCode> = self.held.borrow_mut().drain().collect();
        for physical in held {
            self.push_to(window, now, InputEventKind::key(physical, Key::Unidentified, ElementState::Released, false, Default::default()));
        }
    }

    fn release_window_pointers(&self, window: u32, now: u64) {
        let (pos, touches) = self.with_pointer(window, |p| {
            let pos = p.last_pos.unwrap_or((0.0, 0.0));
            p.last_pos = None;
            (pos, p.touches.drain().collect::<Vec<(u64, (f32, f32))>>())
        });
        self.sync_buttons(window, now, 0, pos);
        for (id, pos) in touches {
            self.push_to(window, now, InputEventKind::Touch { id, phase: TouchPhase::Cancelled, pos });
        }
    }

    fn any_focused(&self) -> bool {
        self.focused.get() || !self.popup_focused.borrow().is_empty()
    }

    /// Record a focus change of the opener document. Duplicates are dropped.
    pub(super) fn set_focused(&self, focused: bool) {
        if self.focused.replace(focused) == focused {
            return;
        }
        let target = self.in_page_key_window.get();
        let now = now_ns();
        if focused {
            self.key_window.set(target);
        } else {
            if self.popup_focused.borrow().is_empty() {
                self.release_all_held_keys(target, now);
            }
            let windows: Vec<u32> = self.windows.borrow().clone();
            for w in windows {
                self.release_window_pointers(w, now);
            }
        }
        self.push_to(target, now, InputEventKind::Window(WindowEvent::Focused(focused)));
    }

    /// Record a focus change of a popup window.
    pub(super) fn set_popup_focused(&self, window: u32, focused: bool) {
        let changed =
            if focused { self.popup_focused.borrow_mut().insert(window) } else { self.popup_focused.borrow_mut().remove(&window) };
        if !changed {
            return;
        }
        let now = now_ns();
        if focused {
            self.key_window.set(window);
        } else {
            if !self.any_focused() {
                self.release_all_held_keys(window, now);
            }
            self.release_window_pointers(window, now);
            if self.key_window.get() == window {
                self.key_window.set(self.in_page_key_window.get());
            }
        }
        self.push_to(window, now, InputEventKind::Window(WindowEvent::Focused(focused)));
    }

    /// A popup is gone. The keyup of a key held in it (Ctrl+W closes a popup) never arrives, so
    /// release what is held; the event goes to the in-page window, which outlives the popup.
    pub(super) fn popup_gone(&self, window: u32) {
        let had_focus = self.popup_focused.borrow_mut().remove(&window);
        if had_focus || self.key_window.get() == window {
            let target = self.in_page_key_window.get();
            self.release_all_held_keys(target, now_ns());
            self.key_window.set(target);
        }
    }

    /// Keyboard focus moves to another in-page canvas of the opener document.
    pub(super) fn set_key_window(&self, window: u32) {
        let old = self.in_page_key_window.replace(window);
        self.key_window.set(window);
        if old != window && self.focused.get() {
            let now = now_ns();
            self.push_to(old, now, InputEventKind::Window(WindowEvent::Focused(false)));
            self.push_to(window, now, InputEventKind::Window(WindowEvent::Focused(true)));
        }
    }

    /// Record a new opener `devicePixelRatio`; duplicates are dropped. Reported for in-page windows.
    pub(super) fn set_scale(&self, scale: f64) {
        if scale != self.last_scale.replace(scale) {
            let windows: Vec<u32> = self.windows.borrow().clone();
            for w in windows {
                self.push_to(w, now_ns(), InputEventKind::Window(WindowEvent::ScaleFactorChanged { scale }));
            }
        }
    }

    /// Sync pointer-lock state with `document.pointerLockElement`, emitting once per real change.
    pub(super) fn sync_pointer_lock(&self, locked_window: Option<u32>) {
        // The game gave up while the request was on its way.
        if locked_window.is_some()
            && !self.want_grab.get()
            && let Some(doc) = web_sys::window().and_then(|w| w.document())
        {
            doc.exit_pointer_lock();
        }
        let mut prev = self.locked_window.get();
        let events = super::pointer_lock_transition(&mut prev, locked_window);
        self.locked_window.set(prev);
        let now = now_ns();
        for (window, locked) in events.into_iter().flatten() {
            self.push_to(window, now, InputEventKind::Window(WindowEvent::PointerLockChanged(locked)));
        }
    }
}

fn is_modifier_code(k: KeyCode) -> bool {
    matches!(
        k,
        KeyCode::LShift
            | KeyCode::RShift
            | KeyCode::LCtrl
            | KeyCode::RCtrl
            | KeyCode::LAlt
            | KeyCode::RAlt
            | KeyCode::LMeta
            | KeyCode::RMeta
    )
}

/// A registered DOM listener; removed again when dropped from its owner explicitly.
pub(super) struct Listener {
    target: EventTarget,
    kind: &'static str,
    closure: Closure<dyn FnMut(Event)>,
}

impl Listener {
    /// Registers `f` on `target`. `passive: Some(false)` registers a non-passive listener.
    pub(super) fn add(target: EventTarget, kind: &'static str, passive: Option<bool>, f: impl FnMut(Event) + 'static) -> Option<Listener> {
        let closure = Closure::<dyn FnMut(Event)>::new(f);
        let result = match passive {
            None => target.add_event_listener_with_callback(kind, closure.as_ref().unchecked_ref()),
            Some(p) => {
                let opts = AddEventListenerOptions::new();
                opts.set_passive(p);
                target.add_event_listener_with_callback_and_add_event_listener_options(kind, closure.as_ref().unchecked_ref(), &opts)
            }
        };
        match result {
            Ok(()) => Some(Listener { target, kind, closure }),
            Err(_) => {
                debug_warn(&format!("could not add {kind} listener"));
                None
            }
        }
    }

    pub(super) fn remove(self) {
        let _ = self.target.remove_event_listener_with_callback(self.kind, self.closure.as_ref().unchecked_ref());
    }
}

/// `MouseEvent` coordinates as f64 (Chromium/Firefox expose fractional values; `client_x()` truncates).
fn event_f64(e: &PointerEvent, name: &str, fallback: i32) -> f64 {
    js_sys::Reflect::get(e, &JsValue::from_str(name)).ok().and_then(|v| v.as_f64()).unwrap_or(fallback as f64)
}

/// Build plain [`PointerData`] from a DOM `PointerEvent` on an in-page canvas.
pub(super) fn pointer_data_from_event(e: &PointerEvent, phase: PointerPhase) -> PointerData {
    let target = e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok());
    let (left, top) = target.as_ref().map_or((0.0, 0.0), |t| {
        let r = t.get_bounding_client_rect();
        (r.left(), r.top())
    });
    PointerData {
        phase,
        pointer_type: e.pointer_type(),
        pointer_id: e.pointer_id(),
        x: event_f64(e, "clientX", e.client_x()) - left,
        y: event_f64(e, "clientY", e.client_y()) - top,
        dx: event_f64(e, "movementX", e.movement_x()),
        dy: event_f64(e, "movementY", e.movement_y()),
        buttons: e.buttons(),
        dpr: device_pixel_ratio(),
        locked: target.as_ref().is_some_and(is_pointer_locked),
        time_ns: event_ns(e),
    }
}

/// Translate plain pointer data into engine events for `window`.
pub(super) fn handle_pointer_data(shared: &Shared, window: u32, data: &PointerData) {
    if data.phase == PointerPhase::Leave {
        shared.with_pointer(window, |p| p.last_pos = None);
        return;
    }
    let (pos, locked_delta) = pointer_coords(data);
    let time = data.time_ns;

    if data.pointer_type == "touch" {
        let Some(phase) = touch_phase(data.phase) else { return };
        let id = data.pointer_id.max(0) as u64;
        shared.with_pointer(window, |p| match phase {
            TouchPhase::Ended | TouchPhase::Cancelled => {
                p.touches.remove(&id);
            }
            _ => {
                p.touches.insert(id, pos);
            }
        });
        shared.push_to(window, time, InputEventKind::Touch { id, phase, pos });
        return;
    }

    match data.phase {
        PointerPhase::Move => {
            let delta = if data.locked {
                locked_delta
            } else {
                shared.with_pointer(window, |p| p.last_pos).map_or((0.0, 0.0), |p| (pos.0 - p.0, pos.1 - p.1))
            };
            shared.with_pointer(window, |p| p.last_pos = Some(pos));
            shared.push_to(window, time, InputEventKind::MouseMotion { pos, delta });
            shared.sync_buttons(window, time, data.buttons, pos);
        }
        PointerPhase::Down | PointerPhase::Up => {
            shared.with_pointer(window, |p| p.last_pos = Some(pos));
            shared.sync_buttons(window, time, data.buttons, pos);
        }
        PointerPhase::Cancel => shared.sync_buttons(window, time, 0, pos),
        PointerPhase::Leave => {}
    }
}

/// Translate a DOM `PointerEvent` on an in-page canvas.
pub(super) fn handle_pointer(shared: &Shared, window: u32, e: &PointerEvent, phase: PointerPhase) {
    let data = pointer_data_from_event(e, phase);
    handle_pointer_data(shared, window, &data);
}

/// Translate plain wheel data into `MouseWheel` for `window`.
pub(super) fn handle_wheel_data(shared: &Shared, window: u32, data: &WheelData) {
    shared.push_to(window, data.time_ns, wheel_event_kind(data));
}

/// Build plain [`WheelData`] from a DOM `WheelEvent` and push it.
pub(super) fn handle_wheel(shared: &Shared, window: u32, e: &WheelEvent) {
    let data = WheelData { dx: e.delta_x(), dy: e.delta_y(), mode: e.delta_mode(), dpr: device_pixel_ratio(), time_ns: event_ns(e) };
    handle_wheel_data(shared, window, &data);
}

/// Translate plain keyboard data (from a popup message) into `Key` / `Text` events for `window`.
pub(super) fn handle_key_data(shared: &Shared, window: u32, data: &KeyData) {
    let (physical, kind) = key_event_kind(data);
    let held = physical != KeyCode::Unknown && shared.held.borrow().contains(&physical);
    if data.down && data.composing {
        return;
    }
    if !data.down && physical != KeyCode::Unknown && !held {
        return;
    }
    let event = InputEvent::with_time(kind, data.time_ns, WindowId(window));
    shared.track_key(&event);
    shared.queue.borrow_mut().push_back(event);
    if data.is_meta_release(physical) {
        shared.release_non_modifiers(window, data.time_ns);
    }
    if data.down
        && shared.text_input.get()
        && let Some(text) = text_for_key_data(data)
    {
        shared.push_to(window, data.time_ns, InputEventKind::Text(text));
    }
}

/// Translate plain IME composition data into `TextEditing` / `Text` events for `window`.
pub(super) fn handle_composition_data(shared: &Shared, window: u32, end: bool, data: String, time_ns: u64) {
    if !shared.text_input.get() {
        return;
    }
    if end {
        shared.push_to(window, time_ns, InputEventKind::TextEditing { text: String::new(), cursor: 0, len: 0 });
        if !data.is_empty() {
            shared.push_to(window, time_ns, InputEventKind::Text(data));
        }
    } else {
        let cursor = data.chars().count() as i32;
        shared.push_to(window, time_ns, InputEventKind::TextEditing { text: data, cursor, len: 0 });
    }
}

pub(super) fn is_pointer_locked(canvas: &web_sys::Element) -> bool {
    web_sys::window().and_then(|w| w.document()).and_then(|d| d.pointer_lock_element()).is_some_and(|locked| &locked == canvas)
}

pub(super) fn locked_canvas_window(canvases: &HashMap<u32, HtmlCanvasElement>) -> Option<u32> {
    let locked = web_sys::window()?.document()?.pointer_lock_element()?;
    canvases.iter().find_map(|(&id, canvas)| {
        let el: &web_sys::Element = canvas.as_ref();
        (el == &locked).then_some(id)
    })
}

pub(super) fn device_pixel_ratio() -> f64 {
    web_sys::window().map_or(1.0, |w| w.device_pixel_ratio())
}

pub(super) fn document_hidden() -> bool {
    web_sys::window().and_then(|w| w.document()).is_some_and(|d| d.hidden())
}

/// Visible tab whose document has focus.
pub(super) fn document_focused() -> bool {
    web_sys::window().and_then(|w| w.document()).is_some_and(|d| !d.hidden() && d.has_focus().unwrap_or(true))
}
