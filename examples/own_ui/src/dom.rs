//! Way 4: a plain DOM UI next to `<canvas>` on wasm32 (no `efeengine-ui`).
//!
//! Marking the root element with `data-efui-layer` tells core's web keyboard listener
//! (`is_editable_target`) to ignore keys while a control inside it has focus. Pointer events pass
//! through the wrapper (`pointer-events: none`) to `<canvas>` except on interactive controls
//! (`pointer-events: auto`).

use std::sync::atomic::Ordering;

use efeengine_core::engine::config::startup_config;
use efeengine_core::input::{Filter, InputEvent, InputFilter};
use efeengine_core::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{Element, Event, EventTarget, HtmlElement};

use crate::{BUTTON_RECT, Counters, Mode};

/// Keeps the DOM nodes and click listener alive until the engine drops.
struct DomGuard {
    root: HtmlElement,
    button: HtmlElement,
    on_click: Closure<dyn FnMut(Event)>,
}

impl InputFilter for DomGuard {
    fn filter(&mut self, _ev: &InputEvent) -> Filter {
        Filter::Pass
    }
}

impl Drop for DomGuard {
    fn drop(&mut self) {
        let target: &EventTarget = self.button.as_ref();
        let _ = target.remove_event_listener_with_callback("click", self.on_click.as_ref().unchecked_ref());
        self.root.remove();
    }
}

/// Reads `?mode=<name>` from the page URL, if present.
pub fn mode_from_url() -> Option<Mode> {
    let search = web_sys::window()?.location().search().ok()?;
    for pair in search.trim_start_matches('?').split('&') {
        if let Some(value) = pair.strip_prefix("mode=") {
            return Mode::parse(value);
        }
    }
    None
}

fn mirror_counts(root: &Element, button: &Element, counters: &Counters) {
    let ui = counters.ui_clicks();
    let game = counters.game_clicks();
    let space = counters.game_space();
    let _ = root.set_attribute("data-ui-clicks", &ui.to_string());
    let _ = root.set_attribute("data-game-clicks", &game.to_string());
    let _ = root.set_attribute("data-game-space", &space.to_string());
    button.set_text_content(Some(&format!("DOM UI: {ui}")));
}

pub fn install(engine: &mut Engine, counters: &Counters) -> Result<(), String> {
    let document = web_sys::window().and_then(|w| w.document()).ok_or("no document")?;
    let canvas_id = startup_config().canvas_id.as_deref().unwrap_or("canvas");
    let parent = document
        .get_element_by_id(canvas_id)
        .and_then(|c| c.parent_element())
        .or_else(|| document.body().map(Into::into))
        .ok_or("no parent element for #own-ui")?;

    if let Some(existing) = document.get_element_by_id("own-ui") {
        existing.remove();
    }

    let root: HtmlElement = document.create_element("div").map_err(|_| "create div")?.dyn_into().map_err(|_| "HtmlElement")?;
    root.set_id("own-ui");
    // Core's web keyboard/composition listeners skip anything inside `[data-efui-layer]`.
    let _ = root.set_attribute("data-efui-layer", "");
    let rs = root.style();
    let _ = rs.set_property("position", "absolute");
    let _ = rs.set_property("inset", "0");
    let _ = rs.set_property("pointer-events", "none");
    let _ = rs.set_property("z-index", "1");

    let button: HtmlElement = document.create_element("button").map_err(|_| "create button")?.dyn_into().map_err(|_| "HtmlElement")?;
    button.set_id("own-ui-button");
    let _ = button.set_attribute("type", "button");
    let bs = button.style();
    let _ = bs.set_property("position", "absolute");
    let _ = bs.set_property("left", &format!("{}px", BUTTON_RECT.0));
    let _ = bs.set_property("top", &format!("{}px", BUTTON_RECT.1));
    let _ = bs.set_property("width", &format!("{}px", BUTTON_RECT.2));
    let _ = bs.set_property("height", &format!("{}px", BUTTON_RECT.3));
    let _ = bs.set_property("pointer-events", "auto");
    let _ = bs.set_property("background", "#2b7de9");
    let _ = bs.set_property("color", "#ffffff");
    let _ = bs.set_property("border", "0");
    let _ = bs.set_property("border-radius", "6px");
    let _ = bs.set_property("font", "600 15px system-ui, sans-serif");
    let _ = bs.set_property("cursor", "pointer");

    mirror_counts(&root, &button, counters);
    root.append_child(&button).map_err(|_| "append button")?;
    parent.append_child(&root).map_err(|_| "append #own-ui")?;

    let c_click = counters.clone();
    let on_click = Closure::wrap(Box::new(move |_ev: Event| {
        c_click.ui_clicks.fetch_add(1, Ordering::Relaxed);
    }) as Box<dyn FnMut(Event)>);
    let target: &EventTarget = button.as_ref();
    target.add_event_listener_with_callback("click", on_click.as_ref().unchecked_ref()).map_err(|_| "add click listener")?;

    // Hold the DOM elements and listener on the engine's main-thread filter list so they drop cleanly.
    engine.add_input_filter(DomGuard { root, button, on_click });

    // Mirror Rust counters into data attributes whenever they change (read by tests/web/run.mjs).
    let mut last = (u32::MAX, u32::MAX, u32::MAX);
    engine.add_system(Stage::PostUpdate, move |cx| {
        let Some(c) = cx.resources.get::<Counters>() else { return };
        let now = (c.ui_clicks(), c.game_clicks(), c.game_space());
        if now == last {
            return;
        }
        last = now;
        if let Some(doc) = web_sys::window().and_then(|w| w.document())
            && let (Some(r), Some(b)) = (doc.get_element_by_id("own-ui"), doc.get_element_by_id("own-ui-button"))
        {
            mirror_counts(&r, &b, &c);
        }
    });

    Ok(())
}
