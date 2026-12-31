//! Web gamepad polling (`navigator.getGamepads()` standard mapping).

use std::collections::HashSet;

use wasm_bindgen::JsCast;

use crate::{
    debug_warn,
    input::{GamepadAxis, GamepadButton, GamepadId, GamepadState},
};

/// Only pads with the W3C "standard" mapping are interpreted (button/axis indices below);
/// other pads are skipped, since their inputs would land on the wrong slots.
pub(super) fn poll_gamepads(state: &mut GamepadState, warned: &mut bool, ignored: &mut HashSet<u32>) {
    const BUTTONS: [(usize, GamepadButton); 17] = [
        (0, GamepadButton::South),
        (1, GamepadButton::East),
        (2, GamepadButton::West),
        (3, GamepadButton::North),
        (4, GamepadButton::LeftShoulder),
        (5, GamepadButton::RightShoulder),
        (6, GamepadButton::LeftTrigger),
        (7, GamepadButton::RightTrigger),
        (8, GamepadButton::Back),
        (9, GamepadButton::Start),
        (10, GamepadButton::LeftStick),
        (11, GamepadButton::RightStick),
        (12, GamepadButton::DPadUp),
        (13, GamepadButton::DPadDown),
        (14, GamepadButton::DPadLeft),
        (15, GamepadButton::DPadRight),
        (16, GamepadButton::Guide),
    ];
    let Some(window) = web_sys::window() else { return };
    let Ok(pads) = window.navigator().get_gamepads() else {
        if !*warned {
            *warned = true;
            debug_warn("navigator.getGamepads() failed; gamepads disabled");
        }
        return;
    };
    let mut ids = Vec::new();
    for entry in pads.iter() {
        let Ok(pad) = entry.dyn_into::<web_sys::Gamepad>() else { continue };
        if !pad.connected() {
            continue;
        }
        if pad.mapping() != web_sys::GamepadMappingType::Standard {
            if ignored.insert(pad.index()) {
                log::info!("gamepad {} ignored: non-standard mapping ({:?})", pad.index(), pad.id());
            }
            continue;
        }
        let id = GamepadId(pad.index());
        ids.push(id);
        state.connect(id, pad.id());
        let buttons = pad.buttons();
        let button = |i: usize| buttons.get(i as u32).dyn_into::<web_sys::GamepadButton>().ok();
        for (i, b) in BUTTONS {
            if let Some(btn) = button(i) {
                state.set_button(id, b, btn.pressed());
            }
        }
        let axes = pad.axes();
        let axis = |i: u32| axes.get(i).as_f64().unwrap_or(0.0) as f32;
        state.set_axis(id, GamepadAxis::LeftX, axis(0));
        state.set_axis(id, GamepadAxis::LeftY, axis(1));
        state.set_axis(id, GamepadAxis::RightX, axis(2));
        state.set_axis(id, GamepadAxis::RightY, axis(3));
        let trigger = |i: usize| button(i).map_or(0.0, |b| b.value() as f32);
        state.set_axis(id, GamepadAxis::LeftTrigger, trigger(6));
        state.set_axis(id, GamepadAxis::RightTrigger, trigger(7));
    }
    state.retain(&ids);
}
