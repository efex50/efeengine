# Input

The engine folds window events into `InputState` once per frame. Systems read `ctx.game_input()` (what the UI did not take) or `ctx.input` (everything).

```rust
use efeengine_core::input::{ElementState, InputEventKind, MouseButton};
use efeengine_core::prelude::*;

#[derive(Default)]
struct Aim {
    target: Vec2,
    jumps: u32,
}

fn read(ctx: &mut Ctx<'_>) {
    let input = ctx.game_input();
    let jumped = input.just_pressed(KeyCode::Space);
    let clicked = input.mouse_just_pressed(MouseButton::Left);
    let pointer = input.mouse_pos();
    let (w, h) = ctx.window.size;
    let Some(aim) = ctx.resources.get_mut::<Aim>() else { return };
    aim.jumps += u32::from(jumped);
    if let (true, Some((mx, my))) = (clicked, pointer) {
        // camera at the origin with zoom 1: pointer pixels (y down) to world units (y up)
        aim.target = vec2(mx - w as f32 / 2.0, h as f32 / 2.0 - my);
    }
}

fn main() {
    let cfg = EngineConfig { size: (800, 600), ..EngineConfig::headless() };
    let mut engine = Engine::with_config(cfg).expect("headless engine");
    engine.insert_resource(Aim::default());
    engine.add_system(Stage::Update, read);
    engine.inject(InputEventKind::key_pressed(KeyCode::Space).into());
    engine.inject(
        InputEventKind::MouseButton { button: MouseButton::Left, state: ElementState::Pressed, pos: (500.0, 200.0) }.into(),
    );
    engine.run_frames(3, 1.0 / 60.0);
    let aim = engine.resources().get::<Aim>().unwrap();
    assert_eq!((aim.jumps, aim.target), (1, vec2(100.0, 100.0)));
}
```

With another camera: `world = camera_position + pointer_offset / zoom`.

## Queries

The same names exist on `InputState` and on `GameInput`.

| Call | Returns |
|---|---|
| `pressed(k)`, `just_pressed(k)`, `just_released(k)` | `bool` |
| `any_pressed()` | any key held |
| `mouse_pressed(b)`, `mouse_just_pressed(b)`, `mouse_just_released(b)` | `bool` |
| `mouse_pos()` | `Option<(f32, f32)>`, physical pixels of the main window |
| `mouse_delta()`, `wheel()` | sum of the frame; wheel in lines, `+y` up |
| `text()` | characters typed this frame |

Only on `ctx.input`: `touches()` (`(id, pos)`), `modifiers()`, `focused()`, `is_cursor_grabbed()`, `is_cursor_grabbed_in(window)`, `events()` (raw events of the frame), `pressed_keys()`, `mouse_pos_in(window)`, `pointer_window()`.

`KeyCode` is the physical key with US names: `A`..`Z`, `Key0`..`Key9`, `Up`, `Down`, `Left`, `Right`, `Space`, `Enter`, `Escape`, `Tab`, `LShift`, `LCtrl`, `F1`... `KeyCode::from_name("space")` and `name()` convert for settings files.

## Gamepads

`ctx.gamepads` is a `GamepadState`: `first()`, `pads()`, `get(id)`. A `Gamepad` has `pressed`, `just_pressed`, `just_released` (`GamepadButton::South`, `East`, `Start`, `DPadUp`, ...) and `axis(GamepadAxis::LeftX)`. Sticks are -1..1 with `+y` **down**; triggers 0..1. There is no dead zone: apply your own. Gamepads do not come as input events.

## Traps

- `just_pressed` is per frame, not per fixed step. In `FixedUpdate` it is missed in a frame with no step and seen twice in a frame with two. Read it in `Update` and store a flag.
- Key repeat does not set `just_pressed`.
- Losing focus releases everything held and, natively (SDL), suspends pointer lock (it comes back with focus unless the game calls `set_cursor_grab(false)`).
- `is_cursor_grabbed()` shows the actual pointer-lock state reported by `WindowEvent::PointerLockChanged`, not whether `set_cursor_grab` was requested. On the web, pressing Esc releases the lock without a key event.
- `text()` and text events need `ctx.commands.set_text_input(true)` natively.
- `mouse_pos()` is `None` until the pointer first moves or clicks.
- Injected events are delivered in the next frame that runs ([testing](../testing.md)).
- A UI claims input through `set_capture`; your own overlay can use `engine.add_input_filter`.

Full signatures: [input](../../reference/rust/core/input.md). Neighbours: [windows](windows.md), [time](time.md).
