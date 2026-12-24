# efeengine-multiplayer

Server-authoritative replication, inputs, prediction and system sides. State lives in resources;
nothing is added to core. Wire format: `efe-net-protocol`.

| file | contents |
|---|---|
| `src/plugin.rs` | `MultiplayerPlugin`, `Config`, `NetAppExt`, system orders |
| `src/server.rs` / `src/client.rs` | `ServerSession` / `ClientSession` |
| `src/replication/` | registry and schemas, server capture and deltas, client mirror |
| `src/input.rs`, `src/sim.rs`, `src/history.rs`, `src/interpolation.rs` | inputs, shared step, prediction history, remote smoothing |
| `src/link.rs` | per-peer sequence, fragmentation, outbox, rate limit |
| `src/rooms/` | `RoomServer` / `RoomClient`: independent worlds behind one transport (below) |
| `src/transport/` | `Transport` trait and `SimulatedTransport` |
| `src/side.rs` | `Role` and what the system macros call (macros: `crates/core/macros/src/side.rs`) |

Order in a frame: `PreUpdate` receives and applies; each `FixedUpdate` step simulates avatars first
and captures (server) or records (client) last, through `Commands::engine_task`.

Only the function given to `set_simulation` is replayed after a correction: predicted components
must be changed there, not in other systems (this includes core's velocity system).

The sides test has feature-specific cases: run it also with
`--no-default-features --features server` and `--features client`.

Not here yet: TCP / UDP / WebSocket transports (and UDP address validation), bandwidth
budget, smoothing of corrections.

## Rooms

`RoomServer` owns the real transport. Each room is a headless engine built by the game's factory,
which adds `RoomSpec::plugin()` (a normal server `MultiplayerPlugin` on a virtual transport) and
registers as usual; the engine has a `RoomInfo` resource with the room's id and random seed. A
client uses `RoomClient::install` instead of `MultiplayerPlugin::client`, then `join`s a
`JoinTarget` (by id, any of a kind, create, any or create) and reads `take_events()`.

- Scene names are looked up in the local `SceneCatalogue` of each side. A client's loader may add
  only decoration; it is despawned on leaving the room.
- Changing rooms keeps the connection. The new join replaces the old membership (no `Closed`
  event); a refused join leaves the client where it was, except when it does not know the scene.
  The client's mirrored entities are despawned; predicted resources are the game's to reset.
- Isolation: a room's packets go only to its current members, and every session packet carries a
  membership epoch (`EFER` envelope), so late packets of another room are dropped.
- A panic or a stopped engine closes that room only. Empty rooms close after `empty_timeout`.
- `Engine` is not `Send`: rooms are stepped in turn on the thread that calls
  `RoomServer::update`. A factory with many rooms should limit `EngineConfig::threads`.
- Create limits are per connection; a peer that reconnects starts over.
