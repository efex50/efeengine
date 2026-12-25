//! Score, round, coins left and best score; the pause button and the round banner.

use efeengine_core::prelude::*;
use efeengine_ui::view::*;
use efeengine_ui::{Align, Anchor, Color, Edges, Layer, Size, Style, TextAlign, column};

use crate::menu::{Msg, add, words};
use crate::session::{SafeInsets, Screen, Session, insets};
use crate::settings::Settings;
use crate::touch::Stick;

/// Minimum pause-button side in logical pixels on touch devices.
pub const TOUCH_BUTTON_HEIGHT: f32 = 48.0;

#[cfg(target_os = "android")]
const PAUSE_TOP: f32 = 10.0;
// below the page's fullscreen button on web (and kept matching on desktop)
#[cfg(not(target_os = "android"))]
const PAUSE_TOP: f32 = 58.0;

/// Padding that keeps the HUD clear of `insets` (`[left, top, right, bottom]`).
pub fn hud_padding(insets: [f32; 4]) -> Edges {
    Edges::new(insets[1] + 10.0, 0.0, 0.0, insets[0] + 10.0)
}

/// Padding that keeps the pause button clear of `insets` (`[left, top, right, bottom]`).
pub fn pause_padding(insets: [f32; 4]) -> Edges {
    Edges::new(insets[1] + PAUSE_TOP, insets[2] + 10.0, 0.0, 0.0)
}

/// Padding that keeps the round banner clear of `insets` (`[left, top, right, bottom]`).
pub fn banner_padding(insets: [f32; 4]) -> Edges {
    Edges::new(insets[1] + 130.0, insets[2], 0.0, insets[0])
}

fn hud(cx: &ViewCx) -> El<Msg> {
    let w = words(cx);
    let safe = cx.res::<SafeInsets>().map_or([0.0; 4], |i| i.0);
    let Some(s) = cx.res::<Session>() else { return column![] };
    let best = cx.res::<Settings>().map_or(0, |s| s.best);
    let panel = column![
        text(format!("{}: {}", w.score, s.sim.score)).key("score").font_size(22.0).bold(true),
        text(format!("{}: {}  ·  {}: {}", w.round, s.sim.round, w.coins, s.sim.coins.len())).key("round").font_size(14.0),
        text(format!("{}: {}", w.best, best)).class("muted").key("best").font_size(14.0),
    ]
    .class("panel")
    .gap(2.0)
    .style(Style::new().padding(10.0).opacity(0.85));
    container().padding(hud_padding(safe)).child(panel)
}

fn pause_button(cx: &ViewCx) -> El<Msg> {
    let safe = cx.res::<SafeInsets>().map_or([0.0; 4], |i| i.0);
    let touch = cx.res::<Stick>().is_some_and(|s| s.visible);
    let mut b = button(words(cx).pause).key("button").on_click(Msg::Pause).style(Style::new().opacity(0.85));
    if touch {
        b = b.padding(Edges::symmetric(20.0, 12.0)).min_width(TOUCH_BUTTON_HEIGHT).min_height(TOUCH_BUTTON_HEIGHT);
    }
    container().padding(pause_padding(safe)).child(b)
}

fn banner(cx: &ViewCx) -> El<Msg> {
    let w = words(cx);
    let safe = cx.res::<SafeInsets>().map_or([0.0; 4], |i| i.0);
    let shown = cx.res::<Session>().and_then(|s| s.banner.filter(|_| s.screen == Screen::Playing));
    let label = shown.map_or(String::new(), |(round, _)| format!("{} {round}", w.round));
    let panel = column![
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
    .width(Size::Px(220.0));
    container().padding(banner_padding(safe)).visible(shown.is_some()).child(panel)
}

fn sync_insets(cx: &mut Ctx<'_>) {
    let now = insets(cx);
    if let Some(stored) = cx.resources.get_mut::<SafeInsets>()
        && stored.0 != now
    {
        stored.0 = now;
    }
}

pub(crate) fn setup(engine: &mut Engine, start: Screen) {
    engine.insert_resource(SafeInsets::default());
    engine.add_system(Stage::PreUpdate, sync_insets).order(order::EARLY).name("coin_dash_3d_insets");
    add(engine, UiView::with("hud", hud).layer(Layer::top_left(10)).enabled(start != Screen::Main));
    add(engine, UiView::with("pause_button", pause_button).layer(Layer::anchored(11, Anchor::TopRight)).enabled(start == Screen::Playing));
    add(engine, UiView::with("banner", banner).layer(Layer::anchored(12, Anchor::Top)));
}
