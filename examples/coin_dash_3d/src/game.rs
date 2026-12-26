//! The frame: read the wish, step the rules, react.

use efeengine_core::input::{GamepadAxis, GamepadButton};
use efeengine_core::prelude::*;

use crate::session::Session;
use crate::settings::Settings;
use crate::touch::Stick;
use crate::{bot, effects};

/// A gamepad stick this close to its centre is at rest.
const PAD_DEADZONE: f32 = 0.2;

fn keys(cx: &Ctx<'_>) -> Vec2 {
    // empty while the UI captures the keyboard
    let input = cx.game_input();
    let held = |a: KeyCode, b: KeyCode| f32::from(u8::from(input.pressed(a) || input.pressed(b)));
    vec2(
        held(KeyCode::D, KeyCode::Right) - held(KeyCode::A, KeyCode::Left),
        held(KeyCode::S, KeyCode::Down) - held(KeyCode::W, KeyCode::Up),
    )
    .normalize_or_zero()
}

fn gamepad(cx: &Ctx<'_>) -> Vec2 {
    let mut wish = Vec2::ZERO;
    for pad in cx.gamepads.pads() {
        let stick = vec2(pad.axis(GamepadAxis::LeftX), pad.axis(GamepadAxis::LeftY));
        let d = |b| f32::from(u8::from(pad.pressed(b)));
        let cross = vec2(d(GamepadButton::DPadRight) - d(GamepadButton::DPadLeft), d(GamepadButton::DPadDown) - d(GamepadButton::DPadUp));
        wish += cross.normalize_or_zero();
        if stick.length() > PAD_DEADZONE {
            wish += stick;
        }
    }
    wish
}

pub(crate) fn play_frame(cx: &mut Ctx<'_>) {
    let Some(session) = cx.resources.get::<Session>() else { return };
    if !session.playing() {
        return;
    }
    let wish = if session.autoplay {
        bot::steer(&session.sim)
    } else {
        let stick = cx.resources.get::<Stick>().map_or(Vec2::ZERO, |s| s.value());
        keys(cx) + gamepad(cx) + stick
    };
    drop(session);
    let dt = cx.time.delta();
    let mut events = Vec::new();
    let Some(session) = cx.resources.get_mut::<Session>() else { return };
    session.sim.step(dt, wish, &mut events);
    // the bot's score is not the player's record
    let (score, autoplay) = (session.sim.score, session.autoplay);
    if !autoplay
        && !events.is_empty()
        && let Some(settings) = cx.resources.get_mut::<Settings>()
    {
        settings.scored(score);
    }
    effects::react(cx, &events);
}

/// Where the player is, twice a second, for the browser test.
pub(crate) fn trace(cx: &mut Ctx<'_>) {
    let (now, dt) = (cx.time.elapsed(), f64::from(cx.time.delta()));
    if (now * 2.0).floor() == ((now - dt) * 2.0).floor() {
        return;
    }
    if let Some(s) = cx.resources.get::<Session>().filter(|s| s.playing()) {
        let p = s.sim.player.pos;
        global_info(&format!("[coin_dash_3d] at {:.2} {:.2}", p.x, p.y));
    }
}
