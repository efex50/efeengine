# Web template

Page shell used by `scripts/web.sh` to publish an example as a wasm web app.

## Files

- `index.html`: the page. A full-window `#stage` holds `<canvas id="canvas">` (the id the engine
  looks up), a fullscreen button, a notice area and the loading / click-to-start / error panels.
  Dark background, no page scroll, `touch-action: none`, context menu blocked on the canvas.
  `<div id="ui">` follows the canvas: the layer `efeengine-ui` builds its widgets in (see below).
- `main.js`: drives start-up (a `CONFIG` object at the top holds the switches):
  1. environment checks (WebAssembly, WebGPU / WebGL2, cross-origin isolation),
  2. downloads `pkg/{{CRATE}}_bg.wasm` with a progress bar (Content-Length; indeterminate when
     it is missing or compressed) and instantiates it through the wasm-bindgen glue,
  3. optional "Click to start" overlay, then `__engine_start({ wasmJsPath, ... })`,
  4. error screens, fullscreen, pause on hidden tab.
- `audio-worklet.js`: the `AudioWorkletProcessor` (`efe-ring-player`) of `efeengine-audio`'s web backend; loaded with `audioWorklet.addModule` next to the page, unused by games without audio.
- `sw.js`: the one service worker: offline cache, delta updates and COOP/COEP (see "PWA" and
  "COOP / COEP"). No third-party code.
- `manifest.webmanifest`, `icons/`: web app manifest and placeholder icons.
- `embed.html`: documented iframe snippet for portals (not needed by the game itself).
- `favicon.ico`
- `_headers`: COOP/COEP/CORP and `no-cache` headers in Netlify / Cloudflare Pages format.

## Switches (top of `main.js`, or `data-*` on `<body>`)

| `CONFIG` key | default | `<body>` attribute | meaning |
|---|---|---|---|
| `clickToStart` | `true` | `data-click-to-start="off"` | wait for a click before `__engine_start`; the click focuses the canvas and grants the user activation audio, pointer lock and fullscreen need |
| `fullscreenButton` | `true` | `data-fullscreen-button="off"` | fullscreen button (always hidden if the browser has no Fullscreen API) |
| `fullscreenShortcut` | `"Alt+Enter"` | | `""` disables it |
| `pauseWhenHidden` | `true` | `data-pause-hidden="off"` | send `Message::Stop` / `Message::Start` on `visibilitychange` |
| `serviceWorker` | `true` | `data-sw="off"` | register `sw.js` (offline, updates, COOP/COEP) |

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
The window's size follows the element's CSS size; the window's UI layer is created next to its canvas. `docs/MULTI_WINDOW.md`.

## Behaviour notes

- Not cross-origin isolated: the engine still runs, with a thread pool of size 1
  (`docs/THREADING.md`); the page shows a notice. If the shared-memory wasm cannot be
  instantiated at all, the error screen says so and points at the headers.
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
- `{{TITLE}}`: page title (the example name).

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

## PWA: offline and updates

The web build writes `asset-manifest.json` (SHA-256 of every served file; not `sw.js`, itself or
`_headers`) and stamps its `build_hash` into `sw.js`. `sw.js` caches those files in
`efe-app-<build_hash>`; an update downloads only changed files, then waits. The page shows "Update
available" and switches on "Reload" (or after all its tabs are closed).

While developing: after a rebuild, a normal reload still shows the cached version until you press
"Reload" in the toast. Use `data-sw="off"`, or DevTools "Update on reload".

Hand editing a file in `dist/` breaks its hash and the next install; rebuild instead.

`window.__efePwa` lets a game drive the page from its own UI:

| Method | Meaning |
|---|---|
| `canInstall()` / `isInstallable()`, `install()` | install prompt (Chromium) |
| `hasUpdate()`, `applyUpdate()` | waiting service-worker update |
| `displayMode()` | `"fullscreen"`, `"standalone"`, `"minimal-ui"` or `"browser"` |
| `isStandalone()` | running as an installed app |
| `lockOrientation(mode)`, `unlockOrientation()` | `screen.orientation`; resolve / return `false` when unsupported or refused |
| `enableWakeLock(bool)` | screen wake lock: on by default, taken at the first interaction, retaken when the page is visible again |

Events on `window`: `efepwachange` (install / update) and `efe:pwa-state` (`detail`: `installable`,
`displayMode`, `standalone`). The engine has no wasm bridge to these yet.

`#ui` and the UI layers in it keep out of the safe-area insets (notch, home indicator). To brand a game, put `manifest.webmanifest` and
`icons/*.png` in `examples/<example>/web/`. An example that overrides `index.html` must add the
manifest / apple-touch-icon links and the `#pwa-install` / `#pwa-update` elements itself.

## COOP / COEP

The engine's thread pool needs `SharedArrayBuffer`, so every response should carry

    Cross-Origin-Opener-Policy: same-origin
    Cross-Origin-Embedder-Policy: require-corp

- Local: `scripts/serve.py` (used by `scripts/web.sh serve`) does this.
- Netlify / Cloudflare Pages: `_headers` is picked up automatically.
- Hosts without custom headers (GitHub Pages): `sw.js` serves same-origin responses with the
  headers. `main.js` waits for the first install and reloads the page once (needs https or
  localhost).
- Without any of this the game runs single-threaded.

## Embedding in an iframe

See `embed.html`: `allow="fullscreen; gamepad; cross-origin-isolated; autoplay"`. For threads the
parent page must be cross-origin isolated too, and a cross-origin game must send
`Cross-Origin-Resource-Policy: cross-origin` (change `_headers`). Avoid `sandbox`; if used, give it
`allow-scripts allow-same-origin allow-pointer-lock`, otherwise workers and SharedArrayBuffer break.
