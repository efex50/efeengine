# efeengine-multiplayer

Server-authoritative replication, inputs, prediction and system sides. State lives in resources;
nothing is added to core. Wire format: `efe-net-protocol`.

| file | contents |
|---|---|
| `src/plugin.rs` | `MultiplayerPlugin`, `Config`, `NetAppExt`, system orders |
| `src/server.rs` / `src/client.rs` | `ServerSession` / `ClientSession` |
| `src/replication/` | registry and schemas, server capture and deltas, client mirror |
| `src/replication/view.rs` | per-client baselines per entity: byte budget, priority, interest (below) |
| `src/smoothing.rs` | decaying presentation offset for prediction corrections |
| `src/input.rs`, `src/sim.rs`, `src/history.rs`, `src/interpolation.rs` | inputs, shared step, prediction history, remote interpolation (below) |
| `src/link.rs` | per-peer sequence, `Framing` enforcement, fragmentation, separate ordinary/large-slot outbox, stale state replacement, explicit `LinkError`, rate limit |
| `src/rooms/` | `RoomServer` / `RoomClient`: independent worlds behind one transport (below) |
| `src/transport/` | `Transport` trait (`framing`, `begin_tick`, `peer_identity`), `framing.rs` (`Framing::LinkFragments` / `Framing::Whole`, `without_overhead`, `FramingError`), `mux.rs` (`TransportMux`, `ListenerId`), and `SimulatedTransport` |
| `src/transport/admission.rs` | transport-neutral admission: `EFAD` encode/strict decode, `EFTK`/`EFAR` messages, `AdmissionLedger`, `SharedAdmissionLedger`, `AdmissionPolicy`, `PeerIdentity`, `PeerAuthenticator`, `PeerIdentities`, `TicketBytes`, `WsAdmissionReason`, origin and URL secret checks |
| `src/transport/admission/{store,issuer,ws}.rs` | native `TicketStore` / `SharedTicketStore` (domain-separated `blake3` `TicketHash`, constant-time equality); native `issue_admission` / `issue_browser_ticket*`; feature `websocket`: `AdmittedWebSocketClient` (native + browser) and `AdmittedWebSocketServer` (native, wraps `WsListener`) |
| `src/transport/renet/` | feature `renet` (native only): encrypted authenticated UDP (`RenetServerTransport`, `bind_with_admission`, `RenetAdmission`, `RenetClientTransport`, `ServerKey`, `ConnectTokenBytes`, `local_connect_token`), `issuer.rs` (`IssuerConfig`, `IssuedToken`, `issue_connect_token`) |
| `src/transport/tcp.rs` | native `TcpServer` / `TcpClient`: `u32` length + channel byte frames, bounded queues (state dropped, full control queue disconnects), connection, accept-rate and first-frame limits (`TcpConfig`) |
| `src/transport/websocket.rs` | feature `websocket` (enables `websocket-tls`): `WebSocketServer` (native, `ws://`, `allow_missing_origin` defaults to `true`), `WebSocketClient` (native and browser, `ws://` and `wss://`) |
| `examples/websocket_*`, `tests/web/`, `tests/websocket_tls.rs` | browser test (wasm client against a native server) and native `wss://` TLS tests |
| `src/transport/udp/` | `UdpTransport` (native): `mod` connections and handshake, `admission` cookie and per-address shares, `wire` datagram format, `reliable` ordered stream |
| `src/side.rs` | re-exports `Role` and `Side` from `efeengine_core::efemod::systems`, plus `SideSystems` and what the system macros call (macros: `crates/core/macros/src/side.rs`) |

Each peer is framed via `Transport::framing(peer)`. `Framing::LinkFragments { max_packet }`
fragments messages above `min(max_packet, Limits::max_message, Limits::max_reassembled)`.
`Framing::Whole { max_message, max_state, max_unreliable }` sends complete encoded EFEN messages without EFEN
fragmentation, keeps `State` messages up to `max_state` unreliable (promoting to `Control` only above
`max_state` when they fit `max_message`), shrinks `Input` redundancy to fit `max_unreliable` (or fails
explicitly with `Reason::Protocol` if even one input cannot fit) so inputs never become reliable, and
rejects inbound `Message::Fragment`.
`Transport::begin_tick(elapsed)` is called once per frame before polling; `ServerSession::receive` and
`ClientSession::receive` skip empty transport flushes while `Playing` so transports that emit
per-flush ACKs (such as `renet`) send once per tick alongside `State`/`Input`. Outbound queues keep
ordinary bytes (`<= Limits::max_queued_outbound`) separate from a single reserved large-message slot
for oversized baselines; `flush` allows one oversized front packet per flush so a legal baseline
cannot stall permanently. Unsent `State`/`Input` messages are replaced by newer ones and evicted
when `Control` needs room; `TooLarge`, `QueueFull`, `NotConnected`, and sustained `WouldBlock`
past `idle_timeout` produce explicit `LinkError` disconnects instead of silent drops.

Order in a frame: `PreUpdate` receives and applies; each `FixedUpdate` step simulates avatars first
and captures (server) or records (client) last, through `Commands::engine_task`.

Order numbers are in `crates/core/src/engine/order.rs`. A `PostUpdate` system that reads
`GlobalTransform` runs after `order::TRANSFORM` (900). With network smoothing, the client's
`net_present` (`src/plugin.rs`) runs at `order::TRANSFORM + 1`, so a system that reads the smoothed
positions must run later still, for example at `order::LATE` (1000).

Only the function given to `set_simulation` is replayed after a correction: predicted components
must be changed there, not in other systems (this includes core's velocity system).

The sides test has feature-specific cases: run it also with
`--no-default-features --features server` and `--features client`.

WebSocket: one binary message is a channel byte and a packet. The server is plain `ws://`; pages
served over `https:` need `wss://` from an external TLS proxy, which both browser and native
clients connect to (native TLS uses `rustls` with the `ring` provider and `webpki-roots` under
feature `websocket-tls`, turned on by `websocket`; self-hosted roots can be added with
`WebSocketConfig::extra_root_certs`). Tests:
`cargo test -p efeengine-multiplayer --features websocket`, and for Chromium and Firefox
`cd crates/multiplayer/tests/web && npm install && node run.mjs`.

## Input validation and cooldowns

A client is not trusted: it may send any bytes, at any rate, without running this crate.

- **Range**: `set_input_validator` is the one check between the wire and the game. It runs once per
  client and tick on the input that arrived for that tick, before the simulation function; it may
  clamp the value or return `false`, which applies `I::default()` instead. A tick without input
  repeats the last value it passed. Buffered raw inputs are private to the server, so no system,
  room or hook can read one. `NetInput::decode` runs first: `Reader::f32` / `f64` refuse
  non-finite numbers, and trailing or missing bytes are refused.
- **Rate**: one input per client and tick is applied, the first to arrive; inputs outside
  `Limits::input_late` / `input_ahead` are dropped, so at most `input_ahead` wait per client (taken every
  tick, with or without an avatar); a client past
  `Limits::max_messages_per_second` or `max_bytes_per_second` is disconnected.
- **Cooldowns**: keep them in the simulation function, in ticks, in a component replicated as
  `Replicate::PREDICTED`. Compare with `SimStep::tick`, which is the same number on both sides and
  in replays; do not use time, frames or a resource that `predict_resource` does not save.

```rust
// ready_at: the first tick at which the next one may start
let left = dash.ready_at.wrapping_sub(step.tick) as i32;
if left <= 0 && step.input.buttons & DASH != 0 {
    dash.ready_at = step.tick.wrapping_add(COOLDOWN);
}
```

`examples/net_game` does both (`check_input`, `simulate`); its `tests/validation.rs` plays hostile
clients against it.

The handshake compares the replicated components (`Replication::schema_hash`) and `Config::game`,
not the encoding of the input: change `game` when only that changes.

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

Framing: `ServerSession` uses each peer's `Transport::framing(peer)` rather than capping control
messages to `Limits::max_datagram`, so a `Welcome` larger than 1,171 bytes is fragmented over UDP
and sent whole over transports with a larger packet or whole-message limit.

`tests/transport_contract/` runs the reusable contract suite (including rough-network conditions)
against simulated (lossy, ordered and `Framing::Whole`, with `enforces_disconnect_state`), UDP (via
the extracted `udp_proxy.rs`), TCP, WebSocket (`--features websocket`) and encrypted `renet`
(`--features renet`, also covering idle/timeout, close reasons, backpressure, wrong key, expired
token, tampered datagrams, redaction, mixed `TransportMux`, and `edge_cases.rs`: missing EFAD, wrong
server address, duplicate connection id, reconnect with fresh credentials, plain UDP rejected by a
`renet` server, baseline larger than flush budget, exact max/max+1 message lengths plus inbound
oversized drop, slow client full reliable queue isolating healthy peers, and `renet_fixes.rs`: default 300 ms `control_resend`, large `State` staying unreliable, `begin_tick`
deferring sends until `flush`, small-state datagram-per-tick bound, no doubled traffic at 150 ms RTT
with 0% loss, and multi-slice `State` + ordered `Control` under 5% loss). `tests/udp.rs` keeps
UDP-only cookie, amplification and 1,200-byte datagram assertions. `tests/rooms_mux.rs` covers mixed framing
through rooms and `TransportMux`, single-counted `ROOM_ENVELOPE_LEN`, and room backlog/inbox byte
bounds. `tests/admission.rs` covers `EFAD` and `EFTK`/`EFAR` over real sockets (valid, expired,
replayed, concurrent, forged, wrong room, wrong and missing origin, unadmitted flood/timeout/rate
limits, ledger full, shared cross-transport ledger, `TransportMux` + `RoomServer` isolation, and
secret redaction).

`examples/net_game` uses TCP, UDP and WebSocket; its server listens on several at once through
`transport::mux::TransportMux`, and its client also runs in the browser.

## Renet

Feature `renet` (native only; pulls in `renet = "2.0.1"` and `renet_netcode = "2.0.1"` via
`efeengine_platform::net::bind_owned_udp`). Channel mapping: `Control` = 0 (`ReliableOrdered`),
`State` = 1 (`Unreliable`), `Input` = 2 (`Unreliable`); send priority order is Control, Input,
State. Framing is `Framing::Whole { max_message, max_state, max_unreliable }` (defaults: 2 MiB control,
`min(max_message, available_bytes_per_tick)` = 60,000 B unreliable sliced `State`, 1,200 B single-datagram
`Input`, 5 MiB channel memory, 4 MiB event queue, 60,000 B/tick budget, 300 ms resend matching
`renet::DefaultChannel`, 1 s close drain). When `explicit_tick` is active, `step_network` skips
`send_packets` unless a peer is draining so `flush` sends once per tick (no extra standalone ACK). `ServerKey` and `ConnectTokenBytes` redact `Debug` output and zero their buffers on drop.
Local disconnects enter a bounded draining state so queued `Control` messages finish before the
underlying close and local closes are not reported back as `Disconnected`.
`local_connect_token` signs tokens with a local key for tests and trusted LAN only; public Internet
deployments must issue short-lived tokens on a trusted backend. Builds without `--features renet`
do not pull `renet` or `renet_netcode`.

## Bandwidth and interest

`Config::budget` (snapshot bytes per client per tick) and `Config::interest_radius` switch the
server from one baseline per client to one per entity and client (`replication/view.rs`);
without them everything that changed is sent.

- Priority is `NetAppExt::set_relevance` (default: `100 / (100 + distance to the avatar)`),
  accumulated while an entity waits, so nothing starves. The avatar always goes first, with one
  other entity, even over the budget. The budget counts packet header and payload, not the
  headers of fragments.
- An entity outside the radius (or despawned) is a despawn on the client until it is confirmed;
  one that comes back is sent whole, with the components it lacks listed as removed. It leaves
  10% farther out than it entered. Entities without a `Transform` are always in.
- Loss is found by acknowledgement: an input packet's header `ack` is the newest applied
  snapshot and its `baseline` has a bit for each of the 32 before it.
- A far or unimportant entity is updated rarely; interpolation then holds its old value and
  moves to the new one within a tick.

A pending reliable full snapshot (the first, or after a client stopped confirming for
`expiry_ticks`) is never replaced by another.

## Interpolation delay

Remote entities are drawn between two received states, `Config::interpolation_delay` ticks
(`2..=30` by default; `6..=6` fixes it) behind the best the link does.

- Each fixed step the client notes how old its newest snapshot is, counted in its own steps.
  The smallest age of the last 5 s is the link at its best; the rest is lateness. A server that
  sends nothing and a late packet look the same, and are covered the same way.
- The delay covers the second worst spike of those 5 s (worst ones half a second apart), plus one
  tick. Jitter therefore raises it within half a second; a lone spike does not, because playback
  has already waited through it, and it catches up afterwards.
- Lateness over 7 ticks is a spike. For 30 s after one the delay is at least 6 ticks, and
  playback slows down, to a quarter of its speed at worst, while a snapshot is unusually late
  instead of running into a stop. A fixed delay keeps its value but slows down the same way.
- It grows at once and comes back at 3 ticks a second. Playback runs at most 15 % fast or slow to
  follow, never backwards; more than half a second behind, it jumps.
- `Replicate::INTERPOLATED` applies to remote entities and to the client's own avatar when that
  component is not `predicted` (if a component is both `predicted` and `interpolated`, the avatar
  predicts it and other entities interpolate it).
- `Replication::set_interpolator::<T>(fn(T, T, f32) -> T)` registers a local typed blend function
  for a replicated component (for example shortest-arc angle/quaternion blending and snapping on a
  discontinuity counter or teleport distance). It does not change `schema_hash` or the wire format.
  Invalid output (such as a non-finite float) falls back to the later sample.
- `ClientSession::interpolation_delay` is the current value.

The client's input clock reads the margin of each snapshot only if the server reports a newer
input than before, or did so at most 4 snapshots ago: through a longer gap the margin falls by
one a tick whatever the clock does. After moving the clock it waits for the server to report an
input sent since.

`SimNetwork::set_in_order` and `::stall` imitate a TCP link and its latency spikes in tests.

## A client that stops running

A hidden browser tab runs no frames: its packets pile up and the server runs on (dropping it
after `Config::idle_timeout`). When the client finds that the server has passed its clock, it
jumps ahead again as after the handshake (`ClientStats::resyncs`) and takes one step in that long
first frame, so inputs count again after one round trip. The WebSocket client reads the whole
backlog at once. A game that should rejoin after being dropped calls `reconnect` (examples/net_game
does so at once). `tests/absence.rs`.

## Round trip

`ClientSession::round_trip` needs nothing new on the wire: a snapshot's `newest_input` is the tick
of the newest input packet the server has read, and the client keeps when it sent each. It is the
link's round trip plus the waits for the next frame on both sides (the server looks once a frame
and answers in that frame's fixed step), sampled once per client frame and smoothed like TCP's
(1/8 per sample). `tests/round_trip.rs` checks it against known latencies.

## Smoothing

`Replicate::PREDICTED.smoothed()` keeps a correction as an offset beside the simulation state
that halves every `Smoothing::half_life`; errors over `snap_distance` show at once. The offset of
a `Transform` is applied to the avatar's `GlobalTransform` (and its children's) after
propagation, so sprites follow it; for other components read `ClientSession::presented`.

`ClientSession::reconnect(world, transport)` starts over on a new connection after one failed or ended (examples/net_game retries with it).

- When an authoritative snapshot falls outside the retained 128-tick history window (or a gap
  appears in history), the client performs a hard authoritative reset: it writes the server's
  predicted components, drops the incompatible history and smoothing offset, skips replay across
  the missing ticks, and increments `ClientStats::resyncs`.
- A predicted resource registered with `predict_resource` is removed on rollback when it was absent
  at the restored tick.
Simulation code must read `Transform`.

## Load test

`examples/bot_load.rs` (with `examples/bot_load/proxy.rs`) supports `sim`, `tcp`, `udp`, `renet`
(`--features renet`) and `ws` (`--features websocket`): N bots in a child process against a headless
server behind a loopback fault/wire-counting proxy, reporting server tick percentiles (p50/p95/p99/max),
server thread CPU time, application and ingress wire bytes/packets (or stream chunks) per client,
UDP datagram max and >1,200/>1,472 B counts, proxy drops/duplicates/reorders/stalls, corrections and
minimum bot ticks. Its module doc lists the options. Measurements are in
`docs/reports/2027-01-01-transport-benchmark.md`.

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
- Create limits are per connection (`max_creates`), so `max_total_creates` bounds all peers
  together within `create_window`.
- A join or leave the transport refuses with `WouldBlock` is retried until the handshake timeout.
- Per-peer framing passes through `TransportMux` and rooms (`Pipe` stores each peer's framing with
  `ROOM_ENVELOPE_LEN` subtracted once; `RoomClient`'s `RoomTransport` does the same). Room outbound
  backlogs and per-peer room pipe inboxes are bounded in both item count and bytes, and
  `begin_tick` is forwarded once per update (including while `RoomClient` waits in the lobby).
- `TransportMux` allocates monotonic checked global `PeerId`s with generations, drops stale events
  from locally closed peers, polls listeners round-robin (with optional per-tick limit via
  `set_poll_limit`), delegates `framing(peer)` and `peer_identity(peer)`, and flushes every
  listener including idle ones.
- Admission is optional (`RoomsConfig::require_admission` defaults to `false`). When enabled,
  peers without a verified `PeerIdentity` are refused with `RoomReason::Unauthorized`, and peers
  carrying `authorized_room: Some(id)` cannot join or create any other room. `Pipe` carries each
  peer's `PeerIdentity` into the room engine's `PeerIdentities` resource before `Connected` reaches
  `ServerSession` and `on_join`.
