//! A 1,000-row scroll list in the fallback backend: the cost counters that scrolling must keep
//! flat, and (`--ignored --nocapture`) the timings of the first frame, a scroll step and a rebuild.
#![cfg(feature = "fallback")]

use std::time::{Duration, Instant};

use efeengine_core::input::{InputEvent, InputEventKind, WheelUnit};
use efeengine_core::prelude::TextureHandle;
use efeengine_ui::fallback::FallbackBackend;
use efeengine_ui::*;

const ROWS: usize = 1000;

struct List {
    b: FallbackBackend,
    tree: UiTree,
    cx: UiBackendCx,
    title: WidgetId,
}

impl List {
    fn new(rows: usize) -> List {
        let mut tree = UiTree::new();
        let l = tree.layer("l", Layer::fill(0));
        let title = tree.text(l, "Inventory").id();
        let scroll = tree.scroll(l).style(Style::new().width(Size::Fill).height(Size::Px(500.0))).id();
        for i in 0..rows {
            let row = tree.container(scroll).style(Style::new().direction(Direction::Row).gap(8.0).padding(4.0)).id();
            tree.text(row, format!("Item {i:04}"));
            tree.text(row, "A fairly ordinary description of the item");
            tree.button(row, "Use");
        }
        let mut b = FallbackBackend::new();
        b.set_caret_blink(false);
        let mut cx = UiBackendCx::new((800.0, 600.0), 1.0);
        b.init(&mut cx);
        b.set_atlas_texture(TextureHandle { id: 777 });
        let mut list = List { b, tree, cx, title };
        list.sync();
        list
    }

    fn sync(&mut self) {
        let ch = self.tree.take_changes();
        let theme = self.tree.theme().clone();
        self.b.sync(&self.tree, &ch, &theme, &mut self.cx);
    }

    fn wheel(&mut self, lines: f32) {
        self.b.input(&InputEvent::new(InputEventKind::MouseWheel { delta: (0.0, lines), unit: WheelUnit::Line }));
    }

    fn hover(&mut self) {
        self.b.input(&InputEvent::new(InputEventKind::MouseMotion { pos: (200.0, 200.0), delta: (0.0, 0.0) }));
    }
}

#[test]
fn scrolling_does_not_lay_out_and_records_only_visible_rows() {
    let mut list = List::new(ROWS);
    list.b.prepare();
    list.hover();
    list.b.prepare();
    let (layouts, records) = list.b.counters();
    let verts = list.b.draw_list().vertices().len();
    for _ in 0..50 {
        list.wheel(-1.0);
        assert!(list.b.prepare());
    }
    assert_eq!(list.b.counters(), (layouts, records + 50));
    // As many vertices as a short list that just overflows the view, give or take a row.
    let mut short = List::new(40);
    short.b.prepare();
    short.hover();
    for _ in 0..3 {
        short.wheel(-1.0);
    }
    short.b.prepare();
    let short_verts = short.b.draw_list().vertices().len();
    assert!(list.b.draw_list().vertices().len() < short_verts * 3 / 2, "{verts} {short_verts}");
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

#[test]
#[ignore = "benchmark: run with --release -- --ignored --nocapture"]
fn bench_1000_rows() {
    let t = Instant::now();
    let mut list = List::new(ROWS);
    list.b.prepare();
    let first = t.elapsed();
    list.hover();
    list.b.prepare();
    let (mut input, mut paint) = (Vec::new(), Vec::new());
    for i in 0..400 {
        let t = Instant::now();
        list.wheel(if i < 200 { -3.0 } else { 3.0 });
        input.push(t.elapsed());
        let t = Instant::now();
        list.b.prepare();
        paint.push(t.elapsed());
    }
    let mut rebuild = Vec::new();
    for i in 0..10 {
        list.tree.set_text(list.title, format!("Inventory {i}"));
        let t = Instant::now();
        list.sync();
        list.b.prepare();
        rebuild.push(t.elapsed());
    }
    println!(
        "rows={ROWS} first_frame={first:?} scroll_input={:?} scroll_paint={:?} rebuild={:?}",
        median(input),
        median(paint),
        median(rebuild)
    );
}

#[test]
fn rebuilds_reuse_shaped_texts() {
    let mut list = List::new(200);
    list.b.prepare();
    let shaped = list.b.shaped_texts();
    // Every row is new to the model (a rebuild), but only the changed title is new text.
    list.tree.set_text(list.title, "Inventory (changed)");
    list.sync();
    list.b.prepare();
    let added = list.b.shaped_texts() - shaped;
    assert!((1..=3).contains(&added), "{added}");
    // The same rows built again with new ids shape nothing either.
    let before = list.b.shaped_texts();
    let l = list.tree.layer("again", Layer::fill(1));
    for i in 0..50 {
        let row = list.tree.container(l).style(Style::new().direction(Direction::Row).gap(8.0).padding(4.0)).id();
        list.tree.text(row, format!("Item {i:04}"));
    }
    list.sync();
    list.b.prepare();
    assert_eq!(list.b.shaped_texts(), before);
}
