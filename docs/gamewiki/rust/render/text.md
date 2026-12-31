# World-space 2D text

`efeengine-text2d` renders `WorldText` components as plain textured `Quad2D` batches pushed into
`Quads2D` at rank `20` (after sprites and particles at `10`, before shader hooks). Both wgpu and SDL
draw them the same way on desktop and web, using `efeengine-ui`'s `text_kit` (`cosmic-text` with the
bundled Inter faces; no iced or taffy).

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_text2d::{Text2DPlugin, TextAlign, WorldText};

fn main() {
    let mut engine = Engine::new("world text").expect("engine");
    engine.add_plugin(Text2DPlugin).expect("text2d");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    engine.world_mut().spawn((
        Transform { position: vec2(0.0, 24.0), rotation: 0.1, ..Transform::default() },
        WorldText::new("Welcome to efeengine", 14.0)
            .with_color([1.0, 0.9, 0.4, 1.0])
            .with_bold(true)
            .with_align(TextAlign::Center)
            .with_wrap_width(120.0)
            .with_anchor(vec2(0.5, 0.5))
            .with_layer(1),
    ));
    engine.game_loop();
}
```

## `WorldText` vs `efeengine-world-ui`'s `Text2D`

| Need | Use |
|---|---|
| Signs, street names, banners, world props that zoom, rotate, scale with `GlobalTransform`, and sit behind higher sprite layers | `efeengine-text2d::WorldText` |
| Constant-screen-size nameplates, damage popups, health bars, stacked containers drawn above the scene (2D or 3D) | `efeengine-world-ui::Text2D` |

## Placement, raster size, and colours

- `size` is in world units per em. Non-finite or non-positive sizes draw nothing.
- `anchor` lies in `0..=1`: `(0, 0)` is the bottom-left corner of the text box, `(0.5, 0.5)` is the
  centre (default), and `(1, 1)` is the top-right corner (world space is y up).
- Rotation and non-uniform scale of `GlobalTransform` transform the whole text block as one shape,
  not each glyph separately.
- Glyph positions are computed in raster pixels with origin `(0, 0)` and divided by the raster
  scale; nothing snaps to the screen pixel grid, so letters move smoothly with the camera or entity.
- Glyphs are rasterised at `size * max_zoom * max_axis_scale` physical pixels, clamped to `6..=128`,
  taking the largest zoom across all active windows. To avoid thrashing the atlas while zooming, a
  label re-rasterises only when the wanted size differs by more than `25%` or stays unchanged for `8`
  frames.
- `color` is linear RGBA with straight alpha, matching `Sprite::color` and `Quad2D::color`.
  Coverage glyphs store white RGB with alpha coverage in the shared sRGB RGBA8 atlas (`Rgba8UnormSrgb`
  in wgpu, `SDL_PIXELFORMAT_RGBA32` in SDL), and colour glyphs keep their sRGB colours and ignore
  RGB tinting (only `color[3]` applies).

## Atlas, overflow, limits, and scenes

- The atlas is one texture in `Textures`, drawn with `Blend::Alpha` and `Filter::Linear`. It is
  uploaded only when changed (on the same frame, with no one-frame lag). Steady frames with nothing
  changed perform zero shaping, zero uploads, and zero allocations.
- If the atlas fills, stale entries are cleared and all visible labels are rebuilt in the same frame
  before drawing. If all visible texts still overflow after clearing, the global `overflow_scale`
  shrinks by `0.75` per step (down to `0.05` / `6 px` floor) and stays steady so frames do not
  flicker; it returns to `1.0` when the visible texts want at least 25% less room (labels gone, out of view or zoomed out).
- Texts are truncated to `1,024` UTF-8 characters at a character boundary; control characters except
  `\n` are stripped.
- Because `WorldText` holds a `String`, it cannot be a `#[script_component]` or saved by the core
  scene codec. From Büke scripts and mods, use [`engine.text2d`](../../buke/text2d.md).
