//! Browser -> engine conversions (the web counterpart of `sdl_impls.rs`).
//! Key/text mapping lives in `web_popup_proto.rs` so it stays pure and testable natively.

use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Element, Event, HtmlElement, KeyboardEvent};

use super::web_popup_proto::{KeyData, key_event_kind, text_for_key_data};
use crate::input::{InputEvent, WindowId};

/// Convert a DOM keyboard event into the engine's key event.
pub(super) fn keyboard_event(e: &KeyboardEvent, down: bool) -> InputEvent {
    let data = key_data(e, down);
    let (_, kind) = key_event_kind(&data);
    InputEvent::with_time(kind, data.time_ns, WindowId::MAIN)
}

/// Build plain [`KeyData`] from a DOM `KeyboardEvent`.
pub(super) fn key_data(e: &KeyboardEvent, down: bool) -> KeyData {
    KeyData {
        down,
        code: e.code(),
        key: e.key(),
        location: e.location(),
        repeat: e.repeat(),
        shift: e.shift_key(),
        ctrl: e.ctrl_key(),
        alt: e.alt_key(),
        meta: e.meta_key(),
        caps_lock: e.get_modifier_state("CapsLock"),
        num_lock: e.get_modifier_state("NumLock"),
        alt_graph: e.get_modifier_state("AltGraph"),
        composing: e.is_composing(),
        time_ns: event_ns(e),
    }
}

/// The text a keydown produces, if any: the `key` string when it is a character (not a named
/// key), and no Ctrl/Meta shortcut is in play (AltGraph combinations still type).
pub(super) fn text_for_key(e: &KeyboardEvent) -> Option<String> {
    text_for_key_data(&key_data(e, true))
}

/// `Event.timeStamp` (ms, `performance.now()` origin) in nanoseconds.
pub(super) fn event_ns(e: &Event) -> u64 {
    (e.time_stamp().max(0.0) * 1_000_000.0) as u64
}

/// Current time in nanoseconds on the same clock as `Event.timeStamp` (`performance.now()`).
/// Not `platform::time`: its origin differs from the DOM event clock.
pub(super) fn now_ns() -> u64 {
    // platform-exception: has to be on the same clock as `Event.timeStamp`
    web_sys::window().and_then(|w| w.performance()).map_or(0, |p| (p.now().max(0.0) * 1_000_000.0) as u64)
}

/// Whether a key event should have its default action (scrolling, tabbing, history back)
/// suppressed: only for keys games use, and never while typing in a page text field.
pub(super) fn should_prevent_default(e: &KeyboardEvent) -> bool {
    let game_key = matches!(
        e.code().as_str(),
        "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight" | "Space" | "Tab" | "PageUp" | "PageDown" | "Home" | "End" | "Backspace"
    );
    // Leave browser/OS shortcuts (Alt+Left = back, Ctrl+Tab, Ctrl+PageDown, ...) alone.
    let shortcut = e.ctrl_key() || e.alt_key() || e.meta_key();
    game_key && !shortcut && !is_editable_target(e)
}

/// Key and text events that belong to the page, not the game: typing in a page input, and
/// anything that happens inside the UI layer element (`efeengine-ui`'s web backend marks it with
/// `data-efui-layer`), so a focused UI button keeps Space and Enter for itself and a UI text
/// input keeps its typing. Used by the keyboard and composition listeners on `window`.
pub(super) fn is_editable_target(e: &Event) -> bool {
    let Some(target) = e.target() else { return false };
    if let Some(el) = target.dyn_ref::<Element>() {
        if matches!(el.tag_name().to_ascii_lowercase().as_str(), "input" | "textarea" | "select") {
            return true;
        }
        if el.closest("[data-efui-layer]").ok().flatten().is_some() {
            return true;
        }
    }
    target.dyn_ref::<HtmlElement>().is_some_and(|el| el.is_content_editable())
}

/// The page is in an `<iframe>`: scrolling over it belongs to the host page until the game is used.
pub(super) fn embedded() -> bool {
    web_sys::window().is_some_and(|w| w.top().ok().flatten().is_some_and(|top| top != w))
}

/// Calls a DOM method that may return a promise and only logs a refusal (permissions policy,
/// sandbox, no user gesture). web-sys drops the promise, and an unhandled rejection would put the
/// page's crash screen over the game.
pub(super) fn call_tolerated(target: &JsValue, method: &'static str) {
    let result = js_sys::Reflect::get(target, &method.into()).and_then(|f| f.unchecked_into::<js_sys::Function>().call0(target));
    match result {
        Ok(value) if value.is_instance_of::<js_sys::Promise>() => wasm_bindgen_futures::spawn_local(async move {
            if let Err(e) = wasm_bindgen_futures::JsFuture::from(value.unchecked_into::<js_sys::Promise>()).await {
                log::warn!("{method} refused: {e:?}");
            }
        }),
        Ok(_) => {}
        Err(e) => log::warn!("{method} failed: {e:?}"),
    }
}
