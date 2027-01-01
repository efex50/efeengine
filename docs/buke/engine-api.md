# Engine API

Import namespaces and components by name: `from engine import world, input, Transform`. The complete list with documentation for a game comes from its API index, see [[workflow]].

## world

| Call | Notes |
|---|---|
| `world.spawn()` | new empty `Entity` |
| `world.despawn(e)` | |
| `world.alive(e)` | `bool` |
| `world.query(T)` | `List` of entities with component `T`, **1024 at most** |
| `world.get(e, T)` | a **copy**, or `null` |
| `world.set(e, value)` | writes back a component the entity has |
| `world.insert(e, value)` | adds a component |
| `world.remove(e, T)`, `world.has(e, T)` | |

`set`, `insert`, `remove`, `spawn` and `despawn` take effect at the end of the frame's scripts. Within the same frame you see your own `set`, but not yet your `insert`.

The pattern for everything:

```buke script
from engine import world, Velocity

func frame(dt: float):
    for e in world.query(Velocity):
        var v := world.get(e, Velocity)
        if v == null:
            continue
        v.linear = v.linear * 0.99
        world.set(e, v)
```

## Components

| Component | Fields |
|---|---|
| `Transform` | `position: Vec2`, `rotation: float` (radians), `scale: Vec2` |
| `Velocity` | `linear: Vec2`, `angular: float` |
| `Sprite` | `texture`, `color: Vec4`, `size: Vec2`, `uv_min`, `uv_max`, `layer`, `flip`, `auto_size` (1 = take the texture's size and ignore `size`) |
| `NineSlice2D` | `insets: Vec4` (left, top, right, bottom in image px), `scale` (0 = 1), `repeat`, `hollow` |
| `ParticleEmitter2D` | `texture`, `layer`, `max_particles` (0 = 256), `rate`, `lifetime: Vec2`, `speed: Vec2`, `direction`, `spread`, `gravity: Vec2`, `drag`, `size: Vec2`, `spin: Vec2`, `color_start: Vec4`, `color_end: Vec4`, `additive`, `local_space`, `paused` (0 = running), `seed` (with `Particles2DPlugin`; set `size` and colours) |
| `Parent` | `entity` |
| `Visibility` | `visible` (0 or 1) |
| `Camera` | `zoom`, `clear_color: Vec4`, `active`, ... |
| `Transform3D` | `position: Vec3`, `rotation: Vec4` (quaternion), `scale: Vec3` |
| `GlobalTransform`, `GlobalTransform3D` | read only |

Make one with named fields: `Transform(position = Vec2(1.0, 2.0), scale = Vec2(1.0, 1.0))`. What you leave out is zero.

```buke script
from engine import world, Transform, Sprite, NineSlice2D

func make_panel(tex: int) -> Entity:
    var e := world.spawn()
    world.insert(e, Transform(scale = Vec2(1.0, 1.0)))
    world.insert(e, Sprite(texture = tex, color = Vec4(1.0, 1.0, 1.0, 1.0), size = Vec2(64.0, 32.0), uv_max = Vec2(1.0, 1.0)))
    world.insert(e, NineSlice2D(insets = Vec4(4.0, 4.0, 4.0, 4.0)))
    return e
```

## events

```buke mod
from engine import events

@event
class Scored:
    points: i32

func init():
    events.send(Scored(points = 5))

func frame(dt: float):
    for ev in events.read(Scored):
        print(ev.points)
```

An event sent in this frame is readable in the **next** one, for one frame only. `events.count(T)` counts them. `@event` works in mods only: [[mods]].

## The rest

| Namespace | Functions |
|---|---|
| `input` | `key_down(name)`, `key_pressed(name)`, `key_released(name)`, `mouse_down(button)`, `mouse_x()`, `mouse_y()` |
| `time` | `delta()`, `fixed_delta()`, `elapsed()`, `frame()`; `await time.sleep(s)` in [[tasks]] |
| `random` | `f32()` in 0..1, `range(n)` whole number below `n`, `seed(n)` |
| `math` | `f32` math: `sin cos tan asin acos atan atan2 sqrt abs pow exp ln log log10 hypot floor ceil round trunc fract rem_euclid sign min max clamp lerp inverse_lerp smoothstep to_degrees to_radians pi() tau()` |
| `log` | `info(text)`, `warn(text)`, `error(text)` |
| `script` | `attach(e, "ClassName")` |
| `mods` | `asset_len(path)`, `asset_read(path, buffer)`, `meta_f64(key, default)` |
| `shader` | `enable(name)`, `disable(name)`, `status(name)`, `set4(name, slot, x, y, z, w)`, `draw_sprite(name, layer, pos, size, color)`, `draw_sprite_ex(...)`: mods only, see [[shaders]] |
| `particles2d` | `burst(entity, count)`, `clear(entity)`, `count(entity)`: with `Particles2DPlugin`; mods need the `engine.particles2d` permission (256 calls/frame) |
| `text2d` | `set(entity, text, size, layer, color)`, `remove(entity)`: with `Text2DPlugin`; mods need the `engine.text2d` permission (256 calls/frame) |
| `native` | `from engine import native`: `load`, `unload`, `loaded`, `call` for the mod's own native library; only after the game approved this exact package (`docs/NATIVE_MODS.md`), never through a preset |
| `nav` | `import nav`: `map`, `filter`, `mode`, `revision`, `create_graph`, `add_waypoint2/3`, `add_tri2/3`, `add_quad2/3`, `add_surface`, `connect`, `connect_shared_edges`, `add_link2/3`, `build_map`, `drop_map`, `nearest2/3`, `path2/3`, `status`, `reason`, `count`, `action_count`, `cost`, `point2/3`, `action2/3` (`NavAction2` exposes `velocity`, `has_velocity`, `duration_ticks`, `support_id`, `has_takeoff_interval`, `takeoff_min`, `takeoff_max`), `valid`, `cancel`, `release` (with `NavigationPlugin::new().with_scripts()` and feature `scripts`; mods need the `nav` permission, not granted by any preset; see `docs/NAVIGATION.md`) |

Keys: `"A"`..`"Z"`, `"0"`..`"9"`, `"F1"`.., `"Up"` `"Down"` `"Left"` `"Right"`, `"Space"`, `"Enter"`, `"Escape"`, `"Tab"`, `"Backspace"`, `"LShift"`. Mouse buttons: 0 left, 1 middle, 2 right.

`random` gives the same numbers in every run unless you call `seed`. A game adds its own functions, imported with `from game import ...`; plugins (audio, UI, multiplayer) can add more namespaces.
