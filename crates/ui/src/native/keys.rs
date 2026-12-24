//! Keyboard focus and the keys the UI acts on itself: Tab / Shift+Tab, Escape, activation of a
//! focused button or checkbox, the cursor keys of a focused slider. Only a focused text field's
//! keys go on to iced. The rules are the fallback backend's (`docs/ui/FALLBACK_NATIVE.md`).

use efeengine_core::input::{ElementState, InputEvent, InputEventKind, Key, NamedKey};

use crate::id::WidgetId;
use crate::node::NodeKind;
use crate::signal::{UiSignalKind, UiValue};

use super::IcedBackend;

/// What became of a key event.
pub enum KeyUse {
    /// The UI used it; iced must not see it.
    Used,
    /// It belongs to the focused text field.
    Field,
    /// Not for the UI.
    Unused,
}

impl IcedBackend {
    pub(super) fn focused_text(&self) -> Option<WidgetId> {
        self.focused.filter(|id| self.model.find(*id).is_some_and(|n| matches!(n.kind, NodeKind::TextInput { .. })))
    }

    /// A text field that takes typing has the focus.
    pub(super) fn focused_editable(&self) -> bool {
        self.focused_text()
            .and_then(|id| self.model.find(id))
            .is_some_and(|n| matches!(n.kind, NodeKind::TextInput { read_only: false, .. }))
    }

    /// Moves the focus. `visible`: it came from the keyboard (draw the ring).
    pub(super) fn set_focus(&mut self, now: Option<WidgetId>, visible: bool) {
        let visible = visible && now.is_some();
        if now == self.focused && (visible == self.focus_visible || now.is_none()) {
            return;
        }
        if now != self.focused {
            if let Some(old) = self.focused {
                self.push(old, UiSignalKind::Focus(false));
            }
            if let Some(new) = now {
                self.push(new, UiSignalKind::Focus(true));
            }
        }
        if now != self.focused {
            self.composing = false;
        }
        self.focused = now;
        self.focus_visible = visible;
        // iced's text fields hold their own focus: bring them in line on the next update.
        self.focus_pending = true;
        self.assets.focus = now;
        self.assets.ring = now.filter(|_| visible);
        self.dirty = true;
        if self.focused_text().is_none() {
            self.ime_area = None;
        }
        self.refresh_text_request();
    }

    /// The widget with the focus is gone, hidden, disabled or behind a modal layer now.
    pub(super) fn drop_lost_focus(&mut self) {
        if self.focused.is_some_and(|f| !self.model.focusable().contains(&f)) {
            self.set_focus(None, false);
        }
    }

    /// A left press or touch landed on a focusable widget or a GPU view.
    pub(super) fn pressed(&mut self, id: WidgetId) {
        self.press_seen = true;
        let Some(n) = self.model.find(id) else { return };
        match n.kind {
            NodeKind::Slider { .. } if n.enabled => self.set_focus(Some(id), false),
            // A text field takes the focus itself; a view with pointer signals leaves it alone.
            NodeKind::TextInput { .. } | NodeKind::GpuView { .. } if n.enabled => {}
            _ if self.focused != Some(id) => self.set_focus(None, false),
            _ => {}
        }
    }

    pub(super) fn key(&mut self, ev: &InputEvent) -> KeyUse {
        let InputEventKind::Key { physical, logical, state, repeat, mods } = &ev.kind else { return KeyUse::Unused };
        if *state == ElementState::Released {
            return match (self.held.remove(physical), self.focused_text()) {
                (_, Some(_)) => KeyUse::Field,
                (true, None) => KeyUse::Used,
                (false, None) => KeyUse::Unused,
            };
        }
        let used = self.key_pressed(logical, *repeat, mods.shift());
        if !matches!(used, KeyUse::Unused) {
            let _ = self.held.insert(*physical);
        }
        used
    }

    fn key_pressed(&mut self, logical: &Key, repeat: bool, shift: bool) -> KeyUse {
        // While composing every key but Tab is the IME's: Enter must not submit, Escape cancels
        // the composition (the IME says so) rather than the focus.
        if self.composing && !matches!(logical, Key::Named(NamedKey::Tab)) {
            return KeyUse::Used;
        }
        if let Key::Named(NamedKey::Tab) = logical {
            let list = self.model.focusable();
            if list.is_empty() {
                return KeyUse::Unused;
            }
            let pos = self.focused.and_then(|f| list.iter().position(|i| *i == f));
            let next = match (pos, shift) {
                (None, false) => 0,
                (None, true) => list.len() - 1,
                (Some(i), false) => (i + 1) % list.len(),
                (Some(i), true) => (i + list.len() - 1) % list.len(),
            };
            self.set_focus(Some(list[next]), true);
            self.scroll_pending.push(list[next]);
            return KeyUse::Used;
        }
        let Some(id) = self.focused else { return KeyUse::Unused };
        if let Key::Named(NamedKey::Escape) = logical {
            self.set_focus(None, false);
            return KeyUse::Used;
        }
        let Some(n) = self.model.find(id).filter(|n| n.enabled) else { return KeyUse::Unused };
        let activate = matches!(logical, Key::Named(NamedKey::Enter | NamedKey::Space)) || matches!(logical, Key::Character(c) if c == " ");
        match n.kind {
            NodeKind::Button { .. } if activate => {
                if !repeat {
                    self.push(id, UiSignalKind::Click);
                }
                KeyUse::Used
            }
            NodeKind::Checkbox { checked, .. } if activate => {
                if !repeat {
                    self.toggle(id, !checked);
                }
                KeyUse::Used
            }
            NodeKind::Slider { min, max, step, value } => {
                let by = if step > 0.0 { step } else { (max - min) / 100.0 };
                let v = match logical {
                    Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowDown) => value - by,
                    Key::Named(NamedKey::ArrowRight | NamedKey::ArrowUp) => value + by,
                    Key::Named(NamedKey::Home) => min,
                    Key::Named(NamedKey::End) => max,
                    _ => return KeyUse::Unused,
                };
                let v = if step > 0.0 { min + ((v - min) / step).round() * step } else { v };
                self.slide(id, v);
                KeyUse::Used
            }
            NodeKind::TextInput { .. } => KeyUse::Field,
            _ => KeyUse::Unused,
        }
    }

    pub(super) fn toggle(&mut self, id: WidgetId, to: bool) {
        let Some(n) = self.model.find_mut(id).filter(|n| n.enabled) else { return };
        if let NodeKind::Checkbox { checked, .. } = &mut n.kind
            && *checked != to
        {
            *checked = to;
            self.dirty = true;
            self.push(id, UiSignalKind::Changed(UiValue::Bool(to)));
        }
    }

    pub(super) fn slide(&mut self, id: WidgetId, to: f32) {
        let Some(n) = self.model.find_mut(id).filter(|n| n.enabled) else { return };
        if let NodeKind::Slider { min, max, value, .. } = &mut n.kind {
            let v = to.clamp(*min, (*max).max(*min));
            if v != *value {
                *value = v;
                self.dirty = true;
                self.push(id, UiSignalKind::Changed(UiValue::F32(v)));
            }
        }
    }
}
