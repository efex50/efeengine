# Progressive Web App (PWA) plan

> Status: **P1, P2.1–P2.3, P3, P4.1, P5.1, P5.2 (page side) and P5.3 built** (2026-12-25); P4.2 is done in `xtask` only (the editor is work in progress), and P2's _done when_ is not met (the examples still embed textures and sounds). P1's _done when_ is not fully verified (see the note under Phase P1). Covers making `efeengine` web builds installable as offline-capable PWAs, storing assets/scenes/prefabs/scripts/mods/saves, and delivering atomic delta updates.

`efeengine` already builds games to `wasm32-unknown-unknown` with WebGPU/WebGL2, Web Workers (`SharedArrayBuffer`), and a static `dist/<example>/` output (`scripts/web.py`, `xtask/src/web.rs`, `templates/web/`). This plan turns that web target into a full PWA target where games install like native apps, boot offline, store game content outside the `.wasm` binary, persist player saves/mods, and update cleanly.

---

## Current state (codebase audit)

_Audit of 2026-11-24, before Phase P1; the first two rows are addressed by P1._

| Area | Current state | Gap for PWA |
|---|---|---|
| **Web shell & build** | `templates/web/index.html`, `templates/web/main.js`, `scripts/web.py`, `xtask/src/web.rs` assemble `dist/<example>/`. | No `manifest.webmanifest`, no app icons (`192×192`, `512×512`, maskable, `apple-touch-icon`), no `beforeinstallprompt` install UX, no update prompt. |
| **Service Worker & COOP/COEP** | `templates/web/coi-sw.js` injects COOP/COEP/CORP headers on static hosts without `_headers`. | Only **one** Service Worker can control a scope. Offline caching must be merged into a single `sw.js`, and every cached `Response` served offline must retain COOP/COEP/CORP headers so `crossOriginIsolated` and `SharedArrayBuffer` (Web Worker pool + AudioWorklet) keep working offline. |
| **Assets (textures, audio, fonts)** | Embedded at compile time via `include_bytes!` (`examples/coin_dash`, `examples/audio_demo`). | Works offline inside `.wasm`, but bloats `.wasm` size/compile time and prevents independent caching, streaming, or delta updates. |
| **Scenes & prefabs** | `crates/core/src/engine/scene.rs` (`load_scene_str`, `load_scene_file`, `save_scene`) and `crates/core/src/engine/prefab.rs` (`Prefab::from_ron`, `register_prefab`, `set_prefab_dir`). | In-memory RON parsing works on `wasm32`, but file/dir loading uses `std::fs` directly; no cross-platform asset/storage layer exists. |
| **Scripts & mods** | `xtask/src/web.rs` packs `.efmod` into `dist/<example>/mods/`; `efa` supports in-memory `BytesSource`; `ScriptCache` (`crates/core/src/engine/scripting/cache.rs`) disables disk cache on `wasm`. | No web `.efmod` fetcher/loader yet (`examples/coin_dash_mods/src/lib.rs`); `.efa` scripts are embedded via `include_str!` and recompiled on every page load. |
| **Project file** | `crates/project/src/format.rs` (`.efproj`) tracks `<Scene>` and `<Mod>` items. | No `<Pwa>` metadata (name, icons, display mode, colors, orientation) or `<Asset>` / `<Prefab>` items. |

---

## Storage architecture

Browser storage is split into **two tiers** behind a cross-platform abstraction in `efeengine-core`:

### Tier 1: Immutable game bundle — Cache Storage API (managed by `sw.js`)
Everything shipped as part of a game build:
- **App shell:** `index.html`, `main.js`, `pkg/<crate>.js`, `pkg/<crate>_bg.wasm`, `audio-worklet.js`, `manifest.webmanifest`, icons.
- **Game content:** `assets/*` (PNG, Opus/Vorbis, fonts), `scenes/*.ron`, `prefabs/*.ron`, precompiled `scripts/*.efvm`, and bundled `mods/*.efmod`.
- Precompile `.efa` → `.efvm` at web-build time (`xtask` / `web.py`) so cold starts load verified bytecode directly instead of running the assembler in the browser.

### Tier 2: Mutable player & mod data — OPFS (Origin Private File System, IndexedDB fallback)
Everything created or changed at runtime:
- **Player saves & settings:** `saves/*.ron`, `settings.ron`.
- **User-installed mods:** `.efmod` files imported via file picker, drag-and-drop, or PWA `file_handlers` → stored in OPFS `mods/` and loaded through `Engine::load_package`.
- **User-edited scenes/prefabs:** web level editor / in-game editor saves written to OPFS overlays.
- **Optional wasm `ScriptCache`:** compiled `.efvm` cache for user-loaded `.efa` mods.
- Call `navigator.storage.persist()` on first launch/install so the browser does not evict cached assets or saves under storage pressure. Inside Web Workers, OPFS `FileSystemSyncAccessHandle` supports fast synchronous binary I/O.

### Engine abstraction (`AssetStore` + `UserStorage`)
- **`AssetStore` (read-only bundle):**
  - Native: reads from the project directory (or a packed archive).
  - Web: boot loader reads `asset-manifest.json` (served from Cache API when offline), preloads lightweight data (`scenes/`, `prefabs/`, `scripts/`, `mods/`) into memory before `__engine_start`, and streams heavy assets (textures, audio) asynchronously on demand via `wasm_bindgen_futures::spawn_local`.
- **`UserStorage` (read/write player data):**
  - Native: OS app-data directory.
  - Web: async/command-based OPFS (or IndexedDB fallback) bridge (`read`, `write`, `delete`, `list`).

---

## How game updates work

Updates use **content-hashed delta caching** so only changed files download, active sessions never see half-updated assets, and player saves stay untouched:

1. **Build time (`cargo xtask dist <game>` / `scripts/web.py dist <game>`):**
   - Hash every file in `dist/<game>/` and emit `asset-manifest.json`:
     ```json
     {
       "build_hash": "a9f3c1e2…",
       "files": {
         "index.html": "11ab...",
         "pkg/coin_dash_bg.wasm": "7f2d...",
         "assets/tiles.png": "9c01...",
         "scenes/level_1.ron": "4e88..."
       }
     }
     ```
   - Stamp `const BUILD_HASH = "a9f3c1e2";` into `sw.js` so `sw.js` changes byte-for-byte on each release.
2. **Background download (delta):**
   - On launch (or `registration.update()`), the browser checks `sw.js`. When it differs, the browser runs the new SW's `install` handler in the background while the player keeps playing the current version.
   - The new SW fetches `asset-manifest.json`, diffs hashes against the existing Cache Storage, and downloads **only files whose hash changed** (reusing unchanged textures, audio, scenes, and prefabs).
   - If the network drops mid-download, `install` fails cleanly and the old version keeps working offline.
3. **Atomic switch:**
   - The new SW stays in the `waiting` state (never force-calling `skipWaiting()` mid-game, which would risk old `.js` glue loading a mismatched new `.wasm` or scene format).
   - `main.js` listens for `updatefound` and surfaces an **"Update available — Reload"** action. Without it, the next launch or reload of the page applies the downloaded update before the game starts (`applyAtLaunch` in `pwa.js`); an open page looks for a new build every hour.
   - On confirmation, `main.js` posts `SKIP_WAITING` → the new SW activates, deletes obsolete hashes from Cache Storage, and `controllerchange` triggers `location.reload()`.
4. **Saves & mods preserved:**
   - Updates only touch Cache Storage; OPFS / IndexedDB (saves, settings, user `.efmod`s) are never cleared. Existing `SCENE_FORMAT`, `PREFAB_FORMAT`, and `.efapi` hashes catch format/API mismatches cleanly.
5. **Required headers (`templates/web/_headers`):**
   - Set `Cache-Control: no-cache` on `sw.js` and `asset-manifest.json` so browsers/CDNs detect new builds immediately.
   - Re-attach `Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Embedder-Policy: require-corp`, and `Cross-Origin-Resource-Policy: same-origin` on cached responses served by `sw.js`.

---

## Roadmap

Tags: **[W]** web (JS/WASM/build) · **[S]** shared (native + web).

### Phase P1: Installable PWA shell & unified Service Worker

Goal: any `efeengine` web build installs as a standalone PWA in Chrome, Edge, and Safari and launches offline with `SharedArrayBuffer` enabled.

- [x] **P1.1 [W] Web App Manifest & icons.** Add `templates/web/manifest.webmanifest` (`name`, `short_name`, `start_url: "./"`, no `id`: a relative one resolves against the origin and makes all games of a site one app; `scope: "./"`, `display: "fullscreen"`, `background_color`, `theme_color`, `icons` at `192×192`, `512×512`, and `maskable`) plus default placeholder icons and iOS meta tags (`apple-mobile-web-app-capable`, `apple-touch-icon`) in `templates/web/index.html`. _Done: `templates/web/manifest.webmanifest` (`name` / `short_name` = the example name), placeholder PNGs in `templates/web/icons/` (192, 512, maskable 512, Apple 180), manifest, theme-color and iOS tags plus the install button and update toast in `index.html`._
- [x] **P1.2 [W] Unified Service Worker (`sw.js`).** Evolve `templates/web/coi-sw.js` into `templates/web/sw.js`: precache the app shell and `asset-manifest.json` entries into versioned Cache Storage, perform hash-diff delta updates on `install`, prune stale entries on `activate`, and attach COOP/COEP/CORP headers to every same-origin response (both network and cache hits). Update `templates/web/_headers` with `Cache-Control: no-cache` for `sw.js` and `asset-manifest.json`. _Done: `templates/web/sw.js` replaces `coi-sw.js`; cache `efe-app-<BUILD_HASH>`, reuse by path + hash, downloads verified against the manifest, only this scope's caches pruned (several games can share an origin), isolation headers on cache hits and network responses. `_headers` has the `no-cache` rules._
- [x] **P1.3 [W] Build-time `asset-manifest.json`.** Update `xtask/src/web.rs` and `scripts/web.py` to hash all emitted files in `dist/<example>/`, write `asset-manifest.json`, and stamp `BUILD_HASH` into `sw.js`. _Done: `xtask/src/pwa.rs` (unit tests) and `finalize_pwa` in `scripts/web.py` give byte-identical output. `build_hash` = SHA-256 over `path\0hash\n` in path order; `sw.js`, `asset-manifest.json` and `_headers` (host configuration, not served) are not listed._
- [x] **P1.4 [W] Install & update UX in `main.js`.** Capture `beforeinstallprompt` (expose an install button and JS/WASM hook), listen for waiting SW updates (`updatefound`), and show an "Update available — Reload" prompt that sends `SKIP_WAITING` and reloads on `controllerchange`. _Done: `templates/web/main.js` registers `sw.js` (one reload when not cross-origin isolated), exposes `window.__efePwa` (`canInstall`, `install`, `hasUpdate`, `applyUpdate`; event `efepwachange`), and reloads once on `controllerchange` after an update. `data-sw="off"` disables the worker._
- _Done when:_ `coin_dash` passes browser PWA installability checks, installs as a standalone app, boots offline with `self.crossOriginIsolated === true`, and updates cleanly when a new build is deployed.
- _Verification so far (2026-12-04):_ headless Firefox 161 against a server without COOP/COEP headers and a stub wasm module: first install, isolation after one reload, waiting update, delta download (1 file, 13 reused), apply, offline reload with `crossOriginIsolated`. **Not** checked: a real engine build (Web Workers, AudioWorklet offline), Chrome / Safari, installability and the install button (`beforeinstallprompt` is Chromium only). `examples/multi_window/web/index.html` overrides the page and still lacks the manifest link and PWA elements.

### Phase P2: External assets, scenes, prefabs & scripts in the PWA bundle

Goal: ship game content as separate cached files instead of embedding everything with `include_bytes!` / `include_str!`.

- [x] **P2.1 [W] Package & precompile content into `dist/<example>/`.** Extend `xtask/src/web.rs` and `scripts/web.py` to copy `assets/`, `scenes/`, and `prefabs/` into `dist/<example>/`, and precompile `scripts/*.efa` → `scripts/*.efvm` alongside existing `mods/*.efmod` packing. _Done: `xtask/src/content.rs` (unit tests) and `copy_content` / `assemble_scripts` in `scripts/web.py`, before `asset-manifest.json`. Dot files and `*.py` are not copied. Only program roots are assembled (a `use`d file is part of its root's module). With the exported API index a script that does not assemble fails the build; without it, scripts that need it are skipped with a warning. `web.py` does not export the index itself (it uses `target/efapi/` if present) and skips `; needs-mod:` scripts that fail. Checked with `cargo xtask build coin_dash_scripts web`; `web.py` gave the same content bytes. The games do not load these files on the web yet (P2.2 / P2.3)._
- [x] **P2.2 [S] `AssetStore` in `efeengine-platform` (`crates/platform`, not `efeengine-core`).** Add a platform-agnostic read-only asset store (`get_bytes`, `get_str`, `list`): filesystem-backed on native; backed by `asset-manifest.json` + Cache API on web (preload small text/bytecode with progress bar during boot; stream heavy textures/audio asynchronously on demand). _Done: `AssetStore` in `crates/platform/src/fs/mod.rs`, web backend in `fs/web.rs` and `fs/pwa.rs`. The boot screen has one bar over the wasm download and the startup content (`bootProgress` in `templates/web/boot.js`), in bytes, with the sizes from `asset-manifest.json` (`sizes`, written by `xtask/src/pwa.rs` and `scripts/web.py`); it never goes back, and without sizes it shows only the bytes loaded. `assets/*` are not part of it: the game streams them later._
- [x] **P2.3 [S] Wire scenes, prefabs, and mods to `AssetStore`.** Load scenes and prefabs through `AssetStore` on both native and web, and update `examples/coin_dash_mods` so web loads bundled `mods/*.efmod`. _Done, outside `scene.rs` / `prefab.rs`: both read through `SceneFiles` (`crates/core/src/engine/scene_files.rs`), which `efeengine_storage::StoragePlugin` serves from the player's saved copies and then the `AssetStore`, natively and on the web (`crates/storage/tests/web/run.mjs` loads a bundled scene and prefab). Without the plugin, native builds read the file system and web builds get `Unsupported`; that stays, since core does not depend on the storage layer. On the web the file must be under `scenes/` or `prefabs/`: only those are loaded at boot, anything else is `NotReady`. `coin_dash_mods` adds its mods through `add_mods_with`, over the asset store._
- _Done when:_ a game with scenes, prefabs, textures, audio, and `.efvm`/`.efmod` scripts runs identically on native and in an offline installed PWA with zero `include_bytes!`.

### Phase P3: Persistent player storage (saves, settings, user mods & script cache)

Goal: installed PWA games persist player data and user-installed mods across restarts and game updates.

- [x] **P3.1 [W] Persistent storage request.** Request `navigator.storage.persist()` and show `navigator.storage.estimate()` in the debug menu. _Done, asking after the first save and not on first launch, on purpose: Firefox shows a permission prompt, which on first launch comes before the player has anything to keep and is easy to refuse for good, and Chromium decides silently from how much the site is used, which is nothing yet on a first visit. Until the first save only the game's own files are at risk, and those are downloaded again. `crates/storage/src/info.rs` asks; usage is in the debug menu._
- [x] **P3.2 [S] `UserStorage` API (OPFS on web, app-data on native).** Add a read/write storage API (`read`, `write`, `delete`, `list`) backed by OPFS on web (with IndexedDB fallback) and platform app-data on native. _Done: `UserStorage` trait in `crates/platform/src/fs/mod.rs`; OPFS in `crates/platform/src/fs/web.rs` and IndexedDB in `crates/platform/src/fs/browser.js`; the native backend is in `crates/platform/src/fs/native.rs`._
- [x] **P3.3 [W] User mod import & web scene saving.** Support importing `.efmod` files (file picker, drag-and-drop, PWA `file_handlers`) into OPFS `mods/`, and allow `save_scene` / `save_prefab` on web to write to OPFS overlays. _Done: `templates/web/mods.js` (`efeImportMod`: file picker, drop and launch queue; `file_handlers` in `xtask/src/branding.rs`); `save_scene`, `save_prefab` and `delete_overlay` in `crates/storage`, used on the web through `StoragePlugin`._
- [x] **P3.4 [W] Optional OPFS backend for `ScriptCache`.** Let `crates/core/src/engine/scripting/cache.rs` cache compiled `.efvm` modules for user-loaded `.efa` mods in OPFS on `wasm32`. _Done: `ScriptCache::use_store` in `crates/core/src/engine/scripting/cache.rs` takes the web `UserStorage`, prewarmed by `crates/storage` (commits f701793 and 604842a)._
- _Done when:_ a player save and a user-imported `.efmod` survive closing, reopening offline, and updating the installed PWA.

### Phase P4: Project integration (`.efproj`) & editor export

Goal: configure PWA metadata once in `.efproj` instead of editing HTML/JSON manually.

- [x] **P4.1 [S] `<Pwa>` section in `.efproj`.** Extend `crates/project/src/format.rs` with optional `<Pwa>` properties (`ShortName`, `Display`, `Orientation`, `ThemeColor`, `BackgroundColor`, `Icon`) and `<Prefab>` / `<Asset>` item groups. _Done: `Pwa` in `crates/project/src/pwa.rs` (`ShortName`, `Display`, `Orientation`, `ThemeColor`, `BackgroundColor`, `Icon`), read by `crates/project/src/format.rs`, which also reads the `Prefab` and `Asset` item groups._
- [x] **P4.2 [W] Automated manifest & icon generation.** Have `xtask web` generate `manifest.webmanifest`, HTML meta tags, and resized PNG icons (`192`, `512`, `maskable`, `180` Apple touch) from the single source icon in `.efproj`. _Done in `xtask` (`xtask/src/branding.rs`). The same from an `efe-editor` export is not built: the editor is work in progress by the owner's decision and gets no new features for now._
- _Done when:_ `cargo xtask dist <game>` produces a complete, branded, installable PWA from `.efproj`.

### Phase P5: Mobile & standalone PWA polish

Goal: make installed PWAs behave like native games on desktop and mobile.

- [x] **P5.1 [W] Safe areas & orientation.** Respect `env(safe-area-inset-*)` in `#ui` (`templates/web/index.html` already sets `viewport-fit=cover`) and optionally lock orientation (`screen.orientation.lock`) in fullscreen. _Done: `#ui` has the `env(safe-area-inset-*)` padding and `box-sizing: border-box`; because the backend's layers are absolutely positioned (padding does not move them), `#ui > .efui-layer` also gets the insets as margins. `window.__efePwa.lockOrientation(mode)` / `unlockOrientation()` resolve / return `false` instead of throwing; nothing locks by itself. Not checked on a device with a notch._
- [x] **P5.2 [W] Wake Lock & standalone state.** Acquire `navigator.wakeLock.request("screen")` during active play (re-acquiring on `visibilitychange`) and expose display-mode (`standalone`/`fullscreen`) and installability state to `Engine` so in-game UI can show or hide an "Install" button. _Done on the page side (`templates/web/main.js`): wake lock from the first interaction, retaken on `visibilitychange`, `enableWakeLock(bool)`; `displayMode()`, `isStandalone()`, `isInstallable()`; event `efe:pwa-state`. Checked with stubbed browser APIs in Node only. **Follow-up:** the wasm bridge that exposes this state to `Engine` / in-game UI._
- [x] **P5.3 [W] Automated PWA tests.** Extend the headless browser test setup to verify valid `manifest.webmanifest`, SW registration + precaching, offline reload with `crossOriginIsolated === true`, delta update activation, and OPFS save/load round-trip. _Done: `xtask/pwa-e2e/` has checks for the manifest, precache, offline reload with `crossOriginIsolated`, the delta update and the saved setting (`core.mjs`, `upgrade.mjs`, `saves.mjs`). Not run on 2026-12-25; it needs headless browsers, and CI has not run for this branch._
