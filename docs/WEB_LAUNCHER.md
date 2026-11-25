# Web launcher & popup player (Roblox-like no-install flow)

> Status: **notes / design** (2026-11-24). Complements `docs/PWA_PLAN.md` (installable PWA runtime) and `docs/WEB_POPUP_PLAN.md` (secondary windows inside one game).

In a Roblox-like platform, players browse a web catalog in a normal browser tab and click **Play** on a game without installing a native runtime (or before choosing to install a PWA). Launching the game player in a dedicated popup window (`window.open("/play?game=<id>", "_blank", "popup,width=1280,height=720")`) is a strong fit for `efeengine`.

---

## Single shared runtime model

Because `efeengine` already separates the engine from game logic via sandboxed `.efmod` / `efevm` modules, dynamic mod components, and RON scenes/prefabs:

- The platform ships **one** `efeengine` web player WASM bundle (cached once in Cache Storage by the Service Worker on `/play`).
- Each game on the platform is just data: scenes (`.ron`), prefabs (`.ron`), assets (PNG, Opus/Vorbis, fonts), and sandboxed `.efmod` / `.efvm` scripts.
- Launching a new game does not re-download or recompile a full engine `.wasm`—only the game's content bundle.

---

## Popup vs. tab vs. installed PWA

| Dimension | Normal tab | Popup (`window.open`) | Installed PWA (`standalone` / `fullscreen`) |
|---|---|---|---|
| **Browser chrome** | Full tabs + address bar | No tabs; thin forced URL bar | Truly chromeless (native-like window) |
| **Window size** | Browser decides | Requests exact `width × height` | Remembers size / desktop `resizeTo` |
| **Desktop & mobile** | Both | Desktop only (mobile opens a tab) | Both |
| **Install friction** | None | None (one click on Play) | One-time "Install Player" click |
| **COOP/COEP isolation** | Shared with catalog if same page / iframe | **Isolated from catalog** | Isolated |
| **Offline & persistence** | Best-effort cache | Same as tab | Higher eviction protection (`storage.persist`), OS icon, `.efmod` `file_handlers` |

---

## What you gain from launching in a popup

1. **Clean COOP/COEP isolation from the catalog site.**
   - `efeengine` requires `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp` for `SharedArrayBuffer` (Web Worker pool + AudioWorklet; see `templates/web/_headers`).
   - A catalog/social site (avatars, OAuth, payments, embeds, third-party CDNs) is hard to run under `COEP: require-corp`.
   - An `<iframe>` cannot be cross-origin isolated unless the parent catalog page is also cross-origin isolated.
   - A separate popup on `/play` (or `play.<domain>`) lets the catalog stay a normal web page while the game popup gets full `crossOriginIsolated` threads and audio.
2. **Matches the Roblox UX.**
   - Clicking **Play** keeps the catalog tab open (friends, chat, store, game list) while opening a separate desktop game window with its own taskbar entry.
   - Closing the game returns the player straight to the catalog without losing state.
3. **Clean WASM, GPU, and Worker teardown.**
   - Closing the popup guarantees the browser frees the entire WASM linear memory, WebGPU/WebGL2 context, Web Workers, and `AudioContext`, preventing memory buildup when hopping between many user-made games.

---

## What it costs (and how to handle it)

| Cost / Gotcha | Cause | Mitigation |
|---|---|---|
| **Async `window.open` gets blocked** | Browsers block popups if `window.open` is called after an `await` (e.g. matchmaking/auth fetch). | Call `window.open("/play/...", "_blank", "popup,width=1280,height=720")` **synchronously** inside the Play button's `click` handler; perform auth/loading inside the popup. |
| **No `window.opener` across COOP** | Serving `/play` with `COOP: same-origin` while the catalog does not severs `window.opener`. | Pass `gameId` / join token via URL/hash; use `BroadcastChannel` (same-origin) or server presence to report "In Game" / closed status back to the catalog. |
| **Mobile ignores popup windows** | iOS/Android open `window.open(..., "popup")` as a normal tab. | On mobile/touch devices, navigate in the same tab (or normal tab) and rely on Fullscreen API. |
| **Thin forced URL bar** | Browsers always display the origin bar in popups for anti-spoofing. | Offer one-click Fullscreen (`Alt+Enter` / `#fs` button in `templates/web/main.js`). |
| **Audio autoplay & pointer lock** | A newly opened popup does not always inherit user activation for Web Audio. | Keep a click-to-start / "Join" step in the popup loading screen so the click unlocks `AudioContext` and pointer lock. |

---

## Recommended combination

- **Default (zero install):** Catalog tab → click **Play** → opens the shared `efeengine` player in a **popup window** on desktop (same-tab on mobile), with the engine WASM cached via Service Worker for fast repeat launches.
- **Optional upgrade ("Install Player"):** Offer the PWA from `docs/PWA_PLAN.md` as a one-time install of the shared **Player runtime** for frequent players—providing chromeless `standalone`/`fullscreen` windows, a desktop/home-screen icon, and persistent OPFS caching for recently played games.
