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
| `src/transport/` | `Transport` trait and `SimulatedTransport` |
| `src/transport/tcp.rs` | native `TcpServer` / `TcpClient`: `u32` length + channel byte frames, bounded queues (state dropped, full control queue disconnects), connection, accept-rate and first-frame limits (`TcpConfig`) |
| `src/transport/websocket.rs` | feature `websocket`: `WebSocketServer` (native), `WebSocketClient` (native and browser) |
| `examples/websocket_*`, `tests/web/` | browser test: wasm client against a native server |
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

Not here yet: the UDP transport, rooms, bandwidth
budget, smoothing of corrections.
