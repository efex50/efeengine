# physics_net

A small 3D multiplayer physics example built on `efeengine-net-physics` (`dim3`):

- Shared static arena: flat floor, perimeter walls, 5-step stairs (`-X`), walkable ~25-degree ramp (`+X`), and top landings.
- Server simulates 3 dynamic boxes (`RigidBody3D::dynamic()`) and replicates their `NetworkPose3d`; sleeping boxes cost zero traffic.
- Each player predicts its own `CharacterMotor3d` against the immutable `StaticCollision3d` (no `Physics3DPlugin` on clients) and pushes dynamic boxes on the server through a `KinematicPositionBased` proxy.
- Remote players and dynamic boxes are interpolated.
- A cyan teleport pad (`(0, 0, -7.5)`) teleports players back to `(0, 0.95, 5.5)`, bumping `discontinuity` so clients snap cleanly with zero visual offset.
- Jump side effects (`JumpFx::count` / `pending_sound`) run inside `SimStep::effect` so replays after corrections never trigger duplicates.
- Handshake `Config::content` carries `geometry_digest_3d`, refusing clients built with mismatched geometry or motor settings.

## Running natively

```bash
cargo run -p physics_net --no-default-features --features server --bin physics_net_server -- --transport tcp
cargo run -p physics_net --bin physics_net_client -- --connect 127.0.0.1:7777 --name alice
```

Controls: `W/A/S/D` (or Up/Down) move, `Q/E` (or Left/Right) turn yaw, `Space` jump, `Esc` quit.

Options:
- Server: `--listen ADDR` (default `127.0.0.1:7777`, port 0 picks a free port), `--transport tcp|udp|ws`, `--max-players N`, `--seconds S`.
- Client: `--connect ADDR_OR_URL`, `--transport tcp|udp|ws`, `--name NAME`, `--bot`, `--headless`, `--seconds S`.

## In the browser

```bash
cargo run -p physics_net --no-default-features --features server --bin physics_net_server -- --transport ws --listen 127.0.0.1:7778
cargo xtask build physics_net web --release
cargo xtask serve physics_net
```

Open with `?server=ws://127.0.0.1:7778&name=alice`. The web entry logs `physics_net view ...` to the browser console every 0.5 s.

## Tests

```bash
cargo test -p physics_net
cargo test -p physics_net --no-default-features --features server --test sides
cargo test -p physics_net --no-default-features --features client --test sides
```

- `tests/rough_network.rs`: two clients over a rough simulated network (100 ms latency, 30 ms jitter, 5% loss), box pushing, teleport snap, jump side-effect deduplication under forced replay, and handshake digest mismatch rejection.
- `tests/sides.rs`: verifies server builds register no client systems and client builds register no server or `Physics3D` systems.
- `tests/processes.rs`: real server and two headless client binaries over real TCP, UDP, and WebSocket sockets.
- `tests/web/run.mjs`: Chromium and Firefox in one room of a native server: both join (same level geometry on native and wasm32), walk and see each other. The commands are at the top of the file.
