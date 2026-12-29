use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use sdl3::{EventPump, event::Event as SdlEvent};

use super::sdl_impls::{logical_key, modifiers, mouse_button, physical_key};
use crate::engine::{
    error::EngineError,
    input::{
        ElementState, GamepadAxis, GamepadButton, GamepadId, GamepadState, InputEvent, InputEventKind, TouchPhase, WheelUnit,
        WindowEvent as EngineWindowEvent, WindowId, axis_from_i16, trigger_from_i16,
    },
    window::{CursorIcon, InnerWindow, WindowDesc},
};

/// SDL window + event pump. Neither is `Send`/`Sync`: SDL requires windows and
/// event polling to stay on the main thread, so this type must not leave it.
pub struct SdlWindowManager {
    // NOTE: field order matters: open pads must drop before the gamepad subsystem
    // (they also hold their own subsystem clone, so this is belt and braces).
    /// Open gamepads with the joystick id they were opened with (kept because the
    /// id can no longer be queried from a pad once SDL has detached it).
    /// Created system cursors (dropped before the window and SDL).
    cursors: std::collections::HashMap<CursorIcon, sdl3::mouse::Cursor>,
    open_pads: Vec<(sdl3::joystick::JoystickId, sdl3::gamepad::Gamepad)>,
    gamepad_subsystem: Option<sdl3::GamepadSubsystem>,
    /// Every open window by engine id (0 = main). Dropped before the SDL subsystems below.
    windows: std::collections::BTreeMap<u32, SdlWin>,
    /// SDL window id -> engine window id.
    by_sdl: std::collections::HashMap<u32, u32>,
    event_pump: EventPump,
    video: sdl3::VideoSubsystem,
    mouse: sdl3::mouse::MouseUtil,
    /// Keeps the SDL context alive for as long as the window exists.
    _sdl: sdl3::Sdl,
}

/// One SDL window and what was reported for it.
struct SdlWin {
    window: sdl3::video::Window,
    /// Set once the initial Resized/ScaleFactorChanged have been sent.
    sent_initial_state: bool,
    /// Last display scale reported, to emit `ScaleFactorChanged` only on change.
    last_scale: f64,
    /// Why the window counts as hidden (the engine's `Hidden` is their OR).
    hidden: HiddenFlags,
    /// Last reported actual pointer-lock state (`relative_mouse_mode && has_input_focus`).
    pointer_locked: bool,
    /// Last reported safe-area insets (Android only).
    #[cfg(target_os = "android")]
    last_safe_insets: [f32; 4],
}

/// SDL window events that change whether a window is hidden.
#[derive(Clone, Copy, PartialEq, Debug)]
enum HiddenEvent {
    Minimized,
    Restored,
    Maximized,
    Occluded,
    Exposed,
    Hidden,
    Shown,
}

/// The separate reasons a window can be hidden. Wayland has no minimized state: when the
/// compositor sets xdg_toplevel `suspended` (minimized, other workspace, fully covered) SDL
/// sends `Occluded`, and on a resize while suspended `Exposed` followed by `Occluded` again.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct HiddenFlags {
    minimized: bool,
    occluded: bool,
    sdl_hidden: bool,
}

impl HiddenFlags {
    fn is_hidden(&self) -> bool {
        self.minimized || self.occluded || self.sdl_hidden
    }
}

/// Applies `ev` to `flags`; returns the new hidden state only when it changed.
fn hidden_transition(flags: &mut HiddenFlags, ev: HiddenEvent) -> Option<bool> {
    let before = flags.is_hidden();
    match ev {
        HiddenEvent::Minimized => flags.minimized = true,
        HiddenEvent::Restored | HiddenEvent::Maximized => flags.minimized = false,
        HiddenEvent::Occluded => flags.occluded = true,
        HiddenEvent::Exposed => flags.occluded = false,
        HiddenEvent::Hidden => flags.sdl_hidden = true,
        // A shown window is visible: everything that was set is cleared.
        HiddenEvent::Shown => *flags = HiddenFlags::default(),
    }
    let after = flags.is_hidden();
    (before != after).then_some(after)
}

/// Transition for one SDL window's actual pointer-lock state (`relative_mode && has_focus`).
/// Returns `Some(new_state)` only when the state really changed (never echoes).
fn pointer_lock_sync(prev: &mut bool, relative_mode: bool, has_focus: bool) -> Option<bool> {
    let actual = relative_mode && has_focus;
    (*prev != actual).then(|| {
        *prev = actual;
        actual
    })
}

fn set_relative_mouse_mode_checked(window: &sdl3::video::Window, grab: bool) {
    // SAFETY: `window.raw()` is a live window on the main thread.
    let ok = unsafe { sdl3::sys::mouse::SDL_SetWindowRelativeMouseMode(window.raw(), grab) };
    if !ok {
        log::warn!("set_cursor_grab({grab}) failed: {}", sdl3::get_error());
    }
}

impl SdlWin {
    fn new(window: sdl3::video::Window) -> Self {
        Self {
            window,
            sent_initial_state: false,
            last_scale: 0.0,
            hidden: HiddenFlags::default(),
            pointer_locked: false,
            #[cfg(target_os = "android")]
            last_safe_insets: [0.0; 4],
        }
    }

    #[cfg(target_os = "android")]
    fn safe_insets(&self) -> [f32; 4] {
        let mut rect = sdl3::sys::rect::SDL_Rect { x: 0, y: 0, w: 0, h: 0 };
        // SAFETY: `self.window.raw()` is a live window owned by `self` on the main thread.
        let ok = unsafe { sdl3::sys::video::SDL_GetWindowSafeArea(self.window.raw(), &raw mut rect) };
        if !ok {
            return [0.0; 4];
        }
        let (lw, lh) = self.window.size();
        let (sx, sy) = pixel_ratio_of(&self.window);
        safe_insets_from_rect(lw, lh, rect.x, rect.y, rect.w, rect.h, sx, sy)
    }

    /// Display scale. `SDL_GetWindowDisplayScale` returns 0.0 on failure, which would collapse
    /// the UI, so anything not finite and positive is 1.0.
    fn scale(&self) -> f64 {
        let s = self.window.display_scale() as f64;
        if s.is_finite() && s > 0.0 { s } else { 1.0 }
    }
}

fn now_ns() -> u64 {
    // SAFETY: plain tick counter query, valid once SDL is initialised (and harmless before).
    unsafe { sdl3::sys::timer::SDL_GetTicksNS() }
}

impl SdlWindowManager {
    /// The window `id`, or the main one for an unknown id.
    fn win(&self, id: WindowId) -> &SdlWin {
        self.windows.get(&id.0).unwrap_or_else(|| &self.windows[&0])
    }

    fn win_mut(&mut self, id: WindowId) -> &mut SdlWin {
        let key = if self.windows.contains_key(&id.0) { id.0 } else { 0 };
        self.windows.get_mut(&key).expect("main window exists")
    }

    /// `size` is the logical window size.
    pub fn new(title: &str, size: (u32, u32)) -> Result<Self, EngineError> {
        sdl3::hint::set("SDL_VIDEO_WAYLAND_PREFER_LIBDECOR", "0");
        // Touch is reported through Finger* events; do not also synthesise mouse events.
        sdl3::hint::set(sdl3::hint::names::TOUCH_MOUSE_EVENTS, "0");
        // The UI draws the IME composition inline; without this Windows and X11 (XIM, IBus) keep
        // it in the input method's own window and send no `TextEditing`.
        sdl3::hint::set("SDL_IME_IMPLEMENTED_UI", "composition");
        // Route Android Back button as AC_BACK instead of finishing the activity.
        #[cfg(target_os = "android")]
        sdl3::hint::set("SDL_ANDROID_TRAP_BACK_BUTTON", "1");
        sdl3::log::set_log_priorities(sdl3::log::Priority::Verbose);

        let werr = |e: &dyn std::fmt::Display| EngineError::Window(e.to_string());
        let s = sdl3::init().map_err(|e| werr(&e))?;
        let video = s.video().map_err(|e| werr(&e))?;
        let mut builder = video.window(title, size.0, size.1);
        #[cfg(target_os = "android")]
        builder.fullscreen().resizable().high_pixel_density();
        #[cfg(not(target_os = "android"))]
        builder.position_centered().resizable();
        let window: sdl3::video::Window = builder.build().map_err(|e| werr(&e))?;
        let pump = s.event_pump().map_err(|e| werr(&e))?;
        let mouse = s.mouse();

        // Text input stays off until a text field asks for it (`set_text_input`). While it is on,
        // the OS input method takes the keys: it shows the accent picker on a/s/d/e... and stops
        // key repeat, so holding a letter in a game does not repeat it.

        // Gamepads are optional: never fail window creation over them.
        let gamepad_subsystem = match s.gamepad() {
            Ok(g) => Some(g),
            Err(e) => {
                log::warn!("gamepad subsystem unavailable: {e}");
                None
            }
        };
        let mut open_pads = Vec::new();
        if let Some(g) = &gamepad_subsystem {
            match g.gamepads() {
                Ok(ids) => {
                    for id in ids {
                        match g.open(id) {
                            Ok(pad) => open_pads.push((id, pad)),
                            Err(e) => log::warn!("failed to open gamepad {id}: {e}"),
                        }
                    }
                }
                Err(e) => log::warn!("failed to list gamepads: {e}"),
            }
        }

        Ok(Self {
            cursors: std::collections::HashMap::new(),
            open_pads,
            gamepad_subsystem,
            by_sdl: std::collections::HashMap::from([(window.id(), 0)]),
            windows: std::collections::BTreeMap::from([(0, SdlWin::new(window))]),
            event_pump: pump,
            video,
            mouse,
            _sdl: s,
        })
    }
}

impl InnerWindow for SdlWindowManager {
    fn create_window(&mut self, id: WindowId, desc: &WindowDesc) -> Result<(), EngineError> {
        #[cfg(target_os = "android")]
        {
            let _ = (id, desc);
            Err(EngineError::Window("secondary windows are not supported on Android".into()))
        }
        #[cfg(not(target_os = "android"))]
        {
            let werr = |e: &dyn std::fmt::Display| EngineError::Window(e.to_string());
            let mut b = self.video.window(&desc.title, desc.size.0.max(1), desc.size.1.max(1));
            if desc.resizable {
                b.resizable();
            }
            let window = b.build().map_err(|e| werr(&e))?;
            self.by_sdl.insert(window.id(), id.0);
            self.windows.insert(id.0, SdlWin::new(window));
            Ok(())
        }
    }

    fn close_window(&mut self, id: WindowId) {
        if id.is_main() {
            return;
        }
        if let Some(w) = self.windows.remove(&id.0) {
            self.by_sdl.remove(&w.window.id());
        }
    }

    fn sdl_window_ptr(&self, window: WindowId) -> *mut sdl3::sys::video::SDL_Window {
        self.windows.get(&window.0).map_or(std::ptr::null_mut(), |w| w.window.raw())
    }

    fn keepalive(&self, window: WindowId) -> Option<super::WindowKeepAlive> {
        // A clone shares the `SDL_Window`, which is destroyed with the last one.
        Some(Box::new(self.windows.get(&window.0)?.window.clone()))
    }

    fn raw_handles(&self, window: WindowId) -> Option<(raw_window_handle::RawWindowHandle, raw_window_handle::RawDisplayHandle)> {
        // sdl3's `window_handle()` is UB on Android when the native window pointer is null.
        #[cfg(target_os = "android")]
        {
            let _ = window;
            None
        }
        #[cfg(not(target_os = "android"))]
        {
            let w = &self.windows.get(&window.0)?.window;
            Some((w.window_handle().ok()?.as_raw(), w.display_handle().ok()?.as_raw()))
        }
    }

    fn set_title(&mut self, window: WindowId, title: String) {
        if let Err(e) = self.win_mut(window).window.set_title(&title) {
            log::warn!("failed to set window title: {e}");
        }
    }
    /// Drawable size in physical pixels (matches the wgpu surface on HiDPI).
    fn size(&self, window: WindowId) -> (u32, u32) {
        self.win(window).window.size_in_pixels()
    }

    /// Window display scale (SDL_GetWindowDisplayScale).
    fn scale_factor(&self, window: WindowId) -> f64 {
        self.win(window).scale()
    }

    fn logical_size(&self, window: WindowId) -> (u32, u32) {
        self.win(window).window.size()
    }

    fn set_text_input(&mut self, window: WindowId, enabled: bool) {
        let ti = self.video.text_input();
        let w = &self.win(window).window;
        if enabled {
            ti.start(w);
        } else {
            ti.stop(w);
        }
    }

    fn set_text_input_area(&mut self, window: WindowId, x: i32, y: i32, w: i32, h: i32, cursor: i32) {
        let rect = sdl3::rect::Rect::new(x, y, w.max(0) as u32, h.max(0) as u32);
        self.video.text_input().set_rect(&self.win(window).window, rect, cursor);
    }

    fn set_cursor_visible(&mut self, _window: WindowId, visible: bool) {
        self.mouse.show_cursor(visible);
    }

    fn set_cursor_icon(&mut self, _window: WindowId, icon: CursorIcon) {
        use sdl3::mouse::{Cursor, SystemCursor as S};
        if let std::collections::hash_map::Entry::Vacant(e) = self.cursors.entry(icon) {
            let sys = match icon {
                CursorIcon::Default => S::Arrow,
                CursorIcon::Pointer | CursorIcon::Grab => S::Hand,
                CursorIcon::Text => S::IBeam,
                CursorIcon::Crosshair => S::Crosshair,
                CursorIcon::Grabbing | CursorIcon::Move => S::SizeAll,
                CursorIcon::NotAllowed => S::No,
                CursorIcon::Wait => S::Wait,
                CursorIcon::ResizeEw => S::SizeWE,
                CursorIcon::ResizeNs => S::SizeNS,
                CursorIcon::ResizeNesw => S::SizeNESW,
                CursorIcon::ResizeNwse => S::SizeNWSE,
            };
            match Cursor::from_system(sys) {
                Ok(c) => {
                    e.insert(c);
                }
                Err(_) => return,
            }
        }
        if let Some(c) = self.cursors.get(&icon) {
            c.set();
        }
    }

    fn set_cursor_grab(&mut self, window: WindowId, grab: bool) {
        let target = if self.windows.contains_key(&window.0) { window.0 } else { 0 };
        for (&id, sw) in &self.windows {
            if (id != target || !grab) && self.mouse.relative_mouse_mode(&sw.window) {
                set_relative_mouse_mode_checked(&sw.window, false);
            }
        }
        if grab
            && let Some(sw) = self.windows.get(&target)
            && !self.mouse.relative_mouse_mode(&sw.window)
        {
            set_relative_mouse_mode_checked(&sw.window, true);
        }
    }

    fn set_fullscreen(&mut self, window: WindowId, on: bool) {
        if let Err(e) = self.win_mut(window).window.set_fullscreen(on) {
            crate::engine::log::global_warn(&format!("set_fullscreen({on}) failed: {e}"));
        }
    }

    fn poll_events(&mut self, out: &mut Vec<InputEvent>) {
        use sdl3::event::{DisplayEvent, WindowEvent};

        // Windows that have not reported their size and scale yet (the main one on the first
        // poll, a new window on the poll after its creation).
        let ts = now_ns();
        for (id, w) in &mut self.windows {
            if w.sent_initial_state {
                continue;
            }
            w.sent_initial_state = true;
            let (width, height) = w.window.size_in_pixels();
            out.push(InputEvent::with_time(InputEventKind::Window(EngineWindowEvent::Resized { width, height }), ts, WindowId(*id)));
            w.last_scale = w.scale();
            out.push(InputEvent::with_time(
                InputEventKind::Window(EngineWindowEvent::ScaleFactorChanged { scale: w.last_scale }),
                ts,
                WindowId(*id),
            ));
            #[cfg(target_os = "android")]
            {
                let insets = w.safe_insets();
                w.last_safe_insets = insets;
                out.push(InputEvent::with_time(InputEventKind::Window(EngineWindowEvent::SafeAreaChanged { insets }), ts, WindowId(*id)));
            }
        }

        let mut close_sent = false;
        // Windows whose pixel size changed: fractional-scale changes on the same display are not
        // reported by sdl3 0.14.42 as DISPLAY_SCALE_CHANGED, so the scale is re-read once
        // at the end of the poll.
        let mut scale_dirty: Vec<WindowId> = Vec::new();
        #[cfg(target_os = "android")]
        let mut safe_area_dirty: Vec<WindowId> = Vec::new();
        // Drain the pump (also keeps the OS from deeming the window frozen).
        // Collected first: handling needs `&self` while the pump borrows `&mut self`.
        let events: Vec<SdlEvent> = self.event_pump.poll_iter().collect();
        for event in events {
            let mut push = |ts: u64, window: WindowId, kind: InputEventKind| {
                out.push(InputEvent::with_time(kind, ts, window));
            };
            match event {
                SdlEvent::Quit { timestamp } => {
                    if !close_sent {
                        close_sent = true;
                        push(timestamp, WindowId::MAIN, InputEventKind::Window(EngineWindowEvent::CloseRequested));
                    }
                }
                SdlEvent::Window { timestamp, window_id, win_event } => {
                    // Events of a window that is already closed (SDL queues Hidden/FocusLost on
                    // destroy) are dropped; mapping them to main would mark main hidden/unfocused.
                    // Main is registered in `by_sdl`, so its own events still map to MAIN.
                    let Some(&raw) = self.by_sdl.get(&window_id) else { continue };
                    let window = WindowId(raw);
                    match win_event {
                        WindowEvent::CloseRequested => {
                            // One close per window per poll (a main close ends the run anyway).
                            push(timestamp, window, InputEventKind::Window(EngineWindowEvent::CloseRequested));
                            close_sent |= window.is_main();
                        }
                        WindowEvent::FocusGained => {
                            push(timestamp, window, InputEventKind::Window(EngineWindowEvent::Focused(true)));
                        }
                        WindowEvent::FocusLost => {
                            push(timestamp, window, InputEventKind::Window(EngineWindowEvent::Focused(false)));
                            if let Some(sw) = self.windows.get_mut(&raw) {
                                // SDL suspends relative mode without focus and resumes it with focus.
                                let rel = self.mouse.relative_mouse_mode(&sw.window);
                                if let Some(locked) = pointer_lock_sync(&mut sw.pointer_locked, rel, false) {
                                    push(timestamp, window, InputEventKind::Window(EngineWindowEvent::PointerLockChanged(locked)));
                                }
                            }
                        }
                        WindowEvent::Minimized
                        | WindowEvent::Restored
                        | WindowEvent::Maximized
                        | WindowEvent::Occluded
                        | WindowEvent::Exposed
                        | WindowEvent::Hidden
                        | WindowEvent::Shown => {
                            let ev = match win_event {
                                WindowEvent::Minimized => HiddenEvent::Minimized,
                                WindowEvent::Restored => HiddenEvent::Restored,
                                WindowEvent::Maximized => HiddenEvent::Maximized,
                                WindowEvent::Occluded => HiddenEvent::Occluded,
                                WindowEvent::Exposed => HiddenEvent::Exposed,
                                WindowEvent::Hidden => HiddenEvent::Hidden,
                                _ => HiddenEvent::Shown,
                            };
                            let changed = self.windows.get_mut(&raw).and_then(|w| hidden_transition(&mut w.hidden, ev));
                            if let Some(hidden) = changed {
                                push(timestamp, window, InputEventKind::Window(EngineWindowEvent::Hidden(hidden)));
                                #[cfg(target_os = "android")]
                                if !hidden {
                                    safe_area_dirty.push(window);
                                }
                            }
                        }
                        WindowEvent::EnterFullscreen => {
                            push(timestamp, window, InputEventKind::Window(EngineWindowEvent::FullscreenChanged(true)));
                        }
                        WindowEvent::LeaveFullscreen => {
                            push(timestamp, window, InputEventKind::Window(EngineWindowEvent::FullscreenChanged(false)));
                        }
                        // Pixel size (not logical size) so the surface matches the drawable on HiDPI.
                        WindowEvent::PixelSizeChanged(w, h) => {
                            push(
                                timestamp,
                                window,
                                InputEventKind::Window(EngineWindowEvent::Resized { width: w.max(0) as u32, height: h.max(0) as u32 }),
                            );
                            scale_dirty.push(window);
                            #[cfg(target_os = "android")]
                            safe_area_dirty.push(window);
                        }
                        WindowEvent::DisplayChanged(_) => {
                            if let Some(sw) = self.windows.get_mut(&window.0) {
                                let scale = sw.scale();
                                if scale != sw.last_scale {
                                    sw.last_scale = scale;
                                    push(timestamp, window, InputEventKind::Window(EngineWindowEvent::ScaleFactorChanged { scale }));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                SdlEvent::Display { timestamp, display_event: DisplayEvent::ContentScaleChanged, .. } => {
                    for (id, sw) in &mut self.windows {
                        let scale = sw.scale();
                        if scale != sw.last_scale {
                            sw.last_scale = scale;
                            push(timestamp, WindowId(*id), InputEventKind::Window(EngineWindowEvent::ScaleFactorChanged { scale }));
                        }
                    }
                }
                SdlEvent::KeyDown { timestamp, window_id, keycode, scancode, keymod, repeat, .. } => {
                    let kind = InputEventKind::Key {
                        physical: physical_key(scancode),
                        logical: logical_key(keycode, scancode, keymod),
                        state: ElementState::Pressed,
                        repeat,
                        mods: modifiers(keymod),
                    };
                    push(timestamp, self.win_id(window_id), kind);
                }
                SdlEvent::KeyUp { timestamp, window_id, keycode, scancode, keymod, .. } => {
                    let kind = InputEventKind::Key {
                        physical: physical_key(scancode),
                        logical: logical_key(keycode, scancode, keymod),
                        state: ElementState::Released,
                        repeat: false,
                        mods: modifiers(keymod),
                    };
                    push(timestamp, self.win_id(window_id), kind);
                }
                SdlEvent::TextInput { timestamp, window_id, text } => {
                    if !text.is_empty() {
                        push(timestamp, self.win_id(window_id), InputEventKind::Text(text));
                    }
                }
                SdlEvent::TextEditing { timestamp, window_id, text, start, length } => {
                    push(timestamp, self.win_id(window_id), InputEventKind::TextEditing { text, cursor: start, len: length });
                }
                SdlEvent::MouseMotion { timestamp, window_id, which, x, y, xrel, yrel, .. } => {
                    if which == sdl3::sys::touch::SDL_TOUCH_MOUSEID {
                        continue;
                    }
                    let (sx, sy) = pixel_ratio_of(&self.win(self.win_id(window_id)).window);
                    push(
                        timestamp,
                        self.win_id(window_id),
                        InputEventKind::MouseMotion { pos: (x * sx, y * sy), delta: (xrel * sx, yrel * sy) },
                    );
                }
                SdlEvent::MouseButtonDown { timestamp, window_id, which, mouse_btn, x, y, .. } => {
                    if which == sdl3::sys::touch::SDL_TOUCH_MOUSEID {
                        continue;
                    }
                    let (sx, sy) = pixel_ratio_of(&self.win(self.win_id(window_id)).window);
                    push(
                        timestamp,
                        self.win_id(window_id),
                        InputEventKind::MouseButton {
                            button: mouse_button(mouse_btn),
                            state: ElementState::Pressed,
                            pos: (x * sx, y * sy),
                        },
                    );
                }
                SdlEvent::MouseButtonUp { timestamp, window_id, which, mouse_btn, x, y, .. } => {
                    if which == sdl3::sys::touch::SDL_TOUCH_MOUSEID {
                        continue;
                    }
                    let (sx, sy) = pixel_ratio_of(&self.win(self.win_id(window_id)).window);
                    push(
                        timestamp,
                        self.win_id(window_id),
                        InputEventKind::MouseButton {
                            button: mouse_button(mouse_btn),
                            state: ElementState::Released,
                            pos: (x * sx, y * sy),
                        },
                    );
                }
                SdlEvent::MouseWheel { timestamp, window_id, which, x, y, direction, .. } => {
                    if which == sdl3::sys::touch::SDL_TOUCH_MOUSEID {
                        continue;
                    }
                    let sign = if matches!(direction, sdl3::mouse::MouseWheelDirection::Flipped) { -1.0 } else { 1.0 };
                    push(
                        timestamp,
                        self.win_id(window_id),
                        InputEventKind::MouseWheel { delta: (x * sign, y * sign), unit: WheelUnit::Line },
                    );
                }
                // Touch: SDL (sdl3 0.14.42) exposes no finger-cancel variant;
                // SDL_EVENT_FINGER_CANCELED arrives as `Event::Unknown` without finger id,
                // so `TouchPhase::Cancelled` is never produced natively.
                SdlEvent::FingerDown { timestamp, finger_id, x, y, .. } => {
                    let (pw, ph) = self.main_window().size_in_pixels();
                    push(
                        timestamp,
                        WindowId::MAIN,
                        InputEventKind::Touch { id: finger_id, phase: TouchPhase::Started, pos: (x * pw as f32, y * ph as f32) },
                    );
                }
                SdlEvent::FingerMotion { timestamp, finger_id, x, y, .. } => {
                    let (pw, ph) = self.main_window().size_in_pixels();
                    push(
                        timestamp,
                        WindowId::MAIN,
                        InputEventKind::Touch { id: finger_id, phase: TouchPhase::Moved, pos: (x * pw as f32, y * ph as f32) },
                    );
                }
                SdlEvent::FingerUp { timestamp, finger_id, x, y, .. } => {
                    let (pw, ph) = self.main_window().size_in_pixels();
                    push(
                        timestamp,
                        WindowId::MAIN,
                        InputEventKind::Touch { id: finger_id, phase: TouchPhase::Ended, pos: (x * pw as f32, y * ph as f32) },
                    );
                }
                SdlEvent::GamepadAdded { which, .. } => {
                    // SDL3: `which` is the joystick instance id.
                    if let Some(g) = &self.gamepad_subsystem {
                        let known = self.open_pads.iter().any(|(id, _)| *id == which);
                        if !known {
                            match g.open(which) {
                                Ok(pad) => self.open_pads.push((which, pad)),
                                Err(e) => log::warn!("failed to open gamepad {which}: {e}"),
                            }
                        }
                    }
                }
                SdlEvent::GamepadRemoved { which, .. } => {
                    self.open_pads.retain(|(id, _)| *id != which);
                }
                #[cfg(target_os = "android")]
                SdlEvent::Unknown { type_, .. } if type_ == sdl3::sys::events::SDL_EVENT_WINDOW_SAFE_AREA_CHANGED.0 => {
                    safe_area_dirty.push(WindowId::MAIN);
                }
                _ => {}
            }
        }

        for window in scale_dirty {
            if let Some(sw) = self.windows.get_mut(&window.0) {
                let scale = sw.scale();
                if scale != sw.last_scale {
                    sw.last_scale = scale;
                    out.push(InputEvent::with_time(
                        InputEventKind::Window(EngineWindowEvent::ScaleFactorChanged { scale }),
                        now_ns(),
                        window,
                    ));
                }
            }
        }
        #[cfg(target_os = "android")]
        for window in safe_area_dirty {
            if let Some(sw) = self.windows.get_mut(&window.0) {
                let insets = sw.safe_insets();
                if insets != sw.last_safe_insets {
                    sw.last_safe_insets = insets;
                    out.push(InputEvent::with_time(
                        InputEventKind::Window(EngineWindowEvent::SafeAreaChanged { insets }),
                        now_ns(),
                        window,
                    ));
                }
            }
        }
        for (id, sw) in &mut self.windows {
            let rel = self.mouse.relative_mouse_mode(&sw.window);
            let focus = sw.window.has_input_focus();
            if let Some(locked) = pointer_lock_sync(&mut sw.pointer_locked, rel, focus) {
                out.push(InputEvent::with_time(
                    InputEventKind::Window(EngineWindowEvent::PointerLockChanged(locked)),
                    now_ns(),
                    WindowId(*id),
                ));
            }
        }
    }

    fn poll_gamepads(&mut self, state: &mut GamepadState) {
        use sdl3::gamepad::{Axis, Button};
        const BUTTONS: [(GamepadButton, Button); 15] = [
            (GamepadButton::South, Button::South),
            (GamepadButton::East, Button::East),
            (GamepadButton::West, Button::West),
            (GamepadButton::North, Button::North),
            (GamepadButton::Back, Button::Back),
            (GamepadButton::Guide, Button::Guide),
            (GamepadButton::Start, Button::Start),
            (GamepadButton::LeftStick, Button::LeftStick),
            (GamepadButton::RightStick, Button::RightStick),
            (GamepadButton::LeftShoulder, Button::LeftShoulder),
            (GamepadButton::RightShoulder, Button::RightShoulder),
            (GamepadButton::DPadUp, Button::DPadUp),
            (GamepadButton::DPadDown, Button::DPadDown),
            (GamepadButton::DPadLeft, Button::DPadLeft),
            (GamepadButton::DPadRight, Button::DPadRight),
        ];
        let mut ids = Vec::with_capacity(self.open_pads.len());
        for (joystick_id, pad) in &self.open_pads {
            let id = GamepadId(joystick_id.raw());
            ids.push(id);
            if state.get(id).is_none() {
                state.connect(id, pad.name().unwrap_or_else(|| "gamepad".to_string()));
            }
            for (b, sb) in BUTTONS {
                state.set_button(id, b, pad.button(sb));
            }
            let stick = |a: Axis| axis_from_i16(pad.axis(a));
            state.set_axis(id, GamepadAxis::LeftX, stick(Axis::LeftX));
            state.set_axis(id, GamepadAxis::LeftY, stick(Axis::LeftY));
            state.set_axis(id, GamepadAxis::RightX, stick(Axis::RightX));
            state.set_axis(id, GamepadAxis::RightY, stick(Axis::RightY));
            let lt = trigger_from_i16(pad.axis(Axis::TriggerLeft));
            let rt = trigger_from_i16(pad.axis(Axis::TriggerRight));
            state.set_axis(id, GamepadAxis::LeftTrigger, lt);
            state.set_axis(id, GamepadAxis::RightTrigger, rt);
            state.set_button(id, GamepadButton::LeftTrigger, lt > 0.5);
            state.set_button(id, GamepadButton::RightTrigger, rt > 0.5);
        }
        state.retain(&ids);
    }
}

impl SdlWindowManager {
    /// The engine id of the SDL window `id` (events for windows already closed count as main).
    fn win_id(&self, id: u32) -> WindowId {
        WindowId(self.by_sdl.get(&id).copied().unwrap_or(0))
    }

    fn main_window(&self) -> &sdl3::video::Window {
        &self.windows[&0].window
    }
}

/// Physical pixels per logical window unit, per axis (1.0 when a size is 0).
fn pixel_ratio_of(w: &sdl3::video::Window) -> (f32, f32) {
    let (lw, lh) = w.size();
    let (pw, ph) = w.size_in_pixels();
    let r = |p: u32, l: u32| if l == 0 { 1.0 } else { p as f32 / l as f32 };
    (r(pw, lw), r(ph, lh))
}

/// Convert an `SDL_GetWindowSafeArea` rect in window coordinates into `[left, top, right, bottom]`
/// physical-pixel insets.
#[cfg(any(target_os = "android", test))]
fn safe_insets_from_rect(window_w: u32, window_h: u32, x: i32, y: i32, w: i32, h: i32, sx: f32, sy: f32) -> [f32; 4] {
    if window_w == 0 || window_h == 0 || w <= 0 || h <= 0 {
        return [0.0; 4];
    }
    let left = x.max(0) as f32 * sx;
    let top = y.max(0) as f32 * sy;
    let right = (i64::from(window_w) - i64::from(x) - i64::from(w)).max(0) as f32 * sx;
    let bottom = (i64::from(window_h) - i64::from(y) - i64::from(h)).max(0) as f32 * sy;
    [left, top, right, bottom]
}

impl HasDisplayHandle for SdlWindowManager {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        self.main_window().display_handle()
    }
}

impl HasWindowHandle for SdlWindowManager {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        // sdl3's Android `window_handle()` calls `NonNull::new_unchecked`, which is UB when null.
        #[cfg(target_os = "android")]
        return Err(raw_window_handle::HandleError::Unavailable);
        #[cfg(not(target_os = "android"))]
        self.main_window().window_handle()
    }
}

#[cfg(test)]
mod tests {
    use super::{HiddenEvent::*, HiddenFlags, hidden_transition};

    fn run(evs: &[super::HiddenEvent]) -> (HiddenFlags, Vec<bool>) {
        let mut f = HiddenFlags::default();
        let out = evs.iter().filter_map(|&e| hidden_transition(&mut f, e)).collect();
        (f, out)
    }

    #[test]
    fn occluded_hides_and_exposed_shows() {
        let mut f = HiddenFlags::default();
        assert_eq!(hidden_transition(&mut f, Occluded), Some(true));
        assert_eq!(hidden_transition(&mut f, Occluded), None);
        assert_eq!(hidden_transition(&mut f, Exposed), Some(false));
        assert_eq!(hidden_transition(&mut f, Exposed), None);
    }

    #[test]
    fn exposed_alone_does_nothing() {
        let (f, out) = run(&[Exposed, Exposed]);
        assert!(out.is_empty() && !f.is_hidden());
    }

    #[test]
    fn wayland_resize_while_suspended_ends_hidden() {
        let (f, out) = run(&[Occluded, Exposed, Occluded]);
        assert!(f.is_hidden());
        assert_eq!(out, [true, false, true]);
    }

    #[test]
    fn minimized_plus_occluded_stays_hidden_until_restored() {
        let mut f = HiddenFlags::default();
        assert_eq!(hidden_transition(&mut f, Minimized), Some(true));
        assert_eq!(hidden_transition(&mut f, Occluded), None);
        assert_eq!(hidden_transition(&mut f, Exposed), None);
        assert!(f.is_hidden());
        assert_eq!(hidden_transition(&mut f, Restored), Some(false));
    }

    #[test]
    fn maximized_clears_minimized() {
        let (f, out) = run(&[Minimized, Maximized]);
        assert!(!f.is_hidden());
        assert_eq!(out, [true, false]);
    }

    #[test]
    fn sdl_hidden_and_shown() {
        let (f, out) = run(&[Hidden, Hidden, Shown]);
        assert!(!f.is_hidden());
        assert_eq!(out, [true, false]);
    }

    #[test]
    fn shown_clears_every_reason() {
        let (f, out) = run(&[Minimized, Occluded, Hidden, Shown]);
        assert_eq!(f, HiddenFlags::default());
        assert_eq!(out, [true, false]);
    }

    #[test]
    fn restored_while_hidden_by_sdl_stays_hidden() {
        let (f, out) = run(&[Hidden, Minimized, Restored]);
        assert!(f.is_hidden());
        assert_eq!(out, [true]);
    }

    #[test]
    fn safe_insets_converts_rect_to_physical_pixels() {
        assert_eq!(super::safe_insets_from_rect(1080, 2400, 12, 80, 1056, 2270, 1.0, 1.0), [12.0, 80.0, 12.0, 50.0]);
        assert_eq!(super::safe_insets_from_rect(540, 1200, 10, 20, 520, 1150, 2.0, 2.0), [20.0, 40.0, 20.0, 60.0]);
        assert_eq!(super::safe_insets_from_rect(1080, 2400, 0, 0, 1080, 2400, 1.0, 1.0), [0.0; 4]);
        assert_eq!(super::safe_insets_from_rect(0, 2400, 10, 10, 100, 100, 1.0, 1.0), [0.0; 4]);
        assert_eq!(super::safe_insets_from_rect(1080, 2400, 0, 0, 0, 0, 1.0, 1.0), [0.0; 4]);
    }

    #[test]
    fn pointer_lock_follows_relative_mode_and_focus() {
        let mut locked = false;
        // Requesting while unfocused does not report locked.
        assert_eq!(super::pointer_lock_sync(&mut locked, true, false), None);
        // Once focused with relative mode active, reports true once and never echoes.
        assert_eq!(super::pointer_lock_sync(&mut locked, true, true), Some(true));
        assert_eq!(super::pointer_lock_sync(&mut locked, true, true), None);
        // Focus loss and regain while the game still wants the grab.
        assert_eq!(super::pointer_lock_sync(&mut locked, true, false), Some(false));
        assert_eq!(super::pointer_lock_sync(&mut locked, true, false), None);
        assert_eq!(super::pointer_lock_sync(&mut locked, true, true), Some(true));
        // The game releases it while unfocused: it does not come back.
        assert_eq!(super::pointer_lock_sync(&mut locked, true, false), Some(false));
        assert_eq!(super::pointer_lock_sync(&mut locked, false, true), None);
    }
}
