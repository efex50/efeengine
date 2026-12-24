# Platform, storage, network and JIT architecture (2026-12-24)

> Status: accepted as the plan for the `platform-and-roadmap` work. Built on the branch: the platform std layer (`crates/platform`, `crates/storage`, `docs/PLATFORM.md`, `docs/STORAGE.md`, `scripts/check_platform_boundary.sh`), the PWA and multiplayer work. What is still open is listed in `docs/PWA_PLAN.md`, `docs/MULTIPLAYER.md` and `docs/JIT.md`. Written by the architecture reviewer (GPT 6.3 Astra)
> from a read-only review of this repository. Where it differs from `docs/PWA_PLAN.md`, `docs/MULTIPLAYER.md`,
> `docs/JIT.md` or `crates/efescript/ROADMAP.md`, this file wins. The APIs and limits are proposals: an implementer may
> change a detail with a reason noted here.
>
> Decisions that change older plans: E6.1–E6.3 are superseded by Büke and E6.4 becomes Büke tooling; J4.1 is closed (whole
> module fallback stays); no native code is ever loaded from a writable directory (J4.2 = bytecode on disk, native code in
> memory); the multiplayer wire format is an explicit field codec, not the registry memory layout.
>
> Correction to section 7: Playwright's Chromium, Firefox and WebKit are installed on the build server
> (`~/.cache/ms-playwright`), so web checks can also run in Chromium.

## 1. Platform library

### Crate graph

Create `crates/platform`, package `efeengine-platform`, imported as `efeengine_platform` or `platform`.

```text
games
 ├── efeengine-core ──────────────► efeengine-platform
 ├── efeengine-audio ─────────────► efeengine-platform
 ├── efeengine-video ─────────────► efeengine-platform
 ├── efeengine-ui ────────────────► efeengine-platform
 ├── efeengine-storage ───────────► core + platform
 └── efeengine-multiplayer ───────► core + platform + efe-net-protocol

efevm-jit ──► efevm
efa ────────► efevm + efemod + optional buke
buke ───────► efevm
```

The platform dependency is the one justified exception to the core dependency guardrail. Core already implements clocks, worker creation and filesystem access below the plugin boundary. A plugin cannot replace those initialization paths. Move existing dependencies down where possible, including `oneshot`.

No additional core dependencies for PWA, multiplayer, WebSocket, JIT caching or UI features.

```text
crates/platform/src/
  lib.rs                  shared errors, Request
  fs/{mod,path,native,web,pwa,browser}.rs
  net/{mod,native,web}.rs
  time/{mod,native,web}.rs
  thread/{mod,native,web}.rs
  thread/{worker,worker_once,worker_event}.js
  env.rs
  process.rs
```

Platform has no engine, ECS, rendering, scripting or game-format dependencies. Browser dependencies are target-specific. Keep the internal module graph acyclic.

**Keep standard Rust** for `Path`, `PathBuf`, `OsString`, collections, formatting, `Duration`, `Arc`, atomics, channels, synchronization primitives, `std::io` traits and address value types. Wrap operations that interact with the host.

### Proposed public API

The following are Rust interface declarations, with implementation bodies and private fields omitted. Types below use the shared `Result`, `Request`, `Arc`, `Path`, `PathBuf`, `Duration` and `SocketAddr` imports.

```rust
// platform
pub type Result<T> = std::result::Result<T, Error>;
pub type Bytes = Arc<[u8]>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    NotFound, AlreadyExists, PermissionDenied, InvalidPath,
    InvalidData, Unsupported, NotReady, WouldBlock, Busy,
    QuotaExceeded, TooLarge, TimedOut, Disconnected,
    Cancelled, Integrity, Io,
}

#[derive(Debug, Clone)]
pub struct Error {
    pub kind: ErrorKind,
    pub operation: &'static str,
    pub message: String,
}

// Opaque, single-consumer completion handle.
pub struct Request<T> { /* private */ }
impl<T> Request<T> {
    pub fn try_take(&mut self) -> Option<Result<T>>;
    pub fn cancel(&mut self);
}
```

Implement `Display` and `std::error::Error`. Map native `io::ErrorKind` and browser exceptions explicitly. Preserve useful diagnostic context.

`Request<T>` is `Send + Sync` when `T: Send + Sync`. Dropping it abandons the result. Cancellation is best-effort and cannot undo a committed write.

### Filesystem

```rust
// platform::fs
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Key(String);
impl Key {
    pub fn parse(s: &str) -> Result<Self>;
    pub fn as_str(&self) -> &str;
    pub fn join(&self, child: &str) -> Result<Self>;
}

pub enum Backend { Native, Web, Pwa }
pub enum Persistence { NativeDisk, Opfs, IndexedDb, Memory }
pub struct Capabilities {
    pub backend: Backend,
    pub persistence: Persistence,
    pub offline_bundle: bool,
    pub eviction_protected: bool,
}
pub struct Estimate { pub used: u64, pub quota: Option<u64> }
pub struct Entry { pub key: Key, pub size: Option<u64> }

pub trait AssetStore: Send + Sync {
    fn get_bytes(&self, key: &Key) -> Result<Bytes>;
    fn get_str(&self, key: &Key) -> Result<Arc<str>>;
    fn list(&self, prefix: Option<&Key>) -> Result<Vec<Entry>>;
    fn fetch(&self, key: &Key) -> Result<Request<Bytes>>;
    fn stream(&self, key: &Key) -> Result<Box<dyn ByteStream>>;
}

pub trait ByteStream: Send {
    fn try_next(&mut self) -> Result<Option<Bytes>>;
    fn cancel(&mut self);
}

pub trait UserStorage: Send + Sync {
    fn read(&self, key: &Key) -> Result<Request<Bytes>>;
    fn write(&self, key: &Key, data: Bytes) -> Result<Request<()>>;
    fn delete(&self, key: &Key) -> Result<Request<()>>;
    fn list(&self, prefix: Option<&Key>) -> Result<Request<Vec<Entry>>>;
    fn estimate(&self) -> Result<Request<Estimate>>;
    fn request_persistence(&self) -> Result<Request<bool>>;
}

pub struct Mounts {
    pub assets: Arc<dyn AssetStore>,
    pub user: Arc<dyn UserStorage>,
    pub cache: Arc<dyn UserStorage>,
    pub capabilities: Capabilities,
}
pub fn mount(game_id: &str, root: Option<&Path>) -> Result<Mounts>;
```

For streams, `WouldBlock` means pending and `Ok(None)` means EOF. Lists are recursive, sorted by key and duplicate-free.

Add a native-only filesystem interface for trusted host paths, including existing developer workflows.

```rust
// platform::fs::native, absent on wasm32
pub struct Metadata { pub len: u64, pub modified_ms: Option<u64>,
                      pub is_file: bool, pub is_dir: bool }
pub fn read(path: &Path, limit: u64) -> Result<Bytes>;
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()>;
pub fn metadata(path: &Path) -> Result<Metadata>;
pub fn read_dir(path: &Path) -> Result<Vec<PathBuf>>;
pub fn create_dir_all(path: &Path) -> Result<()>;
pub fn remove_file(path: &Path) -> Result<()>;
pub fn remove_dir_all(path: &Path) -> Result<()>;
pub fn rename(from: &Path, to: &Path) -> Result<()>;
pub fn data_dir(game_id: &str) -> Result<PathBuf>;
pub fn cache_dir(game_id: &str) -> Result<PathBuf>;
```

### Backend selection and persistence

| Property | Native | Plain web | PWA |
|---|---|---|---|
| Selection | Native target | Web without an acknowledged offline bundle | Controlling SW confirms a complete, compatible build |
| Bundle | Project/install directory | Manifest + HTTP fetch | Active version's Cache Storage |
| Immediate reads | Local synchronous reads | Preloaded memory | Preloaded memory |
| Heavy content | Disk stream | Fetch stream | Cached response stream |
| User data | OS app-data | OPFS → IndexedDB → memory | OPFS → IndexedDB → memory |
| Offline guarantee | Installed content | None | Complete cached build |
| OPFS unavailable | Irrelevant | IndexedDB | IndexedDB, offline still works |

Implement three separate backend modules. Share browser fetch, storage and request machinery in `fs/browser.rs`.

- Select once during boot. `display-mode`, installability and standalone status are UI properties, insufficient for storage selection.
- Plain web and PWA share an origin/game/scope-specific user namespace. Installing the game must preserve existing browser saves.
- Probe actual storage operations. Missing APIs and inaccessible storage can select a fallback. A quota error during a save must surface to the caller.
- Remember the chosen persistent backend. On subsequent access failure, offer recovery instead of silently displaying an empty save directory.
- Memory-only mode requires a visible warning. Persistence requests can be refused and browser storage remains subject to browser policy. [MDN storage guarantees](https://developer.mozilla.org/en-US/docs/Web/API/Storage_API/Storage_quotas_and_eviction_criteria).
- Keep cache eviction independent of saves, installed mods and scene overlays. Never clear user data while applying an update.

### Synchronous engine loading on the web

**Keep parsing, validation and world mutation synchronous. Make acquisition asynchronous.**

1. `templates/web/main.js` establishes the SW controller, isolation and active build identity.
2. Fetch the appropriate manifest, download required startup content with bounded concurrency and show progress.
3. Preload scenes, prefabs, startup `.efvm`, required `.efmod`, settings and selected overlays. Declare a boot byte budget.
4. After wasm initialization, transfer verified content into a Rust-owned immutable index before `__engine_start`.
5. `fs::mount` consumes that boot context. `StoragePlugin` inserts the stores and overlay index as resources before game content loads.
6. `get_bytes` and `get_str` return immediately. A known, unloaded asset returns `NotReady`. Unknown keys return `NotFound`.
7. A system requests missing assets, polls completions and queues `Commands::engine_task` for validated installation at a stage boundary.
8. Heavy textures/audio use `stream` or `fetch`. Keep compressed bundle content in Cache Storage until requested.

Do not use `block_on`, synchronous XHR, polling loops, blocking channel receives or `Atomics.wait` on the browser main thread.

Use a dedicated storage worker with an event loop. Existing `spawn_event_worker` is a suitable starting point. Ordinary pool workers run a blocking job loop and cannot service arbitrary pending browser promises. [OPFS sync handles require dedicated workers](https://developer.mozilla.org/en-US/docs/Web/API/FileSystemFileHandle/createSyncAccessHandle).

JS handles remain on their owning thread. Resources contain IDs, immutable bytes and nonblocking completion queues. Avoid new `unsafe impl Send/Sync` wrappers around browser objects.

### Integration with current loaders

- Split `scene.rs` into format/codec, loading, snapshots and restart modules. It is already about 1,400 lines. Move common scene/prefab definitions below both modules to break their existing mutual imports.
- Route `load_scene_file`, `find_prefab`, `prefab_names` and native `with_path_input` through the new stores or trusted native adapter.
- Preserve `load_scene_str`, `Prefab::from_ron`, `register_prefab` and `LoadInput`. They already provide most of the byte-to-engine boundary.
- Resolution order for editable content is explicit registrations, user overlays, then bundle. Deleting an overlay reveals the bundled original.
- Introduce free functions in `efeengine-storage` for queued scene/prefab saves. Serialize first, acknowledge persistence, then update the overlay and editor status.
- Preserve synchronous native save methods for trusted paths. On web, legacy synchronous disk-save calls return an actionable error. Never report a queued write as durable.
- Use `ModSource` and `ModBody::Package` for downloaded packages, `efa::asm::MemSource` for source trees. `coin_dash_mods` already implements web downloading and its own `BytesSource`. Replace that duplication.
- Preserve native `DirSource` scanning and hot reload. Keep user imports subject to `ReadLimits`, `ModPolicy`, dependency resolution and asset-handler checks.
- P3.4 uses a prewarmed bytecode cache with asynchronous writeback. Verify dependency hashes, compiler/format version, API hash and decoded module on every disk hit. Cache failure is a miss.

**PWA plan correction:** `sw.js` currently serves the manifest network-first while serving bundle files cache-first. A waiting deployment can expose the new manifest alongside old content.

Serve the active cached manifest to games. Fetch the deployment manifest directly inside SW installation. Include scope in cache names, verify the build handshake and retain old caches until their clients have migrated. Test two simultaneous tabs.

The shared-memory wasm artifact also needs an explicit isolation check. Falling back to one worker cannot repair a module that fails shared-memory instantiation. Provide an actionable error or ship a separately compiled non-threaded artifact.

### Path safety

- Use UTF-8 relative logical keys with `/`. Reject empty segments, `.`, `..`, absolute paths, backslashes, NUL, controls, drive prefixes and Windows device names.
- Limit keys to 240 bytes and 16 segments. Reject ambiguous case collisions during packaging. Preserve the existing stricter prefab-name grammar.
- Validate before joining, encode each URL segment once, and require the resolved URL to remain within the selected origin and scope.
- Use directory-relative, no-follow native operations for untrusted roots. Avoid check-then-open symlink races. [Linux directory confinement](https://man7.org/linux/man-pages/man2/openat2.2.html).
- Writes use temporary files and replacement or transactional records. Use versioned records plus a commit marker where atomic replacement is unavailable.
- Never expose arbitrary native paths, environment variables or process execution to guest scripts.

### Network, time, threads, environment and processes

```rust
// platform::net
pub trait Datagram: Send + Sync {
    fn local_addr(&self) -> Result<SocketAddr>;
    fn send_to(&self, data: &[u8], peer: SocketAddr) -> Result<usize>;
    fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr)>;
}
pub trait Stream: std::io::Read + std::io::Write + Send {
    fn peer_addr(&self) -> Result<SocketAddr>;
    fn close(&mut self) -> Result<()>;
}
pub trait Listener: Send {
    fn accept(&mut self) -> Result<Box<dyn Stream>>;
}
pub trait WebSocket: Send {
    fn send(&mut self, data: Bytes) -> Result<()>;
    fn recv(&mut self) -> Result<Bytes>;
    fn buffered_bytes(&self) -> usize;
    fn close(&mut self) -> Result<()>;
}
pub fn udp_bind(addr: SocketAddr) -> Result<Box<dyn Datagram>>;
pub fn tcp_listen(addr: SocketAddr) -> Result<Box<dyn Listener>>;
pub fn tcp_connect(addr: SocketAddr) -> Result<Request<Box<dyn Stream>>>;
pub fn ws_connect(url: &str) -> Result<Request<Box<dyn WebSocket>>>;

// platform::time
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Instant { /* private */ }
impl Instant {
    pub fn now() -> Self;
    pub fn elapsed(self) -> Duration;
    pub fn saturating_duration_since(self, earlier: Self) -> Duration;
}
pub fn unix_millis() -> Result<u64>;
pub fn delay(duration: Duration) -> Result<Request<()>>;

// platform::thread
pub fn available_parallelism() -> usize;
pub fn is_main_thread() -> bool;
pub fn init_pool(workers: usize, wasm_js: Option<&str>) -> Result<()>;
pub fn resize_pool(workers: usize) -> Result<()>;
pub fn pool_size() -> usize;
pub fn spawn<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<Request<T>>;
pub fn yield_now();
#[cfg(not(target_family = "wasm"))]
pub fn sleep(duration: Duration);
#[cfg(not(target_family = "wasm"))]
pub fn spawn_named<T: Send + 'static>(
    name: &str, job: impl FnOnce() -> T + Send + 'static,
) -> Result<std::thread::JoinHandle<T>>;

// platform::env
pub fn var(key: &str) -> Result<Option<String>>;
pub fn var_os(key: &str) -> Result<Option<OsString>>;
pub fn args_os() -> Vec<OsString>;
pub fn current_dir() -> Result<PathBuf>;
pub fn current_exe() -> Result<PathBuf>;
pub fn temp_dir() -> Result<PathBuf>;

// platform::process
pub fn id() -> Result<u32>;
#[cfg(not(target_family = "wasm"))]
pub fn command(program: &OsStr) -> std::process::Command;
#[cfg(not(target_family = "wasm"))]
pub fn exit(code: i32) -> !;
```

- All networking is nonblocking. Pending operations return `WouldBlock`. Browser TCP/UDP and unavailable operations return `Unsupported`. Browser WebSocket uses an owner-thread proxy.
- Native clocks use `std::time`. Web uses `performance.now()` with normalized time origins for workers. Preserve the engine's synthetic `Time` and fixed-step clock.
- Move pool implementation, dedicated-worker support and event-worker support into platform. Preserve existing core thread exports through compatibility adapters.
- Retain `Executor`, scheduling, deterministic merge order and script lanes in core. Make blocking job joins native-only. Reject submissions when no worker exists.
- Browser environment reads allowlisted startup configuration. Arguments default to empty. Host directories and process IDs are unsupported.
- Browser application shutdown remains an engine lifecycle operation.

## 2. Migration and enforcement

| Order | Owner scope | Migration |
|---|---|---|
| 1 | `platform` | Implement contracts, native/web tests, worker extraction |
| 2 | `core` foundation | Clock, configuration, worker adapters, native capture/export |
| 3 | `core` content | Scene, prefab, scripting load/cache, texture reads |
| 4 | Runtime plugins | Audio/video asset reads, native threads, UI timing and in-game editor content operations |
| 5 | Examples | Remove browser-specific loaders, externalize game content |
| 6 | CI | Turn platform boundary checks into blocking checks |

Keep `efevm`, `efemod`, Büke, `efecs`, `ui-core` and guest SDK independent. `efa` retains its `FileSource` abstraction and native tooling adapter.

Keep `xtask`, build scripts, proc macros, standalone editor, editor-link tooling, `.efproj` tooling and efescript CLI/LSP/debugger on `std`. Native in-game rebuild tooling can use the native platform process adapter.

Use workspace `clippy.toml` with `disallowed-methods` and `disallowed-types`. Enable denial only in migrated runtime crates. [Clippy configuration](https://doc.rust-lang.org/clippy/lint_configuration.html).

Cover `std::fs` operations, `File::open`, `Path::exists/is_file/read_dir`, sockets, clock constructors, thread creation/sleep, environment access and `Command::new`.

Add a small CI source check for forbidden imports and direct browser equivalents. Clippy's method list alone cannot enforce architectural ownership. Allow narrowly documented exceptions for tests, adapters and third-party API interoperability.

## 3. Efescript and Büke

**Close E6.1–E6.3 as superseded by Büke. Replace E6.4 with Büke language tooling.**

`crates/buke` already provides the frontend, gradual checking, code generation, REPL and engine integration. A second high-level frontend would duplicate work.

One qualification matters. Büke is currently at B2 according to its structure document. The proposed E6 multi-file `use`/`pub` system and mixed `.efa` linking are not implemented. Track those separately if a game needs them.

Extend `crates/efescript/src/lsp/` with a Büke language adapter.

- Reuse document tracking, `.efapi` discovery, merged indices, file watching and stdio transport.
- Use `buke::analyze`. Expose a public mod-aware analysis entry point around the existing private `analyze_in`.
- Implement diagnostics, locals and host completion, hover, signatures, definition lookup, symbols and UTF-16 position conversion.
- Include `@script`, `@component`, `@event`, `@provide`, struct fields and mod-specific declarations.
- Retain the last successfully analyzed document during incomplete edits. Test API reload and unsaved buffers without invoking engine code.

**E1.8:** Existing CI checks wasm core/examples transitively. Add explicit VM checks and execute portable VM tests in a browser runner. Gate the unconditional JIT references in `tests/common/mod.rs` and native-only filesystem/timing tests.

**E9:** Apply strict lints incrementally to VM, package reader, assembler/compiler and tooling. Keep `forbid(unsafe_code)` there. Deny undocumented unsafe operations and production unwraps in core. Enable mandatory CI per cleaned crate.

Add nextest, cargo-deny, targeted Miri, coverage-guided fuzzing for `.efvm`, `.efapi`, `.efmod`, and benchmark tracking. Retain deterministic fuzz regressions. Benchmark `codegen-units=1`, faster hashers and locking changes before adopting them. Keep randomized hashing for untrusted keys.

## 4. Multiplayer

### Crates and feature split

```text
crates/net-protocol/      efe-net-protocol, pure codecs and message types
crates/multiplayer/       efeengine-multiplayer, Plugin and Resources
  src/{replication,input,prediction,rooms,simulation}.rs
  src/transport/{tcp,udp,websocket,simulated}.rs
crates/core/macros/       side attributes and explicit registration macros
examples/net_game/        one shared game, client and server entry points
```

`MultiplayerPlugin` owns `Role`, network clock, connections, replication registry, input buffers, histories and diagnostics through resources. No networking fields, methods or dependencies in core.

```toml
# crates/core/Cargo.toml
[features]
default = ["client", "efa", "buke"]
client = ["dep:wgpu", "dep:raw-window-handle", "dep:sdl3",
          "dep:sdl3-sys", "dep:pollster"]
server = []
static = ["client", "sdl3/build-from-source", "sdl3/static-link"]
```

Make the listed dependencies optional in all applicable target tables. Gate SDL discovery in Windows `build.rs` too.

- First split existing `engine.rs` implementation into lifecycle, simulation, client rendering/window, scripting and export modules without behavior changes.
- Keep logical input, window state, ECS, time, scheduling, transforms, scenes and scripting available headlessly.
- Gate physical windows, GPU, capture, render extraction, renderer methods, graphical components and relevant prelude exports behind `client`.
- Extract hierarchy warnings from `RenderWarnings`. `transform.rs` currently imports rendering for this.
- Preserve existing headless client tests. Server-only builds force headless initialization. Audit audio/video dependencies that already disable core defaults and explicitly opt client consumers into `client`.
- Test server dependencies from an isolated game build. Workspace feature unification can conceal accidental client dependencies.

M1 attributes generate gated descriptors and explicit registration lists using the consuming game's forwarded features. Hybrid systems run in `FixedUpdate`, with declared access and no side-dependent simulation branches.

### Wire protocol and transport

**Reject the multiplayer document's proposal to use registry memory layouts as the wire format.** Use explicit field codecs, stable schema IDs and versions. Exclude padding, pointers, raw ECS IDs and platform-dependent types.

```rust
pub struct PeerId(pub u64);
pub struct NetId(pub u64);
pub enum Channel { Control, State, Input }
pub enum TransportEvent {
    Connected(PeerId),
    Packet(PeerId, Channel, Bytes),
    Disconnected(PeerId),
}
pub trait Transport: Send {
    fn poll(&mut self) -> Result<Option<TransportEvent>>;
    fn send(&mut self, peer: PeerId, channel: Channel, data: Bytes) -> Result<()>;
    fn disconnect(&mut self, peer: PeerId) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
}
```

Use platform network objects underneath. Keep transport ownership in exclusive systems or an I/O driver with bounded resource queues.

- Binary little-endian header with magic, protocol version, kind, flags, session ID, sequence, acknowledgement, tick, baseline tick and payload length.
- Handshake agrees on protocol, game/schema hash, tick rate, scene identity and required content hashes.
- TCP first, with length-prefixed frames and partial-read/write handling. UDP adds reliable ordered control, acknowledged state baselines and redundant sequenced inputs.
- Browser WebSocket client and native WebSocket server share the same binary messages. Use a maintained WebSocket implementation in multiplayer with TLS disabled.
- Plain `ws://` limits browser deployment to suitable development environments. HTTPS-hosted games generally require `wss://` through external infrastructure. [Browser mixed-content rules](https://developer.mozilla.org/en-US/docs/Web/API/WebSockets_API/Writing_WebSocket_client_applications).

### Replication, prediction and rollback

- Server assigns monotonic `NetId` values within a room incarnation. Maintain bidirectional entity maps and remap entity references.
- Use a separate fixed simulation tick. ECS change ticks advance per system and command application, so they cannot serve as network ticks.
- Capture after each fixed step through a final system queuing `Commands::engine_task`. Current `apply_commands` applies world changes before executing those tasks.
- Use tracked changes to find candidates. Maintain per-client acknowledged baselines, explicit component removals, despawn tombstones and periodic full resynchronization.
- Store a bounded 128-tick client ring containing tick, input sequence, owned predicted components, deterministic RNG state and explicitly opted-in simulation resources.
- On correction, install authoritative state for tick T and replay subsequent inputs through shared simulation functions. Suppress duplicate audio, particles, network sends and irreversible events.
- Keep remote interpolation two to three snapshots behind. Smooth presentation errors separately from authoritative simulation state.
- A missing baseline or expired history triggers full resynchronization. Avoid extending S3 editor snapshots into a general rollback mechanism.
- Each room owns an independent headless engine/world and replication state. Resolve scene names against a trusted local catalog. Separate graphical scene decoration from shared simulation content.

### Untrusted packet limits

Initial configurable limits, to be tuned under load.

| Limit | Initial value |
|---|---:|
| UDP datagram | 1,200 bytes |
| TCP/WebSocket message | 64 KiB |
| Reassembled full snapshot | 2 MiB |
| Concurrent reassemblies per peer | 2, expiring after 5 seconds |
| Input acceptance window | 8 ticks late through 4 ticks ahead |
| Receive rate | 120 messages/s, 128 KiB/s per peer |
| Queued outbound data | 256 KiB per peer |
| Initial handshake timeout | 5 seconds |

Validate lengths before allocation, checked arithmetic, enum values, finite floats, ownership, sequence windows, component counts and schema compatibility. Decode into temporary state before committing.

Validate WebSocket origins, disable compression, rate-limit handshakes and bound total connections. Require UDP address validation before large replies. [OWASP WebSocket guidance](https://cheatsheetseries.owasp.org/cheatsheets/WebSocket_Security_Cheat_Sheet.html).

Clients submit inputs only. Sessions without encrypted authenticated transport are unsuitable for hostile public networks. Do not transmit credentials or trust session IDs as proof of identity.

## 5. JIT and AOT

| Milestone | Decision |
|---|---|
| J0.3 | Export resolved import descriptors in module order, retaining indexed host dispatch |
| J4.1 | Close as superseded by whole-module fallback, reopen if measurements justify it |
| J4.2 | Implement bounded in-memory native code reuse and persistent verified bytecode caching |
| J4.3 | Implement optional trusted build-time AOT, initially Linux x86-64 |

`Imports::names()` already exports signatures in name order. J0.3 needs the module's resolved order and import indices. Keep `RunCx::call_host` and existing thunks. Test every `script_demo` import. Keep `efevm` safe Rust.

All opcodes are already lowered. Per-function fallback complicates direct calls, indirect calls, budget accounting and suspended fiber re-entry. Measure the frequency of `MAX_JIT_REGISTERS` failures first.

**Reject loading executable cache entries from writable user directories.** A self-stored hash detects accidental corruption. Anyone able to replace native code can replace its hash. Shared-library constructors can execute before the loader returns. [Linux `dlopen` semantics](https://man7.org/linux/man-pages/man3/dlopen.3.html).

- Cache `Arc<JitCode>` in memory with the verified `Module` identity. Current `JitBackend::run` checks pointer equality with the compiled module.
- Persist `.efvm` plus source dependencies and verification metadata. Recompile native code after a process restart.
- Native cache identity includes module digest, VM/helper ABI, compiler version, target, CPU features, optimization flags and relevant limits.
- AOT uses Cranelift object emission and links trusted first-party artifacts into the application at build time. Keep a versioned C-compatible helper ABI and generated module-to-entry mapping.
- Validate symbols and relocations during the build. Preserve fuel, bounds checks, traps, import resolution, memory growth and suspension semantics.
- User-installed mods remain interpreted by default. Preserve `Grant::jit`. Web remains interpreted. Native AOT artifacts are never imported through `.efmod`.
- Test changed bytes, damaged cache, mismatched ABI, interpreter/JIT/AOT equivalence and suspended fibers.

This changes J4.2's acceptance criterion. Cross-process native cache hits without recompilation are deliberately excluded. The complexity and trust cost exceed the demonstrated startup benefit.

## 6. Six-agent implementation plan

Assign persistent ownership before creating worktrees. **Agent A alone merges workspace manifests, `Cargo.lock`, core public exports and CI workflow changes.** Other agents submit dependency requirements and isolated test scripts.

| Agent | Owned files |
|---|---|
| A | Workspace integration, core lifecycle/configuration, feature gates, build scripts, CI |
| B | Platform crate, extracted pool, native/web host adapters |
| C | Storage plugin, scene/prefab modules, scripting load/cache, web templates, PWA tooling |
| D | Büke, efescript, efa, efemod, VM tooling and hardening |
| E | Multiplayer/protocol crates, side macros, network example |
| F | UI fallback, Draw2D upload implementation, JIT in subsequent waves |

Transfer specific file ownership between waves explicitly. Avoid concurrent edits to `engine.rs`, `core/macros/src/lib.rs`, `scripting/mod.rs` and `templates/web/main.js`.

### Wave 0 — Contracts and mechanical splits

- **A:** Establish platform dependency, split `engine.rs`, baseline feature matrix and assign module exports.
- **B:** Implement API skeleton, fake stores, clock and completion queue contract tests.
- **C:** Split scene codec/snapshot/restart modules and remove scene/prefab circular imports.
- **D:** Inventory portable VM tests and publish Büke analysis requirements.
- **E:** Specify protocol vectors, replication schema and deterministic simulated transport.
- **F:** Record fallback UI pixel/performance baselines and JIT compile-time measurements.

**Acceptance:** Existing native tests and threaded wasm checks retain baseline behavior. New contract tests pass. Run `graphify --update` and inspect cycles and oversized modules.

### Wave 1 — Platform and foundation

- **A+B:** Migrate clocks, worker pool, host operations and core initialization. A owns core call sites.
- **C:** Implement P2.2 manifest preload and active-build handshaking against B's filesystem contracts.
- **D:** Complete E1.8 browser execution and E6.4 Büke LSP.
- **E:** Implement M2 codec and baseline tests independently of engine integration.
- **F:** F4 image opacity regression, shaped-text LRU, RTL cluster caret and 1,000-row benchmark.

**Acceptance:** Real threaded wasm boots without main-thread waits. Native and browser store fixtures match. VM browser tests, LSP reload tests and SDL software pixel tests pass.

### Wave 2 — Content, persistence and headless builds

- **A:** M0 feature isolation, logical window/input separation, server example and dependency-tree checks.
- **B:** OPFS worker, IndexedDB fallback, atomic writes, failure recovery and runtime plugin migration.
- **C:** P2.3, P3.1–P3.4, overlay saves, imported mods, cache hydration and P5.2 resource bridge.
- **D:** E9.1–E9.2 strict lint migration and parser fuzz targets.
- **E:** M1 side macros and M2 world integration after A's feature contract lands.
- **F:** F4 subrectangle atlas uploads, premultiplied blending and `GpuView` via existing `GpuPrepare` and GPU attachment hooks. SDL retains a documented placeholder.

**Acceptance:** Server builds without SDL/wgpu. Native and offline web load equivalent content. Saves and imported mods survive restart and update. Replicated worlds agree for 1,000 randomized ticks.

### Wave 3 — Shipping and networking

- **A:** E9.3–E9.4 core lints and blocking CI. Integrate the platform boundary checks.
- **B:** P5.3 real-engine browser harness, storage failure injection and simultaneous-tab updates.
- **C:** P4.1–P4.2 `.efproj`, branded icons, manifest generation and both build frontends. Share export logic with the active in-game editor workflow.
- **D:** E9.5–E9.6 benchmarks, Miri, nextest, cargo-deny and sustained fuzzing.
- **E:** M3–M4 TCP, UDP, join/leave, tick synchronization and validated inputs.
- **F:** J0.3, J4.1 decision documentation and J4.2 bounded code reuse.

**Acceptance:** Two clients join a headless server. Package corruption and malformed network inputs fail cleanly. Both web build paths produce matching content. Required lint jobs fail on deliberate violations.

### Wave 4 — Prediction, browser multiplayer and AOT

- **A:** Integration matrix and release gates.
- **B:** Native WebSocket server adapter and browser client integration with E's transport interface.
- **C:** M6 room-specific scene catalogs and PWA migration/recovery tests.
- **D:** Network decoder fuzzing and cross-backend scripting differential tests.
- **E:** M5–M7 prediction, reconciliation, interpolation, rooms, bandwidth and bot benchmarking.
- **F:** J4.3 trusted Linux AOT prototype and equivalence suite.

**Acceptance:** Test 150 ms latency and 5% loss, correction convergence, two isolated rooms, 50 bots at the declared fixed rate on one CPU core, browser-to-native connectivity and AOT equivalence.

## 7. Highest risks and verification limits

1. **Main-thread blocking.** Existing `JobHandle::join` still performs a blocking receive on wasm. Remove that path before introducing storage requests.
2. **Version mixing.** Fix manifest consistency, activation and multi-tab cache lifetime before moving required content outside wasm.
3. **Feature leakage.** Server-only CI must inspect the actual example dependency graph and run a simulation.
4. **Rollback divergence.** Thread-count determinism does not establish cross-platform floating-point determinism. Retain authoritative correction.
5. **Native code trust.** Keep writable storage outside the executable-code trust boundary.
6. **Worktree collisions.** Freeze shared interfaces early, serialize mechanical formatting and run graph checks after each structural wave.

Headless Linux can verify simulation, protocol limits, storage contracts, SDL software rendering, Linux JIT/AOT and most Firefox PWA behavior. Firefox is available in this environment. Chromium was not found on `PATH`.

Real installation prompts, Safari/iOS, notch layouts, wake-lock behavior, OS file associations, device storage pressure, physical GPU rendering, Windows/macOS linkage and ARM64 JIT require additional environments.

**Release priority:** platform correctness → offline content and durable saves → server feature isolation → authoritative multiplayer → prediction → optional AOT. Keep the second language, executable disk cache and per-function JIT fallback off the critical path.