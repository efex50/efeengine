// Web page driver: loading screen, error screens, click-to-start, fullscreen, pause, and which of
// the two wasm packages runs (variant.js). Plain JS, no dependencies. {{CRATE}} is replaced when
// the site is assembled. pwa.js: service worker and install; embed.js, host.js: inside a frame.
import { BOOT_BUDGET, bootContext, loadManifest, preload } from "./boot.js"
import { embedded, newTabLink, setupEmbed } from "./embed.js"
import { createHostApi } from "./host.js"
import { setupMods } from "./mods.js"
import { isolationProblem } from "./isolation.js"
import { createPwa } from "./pwa.js"
import { canRunThreads, candidates, loadVariant, supportsWasmThreads, threadsOff } from "./variant.js"

// ---- Switches. Each can also be overridden by a data-* attribute on <body> (value "on"/"off"). ----
const CONFIG = {
    clickToStart: true,       // wait for a click before starting (audio / pointer lock / fullscreen need it)
    fullscreenButton: true,   // show the fullscreen button (hidden anyway when unsupported)
    fullscreenShortcut: "Alt+Enter", // "" to disable; matched against Alt/Ctrl/Shift + KeyboardEvent.key
    pauseWhenHidden: true,    // send Message::Stop / Message::Start when the tab is hidden / shown
    serviceWorker: true,      // register sw.js: offline cache, updates, COOP/COEP on hosts without headers
    requireIsolation: true,   // off only for a hand-made build without threads and without variants
    coiFallback: true,        // isolate with coi-serviceworker.min.js when sw.js cannot install
    bootBudget: BOOT_BUDGET,  // bytes of scenes, prefabs, scripts and mods loaded before the start
    hostOrigins: [],          // pages that may control the game in a frame (host.js); data-host-origin
}
const attr = (name, key) => {
    const v = document.body.dataset[name]
    if (v === "on" || v === "off") CONFIG[key] = v === "on"
}
attr("clickToStart", "clickToStart"); attr("fullscreenButton", "fullscreenButton")
attr("pauseHidden", "pauseWhenHidden"); attr("sw", "serviceWorker")
attr("requireIsolation", "requireIsolation"); attr("coiFallback", "coiFallback")
const budgetMb = Number(document.body.dataset.bootBudget) // data-boot-budget, in MB
if (budgetMb > 0) CONFIG.bootBudget = budgetMb * 1048576
const hostOrigin = document.body.dataset.hostOrigin // space separated
if (hostOrigin) CONFIG.hostOrigins = hostOrigin.split(/\s+/).filter(Boolean)

// Startup config handed to __engine_start (see crates/core structure.md, StartupConfig).
const ENGINE_CONFIG = {
    // wasmJsPath: set to the glue of the variant that runs; relative, so any sub-path works.
    // threads: 4,          // optional; omitted = automatic
    // canvasId: "canvas",  // optional; default "canvas"
    // uiLayerId: "ui",     // optional; element the UI backend builds widgets in; default "ui"
    // externalApi: false,  // reserved
    // graphicsBackend: "auto", // "auto" | "webgpu" | "webgl"; auto = WebGL on desktop Linux
    // env: {},             // variables the game reads with efeengine_platform::env::var
}

const $ = (id) => document.getElementById(id)
const stage = $("stage"), canvas = $("canvas")
let failed = false
let game = null // the wasm-bindgen module of the variant that runs

// ---- Error screen ----
function showError(title, message, hint) {
    if (failed) return // keep the first (root) error
    failed = true
    for (const id of ["loading", "start"]) $(id).hidden = true
    const box = $("error")
    box.replaceChildren()
    const add = (tag, cls, text) => {
        const el = document.createElement(tag)
        if (cls) el.className = cls
        el.textContent = text
        box.appendChild(el)
    }
    add("h1", "", title)
    if (hint) add("p", "hint", hint)
    if (message) add("pre", "", message)
    if (embedded) box.appendChild(newTabLink())
    box.hidden = false
    host.error(title)
}
const describe = (e) => (e && e.stack) ? e.stack : String((e && e.message) || e)

let noticeTimer = 0
function notice(text, { sticky = false } = {}) {
    const n = $("notice")
    n.textContent = text
    n.hidden = false
    clearTimeout(noticeTimer)
    if (sticky) n.addEventListener("click", () => { n.hidden = true }, { once: true })
    else noticeTimer = setTimeout(() => { n.hidden = true }, 12000)
}

// ---- Pause: hidden tab and host page ----
// Browsers already stop requestAnimationFrame in hidden tabs, and the engine clamps the time gap
// (MAX_DELTA = 0.25 s) and releases keys on blur. Stop/Start additionally freezes game time and
// systems cleanly (and any game logic reading Message events) instead of a clamped catch-up frame.
const pauses = new Set() // why the game is paused
let started = false, stopSent = false // only resume a pause that we caused
function applyPause() {
    if (!started) return
    const want = pauses.size > 0
    if (want === stopSent) return
    try {
        game.send_message(want ? "Stop" : "Start")
        stopSent = want
        host.paused(want)
    } catch (e) { console.warn("pause hook failed", e) }
}
function setPaused(reason, on) {
    if (on) pauses.add(reason)
    else pauses.delete(reason)
    applyPause()
}
const host = createHostApi({ origins: CONFIG.hostOrigins, onPause: (on) => setPaused("host", on) })

// Uncaught errors / rejections after start. Worker errors do not reach here; the engine logs those.
const BENIGN = /ResizeObserver loop/
addEventListener("error", (ev) => {
    if (BENIGN.test(ev.message || "")) return
    showError("The game crashed", describe(ev.error || ev.message),
        "An uncaught error stopped the game. Reload the page to try again.")
})
addEventListener("unhandledrejection", (ev) => {
    showError("The game crashed", describe(ev.reason),
        "An unhandled error stopped the game. Reload the page to try again.")
})
// console_error_panic_hook reports Rust panics through console.error ("panicked at ...").
const origConsoleError = console.error
console.error = (...args) => {
    origConsoleError.apply(console, args)
    const first = args[0]
    if (typeof first === "string" && first.includes("panicked at")) {
        showError("The game crashed (Rust panic)", first, "Reload the page to try again.")
    }
}

// ---- Loading UI ----
const setStatus = (t) => { $("status").textContent = t }
function setProgress(loaded, total) {
    const bar = $("bar")
    if (total > 0 && loaded <= total) {
        bar.classList.remove("indeterminate")
        bar.firstElementChild.style.width = (100 * loaded / total).toFixed(1) + "%"
        setStatus(`Downloading ${(loaded / 1048576).toFixed(1)} / ${(total / 1048576).toFixed(1)} MB`)
    } else {
        // No (usable) Content-Length, e.g. compressed transfer: show bytes only.
        bar.classList.add("indeterminate")
        setStatus(`Downloading ${(loaded / 1048576).toFixed(1)} MB`)
    }
}

/** Fetch the wasm with progress; returns a Response for init(). Falls back to plain fetch. */
async function fetchWasm(url) {
    const res = await fetch(url)
    if (!res.ok) throw new Error(`GET ${url} failed: ${res.status} ${res.statusText}`)
    if (!res.body || !res.body.getReader) return res
    const total = Number(res.headers.get("Content-Length")) || 0
    let loaded = 0
    const reader = res.body.getReader()
    setProgress(0, total)
    const stream = new ReadableStream({
        async pull(ctl) {
            const { done, value } = await reader.read()
            if (done) { ctl.close(); return }
            loaded += value.byteLength
            setProgress(loaded, total)
            ctl.enqueue(value)
        },
        cancel: (r) => reader.cancel(r),
    })
    // instantiateStreaming insists on this MIME type.
    return new Response(stream, { headers: { "Content-Type": "application/wasm" } })
}

// ---- Environment checks ----
function hasWebGL2() {
    try { return !!document.createElement("canvas").getContext("webgl2") } catch { return false }
}

/** Returns true if startup may continue. `variants`: what this page could run. */
function checkEnvironment(variants) {
    if (typeof WebAssembly !== "object") {
        showError("Browser not supported", "", "This browser has no WebAssembly support.")
        return false
    }
    const gpu = !!navigator.gpu, gl = hasWebGL2()
    const backend = ENGINE_CONFIG.graphicsBackend || "auto"
    if (!gpu && !gl) {
        showError("No graphics support",
            "WebGPU: unavailable\nWebGL2: unavailable",
            "This game needs WebGPU or WebGL2. Try a current Chrome, Edge, Firefox or Safari, " +
            "and check that hardware acceleration is enabled.")
        return false
    }
    if (backend === "webgpu" && !gpu) {
        // The engine still falls back to WebGL2, but this was explicitly requested.
        notice("WebGPU is not available in this browser; using WebGL2.")
    } else if (!gpu && backend !== "webgl") {
        notice("WebGPU is not available; using the WebGL2 fallback.")
    } else if (!gl && backend === "webgl") {
        showError("No WebGL2", "", "The game is configured for WebGL2, which this browser does not provide.")
        return false
    }
    if (!variants.length) {
        // Shared wasm memory cannot be instantiated without isolation; fewer threads would not help.
        const why = {
            "insecure": "The page is not served from https or localhost, so neither the server's headers " +
                "nor the service worker can isolate it. Open it over https.",
            "no-worker": "The server must send the headers below (the service worker that could add them " +
                "is switched off or unsupported).",
            "embedded": "The game is embedded in a page that is not cross-origin isolated. The embedding " +
                "page must send the headers below and give the frame allow=\"cross-origin-isolated\", or " +
                "open the game in its own tab.",
            "sw-failed": "The server sends no isolation headers and the service worker could not add them. " +
                "Reload once; in a private window or with site data blocked, use a normal window.",
        }[isolationProblem(CONFIG.serviceWorker)]
        const headers = "Cross-Origin-Opener-Policy: same-origin\nCross-Origin-Embedder-Policy: require-corp"
        const isolationFailure = pwa.isolationFailure()
        showError("This page is not cross-origin isolated",
            isolationFailure ? `${headers}\n\n${isolationFailure}` : headers, why)
        return false
    }
    return true
}

const pwa = createPwa({ config: CONFIG, canvas, setStatus })

// ---- Fullscreen (on #stage so the overlays and canvas go together) ----
function setupFullscreen() {
    const doc = document
    const supported = !!(doc.fullscreenEnabled || doc.webkitFullscreenEnabled)
    const isFs = () => !!(doc.fullscreenElement || doc.webkitFullscreenElement)
    const toggle = () => {
        const p = isFs()
            ? (doc.exitFullscreen || doc.webkitExitFullscreen).call(doc)
            : (stage.requestFullscreen || stage.webkitRequestFullscreen).call(stage)
        if (p && p.catch) p.catch((e) => console.warn("fullscreen:", e.message || e))
        canvas.focus({ preventScroll: true })
    }
    const btn = $("fs")
    if (!supported) return
    if (CONFIG.fullscreenButton) {
        btn.hidden = false
        btn.addEventListener("click", toggle)
        // Reflect exit via Esc as well; the canvas resizes by itself (engine syncs the size).
        const sync = () => { btn.title = isFs() ? "Exit fullscreen" : "Fullscreen" }
        doc.addEventListener("fullscreenchange", sync)
        doc.addEventListener("webkitfullscreenchange", sync)
    }
    const sc = CONFIG.fullscreenShortcut
    if (sc) {
        const parts = sc.split("+"), key = parts.pop().toLowerCase()
        addEventListener("keydown", (e) => {
            if (e.key.toLowerCase() === key && e.altKey === parts.includes("Alt") &&
                e.ctrlKey === parts.includes("Ctrl") && e.shiftKey === parts.includes("Shift")) {
                e.preventDefault()
                toggle()
            }
        })
    }
}

// ---- Startup content ----
/** Downloads the startup content and publishes window.__efeBoot (contract in boot.js). */
async function loadContent(manifest) {
    const files = await preload(manifest, {
        budget: CONFIG.bootBudget,
        onProgress: (done, total) => {
            const bar = $("bar")
            bar.classList.remove("indeterminate")
            bar.firstElementChild.style.width = (100 * done / total).toFixed(1) + "%"
            setStatus(`Loading content ${done} / ${total}`)
        },
    })
    window.__efeBoot = bootContext(manifest, files, await pwa.handshake())
}

// ---- Platform stores ----
/** Boots the platform's stores for a game that uses efeengine-storage (or sets data-platform="on");
 *  other games start without it. */
async function bootPlatform(build) {
    if (typeof game.efeStorageLoad !== "function" && document.body.dataset.platform !== "on") return
    if (typeof game.efePlatformBoot !== "function") throw new Error("this build has no platform library")
    // The crate name is the id that efeengine_storage::plugin!() uses.
    const gameId = game.efeGameId?.() ?? document.body.dataset.gameId ?? "{{CRATE}}"
    setStatus("Loading saved data...")
    window.__efePlatform = await game.efePlatformBoot({
        gameId,
        wasmJsPath: ENGINE_CONFIG.wasmJsPath,
        preloaded: window.__efeBoot.take(),
        build,
        env: ENGINE_CONFIG.env ?? {},
    })
    await game.efeStorageLoad?.(gameId)
    if (window.__efePlatform.persistence === "Memory") {
        notice("Saving is blocked here: progress lasts only until this page is closed.", { sticky: true })
    }
}

// ---- Main ----
function waitForStartClick() {
    return new Promise((resolve) => {
        $("loading").hidden = true
        const panel = $("start")
        panel.hidden = false
        if (embedded) panel.appendChild(newTabLink())
        const go = () => { panel.hidden = true; canvas.focus({ preventScroll: true }); resolve() }
        panel.addEventListener("click", go, { once: true })
        // In a frame this would take the keyboard from the host page.
        if (!embedded) $("play").focus()
        host.state("ready")
    })
}

async function run() {
    canvas.addEventListener("contextmenu", (e) => e.preventDefault())
    // Touch scrolling / pinch on the canvas is blocked by `touch-action: none` in index.html
    // (in a frame: once the game is used, embed.js).
    setupEmbed(canvas)
    setupFullscreen()
    pwa.setupWakeLock() // before the click-to-start panel, so that click counts
    host.state("loading")

    let manifest = null, manifestError = null
    try {
        manifest = await loadManifest()
    } catch (e) {
        manifestError = e // shown after the game is up: the worker may still repair the page
    }
    pwa.setBuild(manifest ? manifest.build_hash : null)
    const known = !!manifest?.variants
    const wanted = { forcedOff: threadsOff(location.search), requireIsolation: CONFIG.requireIsolation }
    const built = candidates(manifest, { ...wanted, threaded: true }) // if the page were isolated
    const needsIsolation = !self.crossOriginIsolated && built.includes("mt") &&
        (supportsWasmThreads() || !built.includes("st"))
    if (await pwa.setup({ needsIsolation, optional: known && built.includes("st") })) return
    const variants = candidates(manifest, { ...wanted, threaded: canRunThreads() })
    if (!checkEnvironment(variants)) return

    try {
        setStatus("Downloading...")
        const loaded = await loadVariant(variants, "{{CRATE}}", {
            known,
            fetchWasm,
            cached: () => pwa.cachedVariants(variants[0]),
        })
        game = loaded.game
        // For diagnostics and the tests: which package runs.
        window.__efeVariant = Object.freeze({ variant: loaded.variant, shared: loaded.shared })
        ENGINE_CONFIG.wasmJsPath = loaded.url
        pwa.keepOffline(loaded.variant).catch((e) => console.warn("sw: no offline copy:", e))
    } catch (err) {
        const isolated = self.crossOriginIsolated
        showError("Could not load the game", describe(err),
            isolated || variants[0] === "st"
                ? "The game files failed to download or compile. Check your connection and reload."
                : "The game files failed to download or compile. If this mentions shared memory or " +
                  "SharedArrayBuffer, the server must send COOP/COEP headers (see README) or the service " +
                  "worker must be able to run. Otherwise check your connection and reload.")
        return
    }
    if (failed) return

    try {
        if (manifestError) throw manifestError
        await loadContent(manifest)
        await bootPlatform(manifest ? manifest.build_hash : null)
    } catch (err) {
        showError("Could not load the game content", describe(err), "Check your connection and reload.")
        return
    }

    if (CONFIG.clickToStart) await waitForStartClick()
    $("loading").hidden = true
    if (CONFIG.pauseWhenHidden) {
        document.addEventListener("visibilitychange", () => setPaused("hidden", document.hidden))
    }
    try {
        setStatus("Starting...")
        game.__engine_start(ENGINE_CONFIG)
        started = true
        applyPause()
        setupMods(game, notice)
        if (!embedded || document.hasFocus()) canvas.focus({ preventScroll: true })
        host.state("running")
    } catch (err) {
        showError("The game failed to start", describe(err))
    }
}

run()
