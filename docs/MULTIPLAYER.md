# Multiplayer: design and roadmap

Status: built in `crates/multiplayer` (replication, inputs, prediction, system sides, rooms; TCP, UDP,
WebSocket and optional native `renet` + `renet_netcode` transports, `TransportMux`, per-peer
`Framing` with `LinkFragments`/`Whole` and room-envelope propagation, bounded outbox with a
reserved large-message slot, `Transport::begin_tick`, optional peer admission with `EFAD` / `EFTK`
and shared `PeerIdentity`, and the reusable `tests/transport_contract/` and `tests/admission.rs`
suites) and `crates/net-physics` (authoritative 2D/3D pose replication and opt-in 2D/3D
static-world character prediction). Their `structure.md` files describe what exists. The rest of
this document is the original plan: the roadmap boxes and "what the engine lacks" were not revised
item by item.

## The examples

`examples/physics_net` (see its README) is a small 3D multiplayer physics example on
`efeengine-net-physics`: static ground, 5-step stairs and a walkable ramp, dynamic boxes simulated
on the server and pushed via kinematic player proxies, local prediction of each player's own
`CharacterMotor3d`, interpolated remote players and boxes, a teleport pad that snaps cleanly,
handshake geometry-digest checking, and jump side effects guarded by `SimStep::effect` so replays
never duplicate them. It runs natively (TCP, UDP, WebSocket) and compiles for the browser
(WebSocket).

`examples/net_game` (see its README) is a server-authoritative arena with a native and a browser client. What
was measured with it, on one machine:

- Over UDP, encrypted `renet`, and WebSocket with 150 ms delay each way, ±30 ms jitter and 5% loss/stalls
  (`tests/rough_network.rs`, plus 5% dup / 10% reorder variants for UDP and `renet`): the own player moves in
  the first frame after an input and all clients end at the server's positions. On UDP and `renet` there were
  0 corrections after joining; WebSocket stalled head-of-line (15–18 corrections, largest step 14.94 vs 2.33
  normal).
- 50 native bots and one rendering client on one server: the server used 22-30% of one core and about 20 MB.
- Loopback wire benchmark across custom UDP, encrypted `renet`, WebSocket and TCP (package B7): see
  [docs/reports/2027-01-01-transport-benchmark.md](reports/2027-01-01-transport-benchmark.md).
- A browser player (Chromium, Firefox) and a native bot agree on the scores (`tests/web/run.mjs`).

Not built: server-side TLS termination, WebTransport.
Mixed-transport server integration in `examples/net_game` (B6) is built: `net_game_server --public` binds
encrypted `renet` and `AdmittedWebSocketServer` together through `TransportMux` with one shared
`SharedAdmissionLedger`, `require_admission` defense-in-depth, env/file-only keys, and an optional embedded
development issuer (`--issuer-listen`) sharing the in-process `SharedTicketStore` (while keeping local
`tcp`, `udp`, and `ws` modes for LAN/tests). Clients fetch fresh credentials over HTTP (`std::net::TcpStream`
natively since the workspace has no HTTP client crate; `window.fetch` in the browser), show readable refusal
messages, and always fetch a new ticket/token when retrying or reconnecting.
The optional native `renet` feature adds encrypted, token-authenticated UDP (`transport::renet`,
using `renet` 2.0.1 and `renet_netcode` 2.0.1; `local_connect_token` is for tests and LAN, while
`transport::renet::issuer::issue_connect_token` embeds `EFAD` admission records). The native
`WebSocketClient` supports `wss://` (feature `websocket-tls`, turned on by `websocket`, using
`rustls` with `ring` and `webpki-roots`, plus optional `WebSocketConfig::extra_root_certs`), so
native and browser clients can connect to the same `wss://` URL behind a TLS reverse proxy.
`transport::admission` adds optional `EFAD` / `EFTK` single-use admission for both native `renet`
and browser WebSocket listeners (`AdmittedWebSocketServer` / `AdmittedWebSocketClient`), verified
through the same `PeerIdentity` across `TransportMux`, `RoomServer`, and `ServerSession`. The
development issuer in `examples/net_game/issuer/` is loopback-only by default and uses a
placeholder login. The per-client byte budget and interest radius, and smoothing of corrections,
are built (see `crates/multiplayer/structure.md`).

`renet` notes for server owners: bind to `0.0.0.0` only together with `public_addresses`, because a
connect token must name the address it is for. `renetcode` logs an error for every packet it cannot
decode, so set the `renetcode` log target to `off` on a public server; anyone can send it junk.
`RenetLimits::default().control_resend` is a fixed 300 ms (matching `renet::DefaultChannel`;
upstream `renet` 2.0.1 is not RTT-adaptive and shares one timer per server). Multi-slice delta
`State` snapshots stay unreliable up to `min(max_message, available_bytes_per_tick)` (60,000 B
default) instead of being promoted to `Control`, while `Input` stays single-datagram (1,200 B);
full baselines, handshake and disconnect messages remain on reliable `Control`. Use `Config::budget`
/ `interest_radius` to keep per-tick deltas small on lossy links (see
[reports/2027-01-01-transport-benchmark.md](reports/2027-01-01-transport-benchmark.md), section 8:
above ~24 KB, 5% packet loss drops more than 60% of multi-slice snapshots, and above ~36 KB
incomplete slices start filling the 5 MiB receive buffer).

## Admission and deployment

Admission is optional so LAN games and existing tests work unchanged. For public Internet servers,
enable admission on both transports and share one `SharedAdmissionLedger` across them so an
`admission_id` cannot be replayed across UDP and WebSocket:

- **Native (`renet`)**: issue short-lived connect tokens (default 30 s) on a trusted backend via
  `transport::renet::issuer::issue_connect_token`, embedding the 256-byte `EFAD` payload (version
  1, flags 0, non-zero 16-byte `admission_id`, `account_id`, `room_id` with `0` = unrestricted,
  Unix-second `expires_at`, 208 zero reserved bytes). Bind with
  `RenetServerTransport::bind_with_admission`.
- **Browser (`WebSocket`)**: issue 32-byte random one-use tickets via
  `transport::admission::issuer::issue_browser_ticket_shared` and store only their domain-separated
  `blake3` digests (`TicketHash`, constant-time equality via `constant_time_eq`) in
  `SharedTicketStore`. The client sends `"EFTK" | version:u8 | ticket:[u8; 32]` as its first binary
  frame and receives `"EFAR" | version:u8 | status:u8 | reason:u8` before EFEN framing starts.
  Configure an explicit exact `allowed_origins` list; `allow_missing_origin` defaults to `false`.
- **Room isolation**: `Transport::peer_identity` populates `PeerIdentities` and `ServerSession` /
  `RoomServer` before `Connected` reaches session or `on_join` code. `RoomServer` refuses peers
  without an identity when `RoomsConfig::require_admission` is `true`, and rejects any attempt to
  join or create a room other than `identity.authorized_room` with `RoomReason::Unauthorized`.
- **Secrets handling**: `ServerKey`, `ConnectTokenBytes`, `TicketBytes`, `TicketHash`,
  `IssuerConfig`, `IssuedToken`, and `IssuedTicket` redact `Debug` output, zero secret buffers on
  drop, and never place credentials in logs, errors, URLs, or query strings.
- **Separate keys for development**: never reuse a production `ServerKey` on developer machines,
  CI, or `examples/net_game/issuer/`. The development issuer uses a placeholder login that accepts
  any ASCII account name without authentication, binds to loopback (`127.0.0.1:8788`) by default,
  and reads its key from an environment variable (`--key-env`), never CLI arguments.
  `net_game_server --public` accepts keys from `--key-env` or `--key-file` only. Because
  `SharedTicketStore` is in-process (`Arc<Mutex<TicketStore>>`), `net_game_server --public --issuer-listen`
  embeds the dev issuer for local testing; a separate-process issuer in production must call
  `TicketStore::register_hash` over a private authenticated control channel (or share an atomic backing store).
- **Key rotation**: `renet_netcode` binds one active `ServerKey` per UDP listener. To rotate a key
  with minimal disruption, stop issuing tokens under the old key, wait at least one token TTL
  (default 30 s) plus handshake timeout for in-flight tokens to expire, or bring up a second UDP
  endpoint (or drain the old server process) with the new key while keeping `public_addresses` and
  `protocol_id` aligned between the issuer and the server. Keep private keys in secret storage,
  never inside client builds or repositories.
- **TLS reverse proxy**: `AdmittedWebSocketServer` speaks plain `ws://` and must sit behind a TLS
  reverse proxy terminating `wss://` (and HTTPS for the issuer and web client) on public
  deployments. Bind the backend `ws://` listener to loopback or a private network interface so
  clients cannot bypass the proxy, forward the browser's `Origin` header verbatim without
  rewriting it, enforce request/connection timeouts and body limits at the proxy, and set
  `Cache-Control: no-store` on issuer responses (the dev issuer already does).

## The idea

Systems are tagged by where they run, and the build decides which ones exist:

- `#[server_system]`: only in server builds. Authoritative logic: spawning, damage, scoring, validating input.
- `#[client_system]`: only in client builds. Rendering, sound, UI, camera, prediction display.
- `#[hybrid_system]`: in both. Shared game rules (movement, collision, cooldowns) that the client predicts and the server confirms.

A headless server build has no client systems at compile time, so client-only code cannot leak into the server or slow it down.

**Verdict:** this is the right shape, with three things to add. The compile-time split alone is not enough, the engine's dependencies must be split first, and hybrid systems need a deterministic rule.

## What the engine has and lacks today

Has, and useful here:
- A typed world (hecs fork) with **change ticks** (`Changed<T>`, 3.x). Replication can send only what changed since a client's last acknowledged tick.
- A **type registry** with stable names and byte layouts (3.4, `#[script_component]`). This is the wire format for components.
- **Snapshot and restore** (S3). Prediction rollback can start from this.
- **FixedUpdate** and fixed-delta systems (3.6). Simulation runs at a fixed rate, independent of the frame rate.
- **Parallel execution that gives the same world for any thread count** (2.8, tested). Same inputs give the same result on server and client.
- **Scenes** (S1–S2): both sides can load the same scene file by name.

What was lacking when the plan was written (the bullets say what is built since):
- Built since (M0): the `client` feature gates SDL3, wgpu and the render components, and a headless server build exists.
- Built since: `NetId`, replication, the transports and prediction (M2 to M5). Replicated components are marked by registration, not by a `#[replicated]` attribute.

## The side model

### Features

```toml
[features]
default = ["client"]
client = ["dep:sdl3", "dep:wgpu", ...]   # window, input, render, audio, UI
server = []                              # headless: no window, no GPU
```

- `cargo build -p mygame --no-default-features --features server` builds a headless server. A CI test checks that the server's dependency tree has no `sdl3` or `wgpu`.
- A game that wants both builds with both features. The `hybrid` side is always present.
- The engine's own render and window code sits behind `client`. Components that only make sense on screen (`Sprite`, `Camera`) are behind it too, so a server build cannot reference them.

### Macros

```rust
#[server_system(order = order::UPDATE)]
fn apply_damage(hits: Query<&Hit>, ...) { ... }

#[client_system]
fn draw_health_bars(...) { ... }

#[hybrid_system(fixed)]
fn move_players(input: Res<PlayerInput>, ...) { ... }
```

Behaviour:
- Each macro emits the function plus a `SystemDesc` (name, side, order, access). It emits nothing for a side that is not compiled, so the function does not exist in that build.
- Registration is **explicit**, not link-time collection. The game lists its systems once:
  ```rust
  register_systems!(engine, side = Server);   // expands to the server and hybrid entries
  ```
  Explicit lists avoid `inventory`-style linker tricks, which do not work reliably on wasm. A test checks that every tagged function appears in the list.
- A hybrid system must not check the side with `cfg`. It reads the **`Role` resource** (`Role::Server`, `Role::Client`) for the few places where behaviour differs (for example, the client skips audio). Keeping one code path is what makes prediction match the server.

### Mod systems

Mod systems share the same `Role` and `Side` types (`efeengine_core::efemod::systems::{Role, Side}`,
re-exported by `efeengine_multiplayer`). Package format 2 manifests (`manifest.systems`) and raw
EFVM loads (`ModOptions::with_systems`) declare ordered `Frame` (`(f32) -> ()`) and `Entity`
(`(i64, f32, i64) -> i64`) exports tagged `Server`, `Client`, or `Hybrid`.

- `script_system` reads `Option<Role>` once per phase from ECS resources (no `Role` runs every
  side). Untagged conventional `frame` and untagged entity scripts stay `Hybrid`.
- `init` stays role-neutral; disabled systems never enter the VM, consume no budget, and do not
  update `Script.state`. All frame and entity systems of a module share one frame budget.
- Büke tasks inherit their creator's system side (`init` is `Hybrid`) and are cancelled before
  resuming when their side is inactive or the module reloads. On a role change, `Script.state`
  resets for entity entries leaving or re-entering eligibility while shared module globals survive.
- Side declarations control automatic scheduling only, not authorization or secrecy: a client still
  holds the module bytecode and helper functions remain directly callable inside the module.

### Authority

Compile-time side and runtime authority are different things. The server is authoritative in every build that runs it; a client only predicts. The rules:

1. Only `server_system` and `hybrid_system` may write replicated components on the server.
2. Client input is data. The server validates it (range, rate, cooldown) before a hybrid system uses it.
3. A client never sends positions or health as truth. It sends inputs, and the server replies with state.

## Networking model

**Recommended: server-authoritative state replication with client-side prediction.** The server runs the simulation, clients send inputs, the server sends changed components, and the client predicts its own avatar and corrects from the server.

Not recommended for the first version: **lockstep** (every peer simulates the same inputs). It needs bit-exact determinism across native and wasm and across machines, which f32 does not guarantee. Prediction with server correction tolerates small differences; lockstep does not.

Components:
- **`NetId`**: a stable network id per replicated entity, assigned by the server (not the hecs id). Same role as `EditorId`.
- **Replicated components**: marked by their registration in the replication registry (there is no `#[replicated]` attribute). The registry's byte layout is the wire format; a component's fields are written in declared order, little-endian.
- **Delta snapshots**: each client has a last acknowledged tick; the server sends the components whose `Changed<T>` tick is newer than that, plus despawns.
- **Input**: each client sends its inputs tagged with the tick they apply to. The server keeps a small input buffer per client.
- **Prediction and reconciliation**: the client runs the hybrid systems ahead of the server, keeps a history of its own states, and on a server correction it restores the state for that tick (`restore` from a partial snapshot, removing predicted resources that were absent at that tick) and replays the later inputs. If an authoritative tick falls outside the retained history or hits a tick gap, the client resets to the authoritative state and drops the incompatible history (`ClientStats::resyncs`) instead of replaying across missing ticks.
- **Interpolation**: remote entities — and an owner's own entity for components marked `INTERPOLATED` without `PREDICTED` — are shown a little in the past, between two received states, so motion looks smooth. `Replication::set_interpolator::<T>(fn(T, T, f32) -> T)` lets a component supply its own local blend (for example shortest-path rotation and snapping on teleport/discontinuity) without changing the wire format or `schema_hash`.
- **Round trip**: `ClientSession::round_trip()` gives the smoothed round trip, the link's plus the wait for the next frame on both sides. No new packet fields (`crates/multiplayer/structure.md`, `tests/round_trip.rs`).
- **Resync after a pause**: a client that stops running, such as a hidden browser tab, is dropped by the server after `Config::idle_timeout`. When it runs again it jumps ahead as after the handshake (`ClientStats::resyncs`); a game that should rejoin calls `reconnect` (`tests/absence.rs`).

## Physics (`efeengine-net-physics`)

Authoritative multiplayer physics and opt-in 2D character prediction live in `crates/net-physics`
(features `dim2` and `dim3`). It pulls in no rendering crates and works headless on servers and on
`wasm32` clients; games without `MultiplayerPlugin` or without this crate pay nothing.

- **Authoritative dynamic bodies (C1):** attach `NetworkBody`, `Replicated`, and `NetworkPose2d`
  (16 bytes) or `NetworkPose3d` (32 bytes) on the server. `NetPhysics2dPlugin` / `NetPhysics3dPlugin`
  register the pose component as `Replicate::INTERPOLATED` with a typed interpolator (shortest-arc
  angle in 2D, canonical positive-hemisphere shortest-path slerp in 3D, snapping on `discontinuity`
  or non-finite input). Do **not** mark dynamic rigid-body transforms as `PREDICTED`: multiplayer
  replay invokes only the registered simulation callback, not the full Rapier step.
- **Schedule order & single smoothing:** server pose capture runs in `FixedUpdate` at
  `order::PHYSICS + 10` (after physics writeback, before `NET_CAPTURE`). Sleeping and fixed bodies
  capture their final pose once and then stop stamping `Changed<NetworkPose*>`, sending zero bytes.
  Client presentation writes `Transform` / `Transform3D` in `PostUpdate` at `order::TRANSFORM - 1`
  and disables `PreviousTransform` / `PreviousTransform3D` so each remote body gets strictly one
  smoothing pass. Do not attach `RigidBody2D` / `RigidBody3D` to remote replicated bodies (use
  `CosmeticPhysics` for purely local debris).
- **Teleports:** `teleport_body_2d` / `teleport_body_3d` bump `discontinuity` unconditionally (even
  for short distances or sleeping bodies with `wake_up = false`); jumps larger than
  `NetPhysicsConfig::teleport_distance` also bump `discontinuity` automatically during capture.
- **Unpredicted owners:** an avatar whose `NetworkPose2d` / `NetworkPose3d` is `INTERPOLATED`
  without `PREDICTED` receives authoritative updates and presentation just like remote entities.
- **Predicted 2D character (C2):** with `NetPhysicsConfig::predict_local_character()` (`dim2`),
  build an immutable `StaticCollision2d` from static geometry (sorted stable collider IDs, same
  `Physics2DConfig::length_unit` and `gravity`, optional `geometry_digest_2d` in `Config::content`)
  and run `predict_character_2d` inside `set_simulation` on both server and client. All mutable
  motor state (`position`, `velocity`, `grounded`, air jumps remaining, `coyote_ticks`,
  `jump_buffer_ticks`, flags, `discontinuity`) lives in the 40-byte `CharacterMotor2d` component.
  Static slopes, stairs, one-way platforms, jumping, coyote time, jump buffering, and ceiling bumps
  are predicted; moving platforms, pushing dynamic bodies (`sync_character_proxy_2d` on the server),
  and player-player collisions stay server-authoritative and reconcile smoothly via
  `CharacterPresenter2d` (decaying position offset on `GlobalTransform` only, leaving `Transform`
  exact for simulation). Wrap side effects in `SimStep::effect` so replay does not repeat them.
  Not implemented yet: 3D character prediction (C3) and full Rapier rollback/snapshots (C6).

## Transport

- **Native dev transport:** UDP with a small reliable layer, or TCP for the first prototype. Built: TCP, UDP, WebSocket and optional encrypted native `renet` (`crates/multiplayer/src/transport/`), plus `TransportMux` for serving several listeners together.
- **Browser clients:** browsers cannot open raw UDP, so they use WebSocket, which is built. WebTransport is not.
- **Simulated network:** a test layer that adds latency, jitter and loss, so prediction is tested without a real network.

## Roadmap

Each phase ends with something that runs. Phases M0–M1 do not need a network.

### M0: headless builds (prerequisite)

- [x] M0.1 **[S] Feature split.** `client` and `server` features in `crates/core`. SDL3, wgpu, window, render and audio code behind `client`. _Done when_ `cargo check -p efeengine-core --no-default-features --features server` passes. _Done: features `client` and `server` in `crates/core/Cargo.toml`. Run on 2026-12-25: `cargo check -p efeengine-core --no-default-features --features server` passes._
- [x] M0.2 **[S] Render and window components behind `client`.** `Sprite`, `Camera`, `TextureHandle`, `Visibility` are gated; the server build does not reference them. Engine systems that need them are gated the same way. _Done: `Camera`, `Sprite`, `Visibility`, `MeshHandle` and `TextureHandle` are `#[cfg(feature = "client")]` in `crates/core/src/engine/components.rs`._
- [x] M0.3 **[S] CI dependency test.** A script or test that asserts the server build's dependency tree has no `sdl3` or `wgpu`. _Done: `scripts/check_server_deps.sh`, run by `.github/workflows/rust.yml`. It passed locally on 2026-12-25 (CI itself has not run for this branch)._
- [x] M0.4 **[S] `Role` resource.** `Role::Server`, `Role::Client`, set by the game at startup from its build side. _Done: `Role` in `crates/multiplayer/src/side.rs`, passed to `MultiplayerPlugin` and read by `examples/net_game`. It lives in `efeengine-multiplayer`, not in `efeengine-core`._
- _Done when_ a headless example (no window, no GPU) runs a fixed-step simulation and prints the world's state each second.

### M1: system sides (the macros)

- [x] M1.1 **[S] `#[server_system]`, `#[client_system]`, `#[hybrid_system]`** in `efeengine-macros`. Each emits the function and a `SystemDesc` only for the sides it applies to. _Done: `crates/core/macros/src/side.rs`._
- [x] M1.2 **[S] `register_systems!`** explicit registration, with a test that every tagged function is listed. _Done: `register_systems!` in `crates/core/macros/src/side.rs`; an unlisted tagged system is a compile error (`crates/multiplayer/tests/ui/unlisted_system.rs`). `crates/multiplayer/tests/sides.rs` passes on 2026-12-25._
- [x] M1.3 **Compile-fail tests (trybuild).** A client-only component used in a server system fails to compile; a hybrid system that calls a client-only function fails to compile. _Done: trybuild cases in `crates/multiplayer/tests/ui/server_build/` and `crates/multiplayer/tests/ui/hybrid_without_access.rs`; they pass in `crates/multiplayer/tests/sides.rs` on 2026-12-25._
- [x] M1.4 **[S] Server example.** The same game built with `--features server` has no client systems in its binary's system list. _Done: `examples/net_game/tests/sides.rs` runs each binary's own engine setup and compares the registered tagged systems; with `--no-default-features --features server` (CI: `scripts/check_server_deps.sh`) and `--features client` the other side's systems do not exist._
- _Done when_ a game with one of each macro builds in three configurations (client, server, both), and the server build's system list has no client systems.

### M2: replication (no network yet)

- [x] M2.1 **[S] `NetId` and `#[replicated]`.** Stable ids assigned by the server; replicated components are marked in the registry. _Done: `NetId` in `crates/multiplayer/src/replication/mod.rs`. Replicated components are marked by their registration in the replication registry; there is no `#[replicated]` attribute._
- [x] M2.2 **[M] Delta encoding.** A serializer that writes the components changed since a tick, and a decoder that applies them, using `Changed<T>` and the registry layout. Despawns are included. _Done: `crates/multiplayer/src/replication/capture.rs` filters by change tick against a baseline and includes despawns; `Delta` in `crates/net-protocol/src/message.rs`._
- [x] M2.3 **Tests.** Encode then decode gives the same world; a second delta after no change is empty; a despawn is replicated. _Done: `crates/multiplayer/tests/replication.rs` (`worlds_stay_equal_over_random_changes`, `an_unchanged_world_sends_empty_deltas`); passes on 2026-12-25._
- _Done when_ a server world and a client world stay equal over 1000 simulated ticks with random changes.

### M3: transport

- [x] M3.1 **[M] Native transport.** UDP with a reliable channel for state and an unreliable one for inputs, or TCP for the prototype. Connection handshake with protocol version (as the editor link does). _Done: TCP, UDP and WebSocket transports in `crates/multiplayer/src/transport/`; `PROTOCOL_VERSION` in `crates/net-protocol/src/header.rs`. `crates/multiplayer/tests/tcp.rs`, `crates/multiplayer/tests/udp.rs` and `crates/multiplayer/tests/websocket.rs` (with `--features websocket`) pass on 2026-12-25._
- [x] M3.2 **[S] Simulated network.** Latency, jitter and packet loss in tests. _Done: `crates/multiplayer/src/transport/simulated.rs`; `crates/multiplayer/tests/delay.rs` passes. `examples/net_game/tests/rough_network.rs` was not run on 2026-12-25._
- [x] M3.3 **[S] Join and leave.** Client connects, receives a full snapshot, then deltas; disconnects clean up its entities. _Done: `leaving_removes_the_avatar_everywhere` and `an_expired_baseline_gets_a_full_snapshot` in `crates/multiplayer/tests/replication.rs`; they pass on 2026-12-25._
- _Done when_ two clients and one headless server run on localhost and both see the same world.

### M4: inputs and ticks

- [x] M4.1 **[S] Input messages tagged by tick.** Client sends inputs for future ticks; server buffers them. _Done: `InputBuffer` in `crates/multiplayer/src/input.rs`, used by `server.rs`; `the_server_applies_an_input_at_its_tick` in `crates/multiplayer/tests/prediction.rs` passes on 2026-12-25._
- [x] M4.2 **[S] Server validation.** Hybrid and server systems read validated inputs only (rate, range, cooldown checks). _Done: inputs pass the `set_input_validator` hook before anything reads them, and `examples/net_game` checks range and buttons there and counts its dash cooldown in ticks in the predicted step; `tests/validation.rs` plays hostile clients against it over the simulated network (a game that sets no validator gets only the decoder's checks)._
- _Done when_ a client's input moves its avatar on the server with the correct tick.

### M5: prediction and reconciliation

- [x] M5.1 **[M] Client prediction.** The client runs hybrid systems ahead, keeping a state history per tick. _Done: `crates/multiplayer/src/history.rs` and `client.rs`; `the_predicted_avatar_moves_at_once_and_converges` in `crates/multiplayer/tests/prediction.rs` passes on 2026-12-25._
- [x] M5.2 **[M] Reconciliation.** On a server correction, restore the state for that tick (partial snapshot), replay later inputs. _Done: `a_server_correction_replays_and_side_effects_run_once` in `crates/multiplayer/tests/prediction.rs` passes on 2026-12-25._
- [x] M5.3 **[S] Interpolation** for remote entities. _Done: `crates/multiplayer/src/interpolation.rs` and `remote_avatars_move_smoothly` in `crates/multiplayer/tests/prediction.rs` (passes on 2026-12-25)._
- _Done when_ with 150 ms simulated latency and 5% loss, a client's own avatar follows its input without visible snapping, and remote avatars move smoothly.

### M6: rooms and scenes

- [x] M6.1 **[S] Scene sync.** Server and clients load the same scene by name (S1–S2); the server sends the scene name and requirements on join. _Done: `Scene` message in `crates/net-protocol/src/message.rs`; `handshake_refuses_a_different_game_schema_or_scene` in `crates/multiplayer/tests/replication.rs` passes on 2026-12-25._
- [x] M6.2 **[S] Rooms.** One server, several independent worlds (rooms), each with its own set of clients. _Done: `crates/multiplayer/src/rooms/`; `crates/multiplayer/tests/rooms.rs` (14 tests) passes on 2026-12-25._
- _Done when_ two rooms run on one headless server without seeing each other's entities.

### M7: hardening

- [x] M7.1 **[S] Bandwidth budget.** Per-client byte budget per tick; priority for nearby entities. _Done: byte budget and interest radius; `crates/multiplayer/tests/budget.rs` (8 tests) passes on 2026-12-25._
- [x] M7.2 **[M] Load test.** A headless server with N simulated bots, reporting tick time and bandwidth. _Done: `crates/multiplayer/examples/bot_load.rs` reports the tick times and traffic. Run on 2026-12-25 in release mode with `cargo run --release -p efeengine-multiplayer --example bot_load -- sim`: 50 of 50 clients, 1200 ticks, 150 entities; server tick mean 3.02 ms, p99 9.19 ms, max 19.83 ms (16.67 ms allowed); 354.7 KiB/s down and 6.8 KiB/s up per client; 0 corrections. Not checked: the "one core" part of the done-when (the run was not pinned to one core), and this is one run on one machine._
- [x] M7.3 **[S] Browser transport.** WebSocket or WebTransport so a web client can join (see Transport). _Done: WebSocket transport (see M3.1). The browser client test `crates/multiplayer/tests/web/` was not run on 2026-12-25._
- _Done when_ a headless server holds 50 bots at the target tick rate on one core, and a browser client joins a native server.

## Dependencies on the roadmap

- Phase 2 (engine loop, FixedUpdate) and 3.x (change ticks, type registry): done.
- S1–S3 (scenes and snapshots): done. M5 relies on partial snapshots, which need a small extension to S3.
- Phase 4 (renderer): only the `client` side. M0 must not wait for it.
- The editor (E-phases) is independent; the editor link is a client-side tool and stays behind `client`.

## Scheduling note

A system in `Stage::PostUpdate` that reads `GlobalTransform` must run after `order::TRANSFORM`
(`crates/core/src/engine/order.rs`, value 900): transform propagation writes `GlobalTransform` at that order.
With network smoothing on, the client's presentation system `net_present` runs at `order::TRANSFORM + 1`
(`crates/multiplayer/src/plugin.rs`), so a system that reads the smoothed positions needs an order after that,
for example `order::LATE` (1000).

## Open questions

- **Authority model:** server-authoritative with prediction (recommended), or lockstep? Lockstep needs determinism across platforms; decide after M5 measurements.
- **Partial snapshot cost:** full-world snapshot per tick is too expensive for prediction. Recommendation: snapshot only components marked `#[predicted]`.
- **Web clients:** do browser players need to be in the first release? If not, M7.3 can wait.
- **Hosting:** dedicated server only, or also listen-server (one client hosts)? Recommendation: dedicated first; a listen-server is the same binary with the `client` and `server` features both on.
