# Embedding web builds in other sites (design, built)

Status: built (merge 8d20800): the single-threaded variant, page selection and the host API. Not checked: Safari, Android, two real https domains. How it works now: `docs/WEB_EMBEDDING.md` and `docs/WEB_VARIANTS.md`. Design by ChatGPT Astra 6.3; the measurements below are our own.

## Measured: cross-site iframe (2026-12-24)

Parent on `127.0.0.1`, child on `localhost`, run with `xtask/pwa-e2e/embed-probe.mjs`. "Isolated" means `crossOriginIsolated` is true and shared wasm memory can be sent to a worker.

| Case | Chromium 147 | Firefox 148 |
|---|---|---|
| Plain parent, plain child | not isolated | not isolated |
| Plain parent, child sends COOP/COEP | not isolated | not isolated |
| Plain parent, COOP/COEP set by a service worker | not isolated | not isolated |
| Plain parent, child sends `Document-Isolation-Policy` | isolated | not isolated |
| Plain parent, that header set by a service worker | isolated | not isolated |
| Isolated parent with `allow="cross-origin-isolated"`, child COOP/COEP | isolated | isolated |
| Isolated parent without `allow`, child COOP/COEP | not isolated | isolated |

OPFS could be written in every case, and the service worker controlled the frame where one was used. Not measured: Safari/WebKit, blocked third-party storage, a real game, HTTPS sites on different domains.

---

# Architecture decision — embedded web builds

**Ship two Wasm artifacts by default. Select one at runtime.** Treat cross-origin isolation as a performance enhancement. A game must remain playable inside an ordinary cross-origin iframe without cooperation from the host.

## 1. Isolation strategy

| Mechanism | Chromium | Firefox | Safari |
|---|---|---|---|
| Non-threaded Wasm | Yes | Yes | Yes |
| `Document-Isolation-Policy` (DIP) | Chrome/Edge 137+ | No established release support | WebKit implementation landed recently, verify shipping versions |
| Isolated parent + compatible child + delegation | Yes | Test actual iframe capability | Test actual iframe capability |
| Open in new tab with COOP/COEP | Yes | Yes | Yes, on supported versions |
| Child service worker alone isolates an ordinary iframe via COOP/COEP | No | No | No |

- Send `Document-Isolation-Policy: isolate-and-require-corp`. Supporting Chromium can isolate the child independently, even without `allow="cross-origin-isolated"`. Chromium explicitly bypasses that permission requirement when DIP provides isolation. [Chrome documentation](https://developer.chrome.com/blog/document-isolation-policy) · [Chromium implementation](https://chromium.googlesource.com/chromium/src/+/refs/tags/152.0.7977.5/third_party/blink/renderer/core/frame/local_dom_window.cc#2696)
- Keep traditional COOP/COEP for standalone games and cooperative portals. With this mechanism, the ancestor chain must cooperate. Chromium requires permission delegation for cross-origin children. Firefox and Safari have historically differed in implementing that directive. [Compatibility data](https://caniuse.com/wf-document-isolation-policy) · [WebKit implementation](https://bugs.webkit.org/show_bug.cgi?id=325516) · [Firefox tracking](https://bugzilla.mozilla.org/show_bug.cgi?id=2063367)
- Measure DIP on Android, WebViews, released Safari/iOS, nested frames, and in combination with COEP and blob module workers. Never select based on user agent.
- Keep the other agent's `coi-serviceworker` fallback for standalone headerless hosting. It cannot change ancestor policies. Avoid competing registrations at the same scope and isolation reload loops inside frames.
- Offer **Open in new tab** as an optional performance/fullscreen escape hatch, using `noopener`. Never require it to play.

## 2. Build and runtime

### Build twice

| | Threaded (`mt`) | Single-threaded (`st`) |
|---|---|---|
| Target | `wasm32-unknown-unknown` | Same |
| Rust flags | Existing `.cargo/config.toml` | `-Ctarget-feature=-atomics,+bulk-memory` |
| Standard library | Existing nightly `-Z build-std=panic_abort,std` | Precompiled target std, no `build-std` |
| Linker | Existing shared/imported memory and TLS exports | Ordinary unshared memory, no thread-specific linker flags |
| Bindgen | `--target web --out-dir pkg/mt` | `--target web --out-dir pkg/st` |

- Override the ST Cargo subprocess's **entire** flag set with `CARGO_ENCODED_RUSTFLAGS=-Ctarget-feature=-atomics,+bulk-memory`. Appending `-atomics` leaves the repository's shared-memory linker arguments active. [Cargo flag precedence](https://doc.rust-lang.org/cargo/reference/config.html#buildrustflags)
- Use separate Cargo target directories, identical game features and matching locked wasm-bindgen CLI versions. Resolve the existing Python `--no-default-features` versus xtask discrepancy.
- Verify both final binaries with `wasm-tools`. ST must have unshared memory, no atomic instructions or thread bootstrap requirements. Verify `rustc --print cfg` for each variant.
- Budget approximately twice the game compilation/bindgen work and twice the packaged executable bytes. Assets remain single-copy. Measure clean/incremental builds, raw/Brotli bytes, startup and frame times before publishing numbers.

### Rust audit

Use `#[cfg(all(target_family = "wasm", target_feature = "atomics"))]` for shared-memory implementations. Preserve native behavior and public APIs.

| Files under `crates/` | Required behavior |
|---|---|
| `platform/src/thread/{mod,web,pool}.rs`, `worker.js`, `worker_event.js` | ST reports one logical thread, zero pool workers, no worker exports or shared-pointer transfer. Explicit worker requests return `Unsupported`. |
| `platform/src/{web_rt,sync}.rs`, `platform/src/fs/web.rs` | Skip I/O worker initialization. Use existing asynchronous `run_main` fallback. Never block the browser thread. |
| `core/src/engine/{init,thread_pool,parallel}.rs` | Skip pool creation and resizing in ST. Preserve inline executor and audit explicit job submissions. |
| `audio/src/{web_backend,ring}.rs`, `templates/web/audio-worklet.js` | Force manual mixing and post mode in ST. Keep AudioWorklet. Gate shared-ring and worker paths. |
| `platform/src/fs/{browser.js,browser.rs,pwa.rs}`, `storage/src/state.rs` | Audit denied storage, worker-independent initialization and offline detection. |

**Important finding:** `core/src/engine/init.rs:79` currently maps `Threads::Single` to `init_global_pool_auto()`. Also, `parallel.rs` can initialize the pool itself. Setting a JS thread count alone is insufficient.

Keep ordinary Rust `Arc`, atomics and synchronization types where supported. Gate operations requiring actual shared memory. This follows the existing platform architecture document.

### Loader and offline caching

Replace both static game imports in `templates/web/main.js` with dynamic imports.

```js
const threaded = self.crossOriginIsolated === true
    && typeof SharedArrayBuffer === "function"
    && typeof Worker === "function"
    && supportsWasmThreads();

const variant = threaded ? "mt" : "st";
const base = `./pkg/${variant}/{{CRATE}}`;
const game = await import(`${base}.js`);
await game.default({ module_or_path: await fetchWasm(`${base}_bg.wasm`) });
```

- Implement `supportsWasmThreads()` with a tiny validated atomic Wasm module and shared-memory construction probe. Test worker creation separately where CSP is restrictive.
- Set `ENGINE_CONFIG.wasmJsPath` to the selected glue URL for MT. Disable worker startup in ST. Remove the unconditional isolation error. Allow a diagnostic `?efe_threads=off`.
- Fall back once on an MT capability failure before engine startup. Never mask integrity errors or restart a partially running engine.
- Extend `asset-manifest.json` with common files and variant membership, retaining the flat hash map for existing consumers. Hash both packages into one build identity.
- `sw.js` currently precaches **every manifest entry**. Precache common content and populate only the requested variant, using an explicit page-to-worker selection message or intercepted package requests.
- Track completeness per `(build_hash, variant)`. Preserve existing per-client build pinning, hash verification, previous-build reuse and safe cleanup.
- Update `efe-hello`, `completeBuild()`, `boot.js`, `main.js` and `platform/src/fs/browser.js` together. Both JS and Rust must agree on offline readiness.
- Offline startup may use an already cached ST package on an isolated page. An MT-only cache cannot satisfy an unisolated page. Report that limitation honestly.

## 3. Response headers

Apply consistently in `templates/web/_headers`, `sw.js`, `xtask/src/serve.rs` and `scripts/serve.py`, including cached navigation responses.

```http
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
Cross-Origin-Resource-Policy: cross-origin
Document-Isolation-Policy: isolate-and-require-corp
Content-Security-Policy: frame-ancestors *
```

- Permit cross-origin embedding of public game documents. Remove conflicting `X-Frame-Options` and restrictive `frame-ancestors` policies. COOP remains useful for top-level navigation.
- Prefer `CORP: same-origin` for private and internal resources that never need cross-origin loading. Public game resources can use `cross-origin`. CORP does not grant JavaScript read access through CORS.
- Serve games from a dedicated origin without sensitive authenticated functionality. Arbitrary framing increases clickjacking exposure. Keep account management, purchases and privileged actions outside the unrestricted game surface. [MDN framing security](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Content-Security-Policy/frame-ancestors)
- A host can still prohibit embedding through its own CSP or sandbox. The child cannot override that.

## 4. Embedded behavior

Detect embedding with `window.self !== window.top`, independently of isolation.

| Area | Embedded behavior |
|---|---|
| Saves | OPFS → IndexedDB → memory. Catch synchronous and asynchronous denial. Show a session-only save warning and offer export/import. |
| Partitioning | Assume saves, SW registrations and caches can differ per top-level site. Do not promise shared saves with standalone play. [Storage partitioning](https://developer.mozilla.org/en-US/docs/Web/Privacy/Guides/State_Partitioning) |
| Service worker | Best effort, partition-local, bounded initialization. Registration denial must never prevent online play. No forced isolation reload in ordinary frames. |
| Keyboard | Focus canvas on deliberate interaction, using `preventScroll`. Clear held keys on blur. Preserve Tab, browser shortcuts and editable fields. |
| Wheel/touch | Prevent scrolling only during active game interaction. Fix unconditional wheel cancellation in `core/src/engine/window/web_backend.rs` and `ui/src/web.rs`. |
| Audio | Click-to-start, resume AudioContext within the gesture, tolerate denial and provide retry/unmute controls. |
| Fullscreen | Feature-detect, require a gesture, hide unavailable controls, handle rejection. |
| Pointer lock | Gesture only, handle denial/Escape, support drag or absolute-pointer fallback. Sandboxed frames require `allow-pointer-lock`. |
| Gamepad | Catch permission errors and unsupported APIs. Keep keyboard/touch controls usable. |
| Wake lock | Off by default when embedded. Optional delegation and visible, active gameplay only. |
| PWA | Hide install prompt and update toast. Keep safe background updates without interrupting gameplay. |
| Sizing | Fill iframe viewport, observe resize, update backing resolution using DPR, preserve game aspect ratio. |

**Host API:** optional versioned `postMessage` protocol. Host sends `hello`, `pause`, `resume`, `mute`, `resize`. Game sends `ready`, `state`, `error`, `resize-request`.

Validate `event.source === parent`, exact configured host origin, message schema and session nonce. Reply with an exact `targetOrigin`. Reject opaque origins and arbitrary engine commands. Without a trusted host configuration, disable inbound control. Never expose saves or mod execution. [MDN postMessage](https://developer.mozilla.org/en-US/docs/Web/API/Window/postMessage)

## 5. Embed generator and testing

Generate a copyable snippet from the published game URL in both build frontends. Update the existing `templates/web/embed.html` example.

```html
<iframe src="https://games.example/my-game/"
  title="My Game"
  style="width:100%;aspect-ratio:16/9;border:0;display:block"
  allow="fullscreen; autoplay; gamepad; cross-origin-isolated"
  allowfullscreen loading="lazy"></iframe>
```

Offer `screen-wake-lock` as an optional capability. For sandboxed cross-origin hosting, suggest `sandbox="allow-scripts allow-same-origin allow-pointer-lock"`. Also generate a minimal snippet without `allow`. Both must play.

Extend `xtask/pwa-e2e/` with two HTTPS origins on **different sites**, e.g. `portal.test` and `game.test`. Different localhost ports alone miss storage partitioning.

| Parent / child configuration | Expected |
|---|---|
| Plain parent, no allow, DIP disabled | ST everywhere |
| Plain parent, no allow, DIP enabled | MT where actually isolated, otherwise ST |
| Plain parent, allow only, DIP disabled | ST |
| Isolated parent, compatible child, delegation | MT where supported |
| Isolated parent, no delegation, DIP disabled | Frame loads, select by capability |
| Sandbox, storage denied, SW blocked | Playable ST, memory fallback when necessary |
| Standalone, headers present / absent | MT when isolation succeeds, otherwise ST |
| Offline reload, upgrade, two simultaneous clients | Correct variant, no mixed builds |

Run Chromium, Firefox and WebKit. Manually verify shipping Safari/iOS, Android, audio, gamepads and pointer lock. Assert first playable frame, input, save round-trip, actual memory type, worker count, no reload loop and **zero requests for the unused package**, including SW traffic.

## 6. Parallel work split

| Agent | Ownership | Acceptance criteria |
|---|---|---|
| **A — Rust and builds** | `.cargo/config.toml`, platform/thread, web runtime, core executor, audio, `xtask/src/{web,pwa}.rs`, `scripts/web.py` | Both frontends produce equivalent dual packages and manifests. ST runs even when forced on an isolated page with zero Rust workers. MT retains parallel execution and shared audio. Native tests pass. |
| **B — Browser integration** | `templates/web/*`, both dev servers, platform FS handshake, window/UI input, `xtask/pwa-e2e/*`, documentation and snippet generator integration | Bare iframe is playable across engines. Only selected package downloads. Storage/SW denial is nonfatal. Offline/update tests pass. Host messages reject untrusted origins. |

Agree first on package paths, manifest schema and handshake fields. Coordinate `sw.js` and registration changes with the existing coi-serviceworker agent through a single owner.

**Release gate:** a plain cross-site iframe with no `allow`, no parent isolation headers, DIP disabled and service workers blocked must reach playable gameplay.

This was a read-only repository review. Browser-specific outcomes and build-size/time estimates still require measurement.