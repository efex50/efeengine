# Sprites and camera

A sprite is a textured, tinted quad drawn at its entity's `Transform`, centred on it. World space
is y up, x right, rotation counter-clockwise in radians.

```rust
use efeengine_core::prelude::*;

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let red = Sprite { color: [1.0, 0.0, 0.0, 1.0], layer: 1, ..Sprite::default() };
    engine.world_mut().spawn((Transform::from_position(vec2(10.0, 20.0)), red.with_size(vec2(32.0, 32.0))));
    engine.world_mut().spawn((Transform::default(), Sprite::default(), Visibility::HIDDEN));

    engine.run_frames(1, 1.0 / 60.0);

    // the hidden sprite is not in the frame
    let frame = engine.render_frame();
    assert_eq!(frame.d2.sprites.len(), 1);
    assert_eq!(frame.d2.sprites[0].size, [32.0, 32.0]);
}
```

## Sprite

| Field | Meaning | Default |
|---|---|---|
| `texture` | `TextureHandle`; `NONE` draws a flat white quad times `color` | `NONE` |
| `color` | RGBA tint, multiplied with the texture | white |
| `size` | world units, only used when `auto_size == 0` | zero |
| `auto_size` | non-zero: size is the texture's pixel size | 1 |
| `uv_min`, `uv_max` | region of the image; (0,0) is its top left | whole image |
| `layer` | higher is drawn later (on top) | 0 |
| `flip` | `Sprite::FLIP_X`, `Sprite::FLIP_Y` bits | 0 |

`Sprite::new(handle)` is a white full-texture sprite. `.with_size(v)` also sets `auto_size = 0`.

Traps:

- Setting `size` in a struct literal does nothing while `auto_size` is 1. Use `with_size`.
- `Camera::new_2d()` and `Camera::orthographic_2d()` are the same camera.
- `size` of zero with `auto_size: 0` is invisible.
- An untextured sprite with `auto_size` is 1x1 world unit.
- Draw order is `(layer, entity id)`. There is no y sorting: write `layer` yourself for that.
- `Transform::scale` multiplies the size. A `Parent` makes the transform relative to the parent.
- `Visibility` is not inherited by children. A missing component means visible.

## Sprite sheets

Cell `(col, row)` of a `cols` x `rows` sheet:

```rust,no_run
use efeengine_core::prelude::*;

fn cell(sheet: TextureHandle, col: u32, row: u32, cols: u32, rows: u32) -> Sprite {
    let step = vec2(1.0 / cols as f32, 1.0 / rows as f32);
    let uv_min = vec2(col as f32, row as f32) * step;
    Sprite { uv_min, uv_max: uv_min + step, ..Sprite::new(sheet) }.with_size(vec2(32.0, 32.0))
}

fn main() {
    let _ = cell(TextureHandle::NONE, 1, 0, 4, 2);
}
```

Give an explicit size: `auto_size` would use the whole sheet's pixel size.

## 9-slice panels

Add `NineSlice2D` alongside a `Sprite` to keep corners at their pixel size (`insets * scale`)
while stretching or repeating the edges and centre. `Sprite::uv_min`/`uv_max` select the image
region the insets refer to, `flip` mirrors the whole panel, and a missing texture falls back to a
plain sprite.

```rust
use efeengine_core::prelude::*;
use efeengine_core::render::Image;

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    let tex = engine.textures_mut().add(Image::solid(16, 16, [255; 4]));
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    engine.world_mut().spawn((
        Transform::default(),
        Sprite::new(tex).with_size(vec2(64.0, 32.0)),
        NineSlice2D { insets: [4.0, 4.0, 4.0, 4.0], scale: 1.0, repeat: 0, hollow: 0 },
    ));

    engine.run_frames(1, 1.0 / 60.0);

    // extracted into 9 SpriteInstances sharing the entity and layer
    assert_eq!(engine.render_frame().d2.sprites.len(), 9);
}
```

A `scale` of `0` (or negative) counts as `1.0`, so scripts may leave it out. Non-zero `repeat`
tiles edges and the centre (falling back to stretching above `MAX_NINE_PARTS = 1024`); non-zero
`hollow` omits the centre.

## Camera

A camera's position and rotation come from its `Transform`; its scale is ignored.

| Item | Meaning |
|---|---|
| `Camera::new_2d()` | orthographic, zoom 1, active |
| `.zoom(z)` | physical pixels per world unit |
| `.clear_color([r, g, b, a])` | linear RGBA |
| `.target(window_id)` | draw into a secondary window |
| `active` | 0 turns the camera off |

The visible world area is `window pixels / zoom`, centred on the camera. On a HiDPI screen set
`zoom` to the scale factor to make a world unit a logical pixel.

## Screen and world positions

Use the methods on `CameraView` from the last built frame (`InputState::mouse_pos` is in physical
pixels, origin top left):

- 2D: `world_to_screen_2d(Vec2) -> Option<Vec2>` and `screen_to_world_2d(Vec2) -> Option<Vec2>`
- 3D: `world_to_screen_3d(Vec3) -> Option<Vec2>` (`None` on or behind the camera) and
  `screen_ray(Vec2) -> Option<Ray>` (`origin`, unit `direction`, `.at(t)`)

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_core::render::RenderFrame;

/// (world position under the mouse, screen pixel of the world origin)
fn convert(cx: &Ctx<'_>) -> Option<(Vec2, Vec2)> {
    let frame = cx.resources.get::<RenderFrame>()?;
    let cam = frame.d2.camera.as_ref()?;
    let (mx, my) = cx.input.mouse_pos()?;
    let world = cam.screen_to_world_2d(vec2(mx, my))?;
    let screen = cam.world_to_screen_2d(Vec2::ZERO)?;
    Some((world, screen))
}

fn main() {
    let mut engine = Engine::new("mouse").expect("engine");
    engine.add_system(Stage::Update, |cx| {
        let _ = convert(cx);
    });
    engine.game_loop();
}
```

The frame is built after `Update`, so in `Update` this is last frame's camera. All four methods
return `None` when `viewport` is 0 (a headless engine that had no resize event), on non-finite
inputs, or on a singular camera matrix.

Full signatures: [components](../../reference/rust/core/components.md),
[render](../../reference/rust/core/render.md). Also: [textures.md](textures.md),
[input](../core/input.md), [shaders.md](shaders.md).
