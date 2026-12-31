# Web template

Page shell used by `scripts/web.sh` to publish an example as a wasm web app.

## Files

- `index.html`: the page. A full-window `#stage` holds `<canvas id="canvas">` (the id the engine
  looks up), a fullscreen button, a notice area and the loading / click-to-start / error panels.
  Dark background, no page scroll, `touch-action: none`, context menu blocked on the canvas.
  `<div id="ui">` follows the canvas: the layer `efeengine-ui` builds its widgets in (see below).
- `variant.js`: which wasm package runs (`pkg/mt` with threads, `pkg/st` without) and loading it.
- `pwa.js`: service worker, install, update, wake lock. `embed.js`, `host.js`: inside a frame.
- `main.js`: drives start-up (a `CONFIG` object at the top holds the switches):
  1. environment checks (WebAssembly, WebGPU / WebGL2, a package that can run),
  2. downloads `pkg/<mt|st>/{{CRATE}}_bg.wasm` and instantiates it through the wasm-bindgen glue,
     One progress bar covers this download and the startup content (below), in bytes,
  3. optional "Click to start" overlay, then `__engine_start({ wasmJsPath, ... })`,
  4. error screens, fullscreen, pause on hidden tab.
- `mods.js`: for games that take mods (`efeengine-storage` `add_mods`): the "Add mod" button, drag
  and drop and the `launchQueue` of the installed app, all into `efeImportMod` (docs/STORAGE.md). A
  build with packages in `mods/` gets the `.efmod` `file_handlers` entry in its manifest.
- `audio-worklet.js`: the `AudioWorkletProcessor` (`efe-ring-player`) of `efeengine-audio`'s web backend; loaded with `audioWorklet.addModule` next to the page, unused by games without audio.
- `sw.js`: the one service worker: offline cache, delta updates and COOP/COEP (see "PWA" and
  "COOP / COEP"). No third-party code.
- `isolation.js`: why a page is not isolated, and the switch to the fallback worker.
- `coi-serviceworker.min.js`: the fallback worker, third party (coi-serviceworker, MIT, unmodified;
  `coi-serviceworker.LICENSE.txt`). See "COOP / COEP". Only its worker half is used.
- `manifest.webmanifest`, `icons/`: web app manifest and placeholder icons.
- `embed.html`: documented iframe snippet for portals (not needed by the game itself).
- `favicon.ico`
- `_headers`: isolation, embedding and `no-cache` headers in Netlify / Cloudflare Pages format.

## Switches (top of `main.js`, or `data-*` on `<body>`)

| `CONFIG` key | default | `<body>` attribute | meaning |
|---|---|---|---|
| `clickToStart` | `true` | `data-click-to-start="off"` | wait for a click before `__engine_start`; the click focuses the canvas and grants the user activation audio, pointer lock and fullscreen need |
| `fullscreenButton` | `true` | `data-fullscreen-button="off"` | fullscreen button (always hidden if the browser has no Fullscreen API; it and the Install button step aside while a button of the game is under them) |
| `fullscreenShortcut` | `"Alt+Enter"` | | `""` disables it |
| `pauseWhenHidden` | `true` | `data-pause-hidden="off"` | send `Message::Stop` / `Message::Start` on `visibilitychange` |
| `serviceWorker` | `true` | `data-sw="off"` | register `sw.js` (offline, updates, COOP/COEP) |
| `hostOrigins` | `[]` | `data-host-origin="https://..."` | pages that may pause and mute the game in a frame (docs/WEB_EMBEDDING.md) |
| `coiFallback` | `true` | `data-coi-fallback="off"` | use `coi-serviceworker.min.js` when `sw.js` cannot install |

The engine start-up config (`threads`, `canvasId`, `uiLayerId`, `graphicsBackend`, ...) is `ENGINE_CONFIG`.

## UI layer (`#ui`)

`<div id="ui">` (CSS in `index.html`: `position: absolute; inset: 0; pointer-events: none`) sits
above the canvas and below the loading / error panels. The `efeengine-ui` web backend puts one
element per widget in it, adds `<style id="efui-base">` and `<style id="efui-theme">` to `<head>`
and marks the element `data-efui-layer` (the engine ignores key events from inside it). The id
comes from `uiLayerId` in `ENGINE_CONFIG` (default `"ui"`); when the page has no such element the
backend creates it inside the canvas's parent. Games without UI can drop the element. To restyle
the widgets from the page, use `!important` (node styles are inline) and note that the engine's
`<style>` elements are appended to `<head>` at start-up, after your `<link>`s; see
`docs/ui/API.md` section 12. The canvas rule is `#canvas`, so image widgets (canvases of
their own) are not stretched.

## More windows

`Engine::create_window(WindowDesc::new("Map").web_element("#sidebar"))` mounts another engine window as a canvas inside the page
element matching the selector (`web_canvas(sel)` uses an existing `<canvas>`, the default puts a box in `<body>`). The element must
exist when the window is created, so a game that does this ships its own page: put it in `examples/<name>/web/index.html` (files
there override this template's) and add the host element, see `examples/multi_window/web/index.html` (`#sidebar` with `#map-box`).
The window's size follows the element's CSS size; the window's UI layer is created next to its canvas. `WindowDesc::web_popup()` opens a separate browser window via `popup.html` + `popup.js` (WebGPU only; `OffscreenCanvas` transfer, no UI layers yet). `docs/MULTI_WINDOW.md`, `docs/WEB_POPUP_PLAN.md`.

## Behaviour notes

- Not cross-origin isolated: the page runs the `pkg/st` package. A build with only `pkg/mt`
  cannot (shared memory), and stops with an error screen that names the headers to send (or says
  why the service worker could not add them).
- No WebGPU: the engine falls back to WebGL2 (`graphicsBackend` `auto`/`webgpu`), shown as a
  notice. With neither WebGPU nor WebGL2 (or `webgl` requested without WebGL2) an error screen is shown.
- Errors: wasm fetch / compile failure, `window.onerror`, `unhandledrejection` and Rust panics
  (`console_error_panic_hook` writes "panicked at ..." to `console.error`, which is surfaced)
  all replace the page with an error screen. Errors inside pool workers only reach the console.
- Hidden tab: browsers stop `requestAnimationFrame`, and the engine clamps the first frame delta
  (`MAX_DELTA` 0.25 s) and releases held keys on blur. Sending Stop/Start through the existing
  exported `send_message` (no engine change) freezes game time cleanly. Start is only sent for a Stop
  this page sent.
- Canvas size: CSS 100% of `#stage`; the engine sets the drawing buffer to
  `clientWidth/Height * devicePixelRatio` itself. Do not set `width`/`height` attributes.

## Placeholders

Substituted when the site is assembled (UTF-8 files only):

- `{{CRATE}}`: Rust lib name (package name with `-` replaced by `_`).
- `{{TITLE}}`: page title (the example name; an `.efproj` replaces it with its `Name`).

## Per-example overrides

Any file in `examples/<example>/web/` is copied over the substituted template
into `dist/<example>/` (overrides win; a `pkg` directory there is ignored).
Placeholders are not substituted in override files. If the directory does not
exist the template is used as is.

## Game content

The web build copies `examples/<example>/{assets,scenes,prefabs}/` (without dot files and `*.py`)
into `dist/<example>/` and assembles `scripts/*.efa` into `scripts/*.efvm` (only program roots:
files that another script `use`s are part of that module). All of it is in `asset-manifest.json`,
so it is precached. The engine does not read these files on the web yet (docs/PWA_PLAN.md P2.2).

`cargo xtask` exports the API index first and fails on a script that does not assemble against it.
`scripts/web.py` uses the index only if an earlier export left it in `target/efapi/`, and does not
assemble `; needs-mod:` scripts.

## Build, serve, publish

From the repo root (needs nightly with `rust-src` and the `wasm32-unknown-unknown`
target, plus `wasm-bindgen-cli` matching the version in `Cargo.lock`):

    ./build.py build <example> web [--release]   (python build.py on Windows)
    scripts/web.sh build <example> [--release]   # same thing, directly
    scripts/web.sh serve <example> [--release] [--port N]   # default 8080
    scripts/web.sh dist  <example>                          # release build, publish-ready

Output goes to `dist/<example>/` (gitignored). Set `WASM_BINDGEN` to use a
specific wasm-bindgen binary.

## Startup content (`boot.js`)

Before `__engine_start` the page downloads `scenes/`, `prefabs/`, `scripts/*.efvm` and
`mods/*.efmod` (6 at a time, checked against the manifest hashes, 64 MB budget:
`data-boot-budget="128"` in MB) and sets `window.__efeBoot`.

The progress bar's total comes from `sizes` in `asset-manifest.json` (`bootProgress`): the wasm
package plus these files, `assets/` excluded. It does not go back when the second package is tried.
Without sizes the bar is indeterminate and shows the bytes loaded (a build without startup content
falls back to the wasm's Content-Length). The object:

| Member | Meaning |
|---|---|
| `version` | `1` |
| `build` | `build_hash`, or `null` when there is no `asset-manifest.json` |
| `offlineBundle` | `true` when the service worker confirmed a complete offline copy of this build at boot |
| `manifest` | `{ path: sha256 }` of every file of the build, or `null` |
| `take()` | `Map<path, Uint8Array>` of the preloaded files, once; `null` afterwards |

`offlineBundle` is `false` on the very first visit to a host that already sends COOP/COEP (the
worker does not control the page yet). For a game that uses
`efeengine-storage` (or exports `efeNeedsPlatform`, or with `<body data-platform="on">`), `main.js` then calls
`efePlatformBoot` with these files as `preloaded`, and `efeStorageLoad`, before `__engine_start`; the
resulting capabilities are in `window.__efePlatform` (docs/STORAGE.md).

## PWA checks

`xtask/pwa-e2e` runs the install, offline, update and two-tab checks in Chromium and Firefox
against a server without COOP/COEP (Playwright; Firefox needs a display for WebGL):

    cargo xtask build coin_dash web --release
    cd xtask/pwa-e2e && npm install
    node --test boot.test.mjs
    xvfb-run -a -s "-screen 0 1280x800x24 +extension GLX" node run.mjs coin_dash --headed

## PWA: offline and updates

The web build writes `asset-manifest.json` (SHA-256 and size of every served file; not the two
workers, itself or `_headers`) and stamps its `build_hash` into `sw.js`. `sw.js` caches those files in
`efe-app:<scope>:<build_hash>`, of the two wasm packages only the one the page asked for
(`{type: "efe-variant"}`); an update downloads only changed files, then waits. The page shows
"Update available" and switches on "Reload" (or after all its tabs are closed).

A page keeps the build it was loaded from, its `asset-manifest.json` included, until it reloads.
When one tab applies an update, that tab reloads; other tabs keep running on the old cache and show
the same "Reload" toast. An old cache is deleted once no open page reads from it (checked when a
worker activates and when a page reports in).

While developing: after a rebuild, a normal reload still shows the cached version until you press
"Reload" in the toast. Use `data-sw="off"`, or DevTools "Update on reload".

Hand editing a file in `dist/` breaks its hash and the next install; rebuild instead.

`window.__efePwa` lets a game drive the page from its own UI:

| Method | Meaning |
|---|---|
| `canInstall()` / `isInstallable()`, `install()` | install prompt (Chromium) |
| `hasUpdate()`, `applyUpdate()` | a waiting service-worker update, or one another tab applied |
| `offlineBundle()`, `buildHash()` | a complete offline copy of this page's build is active; its `build_hash` (`null` without a manifest) |
| `displayMode()` | `"fullscreen"`, `"standalone"`, `"minimal-ui"` or `"browser"` |
| `isStandalone()` | running as an installed app |
| `lockOrientation(mode)`, `unlockOrientation()` | `screen.orientation`; resolve / return `false` when unsupported or refused |
| `enableWakeLock(bool)` | screen wake lock: on by default, taken at the first interaction, retaken when the page is visible again |

Events on `window`: `efepwachange` (install / update) and `efe:pwa-state` (`detail`: `installable`,
`displayMode`, `standalone`). The engine has no wasm bridge to these yet.

`#ui` and the UI layers in it keep out of the safe-area insets (notch, home indicator). To brand a game, add a `<Pwa>` section to
`examples/<example>/*.efproj` (`docs/PROJECT_FILE.md`), or put `manifest.webmanifest` and
`icons/*.png` in `examples/<example>/web/` (these win). An example that overrides `index.html` must add the
manifest / apple-touch-icon links and the `#pwa-install` / `#pwa-update` elements itself.

## COOP / COEP

The engine's thread pool needs `SharedArrayBuffer`, so every response should carry

    Cross-Origin-Opener-Policy: same-origin
    Cross-Origin-Embedder-Policy: require-corp

and, for frames and portals, `Document-Isolation-Policy`, `Cross-Origin-Resource-Policy:
cross-origin` and `Content-Security-Policy: frame-ancestors *` (what that allows:
docs/WEB_EMBEDDING.md).

- Local: `scripts/serve.py` (used by `scripts/web.sh serve`) does this.
- Netlify / Cloudflare Pages: `_headers` is picked up automatically.
- Hosts without custom headers (GitHub Pages): `sw.js` serves same-origin responses with the
  headers. `main.js` waits for the first install and reloads the page once (needs https or
  localhost).
- Without any of this the page runs without threads (or shows the isolation error, without `pkg/st`).

### Fallback worker

`sw.js` installs only when every file of `asset-manifest.json` downloads and matches its hash. With a
file missing or rewritten by the host, no manifest or a full quota it never becomes active, so
nothing adds the headers. Then, if the page is not isolated (secure context) and the scope has no
active worker, `main.js` registers `coi-serviceworker.min.js`, which only adds headers, and reloads
once per session. The console has one warning with the reason `sw.js` failed; if both fail, the error
screen names both. No offline support under it, and `offlineBundle()` stays `false`.

`sw.js` is tried again on every load. Once it installs it waits, and takes over when every tab of
the game has been closed; from that visit offline works. There is no "Update available" prompt, and
the page does not send `SKIP_WAITING`: Chromium sometimes keeps the fallback active under an open
page anyway, and the next reload then hangs. A working `sw.js` is never replaced: a broken update of
an installed game leaves the old version running.

The fallback sends `Cross-Origin-Embedder-Policy: credentialless` to Chromium and Firefox and
`require-corp` elsewhere; `sw.js` and `_headers` always send `require-corp`. With a `pkg/st`
package a worker that takes more than 20 seconds is not waited for.

In a frame it is only used when the top page is same-origin and isolated: under a page that is not
isolated no worker can isolate the frame.

## Embedding in an iframe

`docs/WEB_EMBEDDING.md`: the snippet, what differs in a frame, the host page API and the headers.
