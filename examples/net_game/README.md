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

`--transport` takes `tcp`, `udp` or `ws` on both binaries for local play. The server also takes a comma-separated list,
each entry with an optional address (`--transport tcp,udp,ws=127.0.0.1:7778`); entries without one use `--listen`. TCP
and WebSocket both need a TCP port, so only one of them can have the default address. It prints `listening ADDR KIND`
per entry. With UDP among them, every client gets packets of datagram size.

## Public mode (encrypted UDP + ticketed WebSocket)

```bash
export NET_GAME_SERVER_KEY="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
cargo run -p net_game --no-default-features --features server --bin net_game_server -- \
  --public --key-env NET_GAME_SERVER_KEY \
  --renet-listen 127.0.0.1:4000 --ws-listen 127.0.0.1:7777 --issuer-listen 127.0.0.1:8788 \
  --origin http://localhost:8080 --allow-missing-origin --room-id 1
cargo run -p net_game --bin net_game_client -- \
  --transport renet --issuer http://127.0.0.1:8788 --room-id 1 --name alice
```

`--public` listens at once on encrypted UDP (`renet`) and admitted WebSocket (`admitted-ws`) through one
`TransportMux`, sharing one `SharedAdmissionLedger` and enforcing `require_admission` for `--room-id` (non-zero;
default 1). Server keys are read only from `--key-env NAME` or `--key-file PATH` (64 hex characters, 32 bytes; keep key
files mode `0600`). Passing `--key` is rejected, and keys are redacted from debug output and error messages. Bind
`--renet-listen 0.0.0.0:PORT` only together with `--public-udp-addr`. On a public server, set the `renetcode` log
target to `off` because anyone can send undecodable packets.

### How the issuer shares browser tickets

`SharedTicketStore` lives in one process (`Arc<Mutex<TicketStore>>`). For development, `--issuer-listen ADDR` embeds
`examples/net_game/issuer` inside `net_game_server` so both share the same `SharedTicketStore` and `ServerKey` in
memory (it prints a placeholder-login warning and refuses non-loopback binds unless `--issuer-allow-non-loopback` is
passed). A standalone `net_game_issuer` process can mint valid `renet` connect tokens (signed with the shared
`ServerKey`), but it cannot authorize browser WebSocket tickets on a separate `net_game_server` process. A real
deployment needs:

- real account authentication behind HTTPS (replacing the placeholder login in `examples/net_game/issuer`),
- a TLS reverse proxy terminating `wss://` in front of the loopback/private `admitted-ws` listener and forwarding the
  browser `Origin` header verbatim,
- a private, mutually authenticated control channel calling `TicketStore::register_hash(TicketHash, EfadClaims, now_secs)`
  (or a shared atomic backing store) so ticket hashes reach the game server without sending raw tickets or keys in
  logs, URLs or query strings, and
- shared/replicated replay-ledger enforcement if more than one server accepts the same credential.

### Client HTTP and retry behavior

The workspace has no HTTP client crate (`tiny_http` is server-only and `efeengine-platform` offers WebSocket plus
`Request`, not HTTP), so `src/admission.rs` uses:

- natively: a bounded `http://` `POST /issue` client over `std::net::TcpStream` on a worker thread (no redirects, 5 s
  timeout, 8 KiB response cap; `https://` returns an explicit error because the dev client has no TLS),
- in the browser: `window.fetch` via `web-sys` and `wasm-bindgen-futures` (`mode: "cors"`, `cache: "no-store"`).

Both complete the same `efeengine_platform::Request` without blocking frames. Refused, expired, already-used or
wrong-room credentials show a readable message and wait for "Retry now" (or Enter/tap) instead of looping; reconnecting
or retrying always fetches a fresh ticket or connect token. Never pass tickets or tokens in URL queries or CLI flags.

In the browser, `?server=ws://host:port&issuer=http://host:port&room=1&name=alice` selects `admitted-ws` (omitting
`issuer` keeps local `ws` mode). Secret-bearing query parameters (`ticket=`, `token=`, `key=`, etc.) are refused.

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
| `--listen` | `127.0.0.1:7777` | port 0 picks a free one (local mode) |
| `--transport` | `tcp` | local mode (`tcp`, `udp`, `ws`) |
| `--public` | off | encrypted `renet` + `admitted-ws` with shared admission ledger |
| `--renet-listen` | `127.0.0.1:4000` | `--public`: UDP bind address (port 0 picks a free one) |
| `--public-udp-addr` | bound addr | `--public`: repeatable; required for `0.0.0.0` / `[::]` |
| `--ws-listen` | `127.0.0.1:7777` | `--public`: admitted `ws://` bind address |
| `--key-env` / `--key-file` | required | `--public`: 64-hex-char `ServerKey` source (never `--key`) |
| `--origin` | none | `--public`: repeatable exact allowed browser `Origin` |
| `--allow-missing-origin` | off | `--public`: accept WS/issuer requests without `Origin` |
| `--room-id` | 1 | `--public`: non-zero room id enforced on both transports |
| `--protocol-id` | `0x4546454E47414D45` | `--public`: netcode protocol id |
| `--token-ttl` | 30 | `--public`: credential lifetime in seconds |
| `--issuer-listen` | off | `--public`: embed the dev issuer (loopback unless overridden) |
| `--issuer-allow-non-loopback` | off | allow non-loopback `--issuer-listen` (lab only) |
| `--max-players` | 8 | |
| `--coins` | 0 | coins spawned in total; 0 = no end |
| `--seed` | fixed | coin positions |
| `--seconds` | 0 | quit after this long; 0 = run until killed |

| client | default | |
|---|---|---|
| `--connect` | `127.0.0.1:7777` | `host:port`, or a `ws://`/`wss://` URL (unused for `renet`) |
| `--transport` | `tcp` | `tcp`, `udp`, `ws`, `admitted-ws`, or native `renet` |
| `--issuer` | none | HTTP issuer URL (required for `admitted-ws` and `renet`) |
| `--room-id` | 1 | room id requested from the issuer |
| `--name` | `playerN` | up to 12 printable ASCII characters |
| `--bot` | | walks by itself: to coins nobody is closer to, else (in a crowd) to places of its own; dashes when far |
| `--headless` | | no window; prints what it saw and exits with a failure if cut off |
| `--until-coins` | 0 | headless: quit once this many coins were collected in total |
| `--seconds` | 0 | headless: quit after this long |

## Files

| file | contents |
|---|---|
| `src/lib.rs` | shared: components, input, the predicted step, the hybrid clock |
| `src/admission.rs` | issuer HTTP client (native `TcpStream`, browser `fetch`), `ObservedTransport`, `WaitingTransport` |
| `src/public.rs` | public-mode configuration, env/file key loading, `renet` + `admitted-ws` + embedded issuer wiring |
| `src/server.rs` | local and public transports (`TransportMux`), `require_admission`, joins, input validation, coin spawning and scoring |
| `src/client.rs` | connecting, admission polling and retry, input and bot, sprites, connection messages |
| `src/stick.rs` | the touch screen's virtual stick |
| `src/hud.rs` | leaderboard, status line and connection message (`efeengine-ui`) |
| `src/tags.rs` | name tags |
| `src/address.rs` | the browser's default server address |
| `src/web.rs` | the browser entry: page parameters (`?issuer=`, `?room=`), HUD roles and pointer pass-through, a console line of what is shown |
| `tests/mixed_public.rs` | real-process public mode: `renet` + `admitted-ws` in one room, bad/used/expired/wrong-room/origin/malformed refusals, config validation, `require_admission` |
| `tests/processes.rs` | the two binaries as processes over each local transport, and all three at once |
| `tests/rough_network.rs` | 150 ms each way, jitter and 5% loss over UDP (`--nocapture` prints the numbers) |
| `tests/sides.rs` | the systems each binary registers: run it with each feature set below |
| `tests/validation.rs` | hostile clients over the simulated network: range, rate, dash cooldown, and prediction of the dash |
| `tests/web/run.mjs` | browser + native bot on one server (local and ticketed `renet`), refused ticket + Retry, offline message and Retry, framed player, in Chromium and Firefox |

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
