# world: entities and components

`from engine import world` plus the components by name. This is how a script sees and changes the game.

```buke script
from engine import world, Transform, Sprite

var box: Entity

func init():
    box = world.spawn()
    world.insert(box, Transform(scale = Vec2(1.0, 1.0)))
    world.insert(box, Sprite(color = Vec4(1.0, 0.5, 0.0, 1.0), size = Vec2(16.0, 16.0)))

func frame(dt: float):
    var t := world.get(box, Transform)     # a copy, or null
    if t == null:
        return
    t.position.x += 40.0 * dt
    world.set(box, t)                      # without this nothing changes
```

## Calls

| Call | Returns | Does |
|---|---|---|
| `world.spawn()` | `Entity` (null handle if the pool is empty) | new empty entity |
| `world.despawn(e)` | `int`: 0 ok, 1 stale | removes it |
| `world.alive(e)` | `bool` | |
| `world.query(T)` | `List` of entities, at most 1024: the rest is left out without an error | all that have `T` |
| `world.get(e, T)` | a copy of the component, or `null` | |
| `world.has(e, T)` | `bool` | |
| `world.set(e, value)` | `int`: 0, 1 stale, 2 has no such component, 5 read only | overwrites an existing one |
| `world.insert(e, value)` | `int`: 0, 1 stale, 5 read only | adds or replaces |
| `world.remove(e, T)` | `int`: 0, 1 stale, 5 read only | |
| `world.component_id("Transform")` | `int`, `-1` if unknown | ids may be negative: compare with `-1` |
| `world.tick()` | `int` | current change tick |
| `world.changed(e, id, since)` | `int`: 1 changed, 0 not, negative on error | |

`world.changed` compares "at or after `since`" (inclusive). Store `world.tick()` and pass it next
frame to see your own writes of the frame in between, as well as later writes by other modules or
Rust systems. A change made earlier in the same tick may be reported a second time.

## When changes happen

All scripts of a frame run first in `Update`; structural changes are applied after that.

| You did | In the same frame you see |
|---|---|
| `set` | your own `get` returns the new value; other modules see the old one |
| `insert` | nothing: `has` is false, `get` is null, `set` returns 2, `query` misses it |
| `spawn` | `alive` is true, it has no components yet |
| `remove`, `despawn` | still there; `alive` stays true |

So build a component completely, then `insert` it once. If two modules `set` the same component,
the later module wins (a warning is logged).

## Spawn limit

`spawn` takes entities from a pool reserved before the scripts run: **64** at first (also in
`init`), afterwards twice what the module used last frame, up to 65,536. Past the pool it returns
a null handle, and `insert` on it silently returns 1. Spread big spawns over several frames.

## Components

Omitted fields of a constructor are **zero**. Give `scale`, and `color` and `size` of a sprite.

| Component | Fields |
|---|---|
| `Transform` | `position: Vec2` (world units, y up), `rotation` (radians, counter-clockwise), `scale: Vec2` |
| `Velocity` | `linear: Vec2` (units per second), `angular`; the engine applies it to `Transform` in `FixedUpdate` |
| `Sprite` | `texture` (id, 0 = flat white), `color: Vec4`, `size: Vec2`, `uv_min`, `uv_max` (both zero samples one texel: set `uv_max = Vec2(1.0, 1.0)` for a textured sprite), `layer` (higher on top), `flip` (1 horizontal, 2 vertical), `auto_size` (non-zero: size = texture size) |
| `NineSlice2D` | `insets: Vec4` (left, top, right, bottom in image px), `scale` (0 = 1), `repeat` (non-zero tiles), `hollow` (non-zero skips centre) |
| `Camera` | `active` (must be non-zero), `zoom` (pixels per unit), `kind` (0 2D, 1 3D), `clear_color: Vec4`, `near`, `far`, `fov_y`, `target` (window) |
| `Parent` | `entity`: the transform becomes relative to it |
| `Visibility` | `visible` (0 hides; no component = visible) |
| `Transform3D` | `position: Vec3`, `rotation: Vec4` (quaternion x y z w), `scale: Vec3` |
| `GlobalTransform` | read only: `x_axis`, `y_axis`, `translation` (world position) |
| `GlobalTransform3D` | read only: `x_axis`, `y_axis`, `z_axis`, `translation` |
| `TextureHandle`, `MeshHandle` | `id` |
| `EditorId` | `id` |

`GlobalTransform` is computed after `Update`, so it shows last frame's place.
Your own components need a mod: [mods](mods.md).

Full signatures: [engine.world](../reference/buke/engine/engine.world.md),
[types](../reference/buke/engine/types.md). Neighbours: [events](events.md), [recipes](recipes.md).
