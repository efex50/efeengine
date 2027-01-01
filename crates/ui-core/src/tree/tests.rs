//! Unit tests for `UiTree`.

use super::store::UiTree;
use crate::id::WidgetId;

use crate::{Layer, UiChange};

fn tree() -> (UiTree, WidgetId) {
    let mut ui = UiTree::new();
    let root = ui.layer("root", Layer::fill(0));
    ui.take_changes();
    (ui, root)
}

#[test]
fn scroll_to_key_and_into_view_push_scroll_to() {
    let (mut ui, root) = tree();
    let a = ui.button(root, "a").key("item/a").id();
    let b = ui.button(root, "b").id();
    ui.take_changes();

    assert!(ui.scroll_to_key("item/a"));
    assert_eq!(ui.changes(), &[UiChange::ScrollTo(a)]);

    assert!(ui.scroll_into_view(b));
    assert_eq!(ui.changes(), &[UiChange::ScrollTo(a), UiChange::ScrollTo(b)]);
}

#[test]
fn scroll_into_view_rejects_dead_nodes() {
    let (mut ui, root) = tree();
    let a = ui.button(root, "a").id();
    ui.remove(a);
    ui.take_changes();
    assert!(!ui.scroll_into_view(a));
    assert!(ui.changes().is_empty());
}

#[test]
fn scroll_to_key_unknown_key_is_false() {
    let (mut ui, _) = tree();
    assert!(!ui.scroll_to_key("nope"));
    assert!(ui.changes().is_empty());
}

#[test]
fn scroll_to_after_created_keeps_order() {
    let (mut ui, root) = tree();
    let a = ui.button(root, "a").key("k").id();
    // Created first, then the scroll command: the ScrollTo entry is not coalesced away.
    assert!(ui.scroll_to_key("k"));
    assert_eq!(ui.changes(), &[UiChange::Created(a), UiChange::ScrollTo(a)]);
}

#[test]
fn scroll_to_entry_is_dropped_on_removal() {
    let (mut ui, root) = tree();
    let a = ui.button(root, "a").id();
    ui.take_changes();
    ui.scroll_into_view(a);
    ui.remove(a);
    assert_eq!(ui.take_changes(), vec![UiChange::Removed(a)]);
}
