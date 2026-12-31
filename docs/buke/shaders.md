# Shaders in mods

A mod can bring its own GPU shader. In a 2D game that is a `sprite` shader: the script says where to draw a rectangle, the shader decides the colour of every pixel in it. The game must install `SpriteShaderPlugin` and grant `shader.fragment`. A complete mod: `examples/ruin_blade/mods/arcane_sparks`.

```text
my_mod/
  mod.toml
  src/main.buke
  assets/shaders/spark.wesl     packed as shaders/spark.wgsl
```

Add this to `mod.toml` ([[mods]]). `path` names the packed `.wgsl` file, not the `.wesl` source.

```toml
[permissions]
namespaces = ["engine.shader"]

[permissions.shader]
fragment = true
# textures = true             # only needed if the shader samples tex0..tex3

[[meta.shader]]
abi = 1
name = "spark"
kind = "sprite"
path = "shaders/spark.wgsl"
fragment = "fs_main"
blend = "additive"            # light: fire, magic. "alpha": smoke, shadows
params = [[1.0, 0.0, 0.0, 0.0]]
# textures = [{ path = "shaders/noise.png", filter = "linear", wrap = "repeat" }]
```

Loops need `shader.loops`, which games rarely grant. Up to 4 texture slots (`tex0`..`tex3`, `samp0`..`samp3`) may be declared on a sprite shader; using any texture binding also needs `shader.textures`. Each PNG lives under `shaders/`, is checked from its header before decoding (max 1024x1024 each, 4 MiB decoded per mod counted once per unique file, 5 MiB compressed), and is unloaded with the mod. Leave `path` out for a slot you bind at run time with `shader.set_texture(name, slot, texture)` (0 = white). `filter` is `"nearest"` (default) or `"linear"`; `wrap` is `"clamp"` (default) or `"repeat"`. `uv` goes from 0 to 1. `data0` and `data1` are eight numbers of your choice, different for each rectangle. `params.slots` are shared by all of them; change one with `shader.set4`.

```wgsl
import efe::sprite::{SpriteIn, params};

@fragment
fn fs_main(i: SpriteIn) -> @location(0) vec4<f32> {
    let p = i.uv * 2.0 - vec2f(1.0);
    let glow = 1.0 - smoothstep(0.0, 1.0, dot(p, p));
    return vec4f(i.color.rgb * params.slots[0].x, i.color.a * glow * (1.0 - i.data0.x));
}
```

```buke mod
from engine import shader, world, Transform, Velocity

var active: bool = false
var age: float = 0.0

func init():
    var st := shader.enable("spark")
    active = st <= 1
    if not active:
        print(f"spark: no shader, status {st}")

func frame(dt: float):
    if not active:
        return
    age = (age + dt) % 1.0
    for e in world.query(Velocity):
        var t := world.get(e, Transform)
        if t == null:
            continue
        # name, layer, pos, size, radians, colour, data0, data1
        shader.draw_sprite_ex(
            "spark", 0, t.position, Vec2(24.0, 24.0), 0.0,
            Vec4(1.0, 0.5, 0.1, 1.0),
            Vec4(age, 0.0, 0.0, 0.0),
            Vec4(0.0, 0.0, 0.0, 0.0)
        )
```

For an unrotated quad with zero `data0` and `data1`, use the shorter form:

```buke mod
from engine import shader

func frame(dt: float):
    shader.draw_sprite("spark", 0, Vec2(0.0, 0.0), Vec2(24.0, 24.0), Vec4(1.0, 0.5, 0.1, 1.0))
```

(Reading `Transform` and `Velocity` also needs `engine.world` under `namespaces`.)

Rules:

- `draw_sprite` and `draw_sprite_ex` draw for **one frame**. Call them again in every `frame`, also while the game is paused.
- Positions and sizes are in world units (`Vec2`), the colour is linear `Vec4`, not sRGB.
- `layer` is an `i32` matching the game's sprite layers. Inside one layer, sprites and 9-slices draw first, then quad batches (particles, text), then sprite-shader quads; higher layers cover lower ones.
- Very large rectangles are dropped: together those of one mod may cover the screen twice. Area and buffer budgets are charged in submission order before sorting by layer.
- A shader never stops the mod. Every call returns a status; check it once and carry on without the effect.

| Status | Meaning |
|---|---|
| 0, 1 | ready; still compiling (draw anyway) |
| 2, 3 | disabled; no shader of that name |
| 4, 5 | the game did not grant it; the graphics mode cannot do it |
| 6 | a bad argument, or a call outside `frame` |
| 7 | over a limit: 512 rectangles per mod and frame, 4 active sprite shaders per mod |
| 8, 9 | the GPU refused the shader; the device was lost |

Particles are cheap for the GPU but not for the script. Keep a fixed list of a few hundred objects and reuse them, as `arcane_sparks` does.
