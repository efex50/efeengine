# `efeengine-physics3d`

Opt-in 3D physics plugin for `efeengine` built on `rapier3d` `0.36.1`. Depends on
`efeengine-core` with `default-features = false` (no `client` feature), so it runs identically
natively, on `wasm32`, and on headless dedicated servers.

## Features

- `enhanced-determinism` — forwards to `rapier3d/enhanced-determinism` (`libm`-backed math).
- `debug-draw` — forwards to `rapier3d/debug-render` and exposes `Physics3D::debug_lines`,
  `DebugLine3D`, and `DebugRenderFlags3D` (still headless, no GPU/client dependency).

## Modules (acyclic DAG)

```text
src/
├── lib.rs            # Lint guards, module declarations, public re-exports, `pub use rapier3d`
├── error.rs          # `Physics3DError` (validation, degenerate shapes, missing body)
├── convert.rs        # Single glam 0.34 <-> glamx (glam 0.33) border + affine/parent helpers
├── components.rs     # `RigidBody3D`, `RigidBodyType3D`, `LockedAxes3D`, `Collider3D`, `ColliderShape3D`, `CollisionGroups3D`, `MassProps3D`
├── events.rs         # `CollisionEvent3D`, `SensorEvent3D`, Rapier `EventCollector` (caches pre-step `is_sensor`)
├── shapes.rs         # Shape/scale validation (including heightfield scale overflow) and Rapier `SharedShape` construction
├── query.rs          # `QueryFilter3D`, `RayHit3D`, `ShapeCastHit3D`, `PointProjection3D`, query helpers (ignores raw non-ECS colliders)
├── character.rs      # `CharacterController3D`, `CharacterMoveResult`, `CharacterCollision3D`, move/stair/headroom logic
├── warnings.rs       # `WarnKind`, `PhysicsWarnings` (warn once per entity and kind; re-arm after valid)
├── records.rs        # Internal bookkeeping records (`BodyRecord`, `ColliderRecord`, `ColliderProps`, `InlineShape`, `WatchedAncestor`)
├── world.rs          # `Physics3D` resource, `Physics3DConfig`, raw Rapier accessors, query/character wrappers
├── hierarchy.rs      # Targeted lazy `Parent` resolution & cycle breaking matching `core`'s `propagate_transforms` (`e.id()` order)
├── sync_index.rs     # Rapier builders/validators, descendant propagation, hierarchy/removal index helpers
├── sync_colliders.rs # Step 5 of sync: create/update dirty colliders without cloning `Collider3D`
├── sync.rs           # Incremental ECS -> Rapier sync using single `last_sync_tick`, archetype counts, `watched_ancestors`, and `Physics3D::sync`
├── writeback.rs      # Topological post-step writeback (skips `Fixed`/sleeping bodies, bitwise diff, immutable read before `&mut`)
├── debug_draw.rs     # (`debug-draw`) Wireframe line extraction via Rapier's `DebugRenderPipeline`
└── plugin.rs         # `Physics3DPlugin` (tracks `Parent`), `SYNC_SYSTEM` (`PreUpdate`), `STEP_SYSTEM` (`FixedUpdate` at `order::PHYSICS`)
```

Imports flow strictly downward (`error` → `convert` → `components` → `events`/`shapes` → `query` → `character` → `warnings` → `records` → `world` → `hierarchy` → `sync_index` → `sync_colliders` → `sync` / `writeback` / `debug_draw` → `plugin` → `lib`).

## Tests

- `tests/physics3d.rs` — box stacking, stairs/slopes/walls/sliding, crouch headroom, optional body pushing, rays/shape/point queries & filters, same-frame `PreUpdate` visibility, CCD anti-tunneling, sensors & collision events once per transition, despawn/removal/shape-change cleanup, parent conversion & compound colliders & teleports, all shapes & heightfield orientation, invalid inputs never panic, bit-identical determinism, kinematic sensor triggers & parent cycles.
- `tests/lifecycle.rs` — respawned entity IDs, game-edit teleports keeping velocity, collider/body edits keeping motion, hostile values, and ignored `idle_cost` benchmark (5000 static colliders).
- `tests/events_and_lifecycle.rs` — sensor `Exited` role preservation on despawn/removal/toggle, `last_*_events` clearing on 0-step frames and invalid `dt`, `set_body_position` query visibility, raw Rapier colliders ignored by ECS queries, warn-once/re-arm deduplication.
- `tests/transforms_and_sync.rs` — parented simulated body writeback ordering, `-0.0` vs `+0.0` handling, scaled compound child offsets & parent scale on owned colliders, `can_sleep` runtime toggling, idle large heightfields without cloning, sleeping/stationary bodies not stamping `Changed<Transform3D>`, single sync tick & deferred collider edits & exact `Pose::IDENTITY` attachment, `Parent` cycle breaking matching `core`, heightfield `height * scale.y` overflow rejection.
- `tests/character.rs` — step-height cap, narrow curbs, steep narrow ridges, dynamic crate exclusion, walkable slopes, jump/mid-air protection, sloped ceiling no-slide, no phantom overhead impulse pushing, side walls & low ceilings, `dt == 0.0` impulse finiteness, non-`+Y` `up`, `can_stand` at `2 * radius`, sensors always excluded.
- `tests/perf.rs` — non-physics ancestor move/reparent/despawn correctness and ignored benchmarks (5000 sleeping dynamic bodies, 20000 non-physics `Transform3D` entities).
- `tests/debug_draw.rs` — (`debug-draw`) wireframe line extraction check.
