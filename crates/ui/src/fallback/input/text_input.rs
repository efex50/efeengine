//! Text input editing, clipboard shortcuts, read-only keys and caret placement.

use efeengine_core::input::{Key, Modifiers, NamedKey};
use efeengine_platform::time::Instant;

use super::super::FallbackBackend;
use super::super::bidi::offset_at;
use super::super::edit::EditOp;
use super::super::paint::padding;
use super::state::Drag;
use crate::id::WidgetId;
use crate::node::NodeKind;
use crate::signal::{UiSignalKind, UiValue};

impl FallbackBackend {
    // ---- text input ----

    fn input_meta(&self, id: WidgetId) -> Option<(u32, bool)> {
        match &self.model.find(id)?.kind {
            NodeKind::TextInput { max_len, password, .. } => Some((*max_len, *password)),
            _ => None,
        }
    }

    /// `(read_only, multiline)` of a text input.
    pub(super) fn input_flags(&self, id: WidgetId) -> (bool, bool) {
        match self.model.find(id).map(|n| &n.kind) {
            Some(NodeKind::TextInput { read_only, multiline, .. }) => (*read_only, *read_only && *multiline),
            _ => (false, false),
        }
    }

    pub(super) fn clear_preedit(&mut self, id: WidgetId) {
        if let Some(s) = self.inputs.get_mut(&id) {
            s.preedit.clear();
        }
    }

    /// Applies the editor's text to the model and reports it.
    fn commit_input(&mut self, id: WidgetId) {
        let Some(s) = self.inputs.get_mut(&id) else { return };
        let text = s.text();
        s.value.clone_from(&text);
        let Some(n) = self.model.find_mut(id) else { return };
        if let NodeKind::TextInput { value, .. } = &mut n.kind
            && *value != text
        {
            value.clone_from(&text);
            self.push(id, UiSignalKind::Changed(UiValue::Text(text)));
        }
        self.blink_epoch = Instant::now();
        self.dirty = true;
    }

    pub(super) fn state_for(&mut self, id: WidgetId) -> Option<&mut super::super::edit::InputState> {
        if !self.inputs.contains_key(&id) {
            let n = self.model.find(id)?;
            let NodeKind::TextInput { value, .. } = &n.kind else { return None };
            let spec = super::super::layout::text_spec(n.style(), value, false);
            let s = super::super::edit::InputState::new(&mut self.text, &spec, value);
            self.inputs.insert(id, s);
        }
        self.inputs.get_mut(&id)
    }

    pub(super) fn type_text(&mut self, id: WidgetId, t: &str) {
        let Some((max_len, _)) = self.input_meta(id) else { return };
        if self.input_flags(id).0 {
            return;
        }
        if self.state_for(id).is_none() {
            return;
        }
        let (text, inputs) = (&mut self.text, &mut self.inputs);
        if inputs.get_mut(&id).is_some_and(|s| s.insert(text, t, max_len)) {
            self.commit_input(id);
        }
    }

    pub(super) fn text_key(&mut self, id: WidgetId, logical: &Key, mods: Modifiers) -> bool {
        let Some((max_len, _)) = self.input_meta(id) else { return false };
        if self.state_for(id).is_none() {
            return false;
        }
        let (ctrl, shift) = (mods.ctrl() || mods.meta(), mods.shift());
        let (read_only, multiline) = self.input_flags(id);
        if read_only {
            return self.read_only_key(id, logical, ctrl, multiline);
        }
        let op = match logical {
            Key::Named(NamedKey::ArrowLeft) => Some((if ctrl { EditOp::WordLeft } else { EditOp::Left }, shift)),
            Key::Named(NamedKey::ArrowRight) => Some((if ctrl { EditOp::WordRight } else { EditOp::Right }, shift)),
            Key::Named(NamedKey::Home) => Some((EditOp::Home, shift)),
            Key::Named(NamedKey::End) => Some((EditOp::End, shift)),
            Key::Named(NamedKey::Backspace) => Some((if ctrl { EditOp::BackspaceWord } else { EditOp::Backspace }, false)),
            Key::Named(NamedKey::Delete) => Some((if ctrl { EditOp::DeleteWord } else { EditOp::Delete }, false)),
            Key::Character(c) if ctrl && c == "a" => Some((EditOp::SelectAll, false)),
            _ => None,
        };
        if let Some((op, select)) = op {
            let changed = {
                let (text, inputs) = (&mut self.text, &mut self.inputs);
                inputs.get_mut(&id).is_some_and(|s| s.apply(text, op, select))
            };
            if changed {
                self.commit_input(id);
            }
            self.blink_epoch = Instant::now();
            self.dirty = true;
            return true;
        }
        match logical {
            Key::Named(NamedKey::Enter) => {
                let v = self.inputs.get(&id).map(|s| s.text()).unwrap_or_default();
                self.push(id, UiSignalKind::Submit(v));
                true
            }
            Key::Character(c) if ctrl && (c == "c" || c == "x") => {
                let sel = self.inputs.get(&id).and_then(|s| s.selected_text());
                if let Some(t) = sel {
                    // A password field never puts its text on the clipboard.
                    if !self.input_meta(id).is_some_and(|m| m.1) {
                        let _ = efeengine_core::clipboard::set_clipboard_text(&t);
                    }
                    if c == "x" && self.inputs.get_mut(&id).is_some_and(|s| s.delete_selection()) {
                        self.commit_input(id);
                    }
                }
                true
            }
            Key::Character(c) if ctrl && c == "v" => {
                if let Some(t) = efeengine_core::clipboard::clipboard_text() {
                    self.type_text(id, &t);
                }
                let _ = max_len;
                true
            }
            // Other keys with Ctrl / Alt (shortcuts) are not text; plain characters arrive as `Text`.
            Key::Named(NamedKey::Tab) => false,
            _ => true,
        }
    }

    /// Keys in a read-only input: Ctrl+A selects all, Ctrl+C / Ctrl+X copy the selection; every
    /// edit, Enter (no submit) and, in a wrapped input, the cursor keys do nothing.
    fn read_only_key(&mut self, id: WidgetId, logical: &Key, ctrl: bool, multiline: bool) -> bool {
        match logical {
            Key::Character(c) if ctrl && c == "a" => {
                let (text, inputs) = (&mut self.text, &mut self.inputs);
                if let Some(s) = inputs.get_mut(&id) {
                    s.apply(text, EditOp::SelectAll, false);
                }
            }
            Key::Character(c) if ctrl && (c == "c" || c == "x") => {
                if let Some(t) = self.inputs.get(&id).and_then(|s| s.selected_text()) {
                    let _ = efeengine_core::clipboard::set_clipboard_text(&t);
                }
            }
            Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::Home | NamedKey::End) if !multiline => {
                let shift = self.ui.mods.shift();
                let op = match logical {
                    Key::Named(NamedKey::ArrowLeft) => EditOp::Left,
                    Key::Named(NamedKey::ArrowRight) => EditOp::Right,
                    Key::Named(NamedKey::Home) => EditOp::Home,
                    _ => EditOp::End,
                };
                let (text, inputs) = (&mut self.text, &mut self.inputs);
                if let Some(s) = inputs.get_mut(&id) {
                    s.apply(text, op, shift);
                }
            }
            Key::Named(NamedKey::Tab) => return false,
            _ => {}
        }
        self.blink_epoch = Instant::now();
        self.dirty = true;
        true
    }

    /// Wrapped read-only text: the caret goes to the glyph under pointer `p` (the same
    /// press / drag / double click / shift-click rules as `place_caret`).
    fn place_caret_wrapped(&mut self, id: WidgetId, p: (f32, f32), extend: bool) {
        let Some(r) = self.abs_rect(id) else { return };
        let Some(n) = self.model.find(id) else { return };
        let pad = padding(n.style());
        let (ox, oy) = (r.x + pad.left, r.y + pad.top);
        if self.state_for(id).is_none() {
            return;
        }
        let drag = self.ui.drag == Some(Drag::Select(id)) && self.inputs.get(&id).is_some_and(|s| s.selecting);
        let Some(s) = self.inputs.get_mut(&id) else { return };
        // The display buffer is laid out by the painter; before the first frame there is no hit.
        let Some(c) = s.display.buffer.hit(p.0 - ox, p.1 - oy) else { return };
        let now = Instant::now();
        if !drag && !extend {
            let double = s.last_click.is_some_and(|t| now.saturating_duration_since(t).as_millis() < 400);
            s.last_click = Some(now);
            if double {
                s.select_word_at(c);
            } else {
                s.place_cursor_at(c, false);
            }
            s.selecting = true;
        } else {
            s.place_cursor_at(c, true);
            s.selecting = true;
        }
        self.blink_epoch = now;
        self.dirty = true;
    }

    /// Places the caret (and extends the selection with `extend` / double click) at pointer `p`.
    pub(super) fn place_caret(&mut self, id: WidgetId, p: (f32, f32), extend: bool) {
        let Some((_, password)) = self.input_meta(id) else { return };
        if self.input_flags(id).1 {
            return self.place_caret_wrapped(id, p, extend);
        }
        let Some(r) = self.abs_rect(id) else { return };
        let Some(n) = self.model.find(id) else { return };
        let pad = padding(n.style());
        let inner_x = r.x + pad.left;
        if self.state_for(id).is_none() {
            return;
        }
        let drag = self.ui.drag == Some(Drag::Select(id)) && self.inputs.get(&id).is_some_and(|s| s.selecting);
        let Some(s) = self.inputs.get_mut(&id) else { return };
        let x = p.0 - (inner_x - s.scroll_x);
        let d = offset_at(&s.display.buffer, x);
        let idx = s.real_offset(d, password);
        let now = Instant::now();
        if !drag && !extend {
            let double = s.last_click.is_some_and(|t| now.saturating_duration_since(t).as_millis() < 400);
            s.last_click = Some(now);
            if double {
                s.select_word(idx);
            } else {
                s.place_cursor(idx, false);
            }
            s.selecting = true;
        } else {
            s.place_cursor(idx, true);
            s.selecting = true;
        }
        self.blink_epoch = now;
        self.dirty = true;
    }
}
