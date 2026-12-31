# Rendering

The engine owns the GPU and the window; a game spawns entities (camera, sprites, meshes) and the
installed renderers draw them.

| You want to | Read |
|---|---|
| Draw sprites, move a camera, convert screen and world positions | [sprites.md](sprites.md) |
| Load or generate textures, change them at run time | [textures.md](textures.md) |
| Draw lines and shapes, your own 2D overlay | [draw2d.md](draw2d.md) |
| Emit 2D CPU particles | [particles.md](particles.md) |
| Draw world-space 2D text that zooms and rotates with the scene | [text.md](text.md) |
| Draw 3D models, lights, shadows, sky, animations | [render3d.md](render3d.md) |
| Write sprite, material or effect shaders | [shaders.md](shaders.md) |
| Replace the renderer with your own wgpu code | [custom.md](custom.md) |

## Renderer slots

| Slot | Installed by default | Replace or add with | Draws |
|---|---|---|---|
| `Renderer2D` | `SpriteRenderer` (nearest filtering) | `set_renderer_2d` | sprites, `Quads2D` batches, layer hooks and debug draw of the 2D camera |
| `Renderer3D` | nothing | `set_renderer_3d`, normally by `Render3DPlugin` | meshes of the perspective camera |
| `CustomRenderer` | nothing | `set_renderer` | the whole frame; replaces both of the above |
| world overlays | nothing | `add_world_overlay` (`WorldUiPlugin`) | over the scene, under the UI |
| render overlays | nothing | `add_render_overlay` (wgpu only, the iced UI) | on top |
| `Draw2D` overlays | nothing | `add_draw2d_overlay` (the fallback UI) | on top, wgpu and SDL |

Order in one frame: 3D, then 2D (ascending `i32` layer: sprites, then `Quads2D` batches by `(rank, entity)`, then `SpriteLayerHook` draws; `Frame2D::draw` above all layers), then world overlays, then render overlays, then `Draw2D` overlays.

## Facts for every note

- A camera is an entity with a `Camera`. Without one the window is cleared to black and no sprite
  is drawn. `Camera::new_2d()` is 2D, `Camera::perspective_3d()` is 3D; both may be active.
- Per window and kind, only the active camera with the lowest entity id is used (one warning).
- When 3D drew first, the 2D pass keeps it (the 2D camera's `clear_color` is then not applied).
- A 3D camera without a `Renderer3D` draws nothing and warns once.
- `Camera::clear_color` is linear RGBA.
- Headless (`EngineConfig::headless()`): nothing is drawn and no GPU hook runs, but the
  `RenderFrame` is still built each frame, so tests can read it with `engine.render_frame()`.

## GPU modes

The mode is `Auto` (default), `Wgpu`, `WgpuGl` or `Sdl`. Set it in the startup config before creating
the engine (on the web: the JS startup config), or with the env variable
`EFE_GPU_MODE=auto|wgpu|wgpu-gl|sdl` when the config says `Auto`. `Auto` falls back to SDL
on native when there is no usable wgpu adapter.

| In SDL mode | Result |
|---|---|
| Sprites, `Quads2D` batches, debug draw, `Draw2D` overlays, world UI | work |
| 3D, custom or replaced `Renderer2D`, sprite shaders, render overlays (iced) | not drawn or replaced by the built-in 2D renderer, warned once |
| Secondary windows | closed |

On the web `Sdl` does not exist: wgpu is used (WebGPU, else WebGL2).
`engine.on_graphics_ready(|engine, mode| ...)` tells you which `GraphicsMode` came up.

```rust,no_run
use efeengine_core::engine::config::{GpuMode, StartupConfig, set_startup_config};
use efeengine_core::prelude::*;

fn main() {
    let _ = set_startup_config(StartupConfig { gpu_mode: GpuMode::Sdl, ..Default::default() });
    let mut engine = Engine::new("2D only").expect("engine");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    engine.world_mut().spawn((
        Transform::default(),
        Sprite::default().with_size(vec2(64.0, 64.0)),
    ));
    engine.game_loop();
}
```

Full signatures: [core render](../../reference/rust/core/render.md),
[core config](../../reference/rust/core/config.md). Longer guide: [RENDERING.md](../../../RENDERING.md).
