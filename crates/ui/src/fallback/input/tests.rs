//! Unit tests for fallback UI interaction.

use efeengine_core::input::{Filter, InputEvent, InputEventKind, WindowEvent};

use super::super::FallbackBackend;
use crate::signal::UiSignalKind;

use crate::backend::{UiBackend, UiBackendCx};
use crate::journal::UiChange;
use crate::{Layer, Style, UiTree};

#[test]
fn focus_loss_clears_pointer_hover_and_capture() {
    let mut be = FallbackBackend::new();
    let mut cx = UiBackendCx::new((400.0, 300.0), 1.0);
    be.init(&mut cx);
    let mut tree = UiTree::new();
    let l = tree.layer("root", Layer::fill(0));
    let b = tree.button(l, "ok").style(Style::new().width(100.0).height(40.0)).hover_signals().id();
    let changes = tree.take_changes();
    be.sync(&tree, &changes, tree.theme(), &mut cx);

    let _ = be.input(&InputEvent::new(InputEventKind::MouseMotion { pos: (20.0, 20.0), delta: (0.0, 0.0) }));
    assert!(be.capture().pointer);
    let mut sigs = Vec::new();
    be.drain_signals(&mut sigs);
    assert!(sigs.iter().any(|s| s.widget == b && s.kind == UiSignalKind::Hover(true)));

    let f = be.input(&InputEvent::new(InputEventKind::Window(WindowEvent::Focused(false))));
    assert_eq!(f, Filter::Pass);
    assert!(be.ui.pointer.is_none());
    assert!(!be.capture().pointer);
    sigs.clear();
    be.drain_signals(&mut sigs);
    assert!(sigs.iter().any(|s| s.widget == b && s.kind == UiSignalKind::Hover(false)));
}

#[test]
fn scroll_to_brings_offscreen_child_into_view() {
    let mut be = FallbackBackend::new();
    let mut cx = UiBackendCx::new((400.0, 300.0), 1.0);
    be.init(&mut cx);
    let mut tree = UiTree::new();
    let l = tree.layer("root", Layer::fill(0));
    let s = tree.scroll(l).style(Style::new().width(200.0).height(100.0)).id();
    // Ten 50px children: the content is taller than the 100px viewport; the last child is
    // below it.
    let mut child = tree.container(s).style(Style::new().width(200.0).height(50.0)).id();
    for _ in 0..9 {
        child = tree.container(s).style(Style::new().width(200.0).height(50.0)).id();
    }
    let changes = tree.take_changes();
    be.sync(&tree, &changes, tree.theme(), &mut cx);
    assert_eq!(be.ui.scroll.get(&s).copied().unwrap_or((0.0, 0.0)).1, 0.0);

    let (_, sy, _, sh) = be.widget_rect(s).unwrap();
    let (_, cy0, _, ch) = be.widget_rect(child).unwrap();
    assert!(cy0 + ch > sy + sh, "the child should start off-screen");

    // Scroll the last child into view via the journal path.
    be.sync(&tree, &[UiChange::ScrollTo(child)], tree.theme(), &mut cx);
    let off = be.ui.scroll.get(&s).copied().unwrap_or((0.0, 0.0));
    assert!(off.1 > 0.0, "the scroll offset should have moved");

    let (_, cy, _, ch) = be.widget_rect(child).unwrap();
    assert!(cy >= sy && cy + ch <= sy + sh + 0.01, "the child is not in view: top {cy}, bottom {}, viewport [{sy}, {}]", cy + ch, sy + sh);
}
