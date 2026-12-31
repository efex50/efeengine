# Your own UI

You do not have to use `efeengine-ui`, `DebugMenuPlugin`, or `EditorPlugin`. `efeengine-core` does
not depend on them. Pick the option that matches how much you want to own:

| Option | Depends on | Works in | Input capture |
|---|---|---|---|
| Bare engine (no UI crate, optional `Draw2DOverlay`) | `efeengine-core` | native (wgpu, SDL), web | none (the game gets everything) |
| Own wgpu overlay (`RenderOverlay` + `InputFilter`) | `efeengine-core` | native wgpu, web | `Filter::Captured` + `set_capture` |
| Third-party toolkit on the engine's device (e.g. iced directly, egui) | `efeengine-core` + toolkit | native wgpu (web if toolkit supports it) | `Filter::Captured` + `set_capture` |
| Own DOM UI next to `<canvas>` | `efeengine-core` (+ `web-sys` if built from Rust) | web | DOM hit-testing + `data-efui-layer` |
| Custom `UiBackend` (`UiPlugin::with_backend`) | `efeengine-core`, `efeengine-ui` | wherever your backend runs | `UiBackend::input` / `capture` |

Working example covering the first four options: `examples/own_ui` (`OWN_UI_MODE=none|overlay|iced`
natively, `?mode=dom` on the web, `tests/smoke.rs` and `tests/web/run.mjs`).

For replacing the 2D or 3D scene renderer itself (rather than drawing UI on top), see
[custom renderer](../render/custom.md) and `examples/custom_renderer`.

## 1. No UI crate at all

Depend only on `efeengine-core` and skip `UiPlugin`, `DebugMenuPlugin`, and `EditorPlugin`.
For simple HUD rectangles, lines, or textured quads that also work in SDL mode, add a
`Draw2DOverlay`:

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_core::render::{Draw2DOverlay, Overlay2D, Rect};

struct HudBar;

impl Draw2DOverlay for HudBar {
    fn render(&mut self, cx: &mut Overlay2D) {
        let rect = Rect::new(16.0, 16.0, 120.0, 20.0);
        cx.draw.fill_rect(rect, [0.18, 0.78, 0.36, 1.0]);
    }
}

fn main() {
    let mut engine = Engine::new("no ui").expect("engine");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    engine.add_draw2d_overlay(HudBar);
    engine.game_loop();
}
```

`Draw2DOverlay` colours are sRGB-encoded. Draw order in one frame: 3D, 2D, world overlays
(`add_world_overlay`), `RenderOverlay`s (`add_render_overlay`), then `Draw2DOverlay`s
(`add_draw2d_overlay`). For world-space labels and bars without `efeengine-ui`, `efeengine-world-ui`
is also a standalone crate ([world-ui.md](world-ui.md)).

## 2. Own overlay and input capture

A `RenderOverlay` draws on top of the scene with `efeengine_core::wgpu` (`LoadOp::Load`, never
clear). Pair it with an `InputFilter` so clicks and keys meant for your UI never reach game code:

- `Engine::add_input_filter` runs on every raw `InputEvent` before `InputState::apply` (native,
  web, and headless/injected events). Returning `Filter::Captured` sets `ev.captured = true`, so
  `cx.game_input()` ignores that event (and the release of a captured press). Raw `cx.input` still
  sees every event.
- `cx.input.set_capture(InputCapture { pointer, keyboard })` additionally clears `mouse_pos()` and
  hides the whole device from `cx.game_input()` while hovering a panel or typing in a field.

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use efeengine_core::input::{ElementState, Filter, InputCapture, InputEvent, InputEventKind, InputFilter, MouseButton};
use efeengine_core::prelude::*;

struct RectFilter {
    rect: (f32, f32, f32, f32),
    hovered: Arc<AtomicBool>,
    ui_clicks: Arc<AtomicU32>,
}

impl InputFilter for RectFilter {
    fn filter(&mut self, ev: &InputEvent) -> Filter {
        let pos = match &ev.kind {
            InputEventKind::MouseMotion { pos, .. }
            | InputEventKind::MouseButton { button: MouseButton::Left, pos, .. } => *pos,
            _ => return Filter::Pass,
        };
        let (x, y, w, h) = self.rect;
        let inside = pos.0 >= x && pos.0 <= x + w && pos.1 >= y && pos.1 <= y + h;
        self.hovered.store(inside, Ordering::Relaxed);
        if inside && matches!(ev.kind, InputEventKind::MouseButton { state: ElementState::Pressed, .. }) {
            self.ui_clicks.fetch_add(1, Ordering::Relaxed);
        }
        if inside { Filter::Captured } else { Filter::Pass }
    }
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    let hovered = Arc::new(AtomicBool::new(false));
    let ui_clicks = Arc::new(AtomicU32::new(0));
    let game_clicks = Arc::new(AtomicU32::new(0));

    engine.add_input_filter(RectFilter { rect: (16.0, 16.0, 160.0, 56.0), hovered: hovered.clone(), ui_clicks: ui_clicks.clone() });
    engine
        .add_system(Stage::PreUpdate, move |cx| {
            cx.input.set_capture(InputCapture { pointer: hovered.load(Ordering::Relaxed), keyboard: false });
        })
        .order(order::INPUT + 10);
    let gc = game_clicks.clone();
    engine.add_system(Stage::Update, move |cx| {
        if cx.game_input().mouse_just_pressed(MouseButton::Left) {
            gc.fetch_add(1, Ordering::Relaxed);
        }
    });

    // Click inside the button, then release, then click beside it.
    engine.inject(InputEventKind::MouseButton { button: MouseButton::Left, state: ElementState::Pressed, pos: (50.0, 40.0) }.into());
    engine.run_frames(1, 1.0 / 60.0);
    engine.inject(InputEventKind::MouseButton { button: MouseButton::Left, state: ElementState::Released, pos: (50.0, 40.0) }.into());
    engine.run_frames(1, 1.0 / 60.0);
    engine.inject(InputEventKind::MouseButton { button: MouseButton::Left, state: ElementState::Pressed, pos: (260.0, 100.0) }.into());
    engine.run_frames(1, 1.0 / 60.0);

    assert_eq!(ui_clicks.load(Ordering::Relaxed), 1);
    assert_eq!(game_clicks.load(Ordering::Relaxed), 1);
}
```

Use `efeengine_core::wgpu` in your `RenderOverlay` so the version matches the engine's. Remember:

- `RenderOverlay` is wgpu-only (not called in SDL mode or headless). If your game supports SDL
  mode, pair `InputFilter` with `Draw2DOverlay` instead.
- `init`, `resize`, and `render` run for every window (`gpu.window`). Keep per-window state if you
  open secondary windows.
- `RenderOverlay::render` gets physical pixels (`gpu.size`) and `gpu.scale_factor`; input event
  positions are also physical pixels. Track `WindowEvent::ScaleFactorChanged` in your filter so
  hit-testing matches drawing.
- If you need WebGL2 compatibility on the web, avoid storage buffers and compute shaders.

See [render/custom.md](../render/custom.md) and [core/input.md](../core/input.md).

## 3. Third-party toolkit on the same wgpu device

A toolkit does not need its own window or event loop. `RenderOverlay::init` gives you `&Gpu` with
the engine's `adapter`, `device`, `queue`, `surface_format`, `size`, and `scale_factor`.

### iced directly (already in `Cargo.lock`)

`iced_wgpu`, `iced_widget`, `iced_runtime`, and `iced_core` are already pinned in the workspace's
`Cargo.lock` for the same `wgpu` 30 version the engine uses (see `crates/ui/Cargo.toml` for the
exact git rev and features). You do not need `efeengine-ui` to run iced yourself:

1. In `RenderOverlay::init`, construct
   `iced_wgpu::Engine::new(gpu.adapter, gpu.device.clone(), gpu.queue.clone(), gpu.surface_format, None, Shell::headless())`
   and `iced_wgpu::Renderer::new(engine, renderer::Settings::default())`.
2. In `init` and `resize`, build an `iced_wgpu::graphics::Viewport::with_physical_size(size, Scale { window: scale, application: 1.0 })`.
3. In `InputFilter`, convert `InputEvent` to `iced_core::Event` (divide positions by `scale`), emit
   `CursorMoved` before `ButtonPressed` / `ButtonReleased`, run `UserInterface::build` + `ui.update`
   with `window::Headless` and `shell::Waker::noop()`, apply produced messages, keep the `Cache`,
   and return `Filter::Captured` when any status is `Status::Captured` or the pointer is over a widget.
4. In `RenderOverlay::render`, send `Event::Window(window::Event::RedrawRequested(Instant::now()))`,
   call `ui.draw`, put the `Cache` back, and call
   `renderer.present(None, gpu.surface_format, target, &viewport)`.

Keep the state in `Rc<RefCell<..>>` shared between the filter and the overlay, and use
`try_borrow_mut()` inside `InputFilter`. See `examples/own_ui/src/iced_ui.rs` for a complete working
implementation. Because `crates/ui` only configures `iced_wgpu` natively, `examples/own_ui` keeps
its `iced_*` dependencies under `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]`.

### Other toolkits (not in `Cargo.lock`)

Toolkits such as `egui` (`egui-wgpu`), Dear ImGui, or Slint follow the exact same attachment
pattern (no dependency on them is added to this repository):

1. Match the toolkit's `wgpu` version to `efeengine-core`'s (`wgpu` 30).
2. Create the toolkit's renderer in `RenderOverlay::init` using `gpu.device`, `gpu.queue`, and
   `gpu.surface_format`.
3. Keep hit-testing/capture state shared with an `InputFilter`: feed converted `InputEvent`s to the
   toolkit, return `Filter::Captured` when it wants the pointer or keyboard, and mirror its
   want-pointer / want-keyboard flags into `cx.input.set_capture` in `Stage::PreUpdate`.
4. Render in `RenderOverlay::render` with `LoadOp::Load` into `target`.
5. Forward text-input / IME and cursor-icon requests to `cx.commands.set_text_input`,
   `set_text_input_area`, and `set_cursor_icon` from a `PreUpdate` system.

## 4. Own DOM UI on the web

On `wasm32`, `efeengine-core` attaches pointer and wheel listeners to `<canvas>` (not `window`) and
keyboard/composition listeners to `window`. That gives you two things for free without
`efeengine-ui`:

- Put your HTML wrapper next to `<canvas>` (inside `#stage` in `templates/web/index.html`, either
  in your own `examples/<name>/web/index.html` override or created from Rust with `web-sys`).
- Give the wrapper `position: absolute; inset: 0; pointer-events: none;`, and give interactive
  panels/buttons `pointer-events: auto;`. Clicks on a button go to your DOM listener and never reach
  `<canvas>`; clicks beside it pass through to the game.
- Put the `data-efui-layer` attribute on your wrapper element. Core's keyboard and composition
  listeners (`is_editable_target`) ignore events whose target is `input`, `textarea`, `select`,
  `contentEditable`, or inside `[data-efui-layer]`, so focused buttons keep Space/Enter and custom
  widgets keep their keys out of the game.

```html
<div id="own-ui" data-efui-layer style="position:absolute;inset:0;pointer-events:none">
    <button id="play" type="button" style="position:absolute;left:16px;top:16px;pointer-events:auto">
        Play
    </button>
</div>
```

Clicking a `<button>` moves browser focus into `[data-efui-layer]` until the player clicks back on
`<canvas>` (or your code calls `.blur()`). Share events from DOM closures into engine systems with
atomics (`Arc<AtomicU32>`) or a queue; hold `Closure`s in an `InputFilter` (main thread only) or
remove listeners on drop. See `examples/own_ui/src/dom.rs` and `examples/own_ui/tests/web/run.mjs`.

For `<iframe>` embedding and page switches (`data-click-to-start`, `data-sw`, etc.), see
[WEB_EMBEDDING.md](../../../WEB_EMBEDDING.md).

## 5. Keeping `UiTree` with your own backend

If you still want `UiTree`, `UiView`, bindings, and script-facing `ui.*` calls while replacing only
how widgets are drawn, implement `UiBackend` and pass it to `UiPlugin::with_backend(my_backend)`.
See [plugin](../../reference/rust/ui/plugin.md) and [UI API](../../../ui/API.md).

Full signatures: [core render](../../reference/rust/core/render.md),
[core input](../../reference/rust/core/input.md).
