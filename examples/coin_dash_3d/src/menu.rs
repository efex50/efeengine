//! Main menu and pause menu, and what opens and closes them.

use efeengine_core::input::{GamepadButton, InputEventKind, WindowEvent};
use efeengine_core::prelude::*;
use efeengine_ui::view::*;
use efeengine_ui::{Align, Color, Justify, Layer, Size, Style, TextAlign, UiViews, column};

use crate::session::{Screen, Session, play};
use crate::settings::Settings;
use crate::text::Words;
use crate::touch::Stick;

/// What the buttons send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Msg {
    Play,
    Resume,
    Pause,
    MainMenu,
    ToggleSound,
}

pub(crate) fn words(cx: &ViewCx) -> &'static Words {
    cx.res::<Session>().map(|s| s.lang).unwrap_or_default().words()
}

/// A centred column on a dark backdrop that fills the window.
fn screen(title: &str, body: El<Msg>) -> El<Msg> {
    container()
        .width(Size::Fill)
        .height(Size::Fill)
        .align(Align::Center)
        .justify(Justify::Center)
        .background(Color::rgba(0.02, 0.04, 0.08, 0.55))
        .child(
            column![text(title).class("title").key("title").width(Size::Fill).text_align(TextAlign::Center), body]
                .class("panel")
                .gap(12.0)
                .align(Align::Center)
                .style(Style::new().width(Size::Px(300.0))),
        )
}

fn wide(b: El<Msg>) -> El<Msg> {
    b.width(Size::Fill).text_align(TextAlign::Center)
}

fn sound_button(cx: &ViewCx) -> El<Msg> {
    let w = words(cx);
    let on = cx.res::<Settings>().is_none_or(|s| s.sound);
    wide(button(if on { w.sound_on } else { w.sound_off }).key("sound").on_click(Msg::ToggleSound))
}

fn main_menu(cx: &ViewCx) -> El<Msg> {
    let w = words(cx);
    let how = if cx.res::<Stick>().is_some_and(|s| s.visible) { w.how_touch } else { w.how };
    screen(
        w.title,
        column![
            wide(button(w.play).key("play").on_click(Msg::Play)),
            sound_button(cx),
            text(how).class("muted").key("how").width(Size::Fill).text_align(TextAlign::Center),
        ]
        .gap(10.0)
        .width(Size::Fill),
    )
}

fn pause_menu(cx: &ViewCx) -> El<Msg> {
    let w = words(cx);
    screen(
        w.paused,
        column![
            wide(button(w.resume).key("resume").on_click(Msg::Resume)),
            sound_button(cx),
            wide(button(w.main_menu).key("main").on_click(Msg::MainMenu)),
        ]
        .gap(10.0)
        .width(Size::Fill),
    )
}

/// Handle the Android Back key on `session`; returns `true` when the game should quit.
pub fn handle_back(session: &mut Session) -> bool {
    match session.screen {
        Screen::Playing => {
            session.screen = Screen::Paused;
            false
        }
        Screen::Paused => {
            session.screen = Screen::Main;
            session.reset();
            false
        }
        Screen::Main => true,
    }
}

/// The window lost the player's eyes: another window, another tab, minimised.
pub(crate) fn lost_focus(cx: &Ctx<'_>) -> bool {
    cx.input.events().iter().any(|e| matches!(e.kind, InputEventKind::Window(WindowEvent::Focused(false) | WindowEvent::Hidden(true))))
}

fn update(cx: &mut Ctx<'_>) {
    let msgs: Vec<Msg> = cx.events::<Msg>().iter().copied().collect();
    let raw = |k| cx.input.just_pressed(k);
    let pad = |b| cx.gamepads.pads().any(|p| p.just_pressed(b));
    let back = !cfg!(target_arch = "wasm32") && raw(KeyCode::BrowserBack);
    let toggle = raw(KeyCode::Escape) || raw(KeyCode::P) || pad(GamepadButton::Start);
    let confirm = raw(KeyCode::Enter) || raw(KeyCode::Space) || pad(GamepadButton::South);
    let lost = lost_focus(cx);
    let Some(session) = cx.resources.get_mut::<Session>() else { return };
    let before = session.screen;
    let mut sound = false;
    let mut quit = false;
    for &msg in &msgs {
        match msg {
            Msg::Play | Msg::Resume => session.screen = Screen::Playing,
            Msg::Pause => session.screen = Screen::Paused,
            Msg::MainMenu => {
                session.screen = Screen::Main;
                session.reset();
            }
            Msg::ToggleSound => sound = !sound,
        }
    }
    if back {
        quit = handle_back(session);
    } else if toggle {
        session.screen = match session.screen {
            Screen::Playing => Screen::Paused,
            Screen::Paused => Screen::Playing,
            Screen::Main => Screen::Main,
        };
    } else if confirm && session.screen != Screen::Playing {
        session.screen = Screen::Playing;
    }
    // a test run goes on without anyone looking
    if lost && !session.autoplay && session.screen == Screen::Playing {
        session.screen = Screen::Paused;
    }
    let now = session.screen;
    if now != before {
        global_info(&format!("[coin_dash_3d] screen {now:?}"));
    }
    if quit {
        cx.commands.quit();
    }
    if sound && let Some(settings) = cx.resources.get_mut::<Settings>() {
        settings.toggle_sound();
    }
    if !msgs.is_empty() {
        play(cx, |s| s.click);
    }
    if let Some(views) = cx.resources.get_mut::<UiViews>() {
        views.set_enabled("main_menu", now == Screen::Main);
        views.set_enabled("pause", now == Screen::Paused);
        views.set_enabled("hud", now != Screen::Main);
        views.set_enabled("pause_button", now == Screen::Playing);
    }
}

pub(crate) fn setup(engine: &mut Engine, start: Screen) {
    let modal = Layer::fill(30).modal();
    add(engine, UiView::with("main_menu", main_menu).layer(modal).enabled(start == Screen::Main));
    add(engine, UiView::with("pause", pause_menu).layer(modal).enabled(false));
    engine.add_system(Stage::Update, update).order(order::EARLY).name("coin_dash_3d_menu");
}

/// Register a view; a refused one is logged and the game goes on.
pub(crate) fn add(engine: &mut Engine, view: UiView<Msg>) {
    if let Err(error) = engine.add_plugin(view) {
        global_error(&format!("[coin_dash_3d] ui: {error}"));
    }
}
