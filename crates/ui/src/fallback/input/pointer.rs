//! Hit testing dispatch, pointer/touch/wheel events and button/checkbox/slider/scroll controls.

use std::collections::HashSet;

use efeengine_core::input::{
    ElementState, Filter, InputEvent, InputEventKind, MouseButton, TouchPhase, WHEEL_LINES_PER_PAGE, WHEEL_PIXELS_PER_LINE, WheelUnit,
    WindowEvent,
};
use efeengine_core::window::CursorIcon;

use super::super::FallbackBackend;
use super::super::model::LRect;
use super::super::paint::slider_track;
use super::super::paint::thumb_rect;
use super::state::{Drag, hit_node, interactive};
use crate::id::{Owner, WidgetId};
use crate::node::NodeKind;
use crate::signal::{UiSignal, UiSignalKind, UiValue};
use crate::style::Direction;

impl FallbackBackend {
    pub(super) fn push(&mut self, widget: WidgetId, kind: UiSignalKind) {
        self.signals.push(UiSignal { widget, key: None, owner: Owner::Game, kind });
    }

    pub(in crate::fallback) fn abs_rect(&self, id: WidgetId) -> Option<LRect> {
        let mut origin = (0.0, 0.0);
        let mut found = None;
        for n in self.model.chain(id) {
            let r = n.rect.offset(origin.0, origin.1);
            let off = match n.kind {
                NodeKind::Scroll { .. } => self.ui.scroll.get(&n.id).copied().unwrap_or((0.0, 0.0)),
                _ => (0.0, 0.0),
            };
            origin = (r.x - off.0, r.y - off.1);
            found = Some(r);
        }
        found
    }

    fn logical(&self, p: (f32, f32)) -> (f32, f32) {
        (p.0 / self.scale, p.1 / self.scale)
    }

    /// Recomputes what is under the pointer; sends hover signals; updates the cursor icon.
    pub(in crate::fallback) fn refresh_hover(&mut self) {
        let mut path = Vec::new();
        if let Some(p) = self.ui.pointer {
            for l in self.model.layers.iter().rev() {
                path.clear();
                if hit_node(&l.root, (0.0, 0.0), None, &self.ui.scroll, p, &mut path) {
                    break;
                }
                path.clear();
                if l.layer.modal {
                    break;
                }
            }
        }
        let over = !path.is_empty();
        let target = path.iter().rev().copied().find(|id| self.model.find(*id).is_some_and(interactive));
        let hovered = target.filter(|id| self.model.find(*id).is_some_and(|n| n.enabled));
        let now: HashSet<WidgetId> = path.iter().copied().filter(|id| self.model.find(*id).is_some_and(|n| n.hover_signals)).collect();
        let entered: Vec<_> = now.difference(&self.ui.hover_set).copied().collect();
        let left: Vec<_> = self.ui.hover_set.difference(&now).copied().collect();
        for id in left {
            self.push(id, UiSignalKind::Hover(false));
        }
        for id in entered {
            self.push(id, UiSignalKind::Hover(true));
        }
        if hovered != self.ui.hovered {
            self.dirty = true;
        }
        self.ui.hover_set = now;
        self.ui.hovered = hovered;
        self.ui.target = target;
        self.ui.over = over;
        self.ui.path = path;
        let icon = match hovered.and_then(|id| self.model.find(id)).map(|n| &n.kind) {
            Some(NodeKind::TextInput { .. }) => CursorIcon::Text,
            Some(NodeKind::Button { .. } | NodeKind::Checkbox { .. } | NodeKind::Slider { .. }) => CursorIcon::Pointer,
            _ => CursorIcon::Default,
        };
        self.icon = icon;
        if icon != self.icon_sent {
            self.icon_sent = icon;
            self.icon_request = Some(icon);
        }
    }

    pub(in crate::fallback) fn handle_input(&mut self, ev: &InputEvent) -> Filter {
        if self.model.is_empty() {
            return Filter::Pass;
        }
        self.ensure_layout();
        let modal = self.model.modal();
        let captured = match &ev.kind {
            InputEventKind::MouseMotion { pos, .. } => {
                self.pointer_moved(self.logical(*pos));
                self.ui.over || modal || self.ui.drag.is_some()
            }
            InputEventKind::MouseButton { button, state, pos } => {
                self.pointer_moved(self.logical(*pos));
                let active = self.ui.pressed.is_some() || self.ui.drag.is_some();
                let bit = match button {
                    MouseButton::Left => 1,
                    MouseButton::Right => 2,
                    MouseButton::Middle => 4,
                    _ => 0,
                };
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => self.press(),
                    (MouseButton::Left, ElementState::Released) => self.release(),
                    _ => {}
                }
                match state {
                    ElementState::Pressed => self.ui.buttons |= bit,
                    ElementState::Released => self.ui.buttons &= !bit,
                }
                self.gpu_pointer((0.0, 0.0));
                self.ui.over || modal || active
            }
            InputEventKind::Touch { phase, pos, .. } => {
                let p = self.logical(*pos);
                self.pointer_moved(p);
                let active = self.ui.pressed.is_some() || self.ui.drag.is_some();
                match phase {
                    TouchPhase::Started => self.press(),
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        self.release();
                        self.ui.pointer = None;
                        self.refresh_hover();
                    }
                    TouchPhase::Moved => {}
                }
                self.ui.over || modal || active
            }
            InputEventKind::MouseWheel { delta, unit } => {
                let k = match unit {
                    WheelUnit::Pixel => 1.0 / self.scale,
                    WheelUnit::Line => WHEEL_PIXELS_PER_LINE,
                    WheelUnit::Page => WHEEL_PIXELS_PER_LINE * WHEEL_LINES_PER_PAGE,
                };
                let d = (delta.0 * k, delta.1 * k);
                self.wheel(d);
                self.ui.over || modal
            }
            InputEventKind::Key { physical, logical, state, repeat, mods } => self.key(*physical, logical, *state, *repeat, *mods),
            InputEventKind::Text(t) => {
                let id = self.focused_input();
                if let Some(id) = id {
                    self.clear_preedit(id);
                    self.type_text(id, t);
                }
                id.is_some() || modal
            }
            InputEventKind::TextEditing { text, .. } => {
                let id = self.focused_input();
                if let Some(id) = id.filter(|id| !self.input_flags(*id).0)
                    && self.state_for(id).is_some()
                    && let Some(s) = self.inputs.get_mut(&id)
                {
                    s.preedit.clone_from(text);
                    self.dirty = true;
                }
                id.is_some() || modal
            }
            InputEventKind::Window(w) => {
                match w {
                    WindowEvent::Focused(false) => {
                        self.ui.pressed = None;
                        self.ui.drag = None;
                        self.ui.pointer = None;
                        self.refresh_hover();
                        self.dirty = true;
                    }
                    WindowEvent::Resized { .. } | WindowEvent::ScaleFactorChanged { .. } => {}
                    _ => {}
                }
                false
            }
        };
        self.update_ime_area();
        if captured { Filter::Captured } else { Filter::Pass }
    }

    pub(in crate::fallback) fn focused_input(&self) -> Option<WidgetId> {
        let id = self.ui.focus?;
        self.model.find(id).filter(|n| n.enabled && matches!(n.kind, NodeKind::TextInput { .. })).map(|n| n.id)
    }

    fn pointer_moved(&mut self, p: (f32, f32)) {
        self.ui.pointer = Some(p);
        self.refresh_hover();
        match self.ui.drag {
            Some(Drag::Slider(id)) => self.slide_to(id, p.0),
            Some(Drag::Thumb(id, grab)) => self.drag_thumb(id, p.1, grab),
            Some(Drag::Select(id)) => self.place_caret(id, p, true),
            None => {}
        }
        self.gpu_pointer((0.0, 0.0));
    }

    /// `Pointer` signals for a `GpuView` that asked for them.
    fn gpu_pointer(&mut self, wheel: (f32, f32)) {
        let (Some(id), Some(p)) = (self.ui.target, self.ui.pointer) else { return };
        let Some(n) = self.model.find(id) else { return };
        if !n.enabled || !matches!(n.kind, NodeKind::GpuView { pointer: true, .. }) {
            return;
        }
        let Some(r) = self.abs_rect(id) else { return };
        let (buttons, pos) = (self.ui.buttons, (p.0 - r.x, p.1 - r.y));
        self.push(id, UiSignalKind::Pointer { pos, buttons, wheel });
    }

    fn press(&mut self) {
        let Some(p) = self.ui.pointer else { return };
        // Scrollbar thumbs first.
        let path = self.ui.path.clone();
        for sid in path.iter().rev() {
            let Some(n) = self.model.find(*sid).filter(|n| matches!(n.kind, NodeKind::Scroll { .. })) else { continue };
            let content_h = n.content.1;
            let Some(r) = self.abs_rect(*sid) else { continue };
            let off = self.ui.scroll.get(sid).copied().unwrap_or((0.0, 0.0));
            if let Some(t) = thumb_rect(r, content_h, off.1) {
                let hot = LRect { x: t.x - 6.0, w: t.w + 12.0, ..t };
                if hot.contains(p) {
                    self.ui.drag = Some(Drag::Thumb(*sid, p.1 - t.y));
                    self.ui.pressed = Some(*sid);
                    self.dirty = true;
                    return;
                }
            }
        }
        let target = self.ui.target;
        let kind_enabled = target.and_then(|id| self.model.find(id)).map(|n| {
            (
                n.enabled,
                matches!(n.kind, NodeKind::Button { .. }),
                matches!(n.kind, NodeKind::Checkbox { .. }),
                matches!(n.kind, NodeKind::Slider { .. }),
                matches!(n.kind, NodeKind::TextInput { .. }),
            )
        });
        match (target, kind_enabled) {
            (Some(id), Some((true, button, checkbox, slider, input))) if button || checkbox || slider || input => {
                if slider || input {
                    self.set_focus(Some(id), false);
                } else if self.ui.focus != Some(id) {
                    self.set_focus(None, false);
                }
                self.ui.pressed = Some(id);
                if slider {
                    self.ui.drag = Some(Drag::Slider(id));
                    self.slide_to(id, p.0);
                } else if input {
                    self.ui.drag = Some(Drag::Select(id));
                    self.place_caret(id, p, self.ui.mods.shift());
                }
                self.dirty = true;
            }
            (Some(_), Some((true, ..))) => self.gpu_pointer((0.0, 0.0)),
            _ => {
                if self.ui.focus.is_some() && self.ui.focus != target {
                    self.set_focus(None, false);
                }
            }
        }
    }

    fn release(&mut self) {
        let pressed = self.ui.pressed.take();
        let drag = self.ui.drag.take();
        if let Some(Drag::Select(id)) = drag
            && let Some(s) = self.inputs.get_mut(&id)
        {
            s.selecting = false;
        }
        if let Some(id) = pressed {
            self.dirty = true;
            if self.ui.target == Some(id) && self.model.find(id).is_some_and(|n| n.enabled) {
                match self.model.find(id).map(|n| &n.kind) {
                    Some(NodeKind::Button { .. }) => self.push(id, UiSignalKind::Click),
                    Some(NodeKind::Checkbox { .. }) => self.toggle(id),
                    _ => {}
                }
            }
        }
    }

    /// The user moved a scroll node: stop or resume sticking to its end, and report it.
    fn user_scrolled(&mut self, id: WidgetId) {
        let Some(n) = self.model.find(id) else { return };
        let max = (n.content.1 - n.rect.h).max(0.0);
        let at_end = max - self.ui.scroll.get(&id).map_or(0.0, |o| o.1) <= 1.0;
        if !at_end {
            self.ui.pinned.remove(&id);
        } else if self.ui.following.contains(&id) {
            self.ui.pinned.insert(id);
        }
        self.push(id, UiSignalKind::Scrolled { at_end });
    }

    pub(super) fn toggle(&mut self, id: WidgetId) {
        let Some(n) = self.model.find_mut(id).filter(|n| n.enabled) else { return };
        if let NodeKind::Checkbox { checked, .. } = &mut n.kind {
            *checked = !*checked;
            let v = *checked;
            self.dirty = true;
            self.push(id, UiSignalKind::Changed(UiValue::Bool(v)));
        }
    }

    fn slide_to(&mut self, id: WidgetId, x: f32) {
        let Some(r) = self.abs_rect(id) else { return };
        let (x0, x1, _) = slider_track(r);
        let t = if x1 > x0 { ((x - x0) / (x1 - x0)).clamp(0.0, 1.0) } else { 0.0 };
        self.set_slider(id, |min, max, _| min + t * (max - min));
    }

    /// Sets the slider value from `f(min, max, value)`, snapped to the step and clamped.
    pub(super) fn set_slider(&mut self, id: WidgetId, f: impl FnOnce(f32, f32, f32) -> f32) {
        let Some(n) = self.model.find_mut(id).filter(|n| n.enabled) else { return };
        if let NodeKind::Slider { min, max, step, value } = &mut n.kind {
            let mut v = f(*min, *max, *value);
            if *step > 0.0 {
                v = *min + ((v - *min) / *step).round() * *step;
            }
            let v = v.clamp(*min, *max);
            if v != *value {
                *value = v;
                self.dirty = true;
                self.push(id, UiSignalKind::Changed(UiValue::F32(v)));
            }
        }
    }

    fn drag_thumb(&mut self, id: WidgetId, y: f32, grab: f32) {
        let Some(n) = self.model.find(id) else { return };
        let (content_h, h) = (n.content.1, n.rect.h);
        let Some(r) = self.abs_rect(id) else { return };
        let off = self.ui.scroll.get(&id).copied().unwrap_or((0.0, 0.0));
        let Some(t) = thumb_rect(r, content_h, off.1) else { return };
        let travel = (r.h - t.h).max(1.0);
        let frac = ((y - grab - r.y) / travel).clamp(0.0, 1.0);
        let e = self.ui.scroll.entry(id).or_default();
        let before = e.1;
        e.1 = frac * (content_h - h).max(0.0);
        if e.1 != before {
            self.user_scrolled(id);
        }
        self.dirty = true;
        self.refresh_hover();
    }

    fn wheel(&mut self, d: (f32, f32)) {
        if self.ui.pointer.is_none() {
            return;
        }
        self.gpu_pointer(d);
        let Some(sid) =
            self.ui.path.iter().rev().copied().find(|id| self.model.find(*id).is_some_and(|n| matches!(n.kind, NodeKind::Scroll { .. })))
        else {
            return;
        };
        let Some(n) = self.model.find(sid) else { return };
        let row = n.style().direction == Some(Direction::Row);
        let (max_x, max_y) = ((n.content.0 - n.rect.w).max(0.0), (n.content.1 - n.rect.h).max(0.0));
        let e = self.ui.scroll.entry(sid).or_default();
        let before = *e;
        if row {
            let dd = if d.0 != 0.0 { d.0 } else { -d.1 };
            e.0 = (e.0 + dd).clamp(0.0, max_x);
        } else {
            // wheel up (+y) scrolls towards the start
            e.1 = (e.1 - d.1).clamp(0.0, max_y);
            if d.0 != 0.0 {
                e.0 = (e.0 + d.0).clamp(0.0, max_x);
            }
        }
        let moved = *e != before;
        if moved {
            self.user_scrolled(sid);
        }
        self.dirty = true;
        self.refresh_hover();
    }
}
