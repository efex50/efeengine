# net_game

The multiplayer example: a top-down arena where players pick up coins the server spawns. The server is authoritative;
a client predicts its own movement and interpolates the others (`crates/multiplayer`).

```bash
cargo run -p net_game --no-default-features --features server --bin net_game_server
cargo run -p net_game --bin net_game_client -- --connect 127.0.0.1:7777 --name alice
```

Move with WASD or the arrow keys (on a touch screen, drag anywhere), Esc quits. The box in the top right lists the best eight by score (and the own rank
below them when it is not among them); name tags that would cover each other or the box are left out. The strip at the
bottom shows the measured round trip (`ClientSession::round_trip`), the client tick and the number of prediction corrections.

## Transports

`--transport` takes `tcp`, `udp` or `ws` on both binaries. The server also takes a comma-separated list, each entry
with an optional address (`--transport tcp,udp,ws=127.0.0.1:7778`); entries without one use `--listen`. TCP and
WebSocket both need a TCP port, so only one of them can have the default address. It prints `listening ADDR KIND` per
entry. With UDP among them, every client gets packets of datagram size.

## In the browser

```bash
cargo run -p net_game --no-default-features --features server --bin net_game_server -- --transport ws
cargo xtask build net_game web --release
cargo xtask serve net_game
```

The page takes `?server=ws://host:port&name=alice`. Without `server`, an `http:` page connects to port 7777 of its
host. An `https:` page connects to `wss://` its own host and port, its directory and `ws` (`/net_game/` gives
`/net_game/ws`), so a proxy that serves the page has to forward that path to the server; an installed app starts
without a query. The server accepts any `Origin` and path.

The build is a PWA (`net_game.efproj`, `icon.png` from `make_icon.py`). Offline the page still starts, says that the
game needs a connection and retries every few seconds, at once on a tap or Enter.

A hidden browser tab runs no frames. Up to 10 s the player stays in the game, standing still after half a second, and
on return is playing again within a round trip. After that the server drops it; on return the page joins again at once,
as a new player (score 0).

## Options

| server | default | |
|---|---|---|
| `--listen` | `127.0.0.1:7777` | port 0 picks a free one |
| `--transport` | `tcp` | see above |
| `--max-players` | 8 | |
| `--coins` | 0 | coins spawned in total; 0 = no end |
| `--seed` | fixed | coin positions |
| `--seconds` | 0 | quit after this long; 0 = run until killed |

| client | default | |
|---|---|---|
| `--connect` | `127.0.0.1:7777` | `host:port`, or a `ws://` URL with `--transport ws` |
| `--transport` | `tcp` | |
| `--name` | `playerN` | up to 12 printable ASCII characters |
| `--bot` | | walks by itself: to coins nobody is closer to, else (in a crowd) to places of its own |
| `--headless` | | no window; prints what it saw and exits with a failure if cut off |
| `--until-coins` | 0 | headless: quit once this many coins were collected in total |
| `--seconds` | 0 | headless: quit after this long |

## Files

| file | contents |
|---|---|
| `src/lib.rs` | shared: components, input, the predicted step, the hybrid clock |
| `src/server.rs` | transports, joins, input validation, coin spawning and scoring |
| `src/mux.rs` | several server transports behind one `Transport` |
| `src/client.rs` | connecting, input and bot, sprites, connection messages |
| `src/stick.rs` | the touch screen's virtual stick |
| `src/hud.rs` | leaderboard, name tags, status line |
| `src/address.rs` | the browser's default server address |
| `src/web.rs` | the browser entry: page parameters and a console line of what is shown |
| `tests/processes.rs` | the two binaries as processes over each transport, and all three at once |
| `tests/rough_network.rs` | 150 ms each way, jitter and 5% loss over UDP (`--nocapture` prints the numbers) |
| `tests/web/run.mjs` | a browser player and a native bot on one server, and a player in another site's frame, in Chromium and Firefox |

```bash
cargo test -p net_game
cd examples/net_game/tests/web && npm install && xvfb-run -a node run.mjs
```

Capture without a display (real time, since the server does not follow the capture's clock), with a server running:

```bash
EFE_CAPTURE=target/capture/net_game EFE_CAPTURE_REALTIME=1 EFE_CAPTURE_INPUT="1 key D 1" \
    cargo run -p net_game --bin net_game_client -- --name alice
```

`scripts/check_server_deps.sh` checks that the server build has no SDL or GPU crate.
