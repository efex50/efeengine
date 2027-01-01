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
├── convert.rs        # Single glam 0.34 <-> glamx (glam 0.33) border + affine/parent/bits helpers
├── components.rs     # `RigidBody3D`, `RigidBodyType3D`, `LockedAxes3D`, `Collider3D`, `ColliderShape3D`, `CollisionGroups3D`, `MassProps3D`
├── contacts.rs       # `Impact3D`, `Contact3D`, `ImpactState`, contact geometry and opt-in threshold/dedup helpers
├── events.rs         # `CollisionEvent3D`, `SensorEvent3D`, Rapier `EventCollector` (caches pre-step `is_sensor`, emits opt-in `Impact3D`)
├── joint_components.rs # `Joint3D`, `JointKind3D`, `JointLimits3D`, `JointMotor3D`, `JointBroken3D`
├── shapes.rs         # Shape/scale validation (including heightfield scale overflow) and Rapier `SharedShape` construction
├── query.rs          # `QueryFilter3D`, `RayHit3D`, `ShapeCastHit3D`, `PointProjection3D`, query helpers (ignores raw non-ECS colliders)
├── character.rs      # `CharacterController3D`, `CharacterMoveResult`, `CharacterCollision3D`, move/stair/headroom logic (filters Rapier 0.36.1's flat-ground `is_sliding_down_slope` false positive)
├── character_cast.rs # `CharacterCastDispatcher`: shape casts for the controller (`parry3d` `0.31.1` cast/contact workaround)
├── warnings.rs       # `WarnKind`, `PhysicsWarnings` (warn once per entity and kind, generation-stamped and pruned per sync)
├── records.rs        # `BodyRecord`, `ColliderRecord`, `ColliderPropsBits`, `ShapeIdentity`, `ColliderErrorCache`, `SyncScratch`, `EntityTable`
├── joint_records.rs  # `JointState`, `JointRecord`, `JointPropsBits`, `JointErrorCache`
├── hierarchy.rs      # Reusable targeted `Parent` resolution, cycle breaking (`e.id()` order), and `relative_affine_to_ancestor`
├── forces.rs         # `ForceSpace3D`, `ConstantForce3D`, `ExplosionHit3D`, `ForceState` (separate from raw Rapier `user_force`/`user_torque`)
├── world.rs          # `Physics3D` resource, `Physics3DConfig`, `teleported_bodies`, `quarantined_bodies`/`quarantined_colliders`, Rapier 0.36.1 quarantine workaround, raw Rapier accessors, query/character wrappers
├── world_contacts.rs # `impl Physics3D`: `last_impact_events`, `contacts(entity)`
├── world_forces.rs   # `impl Physics3D`: `apply_force`, `apply_torque`, `apply_force_at_point`, `apply_impulse_at_point`, `explosion`, `explosion_occluded`, level-triggered `ConstantForce3D` sync
├── world_static.rs   # `impl Physics3D`: `insert_static_collider` (standalone fixed collider insertion for immutable query worlds)
├── sync_colliders.rs # Rapier collider builders/validators, root fast-path and parented collider reconciliation, Rapier 0.36.1 reshape workaround
├── sync_joints.rs    # Level-triggered `Joint3D` reconciliation, compound child resolution, in-place motor/limit updates, break checks, `JointBroken3D`
├── sync.rs           # Level-triggered ECS -> Rapier reconciliation (`Ticks<T>`, generation sweep, root fast path, reusable scratch, `Physics3D::sync`)
├── sync_tests/       # (`#[cfg(test)]`) `mod.rs` (shared helpers), `fuzz.rs` (seeded differential fuzzer with `PHYSICS3D_SYNC_SEEDS` / `PHYSICS3D_SYNC_SEED_OFFSET` / `PHYSICS3D_SYNC_PROFILE`), `regressions.rs` (internal & regression tests)
├── writeback.rs      # Post-step writeback (`teleported_bodies` -> `PreviousTransform3D::valid = false`, `islands.active_bodies()`, topological parented writeback; reuses `sync`'s hierarchy when `parent_cycle` is set)
├── debug_draw.rs     # (`debug-draw`) Wireframe line extraction via Rapier's `DebugRenderPipeline`
├── scripting/        # Büke script and mod access (`physics3d` namespace, `Physics3DScripts`)
│   ├── mod.rs        # Namespace registration, lending window (`begin_script_stage`/`end_script_stage`), re-exports
│   ├── state.rs      # Status codes, caps, `Inner`, `Op`, `CharacterState`, `Physics3DScripts`, `BukeVec3` wrappers over core's `wire_vec`
│   ├── events.rs     # Host-only `CollisionStarted`/`Stopped` & `SensorEntered`/`Exited` events and `emit_step_events`
│   ├── forces.rs     # Queued `force`/`torque`/`force_at`/`impulse_at`/`explosion`/`set_impact_events` and host-only `Impact` event
│   ├── ops.rs        # Queued body/collider/material/motion/gravity validation and deterministic `pump`
│   ├── queries.rs    # Immediate ray/sweep/overlap/read queries over the lent `RwLock<Option<Physics3D>>`
│   ├── character.rs  # Script-driven character controller ops and `FixedUpdate` `step_characters`
│   ├── joints.rs     # Queued `add_joint_*`, `remove_joint`, `set_joint_*`, and host-only `physics3d.joint_broken` event
│   ├── joints_tests.rs # (`#[cfg(test)]`) Joint validation and mod-cap unit tests
│   └── tests.rs      # (`#[cfg(test)]`) Unit tests for validation, caps, gravity policy, op order, character jumps
└── plugin.rs         # `Physics3DPlugin` (tracks `Parent`), `SYNC_SYSTEM` (`PreUpdate`), `STEP_SYSTEM` (`FixedUpdate` at `order::PHYSICS`), and scripting systems
```

Imports flow strictly downward (`error` → `convert` → `components` → `events`/`shapes` → `query` → `character` → `warnings` → `records` → `hierarchy` → `world` → `sync_colliders` → `sync` / `writeback` / `debug_draw` → `plugin` → `lib`).

## Behaviour notes

For engine developers. The game author's view is `docs/gamewiki/rust/physics3d.md`.

- Reconciliation is level-triggered over `RigidBody3D`, `Collider3D`, `Transform3D` and `Parent`. A pass visits only physics entities (reading `ComponentTicks` from the archetype), takes a fast path for entities without an active `Parent` (including `Parent::default()`), ignores non-physics `Transform3D` entities and sweeps unvisited records.
- Each record stores its component's own `added`/`changed` ticks plus value or buffer-identity checks for same-tick `Engine::world_mut()` writes, so `PreUpdate`, `FixedUpdate` and manual `Physics3D::sync` are idempotent. Not detected until the tick advances: in-place element edits inside a `ConvexHull`/`TriMesh`/`HeightField` buffer (same pointer, length, dimensions, scale), a reallocation returning the same pointer and length, and removing and re-inserting an identical component through `world_mut()` without advancing `world.change_tick()` (or on an untracked raw `World`).
- Reshaping an in-contact non-sensor collider drops its narrow-phase pairs and forces broad-phase reinsertion (stale manifolds in `rapier3d` 0.36.1). It may re-emit `Started` if still touching and omit `Stopped` if separated.
- Removed colliders stay in the entity map and broad-phase until `step_raw`, so removal `Stopped`/`Exited` events resolve both entities and the sensor role (also when `sensor` is toggled off).
- Writeback skips fixed, sleeping and stationary bodies (Rapier's awake island list), so they never stamp `Changed<Transform3D>`. Parented bodies are written in topological order as local `Transform3D`; `Parent` cycles break in `entity.id()` order like core's `propagate_transforms`.
- Owned colliders inherit their ancestor world scale; child offsets on a scaled body use the body's rigid world pose.
- `set_body_position` leaves `Transform3D` and the sync record alone (mixing it with `Transform3D` writes can teleport or wake on the next sync) and clears `PreviousTransform3D::valid` at writeback. `set_next_kinematic_position` records a pending pose, so a body-type change before the step flushes it.
- Bodies disabled by Rapier's NaN quarantine are revived by ECS moves, repairs, type changes and the direct pose setters, without overriding a manual `set_enabled(false)` through `bodies_mut()`.
- Toggling `can_sleep` at runtime updates both sleep thresholds.
- Invalid inputs warn once per entity and kind (re-armed after becoming valid) or return `Err(Physics3DError)`; heightfields whose `height * scale.y` overflows are rejected.
- Joints (`Joint3D`) reconcile after bodies, colliders, and hierarchy (so compound child colliders resolve to their owning body and transform local anchors/axes into its scaled space). Same-kind edits (motor targets, limits, anchors, `contacts_enabled`) update in place without recreating the handle; joint creation/change/removal wakes attached enabled non-fixed bodies immediately; raw joints from `impulse_joints_mut()` are never touched. Break checks run O(1) when no breakable joints exist, scale Rapier `0.36.1`'s last-substep impulse by `num_solver_iterations`, emit `JointBroken3D` once, and remove `Joint3D` in `STEP_SYSTEM` (direct `step_raw` callers latch `broken = true` so `sync` will not recreate the joint).
- Character controller: sensors are always excluded from movement and headroom checks; step-up never exceeds `step_height`, does not trigger while rising or airborne, does not override walkable slopes and does not push dynamic bodies overhead.

## Tests

- `src/sync_tests/` — `fuzz.rs` runs the seeded randomized differential test (comparing a long-lived `Physics3D` against a fresh `Physics3D` synced from the same `World` with zero leftovers, configurable via `PHYSICS3D_SYNC_SEEDS`, `PHYSICS3D_SYNC_SEED_OFFSET`, and `PHYSICS3D_SYNC_PROFILE`), `joints_fuzz.rs` fuzzes joints/bodies/compound children/raw joints (`PHYSICS3D_JOINT_SEEDS`), warning latch cleanup for departed ancestors and `ColliderPose` errors, same-tick `world_mut()` edits and in-place heightfield edits, `EntityTable` generation reuse, detached-collider pose invalidation, pending `KinematicPositionBased` pose flushing on body-type change, cyclic `Parent` stability with lower-id collider-only nodes, invalid `Transform3D` recovery to pre-error bits, and sleeping `KinematicPositionBased` moves.
- `tests/physics3d.rs` — box stacking, stairs/slopes/walls/sliding, crouch headroom, optional body pushing, rays/shape/point queries & filters, same-frame `PreUpdate` visibility, CCD anti-tunneling, sensors & collision events once per transition, despawn/removal/shape-change cleanup, parent conversion & compound colliders & teleports, all shapes & heightfield orientation, invalid inputs never panic, bit-identical determinism, kinematic sensor triggers & parent cycles.
- `tests/lifecycle.rs` — respawned entity IDs, game-edit teleports keeping velocity, collider/body edits keeping motion, hostile values, and ignored `idle_cost` benchmark (5000 static colliders).
- `tests/events_and_lifecycle.rs` — sensor `Exited` role preservation on despawn/removal/toggle, `last_*_events` clearing on 0-step frames and invalid `dt`, `set_body_position` query visibility, raw Rapier colliders ignored by ECS queries, warn-once/re-arm deduplication.
- `tests/transforms_and_sync.rs` — parented simulated body writeback ordering, `-0.0` vs `+0.0` handling, scaled compound child offsets & parent scale on owned colliders, `can_sleep` runtime toggling, idle large heightfields without cloning, sleeping/stationary bodies not stamping `Changed<Transform3D>`, single shape rebuild across `PreUpdate`/`FixedUpdate`/manual `sync`, deferred collider edits & exact `Pose::IDENTITY` attachment, `Parent` cycle breaking matching `core`, heightfield `height * scale.y` overflow rejection.
- `tests/sync_regressions.rs` — regressions for review Findings 1–10 (body moves/rescales with compound children & child bodies, add/remove/recreate `RigidBody3D` attachment, `Collider3D`-only and skipped-physics ancestors, manual `sync` handle/velocity preservation, `Parent::default()` and same-sync cancellations, `ColliderPose` recovery & invalid update keeping move, root `Transform3D` removal, writeback across non-body intermediates & invalid parented bodies, `set_body_position` snapping `PreviousTransform3D`, root ancestor warning cleanup) plus Rapier sleeping-body wake tests (including floor reshape).
- `tests/character.rs` — step-height cap, narrow curbs, steep narrow ridges, dynamic crate exclusion, walkable slopes, jump/mid-air protection, sloped ceiling no-slide, no phantom overhead impulse pushing, side walls & low ceilings, `dt == 0.0` impulse finiteness, non-`+Y` `up`, `can_stand` at `2 * radius`, sensors always excluded.
- `tests/character_sink_and_gravity.rs` — anti-sinking sweep across offsets/snap/step/speeds/gravity on box, heightfield, trimesh, 30° slope, wall, corner, ceiling, scaled and far-origin colliders, fast fall onto a thin floor, zero-move near-floor check, and `Physics3D::set_gravity` waking sleeping dynamic bodies only when changed.
- `tests/perf.rs` — non-physics ancestor move/reparent/despawn correctness and ignored benchmarks (5000 sleeping dynamic bodies, 20000 non-physics `Transform3D` entities with vs without plugin).
- `tests/debug_draw.rs` — (`debug-draw`) wireframe line extraction check.
- `tests/joints.rs` — hinge limits, motor wheel + in-place updates, 10-link rope & ball chains, slider axis & limits, spring rest length, fixed joint, force/impulse breaking once, sync lifecycle (spawn before bodies, body type change, body recreate, component removal, raw joint coexistence, wake on change), compound child resolution & scaling, warn-once & recovery, ignored 2000-joint benchmark.
- `tests/joints_buke.rs` — end-to-end Büke door, Büke rope & break event, all 6 `add_joint_*` kinds, `remove_joint`, host-only `JointBroken` trap, and mod op cap.
- `tests/scripting.rs` — end-to-end Büke script and mod tests (falling box, ray/sweep/overlap/groups, sensor & collision events with 0 and 3 fixed steps, host-only event trap, motion/gravity, character walk/wall/step/jump/sensor and 30 vs 144 fps parity, mod permissions/caps/gravity policy, two-module determinism, trapping script keeps `Physics3D`, despawn cleanup, hot reload, ignored benchmark).
- `tests/forces_and_contacts.rs` — forces at 30/60/144 fps in `Update` and `FixedUpdate`, raw `bodies_mut()` isolation, off-center impulses/forces/torques, `ConstantForce3D` world/local/lifecycle/invalid values, explosions and wall occlusion, opt-in `Impact3D` momentum/point/normal/dedup/thresholds/sensors/removal/multi-step/0-step frames, `contacts(entity)`, compound/overflow/re-insert/type-change edge cases, and ignored 1000-resting-box impact benchmark.
- `tests/forces_scripting.rs` — end-to-end Büke tests for `force` at 30/60/144 fps, `torque`, `force_at`, `impulse_at`, `explosion`, `set_impact_events`, host-only `Impact` trap, status codes, and mod op limits.

## Scripting

`Physics3DPlugin` registers the `physics3d` host namespace and inserts the `Physics3DScripts` resource when API registration is open (headless, no `client` feature, native and `wasm32`):

- `SCRIPT_PUMP_SYSTEM` (`Stage::PreUpdate`, `order::PHYSICS - 1`) — drains queued ops in `(module_id, seq)` order, drops stale-generation/unloaded module state, applies structural/motion/gravity/character ops before `SYNC_SYSTEM`.
- `CHARACTER_STEP_SYSTEM` (`Stage::FixedUpdate`, `order::PHYSICS - 2`) — integrates gravity and moves script characters via `CharacterController3D::move_pure`, updating `Transform3D` so `STEP_SYSTEM` advances their kinematic capsules and triggers sensors.
- `SCRIPT_BEGIN_SYSTEM` / `SCRIPT_END_SYSTEM` (`Stage::Update`, `order::SCRIPTS - 1` / `order::SCRIPTS + 1`) — lends `Physics3D` into an `Arc<RwLock<Option<Physics3D>>>` for immediate zero-copy parallel queries and returns it afterwards (leaving any replacement intact). Queries outside this window return `STATUS_UNAVAILABLE`.
- `STEP_SYSTEM` forwards `CollisionEvent3D`/`SensorEvent3D` and opt-in `Impact3D` as host-only `ScriptEvent`s via `send_batch_now` (zero loss/doubling on 0-step and multi-step frames).
- `FORCE_FIXED_BEGIN_SYSTEM` (`Stage::FixedUpdate`, `i32::MIN`), `FORCE_UPDATE_BEGIN_SYSTEM` (`Stage::Update`, `i32::MIN`), and `physics3d_force_pre_update` (`Stage::PreUpdate`, `i32::MIN`) switch `Physics3D::apply_force` between step scope and frame scope so calling it in either `Update` or `FixedUpdate` is frame-rate independent without disturbing raw `bodies_mut()` forces.

The Rust-only `Physics3D::collider_source_entity` and `collider_sync_failed` accessors let
consumers identify synchronized colliders and detect a rejected edit when Rapier retains the last
valid shape.
