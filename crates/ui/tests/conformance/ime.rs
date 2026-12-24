//! IME composition in text fields: it is not part of the value until committed, the keys belong
//! to the input method while it lasts, and the OS is told where the caret is.

use efeengine_core::input::{InputEventKind, NamedKey};
use efeengine_ui::UiSignalKind::{Changed, Focus, Submit};
use efeengine_ui::*;

use crate::harness::{H, Kind, both};

/// Two 220 px wide fields (padding 10 x 6), at y = 0 and 100.
fn fields(t: &mut UiTree) {
    let root = t.layer("l", Layer::top_left(0));
    let col = t.column(root).id();
    let cell = t.column(col).style(Style::new().height(Size::Px(100.0))).id();
    t.text_input(cell, "").key("name");
    t.text_input(col, "").key("other").password(true);
}

fn preedit(h: &mut H, text: &str) -> bool {
    let n = text.chars().count() as i32;
    h.send(InputEventKind::TextEditing { text: text.into(), cursor: n, len: 0 })
}

fn changed(key: &str, text: &str) -> (String, UiSignalKind) {
    (key.to_string(), Changed(UiValue::Text(text.to_string())))
}

fn a_composition_is_committed_or_cancelled(kind: Kind) {
    let mut h = H::new(kind, fields);
    h.tab();
    h.take();
    assert!(preedit(&mut h, "に"), "composition events are the UI's");
    assert!(preedit(&mut h, "にほ"));
    assert!(h.take().is_empty(), "nothing is typed yet");
    // Keys of the input method: no submit, no edit, no blur.
    for key in [NamedKey::Enter, NamedKey::Backspace, NamedKey::Escape] {
        assert_eq!(h.named(key), (true, true));
        assert!(h.take().is_empty(), "{key:?} acted during the composition");
    }
    // Commit: the IME ends the composition and sends the text.
    preedit(&mut h, "");
    h.send(InputEventKind::Text("日本".into()));
    assert_eq!(h.take(), [changed("name", "日本")]);
    h.named(NamedKey::Enter);
    assert_eq!(h.take(), [("name".to_string(), Submit("日本".into()))]);
    // Cancel: an empty composition and no text.
    preedit(&mut h, "ご");
    preedit(&mut h, "");
    assert!(h.take().is_empty());
    h.named(NamedKey::Backspace);
    assert_eq!(h.take(), [changed("name", "日")]);
}
both!(a_composition_is_committed_or_cancelled);

fn leaving_the_field_drops_the_composition(kind: Kind) {
    let mut h = H::new(kind, fields);
    h.tab();
    preedit(&mut h, "abc");
    h.tab();
    assert_eq!(h.take().last(), Some(&("other".to_string(), Focus(true))));
    h.named(NamedKey::Enter);
    assert_eq!(h.take(), [("other".to_string(), Submit(String::new()))]);
    h.shift_tab();
    h.take();
    h.named(NamedKey::Enter);
    assert_eq!(h.take(), [("name".to_string(), Submit(String::new()))], "the composition is gone");
}
both!(leaving_the_field_drops_the_composition);

/// The caret position the OS was last told, window px.
fn caret(h: &mut H, last: &mut (i32, i32)) -> i32 {
    if let Some(Some(a)) = h.text_input() {
        *last = (a.x + a.cursor, a.y);
    }
    last.0
}

fn the_candidate_window_follows_the_caret(kind: Kind) {
    for password in [false, true] {
        let mut h = H::new(kind, fields);
        h.tab();
        if password {
            h.tab();
        }
        let last = &mut (0, 0);
        let empty = caret(&mut h, last);
        assert!((9..=12).contains(&empty), "at the start of the field: {empty}");
        assert!(if password { last.1 >= 100 } else { last.1 < 40 }, "inside the field: {last:?}");
        h.send(InputEventKind::Text("MMMM".into()));
        let typed = caret(&mut h, last);
        assert!(typed > empty + 20, "after the text: {empty} -> {typed}");
        preedit(&mut h, "MMMM");
        let composing = caret(&mut h, last);
        assert!(composing > typed + 20, "after the composition: {typed} -> {composing}");
        preedit(&mut h, "");
        assert_eq!(caret(&mut h, last), typed);
        h.named(NamedKey::Home);
        assert_eq!(caret(&mut h, last), empty);
        // A composition longer than the field scrolls: the caret stays inside it.
        preedit(&mut h, &"M".repeat(60));
        let long = caret(&mut h, last);
        assert!((150..=232).contains(&long), "{long}");
    }
}
both!(the_candidate_window_follows_the_caret);
