# Files, network, time

`efeengine_platform` is the engine's standard library for everything that talks to the host. It uses `std` natively and web APIs in the browser.

```rust,no_run
use efeengine_platform::fs::{self, Key};
use efeengine_platform::{Bytes, ErrorKind};

fn main() -> efeengine_platform::Result<()> {
    let mounts = fs::mount("my_game", None)?; // native: assets are below the current directory

    // Read-only game files.
    match mounts.assets.get_bytes(&Key::parse("levels/1.txt")?) {
        Ok(bytes) => println!("{} bytes", bytes.len()),
        Err(e) if e.kind == ErrorKind::NotFound => println!("no such level"),
        Err(e) => return Err(e),
    }

    // Writable per-game data: every call returns a Request.
    let data: Bytes = b"hi".to_vec().into();
    let mut write = mounts.user.write(&Key::parse("notes.txt")?, data)?;
    // In a game: call this once per frame until it is `Some`.
    if let Some(result) = write.try_take() {
        result?;
    }
    Ok(())
}
```

For saves use [storage.md](storage.md); it owns `saves/`, `overlay/` and `mods/` in the user store.

## `Request<T>`

`try_take()` gives the result once, `None` while pending. It can be `.await`ed. `wait()` blocks and is native only. Dropping it abandons the result. `Request::pending()` returns `(Completer<T>, Request<T>)` for your own async code and fakes.

Errors are `Error { kind: ErrorKind, operation, message }`. Common kinds: `NotFound`, `NotReady`, `WouldBlock` (try again next frame), `Unsupported`, `Disconnected`, `QuotaExceeded`.

## Files

- `Key::parse("a/b.txt")`: relative, `/`-separated, at most 240 bytes and 16 segments. No `..`, backslash, `: < > " | ? *`.
- `mounts.assets`: `get_bytes`, `get_str`, `list(prefix)`, `fetch` (returns a `Request`), `stream` (large files; `try_next` returns `Ok(None)` at the end).
- `mounts.user` and `mounts.cache`: `read`, `write`, `delete`, `list`, `estimate`, `flush`. Operations run in issue order. A key cannot be both a file and a directory.
- Web: the page must boot the platform before the game. `get_bytes` answers only for preloaded or fetched assets, else `NotReady`: call `fetch` first. `capabilities.persistence == Persistence::Memory` means saves are lost.
- `fs::native` (`read(path, limit)`, `write_atomic`, `read_dir`, ...) takes host paths. Not on wasm. Never pass it a path from a mod or a script.
- Tests: `fs::MemoryAssets`, `fs::MemoryStorage`.

## Network

| Call | Native | Browser |
|---|---|---|
| `net::ws_connect(url)` | needs feature `websocket` (`ws://`); `websocket-tls` adds `wss://` (`WsConfig::extra_root_certs` for extra CA certs) | `ws://`, `wss://` |
| `net::ws_listen(addr, WsConfig)` | needs `websocket` | `Unsupported` |
| `net::tcp_connect`, `tcp_listen`, `udp_bind` | nonblocking | `Unsupported` |

`WebSocket`: `send(bytes)`, `recv()` (`WouldBlock` = nothing yet, `Disconnected` = closed), `close()`. Keep calling `recv` every frame: natively it also answers pings and flushes queued data. `WsListener::accept` must be called regularly too. For game state use [multiplayer](multiplayer.md).

## Time, threads, the rest

- `time::Instant::now().elapsed()`, `time::unix_millis()` (wall clock), `time::delay(d)` (a `Request<()>`). In game logic use the engine's [time](../core/time.md).
- `thread::spawn(closure)` runs on the global pool and returns a `Request<T>`. In a browser page without cross-origin isolation it returns `NotReady`: check `thread::can_spawn()` and run inline. See [threads](../core/threads.md).
- `thread::sleep` is native only.
- `random_bytes(&mut buf)`: secure random bytes, both platforms.
- `env::var(name)` returns `Result<Option<String>>`. In the browser there are only the variables passed to the web boot; `args_os` is empty and directory calls are `Unsupported`.
- `process::{id, command, exit}`: native only.

Full signatures: [fs](../../reference/rust/platform/fs.md), [net](../../reference/rust/platform/net.md), [request](../../reference/rust/platform/request.md), [error](../../reference/rust/platform/error.md), [time](../../reference/rust/platform/time.md), [thread](../../reference/rust/platform/thread.md), [env](../../reference/rust/platform/env.md), [random](../../reference/rust/platform/random.md), [process](../../reference/rust/platform/process.md).
