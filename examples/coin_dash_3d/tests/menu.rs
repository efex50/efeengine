//! The menus and the whole game through `UiTest` (headless backend).

use coin_dash_3d::settings::Settings;
use coin_dash_3d::text::Lang;
use coin_dash_3d::view::View;
use coin_dash_3d::{Controls, Screen, Session, setup};
use efeengine_core::input::{InputEvent, InputEventKind, TouchPhase, WindowEvent};
use efeengine_core::prelude::*;
use efeengine_ui::UiTest;

fn game(controls: Controls) -> UiTest {
    let controls = Controls { lang: controls.lang.or(Some(Lang::En)), ..controls };
    UiTest::new(|e| setup(e, &controls))
}

fn send(t: &mut UiTest, kind: InputEventKind) {
    t.engine.inject(InputEvent::new(kind));
}

fn tap(t: &mut UiTest, k: KeyCode) {
    send(t, InputEventKind::key_pressed(k));
    t.step(1);
    send(t, InputEventKind::key_released(k));
    t.step(1);
}

fn visible(t: &UiTest, layer: &str) -> bool {
    // a view that was never enabled has no layer yet
    t.ui().find(layer).is_some_and(|id| t.ui().visible(id).unwrap())
}

fn player(t: &UiTest) -> Vec2 {
    t.resource::<Session>().sim.player.pos
}

#[test]
fn starts_on_the_menu_with_the_game_frozen() {
    let mut t = game(Controls::default());
    t.step(2);
    assert_eq!(t.resource::<Session>().screen, Screen::Main);
    assert!(visible(&t, "main_menu") && !visible(&t, "pause") && !visible(&t, "hud"));
    assert!(t.capture().keyboard && t.capture().pointer);
    assert_eq!(t.text("main_menu/title"), "Coin Dash 3D");
    let enemy = t.resource::<Session>().sim.enemies[0].pos();
    send(&mut t, InputEventKind::key_pressed(KeyCode::D));
    t.step(60);
    assert_eq!(player(&t), Vec2::ZERO);
    assert_eq!(t.resource::<Session>().sim.enemies[0].pos(), enemy);
}

#[test]
fn play_pause_and_back_to_the_menu() {
    let mut t = game(Controls::default());
    t.step(2);
    t.click("main_menu/play");
    t.step(3);
    assert!(!visible(&t, "main_menu") && visible(&t, "hud") && !t.capture().keyboard);
    assert!(t.text("hud/score").starts_with("Score: 0"), "{}", t.text("hud/score"));
    assert!(t.text("hud/round").contains("Coins left: 5"));
    send(&mut t, InputEventKind::key_pressed(KeyCode::D));
    t.step(30);
    assert!(player(&t).x > 1.5, "walks with D: {}", player(&t));
    for key in [KeyCode::Escape, KeyCode::P] {
        tap(&mut t, key);
        assert_eq!(t.resource::<Session>().screen, Screen::Paused);
        t.step(2);
        let at = player(&t);
        t.step(20);
        assert_eq!(player(&t), at, "frozen");
        assert!(visible(&t, "pause"));
        tap(&mut t, key);
        assert_eq!(t.resource::<Session>().screen, Screen::Playing);
    }
    t.step(2);
    t.click("pause_button/button");
    t.step(3);
    t.click("pause/resume");
    t.step(3);
    assert_eq!(t.resource::<Session>().screen, Screen::Playing);
    tap(&mut t, KeyCode::Escape);
    t.click("pause/main");
    t.step(3);
    assert!(visible(&t, "main_menu"));
    assert_eq!(player(&t), Vec2::ZERO, "a new game");
}

#[test]
fn losing_focus_pauses() {
    let mut t = game(Controls::default());
    t.step(2);
    t.click("main_menu/play");
    t.step(2);
    send(&mut t, InputEventKind::Window(WindowEvent::Focused(false)));
    t.step(2);
    assert_eq!(t.resource::<Session>().screen, Screen::Paused);
}

#[test]
fn the_sound_switch_and_turkish() {
    let mut t = game(Controls { lang: Some(Lang::Tr), ..Controls::default() });
    t.step(2);
    assert_eq!(t.text("main_menu/play"), "Oyna");
    assert_eq!(t.text("main_menu/sound"), "Ses: Açık");
    t.click("main_menu/sound");
    t.step(3);
    assert!(!t.resource::<Settings>().sound);
    assert_eq!(t.text("main_menu/sound"), "Ses: Kapalı");
    assert_eq!(Lang::from_tag("tr_TR.UTF-8"), Lang::Tr);
    assert_eq!(Lang::from_tag("en-US"), Lang::En);
}

#[test]
fn a_finger_walks_the_player() {
    let mut t = game(Controls::default());
    t.step(2);
    t.click("main_menu/play");
    t.step(2);
    let (w, h) = (800.0, 600.0);
    send(&mut t, InputEventKind::Window(WindowEvent::Resized { width: w as u32, height: h as u32 }));
    t.step(1);
    let start = (w / 2.0, h * 0.8);
    send(&mut t, InputEventKind::Touch { id: 1, phase: TouchPhase::Started, pos: start });
    t.step(1);
    send(&mut t, InputEventKind::Touch { id: 1, phase: TouchPhase::Moved, pos: (start.0 - 80.0, start.1) });
    t.step(30);
    assert!(player(&t).x < -1.5, "{}", player(&t));
    send(&mut t, InputEventKind::Touch { id: 1, phase: TouchPhase::Ended, pos: start });
    t.step(30);
    let at = player(&t);
    t.step(10);
    assert!(player(&t).distance(at) < 0.01);
}

#[test]
fn autoplay_reaches_round_two_and_the_view_follows() {
    let mut t = game(Controls { autoplay: true, ..Controls::default() });
    for _ in 0..60 {
        t.step(60);
        if t.resource::<Session>().sim.round >= 2 {
            break;
        }
    }
    assert!(t.resource::<Session>().sim.round >= 2);
    t.step(2);
    let coins = t.resource::<Session>().sim.coins.len();
    assert_eq!(t.resource::<View>().coins.len(), coins);
    assert_eq!(t.resource::<Settings>().best, 0, "the bot sets no record");
}

#[test]
fn back_key_walks_out_of_each_screen_and_quits_from_main() {
    let mut t = game(Controls::default());
    t.step(2);
    t.click("main_menu/play");
    t.step(2);
    send(&mut t, InputEventKind::key_pressed(KeyCode::D));
    t.step(20);
    assert!(player(&t).x > 0.5);
    send(&mut t, InputEventKind::key_released(KeyCode::D));
    t.step(1);

    tap(&mut t, KeyCode::BrowserBack);
    assert_eq!(t.resource::<Session>().screen, Screen::Paused);
    tap(&mut t, KeyCode::BrowserBack);
    assert_eq!(t.resource::<Session>().screen, Screen::Main);
    assert_eq!(player(&t), Vec2::ZERO, "returning to main resets the run");
    assert!(t.engine.is_running());
    tap(&mut t, KeyCode::BrowserBack);
    assert!(!t.engine.is_running(), "back on main menu quits the engine");
}

#[test]
fn stick_ignores_captured_touch_and_resets_on_focus_loss_and_menu() {
    let mut t = game(Controls::default());
    t.step(2);
    t.click("main_menu/play");
    t.step(2);
    let (w, h) = (800.0, 600.0);
    send(&mut t, InputEventKind::Window(WindowEvent::Resized { width: w as u32, height: h as u32 }));
    t.step(1);
    let start = (w / 2.0, h * 0.8);
    // Simulate a UI button capturing touch id 1 on start; frame processing sets `ev.captured`.
    struct CaptureTouch(u64);
    impl efeengine_core::input::InputFilter for CaptureTouch {
        fn filter(&mut self, ev: &InputEvent) -> efeengine_core::input::Filter {
            match ev.kind {
                InputEventKind::Touch { id, phase: TouchPhase::Started, .. } if id == self.0 => efeengine_core::input::Filter::Captured,
                _ => efeengine_core::input::Filter::Pass,
            }
        }
    }
    t.engine.add_input_filter(CaptureTouch(1));
    send(&mut t, InputEventKind::Touch { id: 1, phase: TouchPhase::Started, pos: start });
    t.step(1);
    send(&mut t, InputEventKind::Touch { id: 1, phase: TouchPhase::Moved, pos: (start.0 + 90.0, start.1) });
    t.step(1);
    assert!(!t.resource::<coin_dash_3d::touch::Stick>().is_held());
    assert_eq!(t.resource::<coin_dash_3d::touch::Stick>().value(), Vec2::ZERO);
    let pause_id = t.id("pause_button/button");
    let pause_style = t.ui().resolve(pause_id, efeengine_ui::WidgetState::default()).expect("pause style");
    assert_eq!(pause_style.min_height, Some(coin_dash_3d::hud::TOUCH_BUTTON_HEIGHT));

    send(&mut t, InputEventKind::Touch { id: 2, phase: TouchPhase::Started, pos: start });
    t.step(1);
    send(&mut t, InputEventKind::Touch { id: 2, phase: TouchPhase::Moved, pos: (start.0 + 90.0, start.1) });
    t.step(1);
    assert!(t.resource::<coin_dash_3d::touch::Stick>().is_held());
    send(&mut t, InputEventKind::Window(WindowEvent::Focused(false)));
    t.step(2);
    assert_eq!(t.resource::<Session>().screen, Screen::Paused);
    assert!(!t.resource::<coin_dash_3d::touch::Stick>().is_held());
    assert_eq!(t.resource::<coin_dash_3d::touch::Stick>().base(), None);

    t.click("pause/resume");
    t.step(2);
    send(&mut t, InputEventKind::Touch { id: 3, phase: TouchPhase::Started, pos: start });
    t.step(1);
    assert!(t.resource::<coin_dash_3d::touch::Stick>().is_held());
    tap(&mut t, KeyCode::Escape);
    assert_eq!(t.resource::<Session>().screen, Screen::Paused);
    assert!(!t.resource::<coin_dash_3d::touch::Stick>().is_held());
    assert_eq!(t.resource::<coin_dash_3d::touch::Stick>().base(), None);
}
