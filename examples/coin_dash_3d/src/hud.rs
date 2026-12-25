//! Score, round, coins left and best score; the pause button and the round banner.

use efeengine_core::prelude::*;
use efeengine_ui::view::*;
use efeengine_ui::{Align, Anchor, Color, Layer, Size, Style, TextAlign, column};

use crate::menu::{Msg, add, words};
use crate::session::{Screen, Session};
use crate::settings::Settings;

fn hud(cx: &ViewCx) -> El<Msg> {
    let w = words(cx);
    let Some(s) = cx.res::<Session>() else { return column![] };
    let best = cx.res::<Settings>().map_or(0, |s| s.best);
    column![
        text(format!("{}: {}", w.score, s.sim.score)).key("score").font_size(22.0).bold(true),
        text(format!("{}: {}  ·  {}: {}", w.round, s.sim.round, w.coins, s.sim.coins.len())).key("round").font_size(14.0),
        text(format!("{}: {}", w.best, best)).class("muted").key("best").font_size(14.0),
    ]
    .class("panel")
    .gap(2.0)
    .style(Style::new().padding(10.0).opacity(0.85))
}

fn pause_button(cx: &ViewCx) -> El<Msg> {
    button(words(cx).pause).key("button").on_click(Msg::Pause).style(Style::new().opacity(0.85))
}

fn banner(cx: &ViewCx) -> El<Msg> {
    let w = words(cx);
    let shown = cx.res::<Session>().and_then(|s| s.banner.filter(|_| s.screen == Screen::Playing));
    let label = shown.map_or(String::new(), |(round, _)| format!("{} {round}", w.round));
    column![
        text(label)
            .key("text")
            .font_size(34.0)
            .bold(true)
            .width(Size::Fill)
            .text_align(TextAlign::Center)
            .text_color(Color::rgba(1.0, 0.86, 0.25, 1.0)),
    ]
    .class("panel")
    .align(Align::Center)
    .width(Size::Px(220.0))
    .visible(shown.is_some())
}

pub(crate) fn setup(engine: &mut Engine, start: Screen) {
    add(engine, UiView::with("hud", hud).layer(Layer::top_left(10).offset(10.0, 10.0)).enabled(start != Screen::Main));
    // below the page's fullscreen button
    let corner = Layer::anchored(11, Anchor::TopRight).offset(10.0, 58.0);
    add(engine, UiView::with("pause_button", pause_button).layer(corner).enabled(start == Screen::Playing));
    add(engine, UiView::with("banner", banner).layer(Layer::anchored(12, Anchor::Top).offset(0.0, 130.0)));
}
