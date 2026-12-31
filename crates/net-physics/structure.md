# efeengine-net-physics

Authoritative multiplayer physics replication (2D and 3D, package C1) and opt-in static-world
character prediction (2D in package C2, 3D in package C3). Works headless on servers and on
`wasm32` clients without pulling in rendering crates.

Features:
- `dim2`: enables `efeengine-physics2d`, `NetPhysics2dPlugin`, 2D capture/presentation/teleport,
  `motor::dim2`, and `static_world::dim2`.
- `dim3`: enables `efeengine-physics3d`, `NetPhysics3dPlugin`, 3D capture/presentation/teleport,
  `motor::dim3`, and `static_world::dim3`.

| file | contents |
|---|---|
| `src/lib.rs` | lints, modules and public re-exports |
| `src/config.rs` | `PhysicsNetMode`, `NetPhysicsConfig`, `NetPhysicsError`, canonicalization, angle/quat blend and decay helpers |
| `src/replication.rs` | `NetworkBody`, `PredictedCharacter`, `CosmeticPhysics`, `NetworkPose2d` (16 B), `NetworkPose3d` (32 B), `interpolate_pose_2d`, `interpolate_pose_3d` |
| `src/authority.rs` | server `capture_poses_2d/3d` (sleeping bodies cost 0 traffic; auto-bumps `discontinuity` past `teleport_distance`) and `teleport_body_2d/3d` |
| `src/presentation.rs` | client `present_poses_2d/3d` (single smoothing pass, disables `PreviousTransform`/`PreviousTransform3D`, warns on client `RigidBody*`), `CharacterPresenter2d`, `CharacterPresenter3d` |
| `src/plugin.rs` | `NetPhysics2dPlugin`, `NetPhysics3dPlugin`, system name and order constants |
| `src/motor/mod.rs` | shared `MOTOR_FLAG_*`, jump/coyote/buffer/gravity/ceiling helpers, `combine_geometry_digest` |
| `src/motor/dim2.rs` | `CharacterMotor2d` (40 B), `CharacterInput2d` (5 B), `CharacterMotorConfig2d`, `predict_character_2d`, `interpolate_motor_2d`, `geometry_digest_2d`, `sync_character_proxy_2d` |
| `src/motor/dim3.rs` | `CharacterMotor3d` (52 B), `CharacterInput3d` (13 B), `CharacterMotorConfig3d`, `predict_character_3d`, `interpolate_motor_3d`, `geometry_digest_3d`, `sync_character_proxy_3d` |
| `src/static_world/mod.rs` | shared deterministic hashing helpers (`push_f32`, `expand_key32`) |
| `src/static_world/dim2.rs` | `StaticCollider2d`, `StaticCollision2d` (immutable sorted query world, `geometry_epoch`, `content_hash`, `from_world`) |
| `src/static_world/dim3.rs` | `StaticCollider3d`, `StaticCollision3d` (immutable sorted query world, `geometry_epoch`, `content_hash`, `from_world`) |

## Module graph (acyclic DAG)

`config` -> `replication`, `static_world` -> `motor` -> `authority`, `presentation` -> `plugin` -> `lib`.

## Schedule order

Server (`Role::Server`):
- `FixedUpdate`, `order::PHYSICS`: physics plugin step & writeback.
- `FixedUpdate`, `order::PHYSICS + 10` (`CAPTURE_ORDER`): `net_physics2d_capture` / `net_physics3d_capture` (and `net_physics2d_char_server_sync` / `net_physics3d_char_server_sync`).
- `FixedUpdate`, `NET_CAPTURE` (`i32::MAX`): multiplayer delta capture & send.

Client (`Role::Client`):
- `PreUpdate`, `NET_RECEIVE - 1` (`PRE_RECEIVE_ORDER`): `net_physics2d_char_pre_receive` / `net_physics3d_char_pre_receive` snapshots `CharacterMotor*`.
- End of `PreUpdate` (deferred `engine_task`): multiplayer receives snapshots, interpolates remote poses, reconciles predicted components.
- `FixedUpdate`, `NET_SIMULATE - 1` (`POST_RECEIVE_ORDER`): `net_physics2d_char_post_receive` / `net_physics3d_char_post_receive` diffs reconciliation into `CharacterPresenter*` (also runs at `PRESENT_ORDER` on 0-step frames).
- `PostUpdate`, `order::TRANSFORM - 1` (`PRESENT_ORDER`): `net_physics2d_present` / `net_physics3d_present` (and `net_physics2d_char_sync` / `net_physics3d_char_sync`) write `Transform` / `Transform3D` directly and disable `PreviousTransform` / `PreviousTransform3D`.
- `PostUpdate`, `order::TRANSFORM`: core `propagate_transforms`.
- `PostUpdate`, `order::TRANSFORM + 1` (`CHARACTER_PRESENT_ORDER`): `net_physics2d_char_present` / `net_physics3d_char_present` applies decaying position offsets to `GlobalTransform` / `GlobalTransform3D` (and descendants).

## Tests

- `tests/authoritative_2d.rs` (`--features dim2`) — C1 2D replication, rough network, opt-in/cosmetic, single smoothing, teleports, spawn/despawn, sleeping = 0 traffic, resting moved directly, unpredicted owner, schedule order.
- `tests/authoritative_3d.rs` (`--features dim3`) — C1 3D replication, shortest-path canonical quats, invalid quats, rough network, single smoothing, sleeping = 0 traffic, resting moved directly, teleports, spawn/despawn, unpredicted owner.
- `tests/character_2d.rs` (`--features dim2`) — C2 2D motor layout/input validation, pixel & metre determinism, slopes (left/right symmetric + steep sliding), one-way platforms, jump, coyote time, double jump, jump buffer (early expiry + landing trigger), ceiling hit, rough-network convergence without duplicate effects, unpredicted moving-platform push smoothing, teleport/epoch/history-gap recovery, `from_world`, and server kinematic proxy pushing a dynamic box.
- `tests/character_3d.rs` (`--features dim3`) — C3 3D motor layout/input validation, yaw-relative movement & shortest-arc yaw interpolation, determinism across collider insertion order, stairs up/down with ground snap, symmetric slopes, steep-slope sliding, ceiling hit, coyote time, double jump, jump buffer (early expiry + landing trigger), rough-network convergence without duplicate effects, unpredicted moving-platform push smoothing with child `GlobalTransform3D`, teleport/epoch/history-gap recovery, `from_world` (including parented collider), and server kinematic proxy pushing a dynamic box.

## Not implemented here

- Rapier world rollback or snapshots (C6).
