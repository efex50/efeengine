# 3D physics

`efeengine-physics3d` adds rigid bodies, colliders, ray and shape queries, events and a character
controller. It is built on Rapier (`rapier3d` 0.36.1) and runs natively, on the web and on headless
servers.

Büke scripts and mods reach it through the `physics3d` namespace: see
[physics3d in Büke](../buke/physics3d.md). For 2D, see [2D physics](physics2d.md).

Add the crate and the plugin:

```toml
[dependencies]
efeengine-physics3d = { path = "../efeengine/crates/physics3d" }   # point at your engine checkout
```

`engine.add_plugin(Physics3DPlugin::new())` installs it. Gravity is `(0, -9.81, 0)`; change it with
`Physics3DPlugin::with_config(Physics3DConfig { gravity })`.

Units are metres, kilograms and seconds, +Y up. A physics object is an entity with a
`Transform3D` and a `Collider3D`, and usually a `RigidBody3D`.

```rust
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, Physics3DPlugin, RigidBody3D};

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");

    // A floor with its top at y = 0, and a box that falls on it.
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, -0.5, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(10.0, 0.5, 10.0), // half sizes
    ));
    let crate_box = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 3.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));

    engine.run_frames(180, 1.0 / 60.0);
    let y = engine.world().get::<&Transform3D>(crate_box).expect("alive").position[1];
    assert!((y - 0.5).abs() < 0.05, "rests on the floor, y = {y}");
}
```

Whole programs: [walk an FPS character](recipes.md#walk-an-fps-character),
[shoot with a raycast](recipes.md#shoot-with-a-raycast), and `examples/physics3d`.

## Bodies

| Constructor | Moved by | Use for |
|---|---|---|
| `RigidBody3D::dynamic()` | gravity, forces, collisions | crates, balls, debris |
| `RigidBody3D::fixed()` | nothing | floors, walls, level geometry |
| `RigidBody3D::kinematic_position()` | you set its pose | characters, lifts, doors |
| `RigidBody3D::kinematic_velocity()` | you set its velocity | conveyors, spinning blades |

Kinematic bodies push dynamic bodies and are never pushed. A `Collider3D` without any body is a
static collider, so level geometry and trigger volumes work without one.

Builders: `with_gravity_scale`, `with_damping(linear, angular)`, `with_linear_velocity`,
`with_angular_velocity` (initial, applied only when the body is created), `with_ccd(true)` (small
fast bodies do not pass through thin walls), `with_locked_axes(LockedAxes3D::ROTATION)` and
`with_can_sleep(false)`.

## Colliders

| Constructor | Shape |
|---|---|
| `Collider3D::ball(radius)` | sphere |
| `Collider3D::cuboid(hx, hy, hz)` | box, **half** sizes |
| `Collider3D::capsule_y(half_height, radius)` | upright capsule, total height `2 * (half_height + radius)` |
| `Collider3D::cylinder(half_height, radius)` | upright cylinder |
| `Collider3D::convex_hull(points)` | convex shape around at least 4 points that are not in one plane |
| `Collider3D::trimesh(vertices, indices)` | triangle mesh, for static level geometry |
| `Collider3D::heightfield(heights, rows, cols, scale)` | terrain; `heights[row * cols + col]`, rows along +Z, columns along +X, `scale` is the total size |

The shape is centred on the entity. `Transform3D.scale` scales it too (a ball uses the largest
axis; a capsule or cylinder radius uses the larger of x and z).

| Builder | Default | Meaning |
|---|---|---|
| `with_friction(f)` | `0.5` | `0` is ice |
| `with_restitution(r)` | `0` | bounciness, `1` keeps all speed |
| `with_density(d)` | `1.0` | a 1 m cube weighs 1 kg |
| `with_mass(kg)` | | sets the mass instead of the density |
| `with_sensor(true)` | `false` | trigger volume: reports overlaps, blocks nothing |
| `with_collision_groups(g)` | all | who touches whom |
| `with_events(false)` | `true` | no collision/sensor events for this collider |
| `with_impact_events(true)` | `false` | emit `Impact3D` events on solid contact onset (zero cost when off) |
| `with_impact_threshold(min_ns)` | `0.0` | minimum contact impulse (N·s) for `Impact3D` |

Groups are two bit masks. Two colliders touch only if each one's `memberships` has a bit in the
other's `filter`:

```rust
use efeengine_physics3d::{Collider3D, CollisionGroups3D};

const PLAYER: u32 = 1;
const ENEMY: u32 = 2;

fn main() {
    // A player that touches everything except other players.
    let groups = CollisionGroups3D::new(PLAYER, u32::MAX & !PLAYER);
    let player = Collider3D::capsule_y(0.55, 0.35).with_collision_groups(groups);
    let enemy = Collider3D::ball(0.5).with_collision_groups(CollisionGroups3D::new(ENEMY, u32::MAX));
    assert_ne!(player.collision_groups, enemy.collision_groups);
}
```

## Compound bodies

For a body made of several shapes, give child entities a `Parent`, a `Transform3D` (relative to the
body) and a `Collider3D`, but no `RigidBody3D`. Queries and events report the child as `entity`
and the root as `body`.

```rust
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, Physics3D, Physics3DPlugin, RigidBody3D};

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    // A dumbbell: one body, two balls.
    let body = engine.world_mut().spawn((Transform3D::default(), RigidBody3D::dynamic()));
    for x in [-1.0, 1.0] {
        engine.world_mut().spawn((Parent::new(body), Transform3D::from_position(vec3(x, 0.0, 0.0)), Collider3D::ball(0.4)));
    }
    engine.run_frames(2, 1.0 / 60.0);
    let physics = engine.resources().get::<Physics3D>().expect("plugin");
    assert_eq!((physics.body_count(), physics.collider_count()), (1, 2));
}
```

## Joints

Attach a `Joint3D` component to its own entity (no `Transform3D` needed) or to one of the two
connected bodies. It syncs like bodies and colliders: you may spawn it before its bodies, change
motor targets or limits without recreating it, or remove either side. If `body1` or `body2` is a
compound child collider entity, it resolves to that collider's owning body and transforms the local
anchor and axis/rotation into the body's space (including the body's world scale).

| Constructor | Motion allowed |
|---|---|
| `Joint3D::fixed(a, b)` | none (welded rigidly; set frames with `with_local_rotations`) |
| `Joint3D::spherical(a, b)` | free rotation around the anchors (ball-and-socket) |
| `Joint3D::revolute(a, b, axis)` | rotation around `axis` (hinge; supports limits and motor) |
| `Joint3D::prismatic(a, b, axis)` | sliding along `axis` (slider; supports limits and motor) |
| `Joint3D::rope(a, b, max_length)` | anchor distance stays `<= max_length` (`> 0`) |
| `Joint3D::spring(a, b, rest_length, stiffness, damping)` | force-based spring-damper pulling toward `rest_length` |

Builders: `with_local_anchors(a1, a2)`, `with_local_anchor1`, `with_local_anchor2`,
`with_local_rotations`, `with_axes(a1, a2)`, `with_limits(min, max)` (radians for revolute, metres
for prismatic), `with_motor(JointMotor3D::velocity(target, strength))` or
`JointMotor3D::position(target, stiffness, damping)` (with optional `.with_max_force(max)`),
`with_contacts_enabled(bool)` (defaults to `true`), `with_break_force(f)` and
`with_break_impulse(j)`.

When a joint exceeds its break threshold, the plugin removes it and sends `JointBroken3D`
(`entity`, `body1`, `body2`, `impulse`, `force`). Because Rapier `0.36.1` retains only the last
internal solver substep, `impulse` is scaled by `num_solver_iterations` and `force = impulse / dt`
(exact for steady loads; single-frame spikes may need `num_solver_iterations = 1`). On
`FixedUpdate` readers use `Physics3D::last_broken_joint_events()`. Joints inserted directly via
`impulse_joints_mut()` are never touched by sync.

```rust
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, Joint3D, Physics3DPlugin, RigidBody3D};

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    let hook = engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, 5.0, 0.0)), RigidBody3D::fixed()));
    let weight = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 3.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.3),
    ));
    // Pin a point 2 m above the weight's centre to the hook.
    engine.world_mut().spawn((Joint3D::spherical(hook, weight).with_local_anchor2(vec3(0.0, 2.0, 0.0)),));
    engine.run_frames(120, 1.0 / 60.0);
    let y = engine.world().get::<&Transform3D>(weight).expect("alive").position[1];
    assert!((y - 3.0).abs() < 0.1, "hangs on the joint, y = {y}");
}
```

## Moving things

Everything that acts on a body is a method of the `Physics3D` resource
(`cx.resources.get_mut::<Physics3D>()`).

| To | Do |
|---|---|
| teleport a body | write its `Transform3D`; velocity is kept |
| read or set velocity | `linear_velocity(e)`, `set_linear_velocity(e, v)`, `angular_velocity`, `set_angular_velocity` |
| hit something once | `apply_impulse(e, impulse)`, `apply_torque_impulse(e, impulse)`, `apply_impulse_at_point(e, impulse, point)` |
| push continuously | `apply_force(e, force)`, `apply_torque(e, torque)`, `apply_force_at_point(e, force, point)` (or `ConstantForce3D` component) |
| radial blast | `explosion(center, radius, strength, &filter)`, `explosion_occluded(..., &occlusion_filter)` |
| move a `kinematic_position` body | write `Transform3D` every fixed step, or `set_next_kinematic_position(e, position, rotation)` |
| move a `kinematic_velocity` body | `set_linear_velocity`, `set_angular_velocity` |
| remove | despawn, or remove `Collider3D` / `RigidBody3D` |

A kinematic body moved this way pushes what is in its path. After each step the plugin writes
moving bodies back to `Transform3D`. Add `PreviousTransform3D` to an entity to draw it smoothly
between steps. You can change the fields of `RigidBody3D` and `Collider3D` at any time.

## When physics runs

| Stage | The plugin does | at order |
|---|---|---|
| `PreUpdate` | takes in new, changed and removed entities, so queries see them | `order::PHYSICS` |
| `FixedUpdate` | takes in changes, steps, writes `Transform3D`, sends events | `order::PHYSICS` |

Put movement code in `FixedUpdate` and use `cx.time.fixed_delta()`. Systems with the default order
already run before physics. To see the result of the step, run after it:
`.order(order::PHYSICS + 1)`. Outside the schedule (for example in a test) call
`Physics3D::sync(&world)` to take in changes without stepping.

## Queries

All take a `QueryFilter3D`.

| Method of `Physics3D` | Returns |
|---|---|
| `cast_ray(origin, direction, max_distance, solid, &filter)` | `Option<RayHit3D>`: the nearest hit |
| `cast_ray_all(..)`, same arguments | `Vec<RayHit3D>`, nearest first |
| `cast_capsule(half_height, radius, position, rotation, direction, max_distance, &filter)` | `Result<Option<ShapeCastHit3D>, _>` |
| `cast_shape(&shape, ..)` | the same for any `ColliderShape3D` |
| `intersect_shape(&shape, position, rotation, &filter)` | `Result<Vec<Entity>, _>`: what overlaps |
| `intersect_point(point, &filter)` | `Vec<Entity>` |
| `project_point(point, max_distance, solid, &filter)` | `Option<PointProjection3D>`: closest surface point |

`RayHit3D` has `entity`, `body`, `distance`, `point`, `normal` and `sensor`. With `solid = true` a
ray that starts inside a shape hits it at distance 0, so exclude the shooter.

`QueryFilter3D::new()` matches every solid collider and **no sensors**. Narrow or widen it with
`exclude(entity)`, `exclude_many(entities)`, `with_sensors(true)`, `with_solids(false)`,
`with_groups(groups)`, `only_fixed()`, `only_dynamic()` or `only_kinematic()`.

## Forces and explosions

Rapier keeps raw `bodies_mut()` forces until you reset them. `Physics3D`'s force helpers stay
separate from raw `bodies_mut()` forces (never overwriting or resetting them) and expire
automatically:

- Called in `FixedUpdate` (or on a standalone `Physics3D`): applies to the single next fixed step.
- Called in `PreUpdate`, `Update` or `PostUpdate`: applies to every fixed step of the next frame
  (0, 1 or several), and clears at the start of the next `Update`.

So calling `apply_force(e, f)` once per frame in `Update` or once per step in `FixedUpdate` gives
the same frame-rate-independent result at 30, 60 and 144 fps. For persistent thrusters or wind,
attach `ConstantForce3D` (with `ForceSpace3D::World` or `ForceSpace3D::Local`); removing the
component stops the force on the next sync.

`explosion(center, radius, strength, &filter)` applies an outward linear-falloff impulse
`strength * (1.0 - dist / radius)` to matching dynamic bodies in range (once per compound body,
sorted by entity handle bits). `explosion_occluded` adds a ray check (`solid = true`, target body
excluded) against an `occlusion_filter` such as `QueryFilter3D::new().only_fixed()` to block blasts
behind walls.

```rust
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, ConstantForce3D, Physics3D, Physics3DPlugin, RigidBody3D};

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    let hover = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 5.0, 0.0)),
        RigidBody3D::dynamic().with_can_sleep(false),
        Collider3D::ball(0.5).with_mass(2.0),
        ConstantForce3D::world(vec3(0.0, 2.0 * 9.81, 0.0)),
    ));
    engine.run_frames(120, 1.0 / 60.0);
    let y = engine.world().get::<&Transform3D>(hover).expect("alive").position[1];
    assert!((y - 5.0).abs() < 0.05, "stays aloft, y = {y}");
    let p = engine.resources().get::<Physics3D>().expect("plugin");
    assert!(p.linear_velocity(hover).expect("velocity").y.abs() < 0.05);
}
```

## Events

| Event | Variants / Fields | Sent when |
|---|---|---|
| `CollisionEvent3D` | `Started`, `Stopped` with `a`, `b`, `body_a`, `body_b` | two solid colliders start or stop touching |
| `SensorEvent3D` | `Entered`, `Exited` with `sensor`, `other`, `sensor_body`, `other_body` | something enters or leaves a sensor |
| `Impact3D` | `a`, `b`, `body_a`, `body_b`, `point`, `normal`, `impulse` | solid contact onset above `impact_threshold` (opt-in) |

Each change is sent once, also when a collider is removed or despawned while touching. The order
of `a` and `b` is not "who hit whom": check both.

`Impact3D` is off by default (zero cost when off). Opt in per collider with
`.with_impact_events(true)` and an optional minimum impulse `.with_impact_threshold(min_ns)` in
N·s. `normal` is a unit world vector pointing from `a` toward `b`. `impulse` is the total solver
contact impulse (roughly `m * v` for a non-bouncing drop, or `(1 + e) * m * v` with restitution
`e`). Sensors never emit `Impact3D`. It fires once per contact onset (no resting spam), and works
even when `events` (`CollisionEvent3D`) is `false`.

To inspect active solid contacts right now (for grounded checks, sparks or decals), call
`Physics3D::contacts(entity)`. Each `Contact3D` carries `self_entity`, `other`, `other_body`,
`point`, `normal` (pointing from `self_entity` toward `other`) and `depth` (`>= 0`).

Read events in `Update` or `PostUpdate` with `cx.events::<T>()`: it holds every step of the frame.
In `FixedUpdate` use `Physics3D::last_collision_events()`, `last_sensor_events()` and
`last_impact_events()` in a system ordered after `order::PHYSICS`; they hold the last step only.

```rust
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, Physics3DPlugin, RigidBody3D, SensorEvent3D};

struct Entered(Vec<Entity>);

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    engine.insert_resource(Entered(Vec::new()));
    // A trigger volume, and a ball that falls through it.
    let goal = engine.world_mut().spawn((Transform3D::default(), Collider3D::cuboid(1.0, 0.5, 1.0).with_sensor(true)));
    let ball = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 2.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::ball(0.2),
    ));
    engine.add_system(Stage::Update, move |cx| {
        let seen: Vec<Entity> = cx
            .events::<SensorEvent3D>()
            .iter()
            .filter_map(|ev| match *ev {
                SensorEvent3D::Entered { sensor, other, .. } if sensor == goal => Some(other),
                _ => None,
            })
            .collect();
        if let Some(entered) = cx.resources.get_mut::<Entered>() {
            entered.0.extend(seen);
        }
    });
    engine.run_frames(120, 1.0 / 60.0);
    assert_eq!(engine.resources().get::<Entered>().expect("resource").0, [ball]);
}
```

## Character controller

`CharacterController3D` is a capsule that walks: it slides along walls, climbs slopes and steps,
and stays on the ground going down. It is a settings value, not something the plugin moves. You ask
it where a move ends, then you use that position. Speed, gravity and jumping are yours
([the FPS recipe](recipes.md#walk-an-fps-character) has all of them).

```rust
use efeengine_core::prelude::*;
use efeengine_physics3d::{CharacterController3D, Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D};

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), Collider3D::cuboid(10.0, 0.5, 10.0)));
    engine.world_mut().spawn((Transform3D::from_position(vec3(2.0, 1.0, 0.0)), Collider3D::cuboid(0.5, 1.0, 3.0)));
    engine.run_frames(1, 1.0 / 60.0);

    let physics = engine.resources().get::<Physics3D>().expect("plugin");
    let controller = CharacterController3D::default();
    let start = vec3(0.0, controller.total_height() * 0.5 + 0.02, 0.0); // the capsule centre
    let moved = controller
        .move_pure(&physics, start, vec3(5.0, 0.0, 0.0), 1.0 / 60.0, &QueryFilter3D::new())
        .expect("valid input");
    assert!(moved.position.x < 1.2, "stopped at the wall: {}", moved.position);
}
```

- `position` is the centre of the capsule. The default capsule is 1.8 m high
  (`half_height` 0.55, `radius` 0.35); `from_total_height(height, radius)` makes another.
- The result has `position`, `translation`, `grounded`, `is_sliding_down_slope` and `collisions`.
- Other fields: `max_slope_climb_angle` and `min_slope_slide_angle` (45 degrees), `step_height`
  (`Some(0.35)`), `snap_to_ground` (`Some(0.25)`), `up`, `slide`.
- To push dynamic bodies set `push_dynamic_bodies: true` and call
  `Physics3D::move_character(&controller, ..)` instead of `move_pure`.
- To crouch and stand, `try_resize(&physics, position, height, &filter)` returns the new centre, or
  `None` when there is no headroom. Change the capsule collider too.
- To let rays and sensors find the character, give its entity a `kinematic_position` body and a
  capsule collider, and `exclude` that entity in the filter of the move.

## See the colliders

Enable the `debug-draw` feature on `efeengine-physics3d` to extract wireframe segments with
`Physics3D::debug_lines(flags)` (stays headless, no GPU dependency). Bridge them to
`efeengine_render3d::DebugLines3D` in `Stage::Update` (outside the script lending window if you
use Büke scripts):

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, DebugRenderFlags3D, Physics3D, Physics3DPlugin, RigidBody3D};
use efeengine_render3d::{DebugLines3D, Render3DPlugin};

fn draw_colliders(cx: &mut Ctx<'_>) {
    let Some(segments) = cx
        .resources
        .get_mut::<Physics3D>()
        .map(|p| p.debug_lines(DebugRenderFlags3D::COLLIDERS))
    else {
        return;
    };
    if let Some(lines) = cx.resources.get_mut::<DebugLines3D>() {
        lines.on_top = false; // default: depth-tested against the scene
        lines.extend(segments.into_iter().map(|l| (l.start, l.end, l.color)));
    }
}

fn main() {
    let mut engine = Engine::new("wireframes").expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    engine.add_plugin(Render3DPlugin::default()).expect("render3d");
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.5, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));
    engine.add_system(Stage::Update, draw_colliders).order(order::EARLY);
    engine.game_loop();
}
```

Flags can be combined with `.or(...)`: `COLLIDERS`, `RIGID_BODY_AXES`, `JOINTS`, `CONTACTS`,
`AABBS`, and `ALL`. See `examples/physics_playground` for a full interactive demo (`F1` toggles
collider wireframes).

## Cargo features

| Feature | Gives |
|---|---|
| `enhanced-determinism` | the same results on different platforms |
| `debug-draw` | `Physics3D::debug_lines(flags)`: wireframe line segments for you to draw |

## Raw Rapier

What the engine does not wrap (multibody joints, custom solver hooks, direct Rapier calls) is
reachable through `body_handle`, `collider_handle`, `joint_handle`, `bodies_mut`, `colliders_mut`,
`impulse_joints_mut`, `multibody_joints_mut`, `narrow_phase` and `integration_parameters_mut`. The
`rapier3d` crate is re-exported; its vectors are its own type, not the engine's `Vec3`. A handle
exists only after the entity has been taken in (the next `PreUpdate` or fixed step).

```rust
use efeengine_core::prelude::*;
use efeengine_physics3d::{Physics3D, Physics3DPlugin};

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    // Raise Rapier's solver iteration count for very stiff stacks or chains.
    engine.resources_mut().get_mut::<Physics3D>().expect("plugin").integration_parameters_mut().num_solver_iterations = 8;
}
```

A joint is gone when either body is removed. Colliders that you add through `colliders_mut()`
have no entity, so queries ignore them.

## Good to know

- A spawned entity has no body until the next `PreUpdate` or fixed step. Before that,
  `apply_impulse` and `set_linear_velocity` return `Err(MissingBody)`. Use
  `with_linear_velocity` for a starting speed.
- Teleport with `Transform3D`. `set_body_position` moves only the physics side: `Transform3D`
  follows after a later step, and never for a fixed body.
- Reset the fall speed of a character to zero while it is `grounded`. Otherwise it keeps growing,
  and the character drops like a stone when it walks off a ledge.
- With scripts in the game, `Physics3D` is lent to them while they run: a system in `Update`
  ordered from `order::SCRIPTS - 1` to `order::SCRIPTS + 1` does not find the resource.
- Solid events need a dynamic body on one side. A kinematic body against a wall or another
  kinematic body sends nothing. Sensors do see kinematic bodies, but a fixed sensor and a fixed
  collider send nothing.
- A frame can run several steps or none, so `Update` gets the events of all its steps at once, or
  nothing. In `Exited` and `Stopped`, an entity may already be despawned: check
  `world.contains(entity)`.
- Invalid values (NaN, negative sizes, a flat hull, an empty mesh, zero scale) do not panic. The
  object is left out or keeps its last good state, and a warning is logged.

Full signatures: [physics3d](../reference/rust/physics3d/index.md). Back to [the Rust hub](index.md).

For pathfinding, see [navigation](navigation.md). To turn synchronized colliders into navigation input, see [From colliders and models](../../NAVIGATION.md#from-colliders-and-models).
