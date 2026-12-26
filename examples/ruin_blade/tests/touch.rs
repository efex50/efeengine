//! The on-screen buttons: injected touches drive the game, several at once.

use efeengine_core::input::{InputEvent, InputEventKind, TouchPhase};
use efeengine_core::prelude::*;
use efeengine_ui::UiTest;
use ruin_blade::touch::{BUTTONS, Button, TouchPad, button_at};
use ruin_blade::ui::{self, Menu, Screen};
use ruin_blade::{Game, Player, setup};

struct Size((u32, u32));

fn game() -> UiTest {
    UiTest::new(|e| {
        setup(e);
        ui::setup(e, true);
        e.add_system(Stage::PreUpdate, |cx: &mut Ctx<'_>| {
            let size = Size(cx.window.size);
            cx.resources.insert(size);
        });
    })
}

/// A phone in landscape, in logical pixels.
const PHONE: Vec2 = Vec2::new(800.0, 360.0);

#[test]
fn every_button_fits_a_phone_and_none_overlap() {
    for (i, a) in BUTTONS.iter().enumerate() {
        let (centre, radius) = a.place(PHONE);
        assert!(centre.cmpge(Vec2::splat(radius)).all() && centre.cmple(PHONE - Vec2::splat(radius)).all(), "{a:?}");
        assert_eq!(button_at(centre, PHONE, true), Some(*a));
        for b in &BUTTONS[i + 1..] {
            let (other, r) = b.place(PHONE);
            assert!(centre.distance(other) >= radius + r, "{a:?} and {b:?}");
        }
    }
    assert_eq!(button_at(PHONE / 2.0, PHONE, true), None);
    let shop = Button::Shop.place(PHONE).0;
    assert_eq!(button_at(shop, PHONE, false), None, "hidden away from the merchant");
}

fn touch(t: &mut UiTest, id: u64, phase: TouchPhase, button: Button) {
    let (width, height) = t.resource::<Size>().0;
    let (at, _) = button.place(vec2(width as f32, height as f32));
    t.engine.inject(InputEvent::new(InputEventKind::Touch { id, phase, pos: (at.x, at.y) }));
}

fn position(t: &UiTest) -> Vec2 {
    let player = t.resource::<Game>().player;
    t.engine.world().get::<&Transform>(player).unwrap().position
}

#[test]
fn two_fingers_run_and_jump_at_once_and_pause_stops_the_game() {
    let mut t = game();
    t.step(30);
    assert!(!t.resource::<TouchPad>().visible, "a keyboard player sees no buttons");
    let start = position(&t);

    touch(&mut t, 1, TouchPhase::Started, Button::Right);
    t.step(5);
    touch(&mut t, 2, TouchPhase::Started, Button::Jump);
    t.step(8);
    assert!(t.resource::<TouchPad>().visible);
    assert!(position(&t).x > start.x + 5.0, "{:?}", position(&t));
    assert!(position(&t).y > start.y + 5.0, "{:?}", position(&t));
    let player = t.resource::<Game>().player;
    assert!(!t.engine.world().get::<&Player>(player).unwrap().on_ground);

    touch(&mut t, 1, TouchPhase::Ended, Button::Right);
    touch(&mut t, 2, TouchPhase::Ended, Button::Jump);
    t.step(90);
    let rest = position(&t);
    t.step(10);
    assert_eq!(position(&t).x, rest.x, "lifted fingers hold nothing");

    // a tap that starts and ends within one frame still counts
    touch(&mut t, 3, TouchPhase::Started, Button::Pause);
    touch(&mut t, 3, TouchPhase::Ended, Button::Pause);
    t.step(2);
    assert_eq!(t.resource::<Menu>().screen, Screen::Paused);
}
