# Platform library (`efeengine-platform`)

The engine's own std-like library in `crates/platform`, imported as `efeengine_platform`. Everything
that talks to the host goes through it: files, network, clocks, threads, environment, processes.
Natively it uses `std`; in the browser it uses web APIs. `Path`, collections, `Duration`, atomics,
channels and `std::io` traits stay plain Rust.

No operation blocks the browser main thread; slow operations return a `Request<T>` (`try_take` once
per frame, `.await`, or natively `wait`); errors are `platform::Error` with an `ErrorKind`.
`Request::pending()` returns the `Completer<T>` side for fakes and other asynchronous code.

## Backends

| Module | Native | Browser |
|---|---|---|
| `fs` assets and user data | disk (Android: `assets/` in the APK for default root) | fetch / Cache Storage, OPFS / IndexedDB / memory |
| `fs::native` trusted host paths | `std::fs`, atomic replace | absent |
| `net` UDP, TCP | nonblocking `std::net` | `Unsupported` |
| `net` WebSocket | `tungstenite`, feature `websocket` (`ws://` client and server); `websocket-tls` adds `wss://` client via `rustls` (`ring`) and `webpki-roots` | `ws://` and `wss://`, no server |
| `time` | `std::time`, one timer thread | `performance.timeOrigin + now()`, `setTimeout` |
| `thread` | OS threads (Android: `android::init` marks SDL's game thread as main) | module Web Workers on shared memory |
| `env` | the process environment | the variables given to the boot; no args or directories |
| `process` | `id`, `command`, `exit` | `Unsupported` |
| `random_bytes` | the operating system (`getrandom`) | `crypto.getRandomValues` |
| `android` | (Android only) `init`, APK/files/cache paths, logcat `log` backend, panic hook, startup env helper | absent |

## Files

`Key` is relative and `/`-separated, at most 240 bytes and 16 segments. It rejects empty, `.` and
`..` segments, backslashes, controls, `: < > " | ? *`, trailing dots and spaces, Windows device names
and the reserved `.efe-` prefix. `Key::case_collision` is for packagers; the web boot refuses a
manifest with such a pair.

`fs::mount(game_id, root)` returns `Mounts { assets, user, cache, capabilities }`.

| | Native | Plain web | PWA |
|---|---|---|---|
| Selected when | native target | no service worker with a complete build answers | the controlling one confirms it |
| Assets from | `root`, default the current directory (Android: `STORED` entries below `assets/` in the APK) | manifest + HTTP | Cache Storage |
| `get_bytes` | reads the file | preloaded or fetched only, else `NotReady` | same |
| `stream` | 64 KiB reads | fetch stream, pauses when 1 MiB is unread | cached response stream |
| User data | `<data dir>/<game>/user` (Android: `<files_dir>/<game>/user`) | OPFS, else IndexedDB, else memory | same namespace as plain web |

`UserStorage` operations on one store run in the order issued. A key cannot be both a value and a
directory, on every backend. Deleting a missing key succeeds.

- Native writes go to a temporary file that is synced and renamed over the target. Below the storage
  root no symlink is followed (directory handles on Unix; on Windows each component is checked before
  use, which leaves a race window). Dropping the `Mounts` waits for queued writes; before `exit`,
  `flush()` and wait.
- Browser: the storage kind is chosen by a real write, read and delete, and remembered in
  `localStorage`. If the remembered one stops working, `boot` fails instead of showing an empty save
  list; after asking the player, retry with `allow_fallback`. Show `Persistence::Memory` as a warning.

## How loading works on the web

Acquiring is asynchronous, reading is not. Before the game starts, on the main thread:

```js
import init, { efePlatformBoot, __engine_start } from "./pkg/game.js"
await init()
const capabilities = await efePlatformBoot({
    gameId: "my-game",
    wasmJsPath: "./pkg/game.js",       // I/O worker and thread pool
    preload: ["scenes/", "settings.ron"],
    budgetBytes: 64 * 1024 * 1024,
    env: { EFE_THREADS: "4" },
}, (files, total, bytes) => showProgress(files, total, bytes))
__engine_start(config)
```

(Rust: `fs::web::boot(BootConfig, progress).await`.) The boot picks the backend, reads
`asset-manifest.json`, downloads the `preload` entries (checked against the manifest's SHA-256),
probes storage and keeps the result for `fs::mount`. Then `get_bytes` answers at once (`NotReady` for
a known asset that is not loaded, `NotFound` for an unknown key), `fetch` loads one, and `stream`
reads large content in chunks (not integrity-checked). Without a manifest only the `preload` keys
exist. Fetch, storage and sockets run on a dedicated I/O worker, or on the main thread when the page
is not cross-origin isolated or `wasmJsPath` is missing.

### Service worker handshake (PWA backend)

The platform and `main.js` use one message. On `{type: "efe-hello"}` with a port, the controlling
service worker (`templates/web/sw.js`) replies on it for the requesting page's own build:

```js
{ build: "<hash>", complete: true, cache: "<cache name>" }
```

`cache` holds the files and `asset-manifest.json` under their scope URLs. The PWA backend is chosen
only when `complete` is true and `build` equals the `build` option of the boot (the hash the page was
loaded from), if given. No reply within 2 s selects the plain web backend.

`main.js` runs this boot, with the files `boot.js` already downloaded as `preloaded`, for games that
use `efeengine-storage` (see `docs/STORAGE.md`), export `efeNeedsPlatform` from their wasm module
(`examples/model_viewer/src/remote.rs`) or set `<body data-platform="on">`.

## Network and threads

```rust
let mut server = net::ws_listen(addr, WsConfig::default())?;   // native, feature `websocket`
let connecting = net::ws_connect("ws://localhost:9000/")?;     // native and browser
match socket.recv() {
    Ok(message) => handle(message),
    Err(e) if e.kind == ErrorKind::WouldBlock => {}
    Err(e) => disconnected(e),
}

thread::init_pool(n, Some("./pkg/game.js"))?;   // the path is ignored natively
let square = thread::spawn(|| 6 * 6)?;          // Request<u32>
```

Keep polling `recv`: natively it also answers pings and flushes queued data. With
`WsConfig::binary_only` a text frame is `InvalidData` instead of arriving as bytes. In the browser,
`init_pool` fails without cross-origin isolation and `spawn` then returns `NotReady`: run the work
inline. Workers are started from the main thread and are never `terminate()`d.

## Boundary

The runtime crates (`core`, `audio`, `video`, `ui`, `world-ui`, `multiplayer`, `storage`)
reach the host only through this library. Forbidden there, outside tests: `std::fs` and
`File`, `Path` queries (`exists`, `is_file`, `read_dir`, `metadata`, ...), `std::net` sockets,
`Instant::now` and `SystemTime::now`, spawning or sleeping `std::thread`s, `std::env`,
`Command::new`, `process::exit`/`id`, and in the browser `fetch`, `performance.now`, `localStorage`,
`indexedDB`, workers and `WebSocket`. Plain types (`Path`, `Duration`, `SocketAddr`, `Arc`, channels,
`std::io` traits) are fine.

Two checks enforce it:

- Clippy: `clippy.toml` lists the methods and types; each guarded `lib.rs` denies them for non-test
  code, and `[lints]` in `Cargo.toml` allows them in its tests and benches: either `workspace = true`
  (the shared policy) or, for a package that does not opt in, a `[lints.clippy]` entry of its own;
  copy one into a new package that uses them.
- `scripts/check_platform_boundary.sh`: scans the guarded `src/` trees, including code for targets
  that clippy was not run on, `web_sys` calls and inline JavaScript. `--self-test` breaks each rule
  on purpose and expects both checks to notice.

An exception needs a reason. Use the attribute where clippy sees the code, else the comment:

```rust
#[expect(clippy::disallowed_methods, reason = "iced events carry its own `Instant`")]
let now = Instant::now();

// platform-exception: has to be on the same clock as `Event.timeStamp`
let now = window.performance();
```

The comment covers its own line or the line below. A new guarded crate goes into `GUARDED` in the
script and gets the attribute and `[lints] workspace = true`.

## Testing

`cargo test -p efeengine-platform --features websocket`, and for Chromium and Firefox:

```sh
cd crates/platform/tests/web && npm install && node run.mjs
```

It needs `wasm-bindgen` (the version in `Cargo.lock`) and Playwright's browsers; `ONLY=<text>`
filters. `fs::MemoryAssets` and `fs::MemoryStorage` (`with_quota`) are fakes for other crates' tests.
