# Web builds in other sites' frames

A web build plays inside an ordinary `<iframe>` on another site, without anything from that site.
Design and measurements: `docs/reports/2026-12-24-web-embedding.md`.

## Embed snippet

Replace the URL with the one the game is published at.

```html
<iframe src="https://games.example/my-game/"
  title="My Game"
  style="width:100%;aspect-ratio:16/9;border:0;display:block"
  allow="fullscreen; autoplay; gamepad; cross-origin-isolated"
  allowfullscreen loading="lazy"></iframe>
```

The minimal form also plays: `<iframe src="https://games.example/my-game/"></iframe>`. A sandboxed
frame needs at least `allow-scripts allow-same-origin`; add `allow-pointer-lock` for mouse capture
and `allow-popups allow-popups-to-escape-sandbox` for "Open in new tab". Without
`allow-same-origin` the game cannot load. `templates/web/embed.html` is the same as a page.

## Two packages

A release build holds `pkg/mt/` (threads, shared memory) and `pkg/st/` (neither);
`asset-manifest.json` lists the files of each under `variants` (building them, and what the engine
does without threads: `docs/WEB_VARIANTS.md`). The page runs `mt` when it is
cross-origin isolated and the browser has wasm threads, else `st`, and only downloads that one.
`?efe_threads=off` forces `st`. A build with only `mt` shows the isolation error where it cannot
run. `window.__efeVariant` is `{ variant, shared }` for diagnostics.

| Where the game is | Threads |
|---|---|
| Own tab, over https or localhost | yes (headers from the host, else from `sw.js` after one reload) |
| Frame, browser with `Document-Isolation-Policy` (Chromium) | yes, when the server sends it or from the second visit on (`sw.js`) |
| Frame in an isolated page with `allow="cross-origin-isolated"` | yes |
| Any other frame | no, `st` |

The service worker caches the common files and the package in use, so offline play covers that one.
Offline, an isolated page without a cached `mt` runs a cached `st`.

## Behaviour in a frame

- No install button, no update toast (updates are still downloaded and apply when the game is
  closed), no reload to gain isolation, no wake lock unless the game calls
  `__efePwa.enableWakeLock(true)`.
- The host page scrolls with wheel and touch over the game until the game is clicked or tapped, and
  again once the focus leaves it. Held keys are released when the focus leaves.
- Nothing takes the host page's focus or scroll position before the player clicks.
- "Open in new tab" is offered on the start and error screens.
- Fullscreen, pointer lock and gamepads that the frame does not allow are ignored (a console
  warning); the fullscreen button is hidden.
- Saves use the frame's own storage (OPFS, else IndexedDB). Browsers partition it by embedding
  site, so saves made in a portal are not the ones of the game's own tab. Where storage is blocked
  the saves are kept in memory and a notice says so.

## Host page API

Off unless the game names who may use it, on `<body>` of its page
(`examples/<name>/web/index.html`): `<body data-host-origin="https://portal.example">`, several
origins separated by spaces. Origins are compared exactly.

```
host -> game   {efe: 1, type: "hello"}
               {efe: 1, type: "pause" | "resume", nonce}
               {efe: 1, type: "mute", nonce, muted: true | false}
game -> host   {efe: 1, type: "ready", nonce}
               {efe: 1, type: "state", nonce, state: "loading" | "ready" | "running", paused, muted}
               {efe: 1, type: "error", nonce, message}
```

`nonce` is made by the game for each load; commands without it are ignored. `hello` is answered
with `ready` (when loaded) and `state`, for a host that started listening late. Messages that are
not from the parent window of a named origin get no answer. There is nothing else: no saves, no
mods, no engine commands.

```js
const game = document.querySelector("iframe"), origin = new URL(game.src).origin
let nonce
addEventListener("message", (e) => {
  if (e.source !== game.contentWindow || e.origin !== origin || e.data?.efe !== 1) return
  nonce = e.data.nonce
})
const send = (type, more) => game.contentWindow.postMessage({ efe: 1, type, nonce, ...more }, origin)
game.addEventListener("load", () => send("hello"))
// send("pause"), send("mute", { muted: true })
```

## Headers, and what they allow

`_headers`, `sw.js` and both dev servers send:

```
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
Cross-Origin-Resource-Policy: cross-origin
Document-Isolation-Policy: isolate-and-require-corp
Content-Security-Policy: frame-ancestors *
```

Security consequence: **every site may frame the game and load its files.** That exposes the game
page to clickjacking and lets other sites use its files without asking. Publish a game on an origin
of its own with nothing sensitive on it (no accounts, purchases or privileged actions). To limit
who may embed it, set `frame-ancestors` in `_headers` or at the host (`sw.js` keeps a policy the
server sends). A host that serves a game no portal should use can send
`Cross-Origin-Resource-Policy: same-origin` and `frame-ancestors 'self'`.

## Tests

`xtask/pwa-e2e` (`--only embed`): host page on `127.0.0.1`, game on `localhost`, which are two
sites, in Chromium and Firefox.

Not covered: Safari and WebKit, Android and WebViews, real portals over https on two domains,
pointer lock and gamepads in a frame.
