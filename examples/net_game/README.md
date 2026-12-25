# net_game

The multiplayer example: a top-down arena where players pick up coins the server spawns. The server is authoritative;
a client predicts its own movement and interpolates the others (`crates/multiplayer`).

```bash
cargo run -p net_game --no-default-features --features server --bin net_game_server
cargo run -p net_game --bin net_game_client -- --connect 127.0.0.1:7777 --name alice
```

Move with WASD or the arrow keys (on a touch screen, drag anywhere), dash with Space (on a touch screen, a second
finger while dragging), Esc quits. A dash is three times the speed for 8 ticks, once a second at most.

## What the server accepts

A client sends a direction, buttons and a name each tick, never a position. `check_input` (`src/server.rs`) refuses a
direction longer than 1 or not finite, unknown button bits and unprintable names; a refused input counts as none. The
dash cooldown is counted in ticks in the predicted step (`simulate`), so the client predicts it and the server enforces
it. One input per tick is applied however many arrive.

A client built before a change of the replicated components is refused at the handshake and not retried. A current
build then says to reload or reopen the game. Builds from before the dash say `The server refused the connection
(Schema)`: their text cannot be changed from the server. A PWA gets the new build through its update button or after
all of its tabs are closed.

## HUD

The screen-space HUD is `efeengine-ui`: HTML in the browser, iced natively, the fallback backend where iced is not
available. Name tags and the touch stick belong to the scene and are drawn in the canvas (`efeengine-world-ui`).

- **Leaderboard** (top right, below the page's fullscreen button): the best eight by score and the own row, marked;
  the own rank below them when it is not among them. A window lower than 320 px shows five.
- **Status line** (bottom): measured round trip (`ClientSession::round_trip`), client tick and prediction
  corrections, rewritten four times a second.
- **Message** (middle, while not playing): connecting, rejected, or that the server cannot be reached, then with a
  "Retry now" button.

Only the button takes the pointer. In the browser the leaderboard is a `list` with the own row `aria-current`, and
the message a polite live region; the status line is not announced.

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
game needs a connection and retries every few seconds, at once on the button, a tap or Enter.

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
| `--bot` | | walks by itself: to coins nobody is closer to, else (in a crowd) to places of its own; dashes when far |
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
| `src/hud.rs` | leaderboard, status line and connection message (`efeengine-ui`) |
| `src/tags.rs` | name tags |
| `src/address.rs` | the browser's default server address |
| `src/web.rs` | the browser entry: page parameters, HUD roles and pointer pass-through, a console line of what is shown |
| `tests/processes.rs` | the two binaries as processes over each transport, and all three at once |
| `tests/rough_network.rs` | 150 ms each way, jitter and 5% loss over UDP (`--nocapture` prints the numbers) |
| `tests/sides.rs` | the systems each binary registers: run it with each feature set below |
| `tests/validation.rs` | hostile clients over the simulated network: range, rate, dash cooldown, and prediction of the dash |
| `tests/web/run.mjs` | a browser player and a native bot on one server, the offline message and Retry, and a player in another site's frame, in Chromium and Firefox |

```bash
cargo test -p net_game
cargo test -p net_game --no-default-features --features server
cargo test -p net_game --no-default-features --features client
cd examples/net_game/tests/web && npm install && xvfb-run -a node run.mjs
```

Capture without a display (real time, since the server does not follow the capture's clock), with a server running:

```bash
EFE_CAPTURE=target/capture/net_game EFE_CAPTURE_REALTIME=1 EFE_CAPTURE_INPUT="1 key D 1" \
    cargo run -p net_game --bin net_game_client -- --name alice
```

`scripts/check_server_deps.sh` checks that the server build has no SDL or GPU crate. Cargo features `iced` and
`fallback` (default) pick the native HUD backends.
