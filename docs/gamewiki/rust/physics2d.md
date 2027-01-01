# 2D physics

`efeengine-physics2d` adds 2D rigid bodies, colliders, one-way platforms, ray and shape queries,
events, interpolation and a character controller. It is built on Rapier (`rapier2d` 0.36.1) and
runs natively, on the web and on headless servers.

Büke scripts and mods reach it through the `physics2d` namespace: see
[physics2d in Büke](../buke/physics2d.md). For 3D, see [3D physics](physics3d.md). Both plugins can
live in the same `Engine`.

Add the crate and the plugin:

```toml
[dependencies]
efeengine-physics2d = { path = "../efeengine/crates/physics2d" }   # point at your engine checkout
```

```rust
use efeengine_core::prelude::*;
use efeengine_physics2d::{Collider2D, Physics2DPlugin, RigidBody2D};

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics2DPlugin::new()).expect("physics2d");

    // Default scale: 32 world units (pixels) per metre, +Y up.
    engine.world_mut().spawn((
        Transform::from_position(vec2(0.0, -16.0)),
        RigidBody2D::fixed(),
        Collider2D::cuboid(320.0, 16.0), // half sizes
    ));
    let crate_box = engine.world_mut().spawn((
        Transform::from_position(vec2(0.0, 96.0)),
        RigidBody2D::dynamic(),
        Collider2D::cuboid(16.0, 16.0),
    ));

    engine.run_frames(180, 1.0 / 60.0);
    let y = engine.world().get::<&Transform>(crate_box).expect("alive").position.y;
    assert!((y - 16.0).abs() < 2.0, "rests on the floor, y = {y}");
}
```

## Units and gravity

2D games in `efeengine` use pixels or world units (sprites of 16 to 100 units, speeds around 120 per
second). Rapier tunes its solver for about 1 unit per metre, so `Physics2DConfig::length_unit` sets
how many world units equal one metre (default `32.0`).

| Config | `length_unit` | `gravity` | Use for |
|---|---|---|---|
| `Physics2DConfig::default()` | `32.0` | `(0.0, -313.92)` | pixel platformers (`-9.81 * 32`) |
| `Physics2DConfig::pixels(ppm)` | `ppm` | `(0.0, -9.81 * ppm)` | custom pixel scale |
| `Physics2DConfig::meters()` | `1.0` | `(0.0, -9.81)` | metre-scale games |
| `Physics2DConfig::top_down()` | `32.0` | `(0.0, 0.0)` | top-down games (no gravity) |

Collider `density` is divided by `length_unit * length_unit` internally, so at density `1.0` a
`length_unit x length_unit` box always weighs `1 kg`.

Top-down games turn gravity off:

```rust
use efeengine_core::prelude::*;
use efeengine_physics2d::{Collider2D, LockedAxes2D, Physics2D, Physics2DConfig, Physics2DPlugin, RigidBody2D};

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::top_down())).expect("physics2d");
    let puck = engine.world_mut().spawn((
        Transform::default(),
        RigidBody2D::dynamic().with_locked_axes(LockedAxes2D::ROTATION),
        Collider2D::ball(16.0).with_mass(2.0),
    ));
    engine.run_frames(1, 1.0 / 60.0);
    engine.resources_mut().get_mut::<Physics2D>().expect("plugin").apply_impulse(puck, vec2(200.0, 0.0)).expect("impulse");
    engine.run_frames(60, 1.0 / 60.0);
    let pos = engine.world().get::<&Transform>(puck).expect("alive").position;
    assert!(pos.x > 80.0 && pos.y.abs() < 1e-3);
}
```

## Bodies and `Velocity`

| Constructor | Moved by | Use for |
|---|---|---|
| `RigidBody2D::dynamic()` | gravity, forces, collisions | crates, balls, debris |
| `RigidBody2D::fixed()` | nothing | floors, walls, platforms |
| `RigidBody2D::kinematic_position()` | `Transform`, `Velocity`, or `set_next_kinematic_position` | characters, lifts |
| `RigidBody2D::kinematic_velocity()` | `set_linear_velocity` or `Velocity` | conveyors, blades |

The built-in `Velocity` system runs at `order::PHYSICS - 1` in `FixedUpdate`. When an entity has
both `Velocity` and `RigidBody2D`, it is never moved twice:

- `KinematicPositionBased`: `Velocity` moves `Transform` into the next kinematic target pose.
- `KinematicVelocityBased`: the plugin restores `Transform` and copies `Velocity` into Rapier.
- `Dynamic` / `Fixed`: the plugin restores `Transform` and logs a one-time warning.

Builders: `with_gravity_scale`, `with_damping(linear, angular)`, `with_linear_velocity`,
`with_angular_velocity` (radians/s, CCW, applied only when created), `with_ccd(true)`,
`with_locked_axes(LockedAxes2D::ROTATION)` and `with_can_sleep(false)`.

## Colliders

| Constructor | Shape |
|---|---|
| `Collider2D::ball(radius)` | circle |
| `Collider2D::cuboid(hx, hy)` | box, **half** sizes |
| `Collider2D::capsule_y(half_height, radius)` | upright capsule, total height `2 * (half_height + radius)` |
| `Collider2D::segment(a, b)` | thin line segment |
| `Collider2D::polyline(vertices, indices)` | open or closed edge chain (`None` connects consecutive points) |
| `Collider2D::convex_hull(points)` | convex polygon from 3+ non-collinear points |
| `Collider2D::heightfield(heights, scale)` | terrain line (`scale = (width_x, height_scale_y)`) |
| `Collider2D::trimesh(vertices, indices)` | 2D triangle mesh |

Compound bodies work through `Parent`: child entities with `Transform` and `Collider2D` (no
`RigidBody2D`) attach to the nearest ancestor `RigidBody2D`.

Builders: `with_friction(0.5)`, `with_restitution(0.0)`, `with_density(1.0)`, `with_mass(kg)`,
`with_sensor(true)`, `with_one_way(true)`, `with_collision_groups(CollisionGroups2D::new(m, f))`,
`with_events(false)`.

## One-way platforms

Set `.with_one_way(true)` on a `Collider2D`. Only approaches from the collider's local `+Y` side
(within 45 degrees, rotating with `Transform.rotation`) are solid.

- Dynamic bodies rising from below or hitting the side pass straight through and land once they fall
  onto the top surface.
- `CharacterController2D` jumps up through the platform from below, walks under it without snagging,
  and lands solidly from above. To drop through while standing on it, exclude the platform entity in
  `QueryFilter2D` (`filter.exclude(platform)`).

## Interpolation

Add `PreviousTransform` (from `efeengine_physics2d`) to a moving entity to render it smoothly
between fixed steps. The plugin snapshots `Transform` in `FixedUpdate` (`order::INPUT`) and blends
`GlobalTransform` in `PostUpdate` (`order::TRANSFORM + 1`) using `Time::alpha`. `Transform` itself
is never modified. Call `prev.teleport()` after teleporting, or set `snap_distance`.

## Queries and events

All queries on `Physics2D` take a `QueryFilter2D` (which excludes sensors by default):

- `cast_ray(origin, direction, max_distance, solid, &filter) -> Option<RayHit2D>`
- `cast_ray_all(...) -> Vec<RayHit2D>`
- `cast_capsule(half_height, radius, position, rotation, direction, max_distance, &filter)`
- `cast_shape(&shape, ...)`
- `intersect_shape(&shape, position, rotation, &filter)`
- `intersect_point(point, &filter)`
- `project_point(point, max_distance, solid, &filter)`

Events are `CollisionEvent2D` (`Started` / `Stopped`) and `SensorEvent2D` (`Entered` / `Exited`).
Read them in `Update`/`PostUpdate` via `cx.events::<T>()`, or inside `FixedUpdate` after
`order::PHYSICS` via `Physics2D::last_collision_events()` and `last_sensor_events()`.

## Character controller

`CharacterController2D` is a capsule settings value with symmetric left/right slope and wall
handling, stair autostep, snap-to-ground, jump-safety, and one-way platform support.
`CharacterController2D::new(half_height, radius)` scales default `offset`, `step_height`,
`step_min_width` and `snap_to_ground` from `total_height`, so it works in both pixel and metre
worlds.

See the full program in [2D platformer character](recipes.md#walk-a-2d-platformer-character) and
`examples/physics2d`.

## Cargo features and raw Rapier

| Feature | Gives |
|---|---|
| `enhanced-determinism` | cross-platform deterministic math in Rapier and Parry |
| `debug-draw` | `Physics2D::debug_lines(DebugRenderFlags2D)`: wireframe segments for `DebugDraw2D` |

Raw Rapier sets (`bodies_mut`, `colliders_mut`, `impulse_joints_mut`, `multibody_joints_mut`,
`narrow_phase`, `integration_parameters_mut`) and `body_handle` / `collider_handle` follow
`rapier2d` `0.36.1` and use world units directly (positions are in engine coordinates, not divided
by `length_unit`).

Back to [the Rust hub](index.md).

For pathfinding, see [navigation](navigation.md). To turn synchronized colliders into navigation input, see [From colliders and models](../../NAVIGATION.md#from-colliders-and-models).
