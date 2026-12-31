# efeengine-platform

The engine's std-like library: native `std` or web APIs behind one interface. No engine, ECS,
rendering or game-format dependencies. User guide: `docs/PLATFORM.md`.

```text
src/
  lib.rs, error.rs, request.rs (Request/Completer)
  sync.rs         lock_nb: a Mutex lock that never Atomics.waits
  web_rt.rs       (wasm) job queues of the main thread and the I/O worker
  env.rs, process.rs
  android.rs      (android) init, APK/files/cache paths, logcat logger, panic hook, startup env helper
  random.rs       random_bytes: OS source / crypto.getRandomValues
  time/{mod,native,web}.rs
  thread/{mod,pool,native,web}.rs, pool/tests.rs, worker.js, worker_event.js
  thread/web_single.rs   (wasm without atomics) stands in for web.rs: one thread, every spawn `Unsupported`
  net/{mod,native,websocket,web}.rs, websocket/tls.rs (native `wss://` via rustls + ring + webpki-roots, feature `websocket-tls`); `WsConfig::allow_missing_origin` (default `true`; rejects missing and duplicate `Origin` headers when `false`); `bind_owned_udp` (native only) for transports that take `std::net::UdpSocket`
  fs/mod.rs       AssetStore, ByteStream, UserStorage, Mounts, mount
  fs/path.rs      Key
  fs/memory.rs    in-memory stores (fallback and fakes)
  fs/native.rs    trusted path functions, DirAssets, ApkAssets (android/test), DirStorage, native mount; `StorageInfo` (debug data) is in fs/mod.rs
  fs/apk_zip.rs   (android/test) bounds-checked APK (`assets/`) zip index parser and positioned reader
  fs/confine.rs   no-symlink file operations below a storage root
  fs/browser.rs   (wasm) bindings, asset index, WebStorage; browser.js is the JS side
  fs/pwa.rs       (wasm) service worker handshake
  fs/web.rs       (wasm) boot and mount
examples/         ws_echo (test server), web_test (browser test exports)
tests/web/        Playwright scenarios (run.mjs) and the test page
```

`fs`, `net` and `time` use `web_rt`, which uses `thread`; `thread` uses neither. `fs::web` uses
`fs::pwa` uses `fs::browser`.

wasm-bindgen copies `browser.js` and two inline snippets into `pkg/snippets/` (deploy the whole
`pkg/`); the worker scripts are embedded and started from Blob URLs.
