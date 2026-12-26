//! Hebrew and Arabic with the bundled Inter, which has neither: the glyphs are its missing-glyph
//! boxes, but the direction runs, clusters and visual order are the ones of real text. The
//! ligature case needs a real Arabic face and uses an installed one when there is one.

use std::sync::Arc;

use super::*;
use crate::fallback::text::{TextCell, TextSpec, TextSystem};
use crate::style::{FontId, TextAlign};

fn shape_with(ts: &mut TextSystem, text: &str, font: Option<FontId>) -> (TextCell, f32) {
    let spec = TextSpec { text: text.into(), size: 20.0, font, bold: false, align: TextAlign::Start, wrap: false };
    let mut cell = TextCell::new();
    let (w, _) = ts.layout(&mut cell, &spec, None);
    (cell, w)
}

fn boundaries_of(t: &str) -> Vec<usize> {
    t.grapheme_indices(true).map(|(i, _)| i).chain([t.len()]).collect()
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

/// Every caret position is inside the line and a hit on it lands on the same spot.
fn round_trips(buf: &Buffer, text: &str, width: f32) {
    for i in boundaries_of(text) {
        let x = caret_x(buf, i);
        assert!((-0.01..=width + 0.01).contains(&x), "{text:?}@{i}: {x} outside 0..{width}");
        let back = offset_at(buf, x);
        assert!(close(caret_x(buf, back), x), "{text:?}@{i}: x {x} hit {back} at {}", caret_x(buf, back));
    }
}

#[test]
fn hebrew_runs_from_right_to_left() {
    let mut ts = TextSystem::new(false);
    let t = "שלום";
    let (cell, w) = shape_with(&mut ts, t, None);
    let buf = &cell.buffer;
    assert!(is_rtl(buf));
    let xs: Vec<f32> = boundaries_of(t).iter().map(|&i| caret_x(buf, i)).collect();
    assert!(close(xs[0], w) && close(xs[4], 0.0), "{xs:?} width {w}");
    assert!(xs.windows(2).all(|p| p[0] > p[1]), "{xs:?}");
    assert_eq!(offset_at(buf, w + 50.0), 0, "right of the line is its start");
    assert_eq!(offset_at(buf, -50.0), t.len());
    round_trips(buf, t, w);
    // The first two letters are the right half.
    let r = range_rects(buf, 0, 4);
    assert_eq!(r.len(), 1);
    assert!(close(r[0].0, xs[2]) && close(r[0].0 + r[0].1, w), "{r:?} {xs:?}");
}

#[test]
fn mixed_direction_carets_hits_and_split_selection() {
    let mut ts = TextSystem::new(false);
    for t in ["abc שלום def", "abc مرحبا 123 def", "שלום abc עולם", "a ש"] {
        let (cell, w) = shape_with(&mut ts, t, None);
        round_trips(&cell.buffer, t, w);
        let all = range_rects(&cell.buffer, 0, t.len());
        assert_eq!(all.len(), 1, "{t:?}: {all:?}");
        assert!(close(all[0].1, w), "{t:?}: {all:?} {w}");
    }
    let t = "abc שלום def";
    let (cell, w) = shape_with(&mut ts, t, None);
    let buf = &cell.buffer;
    assert!(!is_rtl(buf));
    assert!(close(caret_x(buf, 0), 0.0) && close(caret_x(buf, t.len()), w));
    // Inside the Hebrew word the caret moves left as the offset grows.
    let heb = [6, 8, 10].map(|i| caret_x(buf, i));
    assert!(heb[0] > heb[1] && heb[1] > heb[2], "{heb:?}");
    // "c " and the first Hebrew letter: the letter sits at the far side of its word.
    let r = range_rects(buf, 2, 6);
    assert_eq!(r.len(), 2, "{r:?}");
    assert!(r[0].0 + r[0].1 < r[1].0, "{r:?}");
}

#[test]
fn marks_stay_with_their_letter() {
    let mut ts = TextSystem::new(false);
    // Shin with a vowel point, then lamed: two graphemes, three chars.
    let t = "שָל";
    let (cell, w) = shape_with(&mut ts, t, None);
    assert_eq!(boundaries_of(t), [0, 4, 6]);
    assert!(close(caret_x(&cell.buffer, 0), w));
    round_trips(&cell.buffer, t, w);
    assert_eq!(range_rects(&cell.buffer, 0, 4).len(), 1);
}

#[test]
fn ligature_is_split_between_its_letters() {
    let font = ["/usr/share/fonts/google-droid-sans-fonts/DroidKufi-Regular.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"]
        .iter()
        .find_map(|p| std::fs::read(p).ok());
    let Some(bytes) = font else {
        eprintln!("skipped: no Arabic font installed");
        return;
    };
    let mut ts = TextSystem::new(false);
    ts.load_font(FontId(0), &Arc::from(bytes)).expect("face");
    // Lam + alef: one glyph cluster for two letters.
    let t = "لا";
    let (cell, w) = shape_with(&mut ts, t, Some(FontId(0)));
    let glyphs = cell.buffer.layout_runs().next().unwrap().glyphs;
    let (a, mid, b) = (caret_x(&cell.buffer, 0), caret_x(&cell.buffer, 2), caret_x(&cell.buffer, 4));
    eprintln!("lam-alef: {} glyph(s), carets {a} {mid} {b}", glyphs.len());
    assert!(a > mid && mid > b, "{a} {mid} {b}");
    round_trips(&cell.buffer, t, w);
    let word = "سلام عليكم";
    let (cell, w) = shape_with(&mut ts, word, Some(FontId(0)));
    round_trips(&cell.buffer, word, w);
}
