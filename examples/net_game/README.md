# net_game

The multiplayer example: a top-down arena where players pick up coins the server spawns. The server is authoritative;
a client predicts its own movement and interpolates the others (`crates/multiplayer`).

```bash
cargo run -p net_game --no-default-features --features server --bin net_game_server
cargo run -p net_game --bin net_game_client -- --connect 127.0.0.1:7777 --name alice
```

Move with WASD or the arrow keys, Esc quits. The strip at the bottom shows the estimated ping, the client tick and the
number of prediction corrections.

| server | default | |
|---|---|---|
| `--listen` | `127.0.0.1:7777` | port 0 picks a free one; the server prints `listening ADDR` |
| `--transport` | `tcp` | |
| `--max-players` | 8 | |
| `--coins` | 0 | coins spawned in total; 0 = no end |
| `--seed` | fixed | coin positions |
| `--seconds` | 0 | quit after this long; 0 = run until killed |

| client | default | |
|---|---|---|
| `--connect` | `127.0.0.1:7777` | `host:port` |
| `--transport` | `tcp` | |
| `--name` | `playerN` | up to 12 printable ASCII characters |
| `--bot` | | walks to the coins by itself |
| `--headless` | | no window; prints what it saw and exits with a failure if cut off |
| `--until-coins` | 0 | headless: quit once this many coins were collected in total |
| `--seconds` | 0 | headless: quit after this long |

| file | contents |
|---|---|
| `src/lib.rs` | shared: components, input, the predicted step, the hybrid clock |
| `src/server.rs` | joins, input validation, coin spawning and scoring |
| `src/client.rs` | input and bot, sprites, HUD, connection messages |
| `tests/processes.rs` | the two binaries as processes over TCP |

Capture without a display (real time, since the server does not follow the capture's clock), with a server running:

```bash
EFE_CAPTURE=target/capture/net_game EFE_CAPTURE_REALTIME=1 EFE_CAPTURE_INPUT="1 key D 1" \
    cargo run -p net_game --bin net_game_client -- --name alice
```

`scripts/check_server_deps.sh` checks that the server build has no SDL or GPU crate.
