//! Focus management, IME area reporting, scroll-into-view and keyboard dispatch.

use efeengine_core::input::{ElementState, Key, KeyCode, Modifiers, NamedKey};
use efeengine_platform::time::Instant;

use super::super::FallbackBackend;
use super::super::paint::padding;
use crate::backend::TextInputArea;
use crate::id::WidgetId;
use crate::node::NodeKind;
use crate::signal::UiSignalKind;

impl FallbackBackend {
    // ---- focus ----

    pub(in crate::fallback) fn set_focus(&mut self, now: Option<WidgetId>, visible: bool) {
        if now == self.ui.focus {
            if self.ui.focus_visible != visible && now.is_some() {
                self.ui.focus_visible = visible;
                self.dirty = true;
            }
            return;
        }
        if let Some(old) = self.ui.focus {
            if let Some(s) = self.inputs.get_mut(&old) {
                s.preedit.clear();
                s.selecting = false;
            }
            self.push(old, UiSignalKind::Focus(false));
        }
        if let Some(new) = now {
            self.push(new, UiSignalKind::Focus(true));
        }
        self.ui.focus = now;
        self.ui.focus_visible = visible && now.is_some();
        self.blink_epoch = Instant::now();
        self.dirty = true;
        if let Some(id) = now
            && visible
        {
            self.scroll_into_view(id);
        }
        self.update_ime_area();
    }

    /// Tells the plugin where the focused text input is (or that none is): its content box and
    /// the caret's distance from the left edge of it, where the IME puts its candidates.
    pub(in crate::fallback) fn update_ime_area(&mut self) {
        let want = self.focused_input().and_then(|id| {
            let r = self.abs_rect(id)?;
            let pad = padding(self.model.find(id)?.style());
            let w = (r.w - pad.left - pad.right).max(0.0);
            Some(TextInputArea {
                x: (r.x + pad.left) as i32,
                y: (r.y + pad.top) as i32,
                w: w.ceil() as i32,
                h: (r.h - pad.top - pad.bottom).max(0.0).ceil() as i32,
                cursor: self.caret_offset(id, w).round() as i32,
            })
        });
        if want != self.text_sent {
            self.text_sent = want;
            self.text_request = Some(want);
        }
    }

    /// Where the caret of a one-line input is drawn, from the left of its `width` wide content.
    fn caret_offset(&mut self, id: WidgetId, width: f32) -> f32 {
        if self.input_flags(id).1 || self.state_for(id).is_none() {
            return 0.0;
        }
        let Some(n) = self.model.find(id) else { return 0.0 };
        let NodeKind::TextInput { value, password, .. } = &n.kind else { return 0.0 };
        let spec = super::super::layout::text_spec(n.style(), value, false);
        let Some(s) = self.inputs.get_mut(&id) else { return 0.0 };
        s.refresh_display(&mut self.text, &spec, *password, None);
        s.scroll_to_caret(width, *password, true)
    }

    /// After a new model: a focused widget that is gone, hidden, disabled or behind a modal
    /// layer loses the focus (and reports `Focus(false)`).
    pub(in crate::fallback) fn after_focus_change(&mut self) {
        if self.ui.focus.is_some_and(|f| !self.model.focusable().contains(&f)) {
            self.set_focus(None, false);
        }
        self.update_ime_area();
    }

    pub(crate) fn scroll_into_view(&mut self, id: WidgetId) {
        let mut ancestors = self.model.chain(id);
        let Some(target) = ancestors.pop() else { return };
        let (tw, th) = (target.rect.w, target.rect.h);
        // Position of the target relative to each scroll ancestor's content origin.
        #[allow(clippy::type_complexity)] // local list of (scroll, position, size)
        let mut moves: Vec<(WidgetId, (f32, f32), (f32, f32))> = Vec::new();
        for (i, a) in ancestors.iter().enumerate() {
            if !matches!(a.kind, NodeKind::Scroll { .. }) {
                continue;
            }
            let (mut rx, mut ry) = (target.rect.x, target.rect.y);
            for b in &ancestors[i + 1..] {
                rx += b.rect.x;
                ry += b.rect.y;
            }
            moves.push((a.id, (rx, ry), (a.rect.w, a.rect.h)));
        }
        for (sid, (rx, ry), (sw, sh)) in moves {
            let e = self.ui.scroll.entry(sid).or_default();
            if ry < e.1 {
                e.1 = ry;
            } else if ry + th > e.1 + sh {
                e.1 = ry + th - sh;
            }
            if rx < e.0 {
                e.0 = rx;
            } else if rx + tw > e.0 + sw {
                e.0 = rx + tw - sw;
            }
        }
        self.ui.clamp_scroll(&self.model);
        self.dirty = true;
    }

    // ---- keyboard ----

    pub(super) fn key(&mut self, physical: KeyCode, logical: &Key, state: ElementState, repeat: bool, mods: Modifiers) -> bool {
        self.ui.mods = mods;
        let modal = self.model.modal();
        if state == ElementState::Released {
            return self.ui.held.remove(&physical) || modal;
        }
        let used = self.key_pressed(logical, repeat, mods);
        if used {
            self.ui.held.insert(physical);
        }
        used || modal
    }

    fn key_pressed(&mut self, logical: &Key, repeat: bool, mods: Modifiers) -> bool {
        let focus = self.ui.focus.filter(|id| self.model.find(*id).is_some());
        // While composing every key but Tab is the IME's: Enter must not submit, Escape cancels
        // the composition (the IME says so) rather than the focus.
        let composing = self.focused_input().and_then(|id| self.inputs.get(&id)).is_some_and(|s| !s.preedit.is_empty());
        if composing && !matches!(logical, Key::Named(NamedKey::Tab)) {
            return true;
        }
        if let Key::Named(NamedKey::Tab) = logical {
            let list = self.model.focusable();
            if list.is_empty() {
                return false;
            }
            let pos = focus.and_then(|f| list.iter().position(|i| *i == f));
            let next = match (pos, mods.shift()) {
                (None, false) => 0,
                (None, true) => list.len() - 1,
                (Some(i), false) => (i + 1) % list.len(),
                (Some(i), true) => (i + list.len() - 1) % list.len(),
            };
            self.set_focus(Some(list[next]), true);
            return true;
        }
        if let Key::Named(NamedKey::Escape) = logical
            && focus.is_some()
        {
            self.set_focus(None, false);
            return true;
        }
        let Some(id) = focus else { return false };
        let Some(n) = self.model.find(id) else { return false };
        if !n.enabled {
            return false;
        }
        let activate = matches!(logical, Key::Named(NamedKey::Enter | NamedKey::Space)) || matches!(logical, Key::Character(c) if c == " ");
        match &n.kind {
            NodeKind::Button { .. } => {
                if activate {
                    if !repeat {
                        self.push(id, UiSignalKind::Click);
                    }
                    return true;
                }
                false
            }
            NodeKind::Checkbox { .. } => {
                if activate {
                    if !repeat {
                        self.toggle(id);
                    }
                    return true;
                }
                false
            }
            NodeKind::Slider { min, max, step, .. } => {
                let st = if *step > 0.0 { *step } else { (max - min) / 100.0 };
                let (lo, hi) = (*min, *max);
                match logical {
                    Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowDown) => self.set_slider(id, |_, _, v| v - st),
                    Key::Named(NamedKey::ArrowRight | NamedKey::ArrowUp) => self.set_slider(id, |_, _, v| v + st),
                    Key::Named(NamedKey::Home) => self.set_slider(id, |_, _, _| lo),
                    Key::Named(NamedKey::End) => self.set_slider(id, |_, _, _| hi),
                    _ => return false,
                }
                true
            }
            NodeKind::TextInput { .. } => self.text_key(id, logical, mods),
            _ => false,
        }
    }
}
