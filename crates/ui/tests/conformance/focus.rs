//! Keyboard focus of buttons, checkboxes, sliders and text fields.

use efeengine_core::input::{ElementState, InputEventKind, Key, KeyCode, Modifiers, NamedKey};
use efeengine_ui::UiSignalKind::{Changed, Click, Focus};
use efeengine_ui::*;

use crate::harness::{H, Kind, both};

/// Six 200 x 40 cells at y = 0, 50, 100, ...: a button, a checkbox, a slider, a disabled
/// button, a text field and a second button. The cells keep the positions the same on both
/// backends (iced gives checkboxes and text fields their own height).
fn form(t: &mut UiTree) {
    let root = t.layer("l", Layer::top_left(0));
    let col = t.column(root).style(Style::new().gap(10.0)).id();
    let size = Style::new().width(Size::Px(200.0)).height(Size::Px(40.0));
    let cell = |t: &mut UiTree| t.column(col).style(size).id();
    let c = cell(t);
    t.button(c, "Play").key("play").style(size);
    let c = cell(t);
    t.checkbox(c, "Fullscreen", false).key("full");
    let c = cell(t);
    t.slider(c, 0.0..=10.0, 5.0).key("volume").step(1.0).style(size);
    let c = cell(t);
    t.button(c, "Off").key("off").enabled(false).style(size);
    let c = cell(t);
    t.text_input(c, "").key("name");
    let c = cell(t);
    t.button(c, "Quit").key("quit").style(size);
}

const PLAY: (f32, f32) = (100.0, 10.0);
const VOLUME: (f32, f32) = (100.0, 120.0);
const OFF: (f32, f32) = (100.0, 160.0);
const NAME: (f32, f32) = (100.0, 210.0);

fn s(key: &str, kind: UiSignalKind) -> (String, UiSignalKind) {
    (key.to_string(), kind)
}

fn focus(from: &str, to: &str) -> Vec<(String, UiSignalKind)> {
    vec![s(from, Focus(false)), s(to, Focus(true))]
}

fn tab_and_shift_tab_walk_the_enabled_widgets(kind: Kind) {
    let mut h = H::new(kind, form);
    h.tab();
    assert_eq!(h.take(), [s("play", Focus(true))]);
    for (from, to) in [("play", "full"), ("full", "volume"), ("volume", "name"), ("name", "quit"), ("quit", "play")] {
        h.tab();
        assert_eq!(h.take(), focus(from, to));
    }
    h.shift_tab();
    assert_eq!(h.take(), focus("play", "quit"));
    h.shift_tab();
    assert_eq!(h.take(), focus("quit", "name"));
    assert_eq!(h.named(NamedKey::Escape), (true, true));
    assert_eq!(h.take(), [s("name", Focus(false))]);
    h.shift_tab();
    assert_eq!(h.take(), [s("quit", Focus(true))], "Shift+Tab without a focus starts at the end");
}
both!(tab_and_shift_tab_walk_the_enabled_widgets);

fn enter_and_space_activate_like_a_click(kind: Kind) {
    let mut h = H::new(kind, form);
    h.click_at(PLAY.0, PLAY.1);
    assert_eq!(h.take(), [s("play", Click)], "a click gives a button no focus");

    h.tab();
    h.take();
    for key in [NamedKey::Enter, NamedKey::Space] {
        assert_eq!(h.named(key), (true, true), "the game must not see {key:?}");
        assert_eq!(h.take(), [s("play", Click)]);
    }
    // A held key clicks once.
    let down = |repeat| InputEventKind::key(KeyCode::Enter, Key::Named(NamedKey::Enter), ElementState::Pressed, repeat, Modifiers::NONE);
    h.send(down(false));
    h.send(down(true));
    assert_eq!(h.take(), [s("play", Click)]);

    h.tab();
    h.take();
    h.named(NamedKey::Space);
    assert_eq!(h.take(), [s("full", Changed(UiValue::Bool(true)))]);
    h.named(NamedKey::Enter);
    assert_eq!(h.take(), [s("full", Changed(UiValue::Bool(false)))]);
}
both!(enter_and_space_activate_like_a_click);

fn the_game_keeps_the_keys_the_ui_does_not_use(kind: Kind) {
    let mut h = H::new(kind, form);
    assert_eq!(h.named(NamedKey::Enter), (false, false));
    h.tab();
    h.take();
    assert!(!h.captures_keyboard(), "a focused button does not take the keyboard");
    assert_eq!(h.key_with(Key::Character("w".into()), KeyCode::W, Modifiers::NONE), (false, false));
    assert_eq!(h.named(NamedKey::ArrowLeft), (false, false));
    assert!(h.take().is_empty());
}
both!(the_game_keeps_the_keys_the_ui_does_not_use);

fn arrows_home_and_end_move_a_focused_slider(kind: Kind) {
    let mut h = H::new(kind, form);
    for _ in 0..3 {
        h.tab();
    }
    h.take();
    let value = |v| vec![s("volume", Changed(UiValue::F32(v)))];
    for (key, v) in [
        (NamedKey::ArrowRight, 6.0),
        (NamedKey::ArrowUp, 7.0),
        (NamedKey::ArrowLeft, 6.0),
        (NamedKey::ArrowDown, 5.0),
        (NamedKey::Home, 0.0),
        (NamedKey::End, 10.0),
    ] {
        assert_eq!(h.named(key), (true, true));
        assert_eq!(h.take(), value(v), "{key:?}");
    }
    h.named(NamedKey::End);
    assert!(h.take().is_empty(), "no change at the end");
}
both!(arrows_home_and_end_move_a_focused_slider);

fn clicks_move_the_focus(kind: Kind) {
    let mut h = H::new(kind, form);
    h.click_at(VOLUME.0, VOLUME.1);
    assert_eq!(h.take(), [s("volume", Focus(true))], "a press in the middle leaves the value at 5");
    h.click_at(NAME.0, NAME.1);
    assert_eq!(h.take(), focus("volume", "name"));
    assert!(h.captures_keyboard());
    h.click_at(PLAY.0, PLAY.1);
    assert_eq!(h.take(), [s("name", Focus(false)), s("play", Click)]);
    h.tab();
    h.take();
    // A press on a disabled widget or on nothing drops the focus.
    h.click_at(OFF.0, OFF.1);
    assert_eq!(h.take(), [s("play", Focus(false))]);
    h.tab();
    h.take();
    h.click_at(500.0, 400.0);
    assert_eq!(h.take(), [s("play", Focus(false))]);
}
both!(clicks_move_the_focus);

fn focus_is_lost_when_the_widget_is_disabled_hidden_or_covered(kind: Kind) {
    let mut h = H::new(kind, form);
    let by_key = |h: &H, k: &str| h.tree.find(k).expect("widget");
    h.tab();
    h.take();
    let play = by_key(&h, "play");
    h.tree.set_enabled(play, false);
    h.sync();
    assert_eq!(h.take(), [s("play", Focus(false))]);
    assert_eq!(h.named(NamedKey::Enter), (false, false));
    h.tree.set_enabled(play, true);
    h.sync();
    assert!(h.take().is_empty(), "enabling it again does not focus it");

    h.tab();
    h.tab();
    h.take();
    let full = by_key(&h, "full");
    h.tree.set_visible(full, false);
    h.sync();
    assert_eq!(h.take(), [s("full", Focus(false))]);
    h.named(NamedKey::Space);
    assert!(h.take().is_empty());

    // A text field: the keyboard goes back to the game.
    h.click_at(NAME.0, NAME.1);
    h.take();
    assert!(h.captures_keyboard());
    let name = by_key(&h, "name");
    h.tree.set_enabled(name, false);
    h.sync();
    assert_eq!(h.take(), [s("name", Focus(false))]);
    assert!(!h.captures_keyboard());
    h.send(InputEventKind::Text("x".into()));
    assert!(h.take().is_empty());

    h.tab();
    h.take();
    let modal = h.tree.layer("modal", Layer::centered(5).modal());
    h.tree.button(modal, "ok").key("ok");
    h.sync();
    assert_eq!(h.take(), [s("play", Focus(false))]);
    h.tab();
    h.tab();
    assert_eq!(h.take(), [s("ok", Focus(true))], "Tab stays inside the modal layer");
}
both!(focus_is_lost_when_the_widget_is_disabled_hidden_or_covered);

fn a_text_field_still_types_and_submits(kind: Kind) {
    let mut h = H::new(kind, form);
    for _ in 0..4 {
        h.tab();
    }
    h.take();
    assert!(h.captures_keyboard());
    assert!(h.send(InputEventKind::Text("ab".into())));
    assert_eq!(h.take(), [s("name", Changed(UiValue::Text("ab".into())))]);
    assert_eq!(h.named(NamedKey::Backspace), (true, true));
    assert_eq!(h.take(), [s("name", Changed(UiValue::Text("a".into())))]);
    assert_eq!(h.key_with(Key::Character("w".into()), KeyCode::W, Modifiers::NONE), (true, true));
    h.named(NamedKey::Enter);
    assert_eq!(h.take(), [s("name", UiSignalKind::Submit("a".into()))]);
}
both!(a_text_field_still_types_and_submits);

fn keyboard_focus_scrolls_into_view(kind: Kind) {
    let size = Style::new().width(Size::Px(200.0)).height(Size::Px(40.0));
    let mut h = H::new(kind, |t| {
        let root = t.layer("l", Layer::top_left(0));
        let scroll = t.scroll(root).style(size.gap(0.0)).id();
        for key in ["a", "b", "c"] {
            t.button(scroll, key).key(key).style(size);
        }
    });
    for _ in 0..3 {
        h.tab();
    }
    h.take();
    h.click_at(100.0, 20.0);
    assert!(h.take().contains(&s("c", Click)));
}
both!(keyboard_focus_scrolls_into_view);

fn typing_after_tab_goes_to_the_end_of_the_text(kind: Kind) {
    for password in [false, true] {
        let mut h = H::new(kind, |t| {
            let root = t.layer("l", Layer::top_left(0));
            t.text_input(root, "Hello").key("name").password(password);
        });
        h.tab();
        h.take();
        h.send(InputEventKind::Text("!".into()));
        assert_eq!(h.take(), [s("name", Changed(UiValue::Text("Hello!".into())))]);
        h.named(NamedKey::Home);
        h.named(NamedKey::Escape);
        h.take();
        h.tab();
        h.take();
        h.send(InputEventKind::Text(">".into()));
        assert_eq!(h.take(), [s("name", Changed(UiValue::Text(">Hello!".into())))], "a placed caret stays");
    }
}
both!(typing_after_tab_goes_to_the_end_of_the_text);
