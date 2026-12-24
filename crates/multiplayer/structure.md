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
| `src/transport/tcp.rs` | native `TcpServer` / `TcpClient`: `u32` length + channel byte frames, bounded queues (state dropped, full control queue disconnects), connection, accept-rate and first-frame limits (`TcpConfig`) |
| `src/transport/websocket.rs` | feature `websocket`: `WebSocketServer` (native), `WebSocketClient` (native and browser) |
| `examples/websocket_*`, `tests/web/` | browser test: wasm client against a native server |
| `src/transport/udp/` | `UdpTransport` (native): `mod` connections and handshake, `admission` cookie and per-address shares, `wire` datagram format, `reliable` ordered stream |
| `src/side.rs` | `Role` and what the system macros call (macros: `crates/core/macros/src/side.rs`) |

Order in a frame: `PreUpdate` receives and applies; each `FixedUpdate` step simulates avatars first
and captures (server) or records (client) last, through `Commands::engine_task`.

Only the function given to `set_simulation` is replayed after a correction: predicted components
must be changed there, not in other systems (this includes core's velocity system).

The sides test has feature-specific cases: run it also with
`--no-default-features --features server` and `--features client`.

WebSocket: one binary message is a channel byte and a packet. The server is plain `ws://`; pages
served over `https:` need `wss://` from an external TLS proxy. Tests:
`cargo test -p efeengine-multiplayer --features websocket`, and for Chromium and Firefox
`cd crates/multiplayer/tests/web && npm install && node run.mjs`.

## UDP

`UdpTransport::listen(addr, UdpConfig)` / `::connect(server, UdpConfig)`; hand either to
`MultiplayerPlugin`. Datagrams stay within 1,200 bytes (`max_packet_len` is 1,171). `Control` is
reliable and ordered (64 in flight, cumulative ack plus 64 bits, RTT based resend); `State` and
`Input` are one datagram each. Nothing runs in the background: `poll` / `flush` drive it.

A server keeps no state until a client returns a cookie bound to its address, and never answers
with more bytes than it received before that. This is **not encryption or authentication**:
anyone who can see the traffic can read, forge or end a connection.

Per IPv4 address or IPv6 /64, a server takes 16 connections and remembers 32 handshakes per 10 s
(64 and 4,096 in all; `UdpConfig`). When a total is reached a newcomer takes a place from the
address holding the most.

Limits: `ServerSession` sizes its control messages by `Limits::max_datagram` (1,200), not by the
transport, so a `Welcome` above 1,171 bytes (about 35 content hashes) does not go over UDP.

`tests/udp.rs` runs it through a lossy in-process proxy.

`examples/net_game` uses all three transports: its server can listen on several at once through a
small multiplexing `Transport` of its own, and its client also runs in the browser.

Not here yet: bandwidth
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
