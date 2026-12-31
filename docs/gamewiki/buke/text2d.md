# engine.text2d: world-space 2D text

`from engine import text2d`. Needs `efeengine_text2d::Text2DPlugin` on the game. Mods need the
`"engine.text2d"` (or `"engine"`) namespace permission in `mod.toml` to import it.

Because `WorldText` contains a `String`, it cannot be used with `world.insert` or `world.get`. Use
`text2d.set` and `text2d.remove` instead.

```buke script
from engine import world, Transform, text2d

var sign: Entity

func init():
    sign = world.spawn()
    world.insert(sign, Transform(scale = Vec2(1.0, 1.0)))
    text2d.set(sign, "Hello world", 12.0, 1, Vec4(1.0, 0.9, 0.4, 1.0))

func hide_sign():
    text2d.remove(sign)
```

## Calls

| Call | Notes |
|---|---|
| `text2d.set(entity, text: str, size: float, layer: int, color: Vec4) -> int` | attaches or updates `WorldText` on `entity` on the next frame (`PreUpdate`, deterministic `(module, sequence)` order). Existing `bold`, `align`, `wrap_width`, and `anchor` are kept. Text is cut to `1,024` UTF-8 characters with control characters except `\n` stripped. `size` must be finite and `> 0`; `color` is linear straight-alpha RGBA (finite). |
| `text2d.remove(entity) -> int` | removes `WorldText` from `entity` on the next frame. |

Status codes: `0` ok, `1` bad entity, `3` limit (`256` calls per mod per frame across `set` and
`remove`), `4` denied, `5` bad argument, `6` unavailable.

Rust side: [World-space 2D text](../rust/render/text.md). Use `efeengine-world-ui`'s `Text2D` when
you want constant-screen-size overlay labels rather than text that scales and rotates with the
world.
