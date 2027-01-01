//! Delegated DOM event listeners, scroll following and truncation checks for the web backend.

use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{Element, Event, EventTarget, HtmlElement, KeyboardEvent, MouseEvent, PointerEvent, WheelEvent};

use super::state::{ID_ATTR, Inner, Listener, Shared, input_of, signal, warn, widget_at};
use crate::id::WidgetId;
use crate::node::KindTag;
use crate::signal::{UiSignal, UiSignalKind, UiValue};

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

    pub(super) fn attach_listeners(&mut self) {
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
    pub(super) fn follow_scrolls(&mut self) {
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
    pub(super) fn report_truncation(&mut self) {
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
}
