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
| `src/transport/udp/` | `UdpTransport` (native): `mod` connections, handshake and cookie, `wire` datagram format, `reliable` ordered stream |
| `src/side.rs` | `Role` and what the system macros call (macros: `crates/core/macros/src/side.rs`) |

Order in a frame: `PreUpdate` receives and applies; each `FixedUpdate` step simulates avatars first
and captures (server) or records (client) last, through `Commands::engine_task`.

Only the function given to `set_simulation` is replayed after a correction: predicted components
must be changed there, not in other systems (this includes core's velocity system).

The sides test has feature-specific cases: run it also with
`--no-default-features --features server` and `--features client`.

## UDP

`UdpTransport::listen(addr, UdpConfig)` / `::connect(server, UdpConfig)`; hand either to
`MultiplayerPlugin`. Datagrams stay within 1,200 bytes (`max_packet_len` is 1,171). `Control` is
reliable and ordered (64 in flight, cumulative ack plus 64 bits, RTT based resend); `State` and
`Input` are one datagram each. Nothing runs in the background: `poll` / `flush` drive it.

A server keeps no state until a client returns a cookie bound to its address, and never answers
with more bytes than it received before that. This is **not encryption or authentication**:
anyone who can see the traffic can read, forge or end a connection.

Limits: `ServerSession` sizes its control messages by `Limits::max_datagram` (1,200), not by the
transport, so a `Welcome` above 1,171 bytes (about 35 content hashes) does not go over UDP. One
address can use up the 4,096 remembered cookies and delay others' handshakes until they expire.

`tests/udp.rs` runs it through a lossy in-process proxy.

Not here yet: TCP / WebSocket transports, rooms, bandwidth
budget, smoothing of corrections.
