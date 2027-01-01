# Multiplayer

`efeengine-multiplayer` is server-authoritative: clients send only input, the server simulates and sends component state back. The client predicts its own avatar for `PREDICTED` components, receives authoritative updates directly (`LATEST`) or smoothly interpolated (`INTERPOLATED`) for unpredicted components on its own avatar, and interpolates everyone else.

A server and a client over the built-in simulated network:

```rust
use std::time::Duration;

use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::simulated::{Conditions, SimNetwork};
use efeengine_multiplayer::{
    ClientSession, ClientStatus, Config, LocalInput, MultiplayerPlugin, NetAppExt, NetInput, Reader, Replicate, SimStep,
    WireError, Writer,
};

#[derive(Clone, Default, PartialEq)]
struct Input {
    dir: Vec2,
}

impl NetInput for Input {
    fn encode(&self, w: &mut Writer) {
        w.f32(self.dir.x);
        w.f32(self.dir.y);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self { dir: vec2(r.f32()?, r.f32()?) })
    }
}

// Runs on the server for every avatar, and on a client for its own one.
fn simulate(step: &mut SimStep<'_, Input>) {
    if let Ok(mut t) = step.world.get::<&mut Transform>(step.entity) {
        t.position += step.input.dir.clamp_length_max(1.0) * 100.0 * step.dt;
    }
}

// What both sides must do the same way, after adding the plugin.
fn register(engine: &mut Engine) {
    engine.replicate::<Transform>(Replicate::PREDICTED.interpolated()).unwrap();
    engine.set_simulation::<Input>(simulate).unwrap();
}

fn main() {
    const DT: f64 = 1.0 / 60.0;
    let headless = || Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).unwrap();
    let net = SimNetwork::new(Conditions::default(), 1);

    let mut server = headless();
    server.add_plugin(MultiplayerPlugin::<Input>::server(net.server(), Config::default())).unwrap();
    register(&mut server);
    server.on_join::<Input>(|engine, _peer| engine.world_mut().spawn((Transform::default(),))).unwrap();

    let mut client = headless();
    client.add_plugin(MultiplayerPlugin::<Input>::client(net.connect(), Config::default())).unwrap();
    register(&mut client);
    client.insert_resource(LocalInput(Input { dir: vec2(1.0, 0.0) }));

    for _ in 0..120 {
        net.advance(Duration::from_secs_f64(DT));
        server.run_frames(1, DT);
        client.run_frames(1, DT);
    }
    let session = client.resources().get::<ClientSession<Input>>().unwrap();
    assert_eq!(session.status(), ClientStatus::Playing);
    let avatar = session.avatar().unwrap();
    assert!(client.world().get::<&Transform>(avatar).unwrap().position.x > 0.0);
}
```

## Setup order

1. `add_plugin(MultiplayerPlugin::<I>::server(transport, config))` or `::client(..)`. `I` is your input type.
2. `replicate::<T>(mode)`, `set_simulation::<I>(f)`, `predict_resource::<R>()` (on both sides, identically).
3. Server only: `on_join`, `on_leave`, `set_input_validator`, `set_relevance`.

These methods are the trait `NetAppExt` on `Engine`; call them before the first frame.

`Config` fields `game`, `scene` and `content`, and the replicated types (names, fields, modes) must match, or the client is `Rejected`. A change to your `encode` is not detected: change `game`.

## Replication

- `T` must be a script-visible component ([game-api.md](../scripting/game-api.md)) or an engine one such as `Transform`.
- The server replicates entities that have the `Replicated` marker; the avatar returned by `on_join` gets it for you. Clients receive only the replicated components: add sprites and other visuals yourself.
- An entity handle in a component needs `#[script(entity)]` on a `u64` field.

| `Replicate` | Client shows |
|---|---|
| `LATEST` | the newest value |
| `PREDICTED` | own avatar: simulated locally, corrected from the server |
| `.interpolated()` | other entities, and own avatar when not predicted: slightly in the past, blended |
| `.smoothed()` | predicted, and corrections fade out (`Config::smoothing`: `half_life`, `snap_distance`) |

Call `Replication::set_interpolator::<T>(fn(T, T, f32) -> T)` after `replicate::<T>` to override the default float blend for `T` (for example shortest-path angles/quaternions or snapping when a discontinuity counter changes). It is local to the client and does not change `schema_hash`.

## Input and simulation

- Client: write the resource `LocalInput<I>` each frame; every fixed step samples it. A one-shot flag ("jump was pressed") is set with `|=` and cleared in `NetInput::clear_edges`, because a frame may run no fixed step or several.
- `SimStep`: `world`, `resources`, `entity`, `input`, `dt`, `tick`, `replay`. The client re-runs ticks after a correction: keep state in predicted components or `predict_resource`, count time with `tick`, and do sounds and other side effects in `step.effect(|resources| ..)`.
- Clients are untrusted: `set_input_validator` checks or clamps each input; returning `false` applies `I::default()`.
- A predicted value with `smoothed()`: draw `ClientSession::presented::<T>(&engine)`; `Transform` is handled by the engine.

## Server and client systems

`#[server_system]`, `#[client_system]` and `#[hybrid_system(access = ..)]` tag systems; `register_systems!(engine, [a, b])` adds those that fit this build and role. Server and client default to `Update` (`fixed` or `stage = ..` change it); hybrid ones run in `FixedUpdate`.

The macros expand to `cfg(feature = "server")` / `cfg(feature = "client")` of **your** crate. If your `Cargo.toml` does not declare them, the systems are silently left out:

```toml
[features]
default = ["client", "server"]
client = ["efeengine-core/client", "efeengine-multiplayer/client"]
server = ["efeengine-core/server", "efeengine-multiplayer/server"]
```

A tagged system that no `register_systems!` lists is a compile error. A dedicated server is a build without the `client` feature of `efeengine-core` (so `default-features = false`): it is always headless.

## Transports

| Type (in `transport`) | Server / client | Notes |
|---|---|---|
| `renet::RenetServerTransport::bind(cfg)` / `bind_with_admission(cfg, adm)` / `RenetClientTransport::connect(cfg)` | native | feature `renet` (optional; `renet` 2.0.1 + `renet_netcode` 2.0.1): encrypted, token-authenticated UDP using `Framing::Whole`; `local_connect_token` is for tests and trusted LAN only; `renet::issuer::issue_connect_token` embeds `EFAD` admission records |
| `admission::{ws::AdmittedWebSocketServer, ws::AdmittedWebSocketClient}` | native (`ws://`) / native and browser (`ws://`, `wss://`) | feature `websocket`: wraps `WsListener` with explicit `allowed_origins` (`allow_missing_origin: false` by default), `EFTK` / `EFAR` one-use ticket admission stored hashed (`blake3` + constant-time equality), and bounded pending/rate/time limits |
| `mux::TransportMux` | native and browser | combines several server `Transport` listeners with fair round-robin polling, per-peer `Framing` and `PeerIdentity` delegation, and monotonic non-colliding `PeerId`s |
| `websocket::WebSocketServer::bind(addr, cfg)` / `WebSocketClient::connect(url)` | native (`ws://`) / native and browser (`ws://`, `wss://`) | feature `websocket` (enables `websocket-tls` natively via `rustls` + `ring` + `webpki-roots`); the only one for browsers; an `https` page needs a TLS proxy and `wss://`, which native clients also connect to (`WebSocketConfig::extra_root_certs` trusts extra CA certificates for self-hosted servers) |
| `udp::UdpTransport::listen(addr, cfg)` / `connect(addr, cfg)` | native | loses packets, as expected |
| `tcp::TcpServer::listen(addr)` / `TcpClient::connect(addr)` | native | everything reliable |
| `simulated::SimNetwork` | tests | `Conditions { latency, jitter, loss, duplicate, reorder }`, virtual clock: call `advance` |

`wss://` encrypts and authenticates the server (certificate and host name verification stay on). Plain `ws://`, UDP and TCP are neither encrypted nor authenticated: do not send secrets over them, and do not treat a `PeerId` as identity. With admission enabled, read verified accounts and room authorization from `PeerIdentities` (resource on server engines) or `PeerAuthenticator::identity(peer)`.

## Session state

`ClientSession::status()` is `Connecting`, `Playing`, `Rejected(reason)` or `Disconnected(reason)`. After a failure, `reconnect(world, new_transport)` starts over and despawns what the server had sent. Also `avatar()`, `round_trip()`, `entity(net_id)`, `stats()`. On the server, `ServerSession::clients()`, `avatar(peer)`, `tick()`.

For many or large worlds set `Config::budget` (snapshot bytes per client per tick) and `Config::interest_radius`. `Config::max_clients` limits the players.

## Rooms

One server process, several games: `rooms::RoomServer::new(transport, RoomsConfig, SceneCatalogue, factory)` and call `update(dt)` each tick. The factory builds one `Engine` per room, adding `spec.plugin::<I>()` and then the usual registrations. A client uses `rooms::RoomClient::install::<I>(engine, transport, config, catalogue)`, then `join(JoinTarget::Any { kind })` or `Create { kind, scene }` (`efeengine_multiplayer::protocol::JoinTarget`), and reads `take_events()`.

A complete game: `examples/net_game`. For 3D multiplayer physics with `efeengine-net-physics`
(authoritative dynamic boxes, predicted local `CharacterMotor3d`, interpolated others, teleport pad,
and single-fire jump effects): `examples/physics_net`.

Full signatures: [plugin](../../reference/rust/multiplayer/plugin.md), [client](../../reference/rust/multiplayer/client.md), [server](../../reference/rust/multiplayer/server.md), [input](../../reference/rust/multiplayer/input.md), [replication](../../reference/rust/multiplayer/replication.md), [sim](../../reference/rust/multiplayer/sim.md), [rooms](../../reference/rust/multiplayer/rooms.md), [transport](../../reference/rust/multiplayer/transport.md), [net-physics](../../reference/rust/net-physics/index.md), [net-protocol](../../reference/rust/net-protocol/index.md).
