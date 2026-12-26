//! Right-to-left text in a `TextInput` of the fallback backend: clicks, typing, selection and
//! arrow keys (with the bundled font's missing-glyph boxes; direction handling is the same).
#![cfg(feature = "fallback")]

use efeengine_core::input::{ElementState, InputEvent, InputEventKind, Key, KeyCode, Modifiers, MouseButton, NamedKey};
use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::Vertex2D;
use efeengine_ui::fallback::FallbackBackend;
use efeengine_ui::*;

struct Field {
    b: FallbackBackend,
    id: WidgetId,
    value: String,
}

impl Field {
    fn new(value: &str) -> Field {
        let mut tree = UiTree::new();
        let l = tree.layer("l", Layer::top_left(0));
        let id = tree.text_input(l, value).style(Style::new().width(200.0).padding(0.0)).id();
        let mut b = FallbackBackend::new();
        b.set_caret_blink(false);
        let mut cx = UiBackendCx::new((400.0, 100.0), 1.0);
        b.init(&mut cx);
        b.set_atlas_texture(TextureHandle { id: 777 });
        let ch = tree.take_changes();
        let theme = tree.theme().clone();
        b.sync(&tree, &ch, &theme, &mut cx);
        b.prepare();
        Field { b, id, value: value.into() }
    }

    fn event(&mut self, kind: InputEventKind) {
        self.b.input(&InputEvent::new(kind));
        let mut out = Vec::new();
        self.b.drain_signals(&mut out);
        for s in out {
            if let UiSignalKind::Changed(UiValue::Text(t)) = s.kind {
                self.value = t;
            }
        }
        self.b.prepare();
    }

    fn click(&mut self, x: f32) {
        let (_, y, _, h) = self.b.widget_rect(self.id).unwrap();
        for state in [ElementState::Pressed, ElementState::Released] {
            self.event(InputEventKind::MouseButton { button: MouseButton::Left, state, pos: (x, y + h * 0.5) });
        }
    }

    fn key(&mut self, key: NamedKey, shift: bool) {
        let mods = if shift { Modifiers::SHIFT } else { Modifiers::default() };
        for state in [ElementState::Pressed, ElementState::Released] {
            self.event(InputEventKind::Key { physical: KeyCode::A, logical: Key::Named(key), state, repeat: false, mods });
        }
    }

    fn text(&mut self, t: &str) {
        self.event(InputEventKind::Text(t.into()));
    }

    /// The highlight rectangles of the selection as `(x0, x1)`.
    fn selection(&self) -> Vec<(f32, f32)> {
        let v: Vec<&Vertex2D> =
            self.b.draw_list().vertices().iter().filter(|v| (v.color[0] - 0.36).abs() < 1e-3 && (v.color[3] - 0.4).abs() < 1e-3).collect();
        v.chunks(4).map(|q| q.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v.pos[0]), b.max(v.pos[0])))).collect()
    }
}

#[test]
fn clicks_place_the_caret_by_visual_position() {
    // Left aligned in the field: the left edge is the logical end of Hebrew text.
    let mut f = Field::new("שלום");
    f.click(1.0);
    f.text("!");
    assert_eq!(f.value, "שלום!");
    let mut f = Field::new("שלום");
    f.click(190.0);
    f.text("!");
    assert_eq!(f.value, "!שלום");
}

#[test]
fn arrows_move_visually_and_selection_follows() {
    let mut f = Field::new("שלום");
    f.click(190.0); // logical start = right end
    f.key(NamedKey::ArrowLeft, true);
    f.key(NamedKey::ArrowLeft, true);
    let sel = f.selection();
    assert_eq!(sel.len(), 1);
    // Collapsing with the left arrow leaves the caret at the visual left edge of the selection,
    // which is its logical end.
    f.key(NamedKey::ArrowLeft, false);
    assert!(f.selection().is_empty());
    f.text("!");
    assert_eq!(f.value, "של!ום");
}

#[test]
fn selection_across_directions_is_drawn_in_pieces() {
    let mut f = Field::new("abc שלום def");
    f.click(1.0); // start
    for _ in 0..2 {
        f.key(NamedKey::ArrowRight, false);
    }
    // From before "c" to after the first Hebrew letter.
    for _ in 0..3 {
        f.key(NamedKey::ArrowRight, true);
    }
    let sel = f.selection();
    assert!(!sel.is_empty());
    f.text("-");
    assert!(f.value.starts_with("ab-"), "{}", f.value);
}
