# Test a game

A headless engine has no window and no GPU: it runs on a clock you control and takes the input you inject. For pictures, use an offscreen capture, which renders with the real GPU path.

## A test

Put your world setup in a `pub fn setup(&mut Engine)` and call it from the game and from the tests.

```rust
use efeengine_core::input::{InputEventKind, MouseButton, ElementState};
use efeengine_core::prelude::*;

#[derive(Default)]
struct Shots(u32);

fn fire(ctx: &mut Ctx<'_>) {
    if ctx.input.just_pressed(KeyCode::Space) || ctx.input.mouse_just_pressed(MouseButton::Left) {
        ctx.resources.get_mut::<Shots>().expect("Shots").0 += 1;
    }
}

fn main() {
    const DT: f64 = 1.0 / 60.0;
    let cfg = EngineConfig { fixed_dt: DT, ..EngineConfig::headless() };
    let mut engine = Engine::with_config(cfg).expect("headless engine");
    engine.insert_resource(Shots::default());
    engine.add_system(Stage::Update, fire);
    engine.run_frames(2, DT);

    engine.inject(InputEventKind::key_pressed(KeyCode::Space).into());
    engine.run_frames(1, DT);
    engine.inject(InputEventKind::key_released(KeyCode::Space).into());
    engine.inject(
        InputEventKind::MouseButton { button: MouseButton::Left, state: ElementState::Pressed, pos: (10.0, 20.0) }.into(),
    );
    engine.run_frames(1, DT);

    assert_eq!(engine.resources().get::<Shots>().expect("Shots").0, 2);
}
```

## Calls

| Call | What it does |
|---|---|
| `Engine::with_config(EngineConfig::headless())` | engine without window, GPU or thread pool |
| `engine.run_frames(n, dt)` | run `n` frames, `dt` seconds apart; stops if the game quits |
| `engine.frame(now_secs)` | run one frame at the time you give |
| `engine.inject(InputEvent)` | delivered in the next frame you run; before the first `run_frames` that is the first frame |
| `engine.world()`, `world_mut()` | read and change entities |
| `engine.resources()`, `resources_mut()` | read and change resources |
| `engine.render_frame()` | what would be drawn: `.d2.camera`, `.d2.sprites` |
| `engine.time()` | frame count, elapsed time |
| `engine.is_running()` | `false` after quit (`ctx.commands.quit()` in a system) |
| `engine.sender()` | a channel for `Message`s (`Kill`, `Stop`, `Start`) |
| `engine.config().headless` | whether it is headless |

## Traps

- The first frame has delta 0 and runs no `FixedUpdate`. `n` frames at `dt == fixed_dt` give `n - 1` fixed steps, so anything moved by `Velocity` needs one frame more.
- `GlobalTransform` appears at the end of the first frame.
- Events sent in a frame are readable in the next one: run one more frame before you check the reader.
- A headless engine does not print the `log` crate's messages.
- A headless engine never calls renderers or overlays: check `render_frame()`, not pixels.
- Game code that uses the wall clock or true randomness is not repeatable. Use `ctx.time` and your own seed.

## Screenshots

Every game that calls `game_loop` can be captured without changes (native only):

```sh
cargo xtask capture coin_dash --seconds 3 --shots 0.5,2 --input "0.5 key D 1; 2 click 400 300; 2.5 shot after"
```

The pictures, `end.png` and `report.json` are written to `target/capture/<example>/`. For a game outside the repository set `EFE_CAPTURE=<dir>` and run the binary.

From code, create the engine with `offscreen: true` and call `capture::run`:

```rust,no_run
use efeengine_core::capture::{self, CaptureConfig};
use efeengine_core::prelude::*;

fn main() {
    let cfg = EngineConfig { offscreen: true, ..EngineConfig::new("shot") };
    let mut engine = Engine::with_config(cfg).expect("offscreen engine");
    engine.world_mut().spawn((Camera::orthographic_2d(), Transform::default()));
    let mut capture = CaptureConfig::new("target/shots");
    capture.seconds = 1.0;
    let report = capture::run(&mut engine, &capture).expect("capture");
    println!("{} frames on {}", report.frames, report.adapter);
}
```

It needs a graphics adapter (a software one is enough). `capture::screenshot(&engine)` returns `(width, height, rgba)` of the last frame.

Full signatures: [engine](../reference/rust/core/engine.md), [capture](../reference/rust/core/capture.md). More: [capture and input scripts](capture.md), [capture guide](../../CAPTURE.md), [testing guide](../../TESTING.md), [input](core/input.md).
