# Draw2D and debug draw

`DebugDraw2D` draws lines, rectangles and circles for one frame from any system. `Draw2D` is the
lower level triangle API, for overlays you write yourself.

```rust,no_run
use efeengine_core::prelude::*;

fn main() {
    let mut engine = Engine::new("debug draw").expect("engine");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    engine.add_system(Stage::Update, |cx| {
        let Some(dd) = cx.resources.get_mut::<DebugDraw2D>() else { return };
        dd.circle(Vec2::ZERO, 50.0, DebugDraw2D::GREEN);
        dd.set_width(3.0).line(Vec2::ZERO, vec2(100.0, 0.0), DebugDraw2D::RED);
        dd.screen_rect_filled(vec2(8.0, 8.0), vec2(108.0, 24.0), [0.0, 0.0, 0.0, 0.5]);
    });
    engine.game_loop();
}
```

## DebugDraw2D

The resource always exists. All calls chain.

| World (units, y up) | Screen (physical px, y down) | Shape |
|---|---|---|
| `line(a, b, c)` | `screen_line` | segment |
| `rect(min, max, c)` | `screen_rect` | outline |
| `rect_filled(min, max, c)` | `screen_rect_filled` | solid |
| `circle(center, r, c)` | `screen_circle` | outline (32 segments) |

- `set_width(px)`: line width in screen pixels for later shapes; back to 1 next frame.
- `set_window(id)`: later shapes go to that window; back to the main window next frame.
- Colours are straight RGBA, sRGB encoded. Constants: `WHITE RED GREEN BLUE YELLOW`.
- A shape lives one frame: push it again every frame.
- World shapes without an active 2D camera are dropped silently. Screen shapes are not.
- Drawn over all sprites. It is part of the 2D renderer: a custom `Renderer2D` must draw
  `frame.draw` itself.

## Overlays with Draw2D

Implement `Draw2DOverlay` and register it during setup. It runs for every rendered window, in wgpu
and SDL mode, never headless. Coordinates are physical pixels, origin top left.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_core::render::{Draw2D, Draw2DOverlay, Overlay2D, Rect};

struct Crosshair;

impl Draw2DOverlay for Crosshair {
    fn render(&mut self, cx: &mut Overlay2D) {
        let (x, y) = (cx.size.0 as f32 / 2.0, cx.size.1 as f32 / 2.0);
        let s = cx.scale_factor;
        cx.draw.fill_rect(Rect::new(x - 8.0 * s, y - s, 16.0 * s, 2.0 * s), [1.0; 4]);
        cx.draw.line([x, y - 8.0 * s], [x, y + 8.0 * s], 2.0 * s, [1.0; 4]);
    }
}

fn main() {
    let mut engine = Engine::new("overlay").expect("engine");
    engine.add_draw2d_overlay(Crosshair);
    engine.game_loop();
}
```

| `Draw2D` call | Does |
|---|---|
| `fill_rect(Rect, color)` | solid rectangle |
| `quad(texture, Rect, [u0,v0,u1,v1], color)` | textured rectangle; swap u or v to mirror |
| `rect_outline(Rect, width, color)` | outline inside the rect |
| `line(a, b, width, color)`, `polyline(points, width, color, closed)` | strokes |
| `triangles(texture, &[Vertex2D], &[u32])` | raw triangle list |
| `set_clip(Option<RectI>)`, `set_blend(Blend)`, `set_filter(Filter)` | state for later draws |

- `triangles` with a bad index or a count not divisible by 3 is ignored silently.
- Textures are `Textures` handles. An overlay that owns textures uploads them through
  `cx.textures.upload(handle, &image)` with ids from `OVERLAY_TEXTURE_BASE` up. The world UI and
  fallback UI already use the low ids of that range.
- There is no transform: convert world to pixels yourself ([sprites.md](sprites.md)).
- `cx.integer_vertices` is true on SDL's software renderer: do not rely on sub-pixel edges.
- `add_world_overlay` takes the same trait and draws under the UI.
- The overlay is not an ECS system: to show game state, share it (`Rc<RefCell<_>>`) with a system
  that fills it in `Stage::RenderExtract`.
- For text and labels use [world-ui](../ui/world-ui.md) or the [UI](../ui/index.md).

Full signatures: [render](../../reference/rust/core/render.md). Also: [custom.md](custom.md).
