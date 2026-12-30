# physics3d: bodies, rays, characters and triggers

`import physics3d`. Needs `efeengine_physics3d::Physics3DPlugin` on the game. It is a top-level
namespace, not part of `engine`.

Units are metres, kilograms and seconds, +Y up. The entity needs a `Transform3D` with a scale.

- Calls that change something return a status at once (`0` is ok) and take effect at the start of
  the next frame, in call order. You can use them on an entity that you spawned a line before.
- Queries answer at once, with the state after the last physics step. In `init()` there is no
  physics to ask yet: they return status `6`.

## A falling box

Calls on the same entity in one frame compose in order (`add_body`, `add_box`, `set_material`,
`set_mass` apply before the body's first step).

```buke script
from engine import world, Transform3D
import physics3d

var box_e: Entity

func init():
    var floor := world.spawn()
    world.insert(floor, Transform3D(position = Vec3(0.0, -0.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(floor, "fixed")
    physics3d.add_box(floor, Vec3(10.0, 0.5, 10.0))

    box_e = world.spawn()
    world.insert(box_e, Transform3D(position = Vec3(0.0, 4.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(box_e, "dynamic")
    physics3d.add_box(box_e, Vec3(0.5, 0.5, 0.5))
    physics3d.set_material(box_e, 0.6, 0.1)
    physics3d.set_mass(box_e, 2.0)

func frame(dt: float):
    var t := world.get(box_e, Transform3D)
    if t != null and t.position.y < 0.6:
        physics3d.impulse(box_e, Vec3(0.0, 6.0, 0.0))
```

## Shooting with a ray

`cast_ray`, `cast_ray_groups` and `cast_ball` return a `RayHit` (`hit`, `entity`, `point`, `normal`,
`distance`, `sensor`, `status`). To exclude nothing, pass an uninitialized `var none_e: Entity`.

```buke script
from engine import world, Transform3D
import physics3d
from physics3d import RayHit

var target: Entity
var none_e: Entity

func init():
    target = world.spawn()
    world.insert(target, Transform3D(position = Vec3(0.0, 1.0, 5.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(target, "fixed")
    physics3d.add_box(target, Vec3(0.5, 0.5, 0.5))

func frame(dt: float):
    var hit: RayHit = physics3d.cast_ray(Vec3(0.0, 1.0, 0.0), Vec3(0.0, 0.0, 1.0), 20.0, none_e)
    if hit.hit and hit.entity == target:
        print(f"hit at z={hit.point.z:.2f}, d={hit.distance:.2f}")
```

`overlap_ball(center, radius)` and `overlap_box(center, half_extents)` return the number of solid
colliders found (capped at 1024, sorted by handle bits, or a negative status); read them with
`overlap_entity(i)`. Each module has its own overlap buffer.

## A walking character

The engine steps script characters in `FixedUpdate` (gravity, slopes, steps, walls) so movement does
not depend on frame rate. Characters also carry a kinematic capsule collider, so they trigger
sensors. Keep `scale = Vec3(1.0, 1.0, 1.0)` on character entities.

```buke script
from engine import world, input, Transform3D
import physics3d

var player: Entity

func init():
    var floor := world.spawn()
    world.insert(floor, Transform3D(position = Vec3(0.0, -0.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(floor, "fixed")
    physics3d.add_box(floor, Vec3(20.0, 0.5, 20.0))

    player = world.spawn()
    world.insert(player, Transform3D(position = Vec3(0.0, 0.9, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_character(player, 1.8, 0.35)
    physics3d.set_character_step(player, 0.35, 45.0)

func frame(dt: float):
    var vx := 0.0
    if input.key_down("D"):
        vx = 4.0
    elif input.key_down("A"):
        vx = -4.0
    physics3d.set_character_velocity(player, Vec3(vx, 0.0, 0.0))
    if input.key_pressed("Space") and physics3d.grounded(player):
        physics3d.jump(player, 6.0)
```

## Forces, explosions and impacts

- `physics3d.force(e, vec)`, `torque(e, vec)` and `force_at(e, vec, point)` apply for every fixed
  step of the next frame (0, 1 or several) and do not persist across frames or disturb raw Rapier
  forces. Call them each `frame(dt)` for continuous thrust or wind.
- `physics3d.impulse_at(e, impulse, point)` applies an immediate off-center impulse.
- `physics3d.explosion(center, radius, strength, blocked_by_walls)` pushes dynamic bodies outward
  with linear falloff `1 - dist / radius`. When `blocked_by_walls` is `true`, fixed/static colliders
  block line of sight.
- `physics3d.set_impact_events(e, on, min_strength)` opts a solid collider into the host-only
  `Impact` event (off by default, `min_strength` is in N·s, `>= 0`).

`CollisionStarted`, `CollisionStopped`, `SensorEntered`, `SensorExited` and `Impact` are host-only
events broadcast to all modules. Sending them from a script traps. They are forwarded from each
fixed step so no event is lost or doubled on frames with 0 or several fixed steps.

`Impact` carries `a`, `b`, `body_a`, `body_b` (`0` for standalone colliders), `point`, `normal`
(pointing from `a` toward `b`) and `impulse` (N·s). For a compound body, these events carry the
**collider entity** in `a`/`b`, and the ancestor body in `body_a`/`body_b`.

```buke script
from engine import world, events, Transform3D
import physics3d
from physics3d import Impact

var floor_e: Entity
var ball_e: Entity

func init():
    floor_e = world.spawn()
    world.insert(floor_e, Transform3D(position = Vec3(0.0, -0.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(floor_e, "fixed")
    physics3d.add_box(floor_e, Vec3(10.0, 0.5, 10.0))

    ball_e = world.spawn()
    world.insert(ball_e, Transform3D(position = Vec3(0.0, 4.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(ball_e, "dynamic")
    physics3d.add_ball(ball_e, 0.5)
    physics3d.set_impact_events(ball_e, true, 1.0)

func frame(dt: float):
    for ev in events.read(Impact):
        if ev.body_a == ball_e or ev.body_b == ball_e:
            print(f"hit impulse={ev.impulse:.2f} at y={ev.point.y:.2f}")
```

## A trigger zone

For a compound body (child colliders under a parent `RigidBody3D`), these events carry the
**collider entity**, not the ancestor body entity.

```buke script
from engine import world, events, Transform3D
import physics3d
from physics3d import SensorEntered, SensorExited

var zone: Entity

func init():
    zone = world.spawn()
    world.insert(zone, Transform3D(position = Vec3(0.0, 1.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(zone, "fixed")
    physics3d.add_box(zone, Vec3(1.5, 1.0, 1.5))
    physics3d.set_sensor(zone, true)

func frame(dt: float):
    for ev in events.read(SensorEntered):
        if ev.sensor == zone:
            print("entered")
    for ev in events.read(SensorExited):
        if ev.sensor == zone:
            print("exited")
```

## Joints

Attach a joint to its own entity (no `Transform3D` needed) or to one of the two bodies:

- `add_joint_fixed(joint, body1, body2, anchor1, anchor2)`
- `add_joint_ball(joint, body1, body2, anchor1, anchor2)`
- `add_joint_hinge(joint, body1, body2, anchor1, anchor2, axis)`
- `add_joint_slider(joint, body1, body2, anchor1, anchor2, axis)`
- `add_joint_rope(joint, body1, body2, anchor1, anchor2, max_length)`
- `add_joint_spring(joint, body1, body2, anchor1, anchor2, rest_length, stiffness, damping)`
- `remove_joint(joint)`
- `set_joint_limits(joint, min, max)` (radians for hinge, metres for slider)
- `set_joint_motor(joint, mode, target, stiffness, damping, max_force)` where `mode` is
  `"velocity"`, `"position"` or `"off"`
- `set_joint_contacts(joint, on)`
- `set_joint_break_force(joint, force)` and `set_joint_break_impulse(joint, impulse)`

Calls compose in order in one frame. When a joint exceeds its break threshold it is removed and the
host-only event `JointBroken` (`entity`, `body1`, `body2`, `impulse`, `force`) is broadcast.
Sending `JointBroken` from a script traps.

```buke script
from engine import world, events, Transform3D
import physics3d
from physics3d import JointBroken

var door: Entity
var hinge: Entity

func init():
    var post := world.spawn()
    world.insert(post, Transform3D(position = Vec3(0.0, 0.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(post, "fixed")
    physics3d.add_box(post, Vec3(0.1, 1.0, 0.1))

    door = world.spawn()
    world.insert(door, Transform3D(position = Vec3(0.5, 0.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(door, "dynamic")
    physics3d.add_box(door, Vec3(0.5, 1.0, 0.05))

    hinge = world.spawn()
    physics3d.add_joint_hinge(hinge, post, door, Vec3(0.0, 0.0, 0.0), Vec3(-0.5, 0.0, 0.0), Vec3(0.0, 1.0, 0.0))
    physics3d.set_joint_contacts(hinge, false)
    physics3d.set_joint_limits(hinge, 0.0, 1.57)
    physics3d.set_joint_motor(hinge, "velocity", 2.0, 0.0, 10.0, 100.0)

func frame(dt: float):
    for ev in events.read(JointBroken):
        if ev.entity == hinge:
            print("hinge broke")
```

## Status codes and mod limits

- `0` ok, `1` bad/stale entity, `3` limit (mod cap: 1024 queued ops and 1024 queries per frame),
  `4` denied (a mod cannot call `set_gravity` unless the game calls
  `Physics3DScripts::allow_mod_gravity`), `5` bad argument (NaN, infinite, non-positive size, zero
  direction, unknown body kind, mask outside `0..=4294967295`), `6` unavailable (outside the `Update`
  script stage, or `Physics3D` was removed), `7` not grounded (`jump` refused).
- A game script has no op or query caps and may change gravity. A mod needs `"physics3d"` in
  `[permissions].namespaces` (and `"engine.events"` to read physics events).
- Body kinds: `"dynamic"`, `"fixed"`, `"kinematic"`, `"kinematic_velocity"`.
- Rust game systems in `Stage::Update` should not access or remove `Physics3D` at orders
  `order::SCRIPTS - 1` through `order::SCRIPTS + 1` (the lending window); all other orders and
  stages keep normal access.

Full signatures: [physics3d](../reference/buke/engine/physics3d.md),
[types](../reference/buke/engine/types.md). Neighbours: [events](events.md), [mods](mods.md).
