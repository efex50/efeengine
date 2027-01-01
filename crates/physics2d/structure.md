# crates/physics2d (`efeengine-physics2d`)

Opt-in 2D physics plugin built on `rapier2d` `0.36.1` (headless, native, and `wasm32`). No dependency on `efeengine-core`'s `client` feature.

## Layout

```text
src/
├── lib.rs            # Public re-exports, deny(unwrap_used) & platform boundary lints
├── error.rs          # Physics2DError
├── warnings.rs       # WarnKind and per-entity warn-once latch table
├── components.rs     # RigidBody2D, RigidBodyType2D, LockedAxes2D, CollisionGroups2D,
│                     # MassProps2D, ColliderShape2D, Collider2D, PreviousTransform,
│                     # interpolate_transform_2d
├── convert.rs        # Single border between engine glam 0.34 and rapier2d glam 0.33
├── collider_build.rs # Rapier colliders from `Collider2D`, without the physics world (density scaling, groups, hooks)
├── shapes.rs         # Validation and SharedShape builders for all 8 shapes
├── events.rs         # CollisionEvent2D, SensorEvent2D, EventCollector, OneWayHooks
├── hierarchy.rs      # Targeted 2D Parent hierarchy resolution (matches core cycle breaking)
├── records.rs        # ColliderPropsBits, ShapeIdentity, BodyRecord, ColliderRecord,
│                     # SyncScratch, EntityTable
├── query.rs          # QueryFilter2D, RayHit2D, ShapeCastHit2D, PointProjection2D
├── character_cast.rs # Length-unit-scaled QueryDispatcher fixing parry2d 0.31.1 sinking
│                     # and Triangle-vs-Capsule normal jitter on flat edges
├── character_move.rs # Self-contained 2D move-and-slide fixing rapier2d 0.36.1 signed
│                     # Vec2::angle_to bug; handles one-way platforms, slopes, stairs, snap
├── character.rs      # CharacterController2D, CharacterCollision2D, CharacterMoveResult2D
├── world.rs          # Physics2DConfig (length_unit + gravity), Physics2D resource,
│                     # step_raw, insert_static_collider, body/query/character methods, raw Rapier accessors
├── sync.rs           # Level-triggered body sync + Velocity bridge (prevents double moves)
├── sync_colliders.rs # Level-triggered collider sync + stale-manifold fix
├── writeback.rs      # Active-island writeback + PreviousTransform capture & interpolation
├── debug_draw.rs     # #[cfg(feature = "debug-draw")] DebugLine2D, DebugRenderFlags2D
├── plugin.rs         # Physics2DPlugin and system name constants
├── scripting/
│   ├── mod.rs        # `physics2d` namespace registration and resource lending window
│   ├── state.rs      # Physics2DScripts, status codes, mod caps, BukeVec2 wrappers over core's wire_vec
│   ├── events.rs     # CollisionStarted2D, CollisionStopped2D, SensorEntered2D, SensorExited2D
│   ├── ops.rs        # Deterministic queued mutation pump
│   ├── queries.rs    # Immediate spatial queries and RayHit2D over lent Physics2D
│   ├── character.rs  # Script-driven 2D character controllers (FixedUpdate order PHYSICS - 3)
│   └── tests.rs      # State, quota, and status-code unit tests
└── sync_tests/
    ├── mod.rs        # Test helpers
    ├── regressions.rs# Sync regressions, quarantine recovery, PreviousTransform snap
    └── fuzz.rs       # Differential fuzzing against a freshly synced Physics2D
```

## Module graph (acyclic DAG)

`error`, `warnings`, `components`, `events`, `character_cast` -> `convert`, `hierarchy`, `records`, `shapes`, `character_move` -> `query`, `character` -> `world` -> `sync_colliders` -> `sync`, `writeback`, `debug_draw`, `scripting` -> `plugin`.

## Schedule order

- `PreUpdate`: `physics2d_script_pump` (`order::PHYSICS - 1`), `physics2d_sync` (`order::PHYSICS`).
- `FixedUpdate`: `physics2d_capture_previous` (`order::INPUT`), `physics2d_character_step` (`order::PHYSICS - 3`), `physics2d_pre_velocity` (`order::PHYSICS - 2`), core `velocity` (`order::PHYSICS - 1`), `physics2d_step` (`order::PHYSICS`).
- `Update`: `physics2d_script_begin` (`order::SCRIPTS - 1`), `physics2d_script_end` (`order::SCRIPTS + 1`).
- `PostUpdate`: `physics2d_interpolate` (`order::TRANSFORM + 1`, uses `GlobalTransform::pre_transform`).

## Key design notes

- `Physics2DConfig::length_unit` defaults to `32.0` world units (pixels) per metre, with default gravity `(0.0, -313.92)`. Collider density is divided by `length_unit * length_unit` so a `length_unit x length_unit` square at density `1.0` weighs `1 kg`.
- One-way platforms use `ActiveHooks::MODIFY_SOLVER_CONTACTS` with `OneWayHooks` (for rigid bodies, storing independent 2-bit state slots per collider in `manifold.user_data`) and `one_way_blocks_hit` in `character_move.rs` (for `CharacterController2D`).
- `Velocity` bridge prevents double movement when an entity carries both `Velocity` and `RigidBody2D`: `KinematicPositionBased` is driven by `Velocity`'s `Transform` delta; `KinematicVelocityBased` restores `Transform` and forwards `Velocity` into Rapier; `Dynamic`/`Fixed` restore `Transform` and warn once.
- Büke event structs carry a `2D` suffix (`CollisionStarted2D`, `CollisionStopped2D`, `SensorEntered2D`, `SensorExited2D`, `RayHit2D`) so `Physics2DPlugin` and `Physics3DPlugin` coexist in one engine.

## Tests

- `tests/physics2d.rs` — pixel/metre/100px scales, top-down zero gravity, all 8 shapes, compound bodies, queries, events, CCD, raw Rapier joints, coexistence with `Physics3DPlugin`.
- `tests/velocity_and_interp.rs` — `Velocity` with all 4 body types, `PreviousTransform` interpolation and snapping.
- `tests/one_way.rs` — one-way platforms for dynamic bodies and `CharacterController2D`.
- `tests/character_sink_and_gravity.rs` — documents upstream `rapier2d 0.36.1` sinking and signed `angle_to` bugs; verifies fixes across scales, floor shapes, symmetric left/right slopes/walls/stairs, crouch/stand, pushing, 30 vs 144 fps, and `set_gravity` waking.
- `tests/character_overhang.rs` — a character on the floor stays grounded while its side touches the tip of an overhang.
- `tests/character_soak.rs` — 2-minute Büke standing soak and 4000-step random arena walk.
- `tests/scripting.rs` — end-to-end real Büke scripts, host-only events, mod caps, gravity policy, hot reload, and `physics2d` + `physics3d` in one script.
- `tests/debug_draw.rs` — headless debug line extraction (`--features debug-draw`).

The Rust-only `Physics2D::collider_source_entity` and `collider_sync_failed` accessors let
consumers identify synchronized colliders and detect a rejected edit when Rapier retains the last
valid shape.
