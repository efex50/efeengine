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
        # name, x, y, width, height, radians, r, g, b, a, data0 (4), data1 (4)
        shader.draw_sprite("spark", 0.0, 0.0, 24.0, 24.0, 0.0,
            1.0, 0.6, 0.2, 1.0,
            0.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 0.0, 0.0)
```

| Call | Returns |
|---|---|
| `shader.enable(name)`, `shader.disable(name)`, `shader.status(name)` | status |
| `shader.set4(name, slot, x, y, z, w)` | status; `slot` below the number of `params` |
| `shader.draw_sprite(...)` | status; one quad for this frame only |
| `shader.material_id(name)` | positive id of a `material` shader, or minus a status |

| Status | Meaning |
|---|---|
| 0, 1 | ready, still compiling (both fine) |
| 2, 3 | disabled, unknown name (also: a game script, which has none) |
| 4, 5 | not granted, the renderer cannot do it |
| 6, 7 | bad argument, over a limit |
| 8, 9 | the GPU refused the shader, device lost |

Manifest `kind`: `sprite` (2D, drawn by `draw_sprite`), `effect` and `material` (3D, need
`Render3DPlugin`). No built-in Büke component takes a material id: the game has to offer a
function for it ([shaders in Rust](../rust/render/shaders.md)).

Limits: 4 enabled sprite shaders and 512 quads per frame for each mod; 32 and 4096 for all.

The game must grant `shader.fragment` (and `vertex`, `compute` where used) besides
`"engine.shader"`; a missing shader permission does not refuse the mod, the calls return 4.

Full signatures: [engine.shader](../reference/buke/engine/engine.shader.md). Neighbours: [mods](mods.md).
