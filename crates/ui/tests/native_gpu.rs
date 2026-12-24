//! The iced backend driven directly on a real GPU (an offscreen texture instead of a window):
//! focus navigation, widget identity across tree changes, idle frames. All `#[ignore]`d: they
//! need a wgpu adapter (`cargo test -p efeengine-ui --test native_gpu -- --ignored`).
#![cfg(all(feature = "iced", not(target_arch = "wasm32")))]

use efeengine_core::input::{ElementState, InputEvent, InputEventKind, Key, KeyCode, Modifiers, NamedKey};
use efeengine_core::render::{ClearRenderer, Frame2D, OffscreenGpu, TextureChanges};
use efeengine_ui::native::IcedBackend;
use efeengine_ui::{Layer, UiBackend, UiBackendCx, UiSignal, UiSignalKind, UiTree, UiValue, WidgetId};

struct Rig {
    off: OffscreenGpu,
    be: IcedBackend,
    tree: UiTree,
}

const SIZE: (u32, u32) = (640, 480);

impl Rig {
    fn new(tree: UiTree) -> Rig {
        let off = OffscreenGpu::new(SIZE).expect("a GPU adapter");
        let mut be = IcedBackend::new();
        let mut cx = UiBackendCx::new((SIZE.0 as f32, SIZE.1 as f32), 1.0);
        be.init(&mut cx);
        be.gpu_init(&off.gpu());
        let mut rig = Rig { off, be, tree };
        rig.sync();
        rig
    }

    fn sync(&mut self) {
        let changes = self.tree.take_changes();
        let mut cx = UiBackendCx::new((SIZE.0 as f32, SIZE.1 as f32), 1.0);
        let theme = self.tree.theme().clone();
        self.be.sync(&self.tree, &changes, &theme, &mut cx);
    }

    fn frame(&mut self) {
        self.be.render(&self.off.gpu(), self.off.view());
    }

    fn send(&mut self, kind: InputEventKind) {
        let _ = self.be.input(&InputEvent::new(kind));
    }

    fn key(&mut self, code: KeyCode, named: NamedKey, mods: Modifiers) {
        self.send(InputEventKind::key(code, Key::Named(named), ElementState::Pressed, false, mods));
    }

    fn type_text(&mut self, t: &str) {
        self.send(InputEventKind::Text(t.into()));
    }

    /// Drains the signals and writes value changes back to the tree like the plugin does.
    fn signals(&mut self) -> Vec<UiSignal> {
        let mut out = Vec::new();
        self.be.drain_signals(&mut out);
        for s in &out {
            if let UiSignalKind::Changed(v) = &s.kind {
                let _ = self.tree.write_back(s.widget, v.clone());
            }
        }
        out
    }
}

fn two_inputs() -> (UiTree, WidgetId, WidgetId) {
    let mut t = UiTree::new();
    let top = t.layer("top", Layer::centered(10));
    let col = t.column(top).id();
    let a = t.text_input(col, "").key("a").id();
    let b = t.text_input(col, "").key("b").id();
    (t, a, b)
}

fn changed(sigs: &[UiSignal], id: WidgetId) -> Option<String> {
    sigs.iter().rev().find_map(|s| match (&s.kind, s.widget == id) {
        (UiSignalKind::Changed(UiValue::Text(t)), true) => Some(t.clone()),
        _ => None,
    })
}

#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn tab_moves_focus_between_inputs_and_escape_blurs() {
    let (t, a, b) = two_inputs();
    let mut rig = Rig::new(t);
    rig.frame();
    assert!(!rig.be.capture().keyboard);

    rig.key(KeyCode::Tab, NamedKey::Tab, Modifiers::NONE);
    rig.frame();
    let s = rig.signals();
    assert!(s.iter().any(|s| s.widget == a && s.kind == UiSignalKind::Focus(true)), "{s:?}");
    assert!(rig.be.capture().keyboard);
    rig.type_text("x");
    assert_eq!(changed(&rig.signals(), a).as_deref(), Some("x"));

    rig.key(KeyCode::Tab, NamedKey::Tab, Modifiers::NONE);
    let s = rig.signals();
    assert!(s.iter().any(|s| s.widget == a && s.kind == UiSignalKind::Focus(false)));
    assert!(s.iter().any(|s| s.widget == b && s.kind == UiSignalKind::Focus(true)));

    // Shift+Tab goes back.
    rig.key(KeyCode::Tab, NamedKey::Tab, Modifiers::LSHIFT);
    let s = rig.signals();
    assert!(s.iter().any(|s| s.widget == a && s.kind == UiSignalKind::Focus(true)));

    rig.key(KeyCode::Escape, NamedKey::Escape, Modifiers::NONE);
    let s = rig.signals();
    assert!(s.iter().any(|s| s.widget == a && s.kind == UiSignalKind::Focus(false)));
    assert!(!rig.be.capture().keyboard);
}

#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn focus_and_text_survive_a_layer_inserted_below_and_a_reorder() {
    let (t, a, b) = two_inputs();
    let mut rig = Rig::new(t);
    rig.frame();
    rig.key(KeyCode::Tab, NamedKey::Tab, Modifiers::NONE);
    rig.type_text("a");
    let _ = rig.signals();

    // A new layer with a lower z lands before the focused one in the stack.
    let below = rig.tree.layer("below", Layer::fill(1));
    let _ = rig.tree.button(below, "under");
    rig.sync();
    rig.frame();
    rig.type_text("b");
    let s = rig.signals();
    assert_eq!(changed(&s, a).as_deref(), Some("ab"), "focus lost after inserting a layer: {s:?}");

    // Reorder the two inputs: the focus follows the node, not the position.
    let col = rig.tree.parent(a).unwrap();
    rig.tree.move_to(a, col, 1).unwrap();
    rig.sync();
    rig.frame();
    rig.type_text("c");
    let s = rig.signals();
    assert_eq!(changed(&s, a).as_deref(), Some("abc"), "focus moved with the position: {s:?}");
    assert!(changed(&s, b).is_none());
}

#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn idle_frames_do_not_rebuild() {
    let (t, ..) = two_inputs();
    let mut rig = Rig::new(t);
    // Warm up (first draws shape text), then count: an unchanged interface takes the present-only
    // path. (Timing the two paths is no check: GPU submission dominates both.)
    for _ in 0..5 {
        rig.frame();
    }
    let warm = rig.be.rebuild_count();
    for _ in 0..50 {
        rig.frame();
    }
    assert_eq!(rig.be.rebuild_count(), warm, "an unchanged interface was rebuilt");
    for _ in 0..50 {
        rig.sync_dirty();
        rig.frame();
    }
    assert_eq!(rig.be.rebuild_count(), warm + 50, "a changed interface is rebuilt every frame");
}

impl Rig {
    /// Marks the interface changed (a resize does it) without touching the tree.
    fn sync_dirty(&mut self) {
        self.be.resize((SIZE.0 as f32, SIZE.1 as f32), 1.0);
    }
}

#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn the_placeholder_and_the_composition_are_drawn() {
    let mut t = UiTree::new();
    let top = t.layer("top", Layer::top_left(0));
    let _ = t.text_input(top, "").placeholder("MMMM");
    let mut rig = Rig::new(t);
    // Light pixels where the text of the field is, above the underline.
    let ink = |rig: &mut Rig| {
        rig.off.render_2d(&mut ClearRenderer, &Frame2D::default(), &TextureChanges::default());
        rig.frame();
        let px = rig.off.read_rgba8();
        (8..22).flat_map(|y| (10..80).map(move |x| (y * SIZE.0 + x) as usize * 4)).filter(|i| px[*i] > 90).count()
    };
    assert!(ink(&mut rig) > 40, "no placeholder");
    rig.key(KeyCode::Tab, NamedKey::Tab, Modifiers::NONE);
    rig.send(InputEventKind::TextEditing { text: "MMMM".into(), cursor: 4, len: 0 });
    assert!(ink(&mut rig) > 40, "no preedit text");
}
