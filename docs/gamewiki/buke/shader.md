# engine.shader: a mod's own shaders

Only a **mod** can use it, for shaders declared in its own `mod.toml`. How to write the manifest
and the WESL file, with a complete sprite example, is in
[shaders in mods](../../buke/shaders.md); this note adds the call list and limits.

```buke mod
from engine import shader

var active := false

func init():
    var st := shader.enable("spark")
    active = st <= 1

func frame(dt: float):
    if active:
        # name, layer, pos, size, color
        shader.draw_sprite("spark", 0, Vec2(0.0, 0.0), Vec2(24.0, 24.0), Vec4(1.0, 0.6, 0.2, 1.0))
        # name, layer, pos, size, radians, color, data0, data1
        shader.draw_sprite_ex("spark", 0, Vec2(0.0, 0.0), Vec2(24.0, 24.0), 0.0,
            Vec4(1.0, 0.6, 0.2, 1.0), Vec4(0.0, 0.0, 0.0, 0.0), Vec4(0.0, 0.0, 0.0, 0.0))
```

| Call | Returns |
|---|---|
| `shader.enable(name)`, `shader.disable(name)`, `shader.status(name)` | status |
| `shader.set4(name, slot, x, y, z, w)` | status; `slot` below the number of `params` |
| `shader.set_texture(name, slot, texture)` | status; binds a live texture id (`0` = white) to a declared sprite slot (needs `shader.textures`) |
| `shader.draw_sprite(name, layer, pos, size, color)` | status; one unrotated quad on `layer` for this frame only |
| `shader.draw_sprite_ex(name, layer, pos, size, radians, color, data0, data1)` | status; one rotated quad with `data0`/`data1` on `layer` |
| `shader.material_id(name)` | positive id of a `material` shader, or minus a status |

| Status | Meaning |
|---|---|
| 0, 1 | ready, still compiling (both fine) |
| 2, 3 | disabled, unknown name (also: a game script, which has none) |
| 4, 5 | not granted, the renderer cannot do it |
| 6, 7 | bad argument, over a limit |
| 8, 9 | the GPU refused the shader, device lost |

Manifest `kind`: `sprite` (2D, drawn by `draw_sprite` / `draw_sprite_ex`), `effect` and `material` (3D, need
`Render3DPlugin`). No built-in Büke component takes a material id: the game has to offer a
function for it ([shaders in Rust](../rust/render/shaders.md)).

Limits: 4 enabled sprite shaders and 512 quads per frame for each mod; 32 and 4096 for all.

The game must grant `shader.fragment` (and `vertex`, `compute`, `textures`, `loops` where used)
besides `"engine.shader"`; a missing shader permission does not refuse the mod, the calls return 4.

Full signatures: [engine.shader](../reference/buke/engine/engine.shader.md). Neighbours: [mods](mods.md).
