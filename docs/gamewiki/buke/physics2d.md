# physics2d: 2D bodies, rays, characters and triggers

`import physics2d`. Needs `efeengine_physics2d::Physics2DPlugin` on the game. It is a top-level
namespace, not part of `engine`. It can coexist with `physics3d` in the same engine.

Default units are pixels (32 units per metre), +Y up. The entity needs a `Transform` with positive
scale.

- Calls that change something return a status at once (`0` is ok) and take effect at the start of
  the next frame, in call order.
- Queries answer at once, with the state after the last physics step. In `init()` there is no
  physics to ask yet: they return status `6`.

## A falling box

```buke script
from engine import world, Transform
import physics2d

var box_e: Entity

func init():
    var floor := world.spawn()
    world.insert(floor, Transform(position = Vec2(0.0, -16.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(floor, "fixed")
    physics2d.add_box(floor, Vec2(320.0, 16.0))

    box_e = world.spawn()
    world.insert(box_e, Transform(position = Vec2(0.0, 128.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(box_e, "dynamic")
    physics2d.add_box(box_e, Vec2(16.0, 16.0))
    physics2d.set_material(box_e, 0.6, 0.2)
    physics2d.set_mass(box_e, 2.0)

func frame(dt: float):
    var t := world.get(box_e, Transform)
    if t != null and t.position.y < 18.0:
        physics2d.impulse(box_e, Vec2(0.0, 220.0))
```

Use `physics2d.set_one_way(entity, true)` to turn a collider into a one-way platform, or
`physics2d.add_segment(entity, a, b)` for a thin edge.

## Shooting with a ray

`cast_ray`, `cast_ray_groups` and `cast_ball` return a `RayHit2D` (`hit`, `entity`, `point`,
`normal`, `distance`, `sensor`, `status`). To exclude nothing, pass an uninitialized
`var none_e: Entity`.

```buke script
from engine import world, Transform
import physics2d
from physics2d import RayHit2D

var target: Entity
var none_e: Entity

func init():
    target = world.spawn()
    world.insert(target, Transform(position = Vec2(160.0, 32.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(target, "fixed")
    physics2d.add_box(target, Vec2(16.0, 16.0))

func frame(dt: float):
    var hit: RayHit2D = physics2d.cast_ray(Vec2(0.0, 32.0), Vec2(1.0, 0.0), 400.0, none_e)
    if hit.hit and hit.entity == target:
        print(f"hit at x={hit.point.x:.1f}, d={hit.distance:.1f}")
```

`overlap_ball(center, radius)` and `overlap_box(center, half_extents)` return the number of solid
colliders found (capped at 1024, sorted by handle bits, or a negative status); read them with
`overlap_entity(i)`.

## A walking character

The engine steps script characters in `FixedUpdate` (gravity, slopes, steps, walls, one-way
platforms). Keep `scale = Vec2(1.0, 1.0)` on character entities.

```buke script
from engine import world, input, Transform
import physics2d

var player: Entity

func init():
    var floor := world.spawn()
    world.insert(floor, Transform(position = Vec2(0.0, -16.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(floor, "fixed")
    physics2d.add_box(floor, Vec2(400.0, 16.0))

    player = world.spawn()
    world.insert(player, Transform(position = Vec2(0.0, 30.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_character(player, 56.0, 12.0)
    physics2d.set_character_step(player, 11.0, 45.0)

func frame(dt: float):
    var vx := 0.0
    if input.key_down("D"):
        vx = 140.0
    elif input.key_down("A"):
        vx = -140.0
    physics2d.set_character_velocity(player, Vec2(vx, 0.0))
    if input.key_pressed("Space") and physics2d.grounded(player):
        physics2d.jump(player, 260.0)
```

## A trigger zone

`CollisionStarted2D`, `CollisionStopped2D`, `SensorEntered2D` and `SensorExited2D` are host-only
events broadcast to all modules (suffixed `2D` so they do not clash with `physics3d`). Sending them
from a script traps.

```buke script
from engine import world, events, Transform
import physics2d
from physics2d import SensorEntered2D, SensorExited2D

var zone: Entity

func init():
    zone = world.spawn()
    world.insert(zone, Transform(position = Vec2(0.0, 32.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(zone, "fixed")
    physics2d.add_box(zone, Vec2(24.0, 24.0))
    physics2d.set_sensor(zone, true)

func frame(dt: float):
    for ev in events.read(SensorEntered2D):
        if ev.sensor == zone:
            print("entered")
    for ev in events.read(SensorExited2D):
        if ev.sensor == zone:
            print("exited")
```

## Status codes and mod limits

- `0` ok, `1` bad/stale entity, `3` limit (mod cap: 1024 queued ops and 1024 queries per frame),
  `4` denied (a mod cannot call `set_gravity` unless allowed via
  `Physics2DScripts::allow_mod_gravity`), `5` bad argument, `6` unavailable, `7` not grounded
  (`jump` refused).
- Body kinds: `"dynamic"`, `"fixed"`, `"kinematic"`, `"kinematic_velocity"`.
- A mod needs `"physics2d"` in `[permissions].namespaces` (and `"engine.events"` to read events).

Full signatures: [physics2d](../reference/buke/engine/physics2d.md),
[types](../reference/buke/engine/types.md). Neighbours: [events](events.md), [mods](mods.md).
