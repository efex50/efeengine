# 3D physics: `efeengine-physics3d`

`efeengine-physics3d` is an opt-in 3D physics plugin built on `rapier3d` `0.36.1`. It depends on
`efeengine-core` with `default-features = false`, so it works natively, on `wasm32`, and on
headless dedicated servers without the `client` feature.

```rust,no_run
use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics3d::{
    CharacterController3D, Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D,
    SensorEvent3D,
};

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");

    // Static floor and a falling box.
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, -0.5, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(10.0, 0.5, 10.0),
    ));
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 3.0, 0.0)),
        RigidBody3D::dynamic(),
        Collider3D::cuboid(0.5, 0.5, 0.5),
    ));

    // Read collision/sensor events from the same frame in Update.
    engine.add_system(Stage::Update, |cx| {
        for _ev in cx.events::<SensorEvent3D>().iter() {}
    });

    // Frame 1 runs PreUpdate sync so spatial queries see new colliders immediately.
    engine.run_frames(1, 1.0 / 60.0);
    let physics = engine.resources().get::<Physics3D>().expect("Physics3D");
    let _hit = physics.cast_ray(vec3(0.0, 5.0, 0.0), Vec3::NEG_Y, 10.0, true, &QueryFilter3D::new());
    let ctrl = CharacterController3D::default();
    let _moved = ctrl.move_pure(&physics, vec3(2.0, ctrl.total_height() * 0.5, 0.0), vec3(0.05, 0.0, 0.0), 1.0 / 60.0, &QueryFilter3D::new());
}
```

## Components

- `RigidBody3D` (`Dynamic`, `Fixed`, `KinematicPositionBased`, `KinematicVelocityBased`): gravity
  scale, linear/angular damping, CCD, `LockedAxes3D`, initial velocities, sleep control
  (toggling `can_sleep` at runtime updates both linear and angular sleep thresholds).
- `Collider3D`: `Ball`, `Box`, `Capsule` (+Y), `Cylinder` (+Y), `ConvexHull`, `TriMesh`, and
  `HeightField` (row-major, row along +Z, col along +X; samples whose `height * scale.y` overflows
  are rejected); friction, restitution, density or mass, `sensor`, `CollisionGroups3D`, and event
  toggle (enabled by default).
- Attach multiple colliders to one body by spawning child entities with `Parent` and `Collider3D`
  (no `RigidBody3D` on the child). Relative offsets on scaled bodies use the body's rigid world
  pose, and body-owned colliders inherit their ancestor world scale.
- A body with a `Parent` stores its world pose converted back to local `Transform3D` in topological
  (parent-before-child) order. Changing a body's `Transform3D` from game code teleports it (or sets
  the next target pose for position-based kinematic bodies). `Parent` cycles break in `entity.id()`
  order, matching `efeengine-core`'s `propagate_transforms`.
- Despawning entities, removing `RigidBody3D`/`Collider3D`, or mutating `Collider3D` updates
  Rapier automatically via level-triggered reconciliation (`RigidBody3D`, `Collider3D`,
  `Transform3D`, and `Parent` are tracked). Each pass visits only physics entities (reading
  `ComponentTicks` directly from the archetype), takes a fast path for entities without an active
  `Parent` (including `Parent::default()`), skips unrelated non-physics `Transform3D` entities,
  and sweeps any unvisited records. Sleeping and stationary bodies are skipped during writeback
  via Rapier's awake island list and never stamp `Changed<Transform3D>`.

## Schedule, queries and events

- `Physics3DPlugin` syncs in `PreUpdate` at `order::PHYSICS` (so queries see newly inserted
  colliders even on a frame with no fixed step) and steps in `FixedUpdate` at `order::PHYSICS`,
  writing back `Transform3D`. Each record stores its component's own `added`/`changed` ticks (plus
  cheap value or buffer-identity checks for same-tick `Engine::world_mut()` writes), so
  `PreUpdate`, `FixedUpdate`, and manual `Physics3D::sync(&world)` are idempotent and never rebuild
  unchanged shapes or recreate bodies twice. Outside the schedule, call `Physics3D::sync(&world)`.
  Limits: in-place element edits inside a `ConvexHull`, `TriMesh`, or `HeightField` buffer (same
  pointer, length, dimensions, and scale), a reallocation returning the same pointer and length, or
  removing and re-inserting an identical `RigidBody3D`/`Collider3D` via `Engine::world_mut()`
  without advancing `world.change_tick()` (or on an untracked raw `World`) are not detected until
  the tick advances. Reshaping an in-contact non-sensor collider drops its narrow-phase pairs and
  forces broad-phase reinsertion to work around stale contact manifolds in `rapier3d` `0.36.1`,
  which may re-emit `Started` if still touching and omit `Stopped` if separated.
  Note: removed colliders remain in the internal entity map and broad-phase until `step_raw` runs
  so removal `Stopped`/`Exited` events can still resolve both entities.
- `Physics3D::set_body_position` mutates Rapier directly without updating `Transform3D` or the
  internal sync record (`Fixed` bodies keep their old `Transform3D`, and mixing it with
  `Transform3D` writes can trigger a teleport/wake on the next sync). At writeback it clears
  `PreviousTransform3D::valid` on the moved entity so `capture_previous_transforms_3d` cannot
  interpolate from the stale pre-teleport `Transform3D`. Write `Transform3D` directly for
  ECS-driven teleports. `Physics3D::set_next_kinematic_position` likewise leaves `Transform3D`
  until post-step writeback, but records the pending pose so a body-type change before stepping
  flushes it instead of dropping it (and `set_body_position` clears that pending flag). Both
  methods and ECS moves/repairs/type changes revive a body disabled by Rapier's NaN quarantine
  (without overriding manual `set_enabled(false)` calls through `bodies_mut()`).
- `Physics3D` queries: `cast_ray`, `cast_ray_all`, `cast_shape`, `cast_capsule`,
  `intersect_shape`, `intersect_point`, `project_point`, all taking `QueryFilter3D` (groups,
  excluded entities, sensors excluded by default). Raw colliders added directly through
  `colliders_mut()` are ignored by ECS queries so they cannot swallow hits on ECS colliders.
- `CollisionEvent3D` (`Started` / `Stopped`) and `SensorEvent3D` (`Entered` / `Exited`) are sent
  with `send_batch_now`, readable in `Update`/`PostUpdate` of the same frame, each transition
  exactly once. `SensorEvent3D::Exited` keeps the sensor entity in `sensor` even when the sensor
  is despawned, its `Collider3D` is removed, or `sensor` is toggled to `false`. On multi-step
  frames, `cx.events::<T>()` accumulates across every fixed substep for `Update`/`PostUpdate`
  readers, while `Physics3D::last_collision_events` and `last_sensor_events` reflect only the
  single most recent `step_raw` call (cleared at `PreUpdate` for 0-step frames and when `step_raw`
  skips on invalid `dt`). Sensors also detect kinematic bodies by default.
- Invalid inputs (NaN, negative sizes, empty/degenerate meshes, bad or overflowing heightfields,
  singular transforms) log a warning once per entity and kind of problem (re-arming only after
  becoming valid in between) or return `Err(Physics3DError)`, and never panic.

## Character controller

- `CharacterController3D` is a +Y capsule (configurable `up`) with slope climb/slide angles, stair
  step-up (`step_height`, `step_min_width`, `step_include_dynamic`), `snap_to_ground`, `grounded`,
  optional dynamic-body pushing (`Physics3D::move_character`), and crouch headroom checks
  (`can_stand`, `try_resize`, down to `standing_total_height == 2 * radius`).
- Sensors are always excluded from character movement and headroom checks even if
  `filter.include_sensors` is `true`. Stair step-up never exceeds `step_height`, does not trigger
  while jumping or airborne, does not override continuous walkable slopes, and does not push
  unreached dynamic bodies overhead.
- `CharacterController3D::move_pure(&physics, position, desired_translation, dt, &filter)` does not
  mutate the physics world, so dedicated servers and predicting clients can run the same call.

## Cargo features and raw Rapier

- `enhanced-determinism`: forwards to `rapier3d/enhanced-determinism` for cross-platform libm math.
- `debug-draw`: forwards to `rapier3d/debug-render` and adds `Physics3D::debug_lines` (headless
  line segments in engine math types).
- Public APIs use only `efeengine_core`'s `glam` 0.34 types (conversion from Rapier's `glamx` /
  `glam` 0.33 lives in one private border module). Advanced users can access the raw Rapier sets
  (`bodies`, `bodies_mut`, `colliders`, `colliders_mut`, joints, `integration_parameters`) and the
  re-exported `rapier3d` crate, which follow `rapier3d` `0.36.1`.

Back to [the Rust hub](index.md). Example: `examples/physics3d`.
