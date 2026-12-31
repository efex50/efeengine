# net_game development issuer

**Warning: placeholder login.** This HTTP server accepts any printable ASCII account name without checking a password, session cookie, or OAuth token. It binds to loopback (`127.0.0.1:8788`) by default and refuses non-loopback addresses unless `--allow-non-loopback` is passed explicitly. Never expose this login directly to the public Internet.

## Why `tiny_http`, `serde_json`, and `base64`?

All three crates are already present in the workspace `Cargo.lock` (`tiny_http` is used by `xtask/src/serve.rs`). Reusing them avoids adding a new HTTP stack dependency and keeps `efeengine-multiplayer` free of HTTP dependencies.

Note: `tiny_http` is a synchronous development-only server without TLS. `SharedTicketStore` is in-process (`Arc<Mutex<TicketStore>>`), so running `net_game_issuer` as a separate process works for `renet` connect tokens (self-contained, signed with `ServerKey`) but cannot share browser WebSocket tickets with `net_game_server`. For local browser+desktop testing, pass `--issuer-listen ADDR` to `net_game_server --public` to embed this issuer in the same process. Production deployments must replace the login handler with real account authentication, terminate HTTPS at a reverse proxy or proper async HTTP stack, and deliver WebSocket ticket hashes to the game server via `TicketStore::register_hash` over a private authenticated control channel (never exposing raw keys or tickets in logs, URLs, or query strings).

## Endpoints

- `GET /health` -> `200 OK`, `{"status":"ok","mode":"dev-placeholder-login"}`
- `OPTIONS /issue` -> CORS preflight for exact configured `--origin` values (never `*`)
- `POST /issue` (requires `Content-Type: application/json`, body <= 4096 bytes, no query string or fragment):
  ```json
  { "account": "alice", "room_id": 1, "kind": "renet" }
  ```
  or `"kind": "ws"`.
  Returns `token_b64` (for `renet`) or `ticket_b64` (for `ws`), plus `account_id`, `room_id`, and `expires_at` (Unix seconds), with `Cache-Control: no-store`.

## Run locally

```bash
export NET_GAME_SERVER_KEY="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
cargo run -p net_game_issuer -- \
  --udp-addr 127.0.0.1:4000 \
  --origin http://127.0.0.1:8080 \
  --key-env NET_GAME_SERVER_KEY
```
