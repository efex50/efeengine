# engine.particles2d: 2D particle emitters

`from engine import ParticleEmitter2D, particles2d`. Needs `efeengine_particles::Particles2DPlugin`
on the game. Unlike `engine.shader`, **mods still need the `"engine.particles2d"` permission** in
`mod.toml` (and granted by the host policy) to import it.

## Creating and bursting an emitter

Büke fills omitted struct fields with zero. `max_particles = 0` counts as `256`, `paused = 0` runs,
`additive = 0` uses alpha blending, and `local_space = 0` emits in world space. **`size`,
`color_start` and `color_end` have no hidden defaults**, so always set them. Colours are linear
RGBA with straight alpha (`Vec4`).

```buke script
from engine import world, Transform, ParticleEmitter2D, particles2d

var sparks: Entity

func init():
    sparks = world.spawn()
    world.insert(sparks, Transform(scale = Vec2(1.0, 1.0)))
    world.insert(sparks, ParticleEmitter2D(
        layer = 1,
        rate = 0.0,
        lifetime = Vec2(0.4, 0.9),
        speed = Vec2(30.0, 80.0),
        spread = 3.14159,
        gravity = Vec2(0.0, -90.0),
        size = Vec2(6.0, 1.0),
        color_start = Vec4(1.0, 0.85, 0.25, 1.0),
        color_end = Vec4(1.0, 0.3, 0.05, 0.0),
        additive = 1,
        seed = 7,
    ))
    particles2d.burst(sparks, 16)

func frame(dt: float):
    if particles2d.count(sparks) == 0:
        particles2d.burst(sparks, 8)
```

## Calls

| Call | Notes |
|---|---|
| `particles2d.burst(entity, count: int) -> int` | queues `count` particles (clamped to `8192`; negative returns status `5`). Applied in the next frame's `PreUpdate` in deterministic `(module, sequence)` order. |
| `particles2d.clear(entity) -> int` | clears live particles, pending bursts and accumulator, resetting the RNG to `seed`. |
| `particles2d.count(entity) -> int` | returns the last stepped live particle count (`>= 0`), or `-1` (bad entity) / `-3` (mod call limit). |

Status codes: `0` ok, `1` bad entity, `3` limit (`256` calls per mod per frame across `burst`,
`clear` and `count`), `4` denied, `5` bad argument, `6` unavailable.

Rust side: [2D particles](../rust/render/particles.md).
