# Windows, cursor, clipboard

The engine opens the main window itself. Systems change it through `ctx.commands` and read its state from `ctx.window`.

```rust,no_run
use efeengine_core::clipboard;
use efeengine_core::prelude::*;
use efeengine_core::window::{CursorIcon, WindowDesc};

fn controls(ctx: &mut Ctx<'_>) {
    if ctx.input.just_pressed(KeyCode::F11) {
        let full = ctx.window.fullscreen;
        ctx.commands.set_fullscreen(!full);
    }
    if ctx.input.just_pressed(KeyCode::M) {
        let map = ctx.commands.create_window(WindowDesc::new("Map").size(320, 240));
        ctx.spawn((Camera::new_2d().target(map), Transform::default()));
    }
    if ctx.input.just_pressed(KeyCode::C) {
        clipboard::set_clipboard_text("seed 1234");
        ctx.commands.set_title("copied");
        ctx.commands.set_cursor_icon(CursorIcon::Pointer);
    }
}

fn main() {
    let cfg = EngineConfig { size: (1280, 720), ..EngineConfig::new("windows") };
    let mut engine = Engine::with_config(cfg).expect("engine");
    engine.add_system(Stage::Update, controls);
    engine.game_loop();
}
```

## Window state

`ctx.window` (main) and `ctx.windows.get(id)` give `WindowState`: `size` (physical pixels), `scale_factor`, `logical_size()`, `focused`, `fullscreen`, `hidden`, `safe_insets` (Android), `activity()` (`Focused`, `Unfocused`, `Hidden`). `ctx.windows.iter()` lists all.

## Requests (`ctx.commands`)

| Call | Does |
|---|---|
| `set_title(t)` | main window |
| `set_fullscreen(on)` | borderless |
| `set_cursor_visible(b)`, `set_cursor_grab(b)`, `set_cursor_icon(i)` | mouse cursor (`set_cursor_grab` is a request; read actual lock state from `ctx.input.is_cursor_grabbed()`) |
| `set_text_input(b)`, `set_text_input_area(x, y, w, h, caret)` | typing and IME |
| `set_frame_rate(fps)` | frame cap |
| `create_window(desc)` | returns the `WindowId` at once |
| `close_window(id)`, `set_window_title(id, t)`, `set_window_fullscreen(id, on)` | secondary windows |
| `quit()` | end the game |

In setup: `engine.create_window(desc)` returns a `Result`, `engine.close_window(id)`.

## Secondary windows

- A camera draws into a window with `Camera::target(id)`.
- Events `Created` / `Closed` (`WindowEvent`) arrive in `ctx.input.events()`. A failed creation is logged and gives `Closed`.
- Not available on Android or in the `sdl` GPU mode. On the web, in-page canvas targets (`Body`, `Element`, `Canvas`) work on WebGPU and WebGL2 (copy path); `WebTarget::Popup` needs WebGPU (returns `"Not Supported"` on WebGL2). A custom renderer draws only the main window.
- Closing the main window quits the game; closing another removes it.
- Headless engines have virtual windows, enough for tests.

## Traps

- Fullscreen in the browser needs a user gesture (a key press or click) and may be refused.
- The clipboard (`clipboard_text()`, `set_clipboard_text()`) is for the main thread: use it from an exclusive system. In the browser it always fails (`None` / `false`); headless it is an in-process store.
- Cursor commands do nothing without a real window, except `set_cursor_grab` in headless/offscreen mode, which emits `WindowEvent::PointerLockChanged` so tests and captures behave consistently.
- Pointer lock: listen for `WindowEvent::PointerLockChanged(bool)` or read `ctx.input.is_cursor_grabbed()` / `is_cursor_grabbed_in(window)` instead of keeping your own boolean. It fires once per real change and never echoes. On the web, pressing Esc releases the lock without a key event, and `pointerlockerror` leaves the state unlocked. The request stays: the next click on the canvas (web) or the return of focus (native) locks the pointer again. Call `set_cursor_grab(false)` when you get `PointerLockChanged(false)` to prevent that, for example when you open a pause menu.

Full signatures: [window](../../reference/rust/core/window.md), [windows](../../reference/rust/core/windows.md), [commands](../../reference/rust/core/commands.md). More: [multi-window guide](../../../MULTI_WINDOW.md), [input](input.md).
