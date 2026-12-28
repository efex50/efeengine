# Textures

`Textures` is the engine's image store: add RGBA pixels or a PNG, get a `TextureHandle` to put in a
`Sprite`, UI image or `Sprite2D`.

```rust
use efeengine_core::prelude::*;
use efeengine_core::render::Image;

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");

    let pixels = vec![255u8; 16 * 8 * 4];
    let image = Image::new(16, 8, pixels).expect("length is width * height * 4");
    let handle = engine.textures_mut().add(image);
    assert_eq!(engine.textures().size(handle), Some((16, 8)));

    // same handle, new content, any size
    engine.textures_mut().replace(handle, Image::solid(4, 4, [0, 255, 0, 255])).expect("exists");
    assert_eq!(engine.textures().size(handle), Some((4, 4)));

    assert!(engine.textures_mut().remove(handle));
}
```

In a system the store is a resource: `cx.resources.get_mut::<Textures>()`.

## Calls

| Call | Does |
|---|---|
| `Image::new(w, h, rgba8)` | checks length and non-zero size, returns `Result` |
| `Image::solid(w, h, [r,g,b,a])` | one colour; panics on a zero size |
| `Image::from_png(bytes)` | decode a PNG |
| `Textures::add(image)` | returns a new handle |
| `Textures::add_png(bytes)` | decode and add, all targets |
| `Textures::load_png(path)` | read a file and add; native only |
| `Textures::replace(handle, image)` | new pixels for a handle; `Err` if unknown |
| `Textures::remove(handle)` | `false` if unknown |
| `Textures::size(handle)`, `get(handle)` | `(w, h)`, `Arc<Image>` |

For web builds embed assets with `include_bytes!` and `add_png`; there is no file system.

```rust,no_run
use efeengine_core::prelude::*;

fn main() {
    let mut engine = Engine::new("png").expect("engine");
    match engine.textures_mut().load_png("assets/hero.png") {
        Ok(hero) => {
            engine.world_mut().spawn((Transform::default(), Sprite::new(hero)));
        }
        Err(e) => global_error(&format!("hero.png: {e}")),
    }
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    engine.game_loop();
}
```

## Rules and traps

- Pixels are 8-bit RGBA, straight (not premultiplied) alpha, sRGB encoded, rows from the top.
- The PNG decoder refuses more than 16384 pixels per side. A texture over the GPU's own limit
  (often much lower on WebGL2) is not uploaded: it logs a warning and draws white.
- A handle the renderer does not know also draws white. Ids are never reused; 0 means none.
- Filtering is a property of the renderer, not of a texture. Default is nearest (crisp pixel art).
  For bilinear: `engine.set_renderer_2d(SpriteRenderer::with_linear_filtering())`.
  With `SpriteShaderPlugin` set its `linear_filtering` field instead, because it installs its own
  renderer.
- Sampling is clamp-to-edge and there are no mipmaps: tile with several sprites, and expect
  shimmering when large images are drawn very small.
- Each `replace` uploads the whole image again. It is fine for occasional updates and small
  images, costly for large ones every frame.
- Draw order follows layers, not textures. Neighbouring sprites with the same texture are batched,
  so a sprite sheet is cheaper than many textures.
- 3D models carry their own images: see [render3d.md](render3d.md).

Full signatures: [render](../../reference/rust/core/render.md). Also: [sprites.md](sprites.md),
[draw2d.md](draw2d.md).
