// Web page driver: loading screen, error screens, click-to-start, fullscreen, pause on hide.
// Plain JS, no dependencies. {{CRATE}} is replaced when the site is assembled.
import init, { __engine_start, send_message } from "./pkg/{{CRATE}}.js"
import * as game from "./pkg/{{CRATE}}.js"
import { BOOT_BUDGET, bootContext, loadManifest, preload } from "./boot.js"
import { setupMods } from "./mods.js"
import {
    FALLBACK, configureFallback, installFailure, isFallback, isolationProblem, session, useFallback, waitForActive,
} from "./isolation.js"

// ---- Switches. Each can also be overridden by a data-* attribute on <body> (value "on"/"off"). ----
const CONFIG = {
    clickToStart: true,       // wait for a click before starting (audio / pointer lock / fullscreen need it)
    fullscreenButton: true,   // show the fullscreen button (hidden anyway when unsupported)
    fullscreenShortcut: "Alt+Enter", // "" to disable; matched against Alt/Ctrl/Shift + KeyboardEvent.key
    pauseWhenHidden: true,    // send Message::Stop / Message::Start when the tab is hidden / shown
    serviceWorker: true,      // register sw.js: offline cache, updates, COOP/COEP on hosts without headers
    requireIsolation: true,   // the wasm uses shared memory: off only for a build without threads
    coiFallback: true,        // isolate with coi-serviceworker.min.js when sw.js cannot install
    bootBudget: BOOT_BUDGET,  // bytes of scenes, prefabs, scripts and mods loaded before the start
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

// Startup config handed to __engine_start (see crates/core structure.md, StartupConfig).
const ENGINE_CONFIG = {
    // Relative path: works under any sub-path (e.g. GitHub Pages /repo/).
    wasmJsPath: "./pkg/{{CRATE}}.js",
    // threads: 4,          // optional; omitted = automatic
    // canvasId: "canvas",  // optional; default "canvas"
    // uiLayerId: "ui",     // optional; element the UI backend builds widgets in; default "ui"
    // externalApi: false,  // reserved
    // graphicsBackend: "auto", // "auto" | "webgpu" | "webgl"; auto = WebGL on desktop Linux
    // env: {},             // variables the game reads with efeengine_platform::env::var
}
const WASM_URL = "./pkg/{{CRATE}}_bg.wasm"

const $ = (id) => document.getElementById(id)
const stage = $("stage"), canvas = $("canvas")
let failed = false
let isolationFailure = null // set when both sw.js and the fallback failed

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
    box.hidden = false
}
const describe = (e) => (e && e.stack) ? e.stack : String((e && e.message) || e)

function notice(text) {
    const n = $("notice")
    n.textContent = text
    n.hidden = false
    setTimeout(() => { n.hidden = true }, 12000)
}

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
async function fetchWasm() {
    const res = await fetch(WASM_URL)
    if (!res.ok) throw new Error(`GET ${WASM_URL} failed: ${res.status} ${res.statusText}`)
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

/** Returns true if startup may continue. */
function checkEnvironment() {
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
    if (CONFIG.requireIsolation && !self.crossOriginIsolated) {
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
        showError("This page is not cross-origin isolated",
            isolationFailure ? `${headers}\n\n${isolationFailure}` : headers, why)
        return false
    }
    return true
}

// ---- PWA: display mode, orientation, wake lock ----
const DISPLAY_MODES = ["fullscreen", "standalone", "minimal-ui"]
const media = (mode) => (typeof matchMedia === "function" ? matchMedia(`(display-mode: ${mode})`) : null)
const displayMode = () => DISPLAY_MODES.find((mode) => media(mode)?.matches) || "browser"
/** Running as an installed app (a tab that merely entered fullscreen does not count). */
function isStandalone() {
    if (navigator.standalone === true) return true // iOS Safari
    const mode = displayMode()
    if (mode === "fullscreen") return !document.fullscreenElement && !document.webkitFullscreenElement
    return mode !== "browser"
}

/** Resolves false where locking is unsupported or refused (most browsers need fullscreen). */
async function lockOrientation(mode) {
    try {
        if (!screen.orientation?.lock) return false
        await screen.orientation.lock(mode)
        return true
    } catch (e) {
        console.warn("orientation lock:", e.message || e)
        return false
    }
}
function unlockOrientation() {
    try {
        if (!screen.orientation?.unlock) return false
        screen.orientation.unlock()
        return true
    } catch (e) {
        console.warn("orientation unlock:", e.message || e)
        return false
    }
}

// Keeps the screen on while playing. The browser drops the lock when the page is hidden.
let wakeWanted = true
let wakeActive = false // true after the first user interaction
let wakeLock = null
let wakePending = false
async function acquireWakeLock() {
    if (!wakeWanted || !wakeActive || wakeLock || wakePending) return
    if (!navigator.wakeLock || document.visibilityState !== "visible") return
    wakePending = true
    try {
        const lock = await navigator.wakeLock.request("screen")
        if (!wakeWanted) { await lock.release(); return } // disabled while waiting
        wakeLock = lock
        lock.addEventListener("release", () => { if (wakeLock === lock) wakeLock = null })
    } catch (e) {
        console.warn("wake lock:", e.message || e) // battery saver, permissions policy, ...
    } finally {
        wakePending = false
    }
}
/** Turns the screen wake lock on (the default) or off. */
async function enableWakeLock(on) {
    wakeWanted = !!on
    if (wakeWanted) return acquireWakeLock()
    const lock = wakeLock
    wakeLock = null
    try { await lock?.release() } catch (e) { console.warn("wake lock release:", e.message || e) }
}
function setupWakeLock() {
    const events = ["pointerdown", "keydown", "touchend"]
    const first = () => {
        for (const type of events) removeEventListener(type, first, true)
        wakeActive = true
        acquireWakeLock()
    }
    for (const type of events) addEventListener(type, first, true)
    document.addEventListener("visibilitychange", () => {
        if (document.visibilityState === "visible") acquireWakeLock()
    })
}

// ---- PWA: service worker, install and update ----
// JS / wasm hook: window.__efePwa (see README.md, "PWA"). Events on window:
//   "efepwachange"  canInstall() or hasUpdate() may have changed
//   "efe:pwa-state" installability or display mode changed; detail = { installable, displayMode, standalone }
let installPrompt = null // the deferred beforeinstallprompt event
let registration = null
let waitingWorker = null // an installed update that waits for SKIP_WAITING
let applying = false
let outdated = false   // another tab applied an update; this page still runs the earlier build
let bootBuild = null   // build_hash this page booted with
let offlineBuild = null // build_hash the worker holds completely for this page

/** Asks the controlling worker about the cache it serves this page from. */
function hello() {
    const controller = navigator.serviceWorker?.controller
    // The fallback holds no files and would not answer.
    if (!controller || isFallback(controller)) return Promise.resolve(null)
    return new Promise((resolve) => {
        const { port1, port2 } = new MessageChannel()
        const done = (value) => { clearTimeout(timer); port1.close(); resolve(value) }
        const timer = setTimeout(() => done(null), 3000)
        port1.onmessage = (e) => done(e.data)
        controller.postMessage({ type: "efe-hello" }, [port2])
    })
}

/** True when a complete offline copy of the running build is active. */
async function handshake() {
    const reply = await hello()
    offlineBuild = reply && reply.complete && reply.build === bootBuild ? reply.build : null
    pwaChanged()
    return offlineBuild !== null
}

const pwaState = () => ({ installable: !!installPrompt, displayMode: displayMode(), standalone: isStandalone() })
let lastPwaState = JSON.stringify(pwaState())
function publishPwaState() {
    const state = pwaState(), text = JSON.stringify(state)
    if (text === lastPwaState) return
    lastPwaState = text
    dispatchEvent(new CustomEvent("efe:pwa-state", { detail: state }))
}

function pwaChanged() {
    const button = $("pwa-install"), toast = $("pwa-update")
    if (button) button.hidden = !installPrompt
    if (toast) toast.hidden = !waitingWorker && !outdated
    dispatchEvent(new Event("efepwachange"))
    publishPwaState()
}

for (const mode of DISPLAY_MODES) media(mode)?.addEventListener?.("change", publishPwaState)

window.__efePwa = Object.freeze({
    canInstall: () => !!installPrompt,
    /** Shows the browser's install dialog (needs a user gesture). Resolves true if accepted. */
    async install() {
        const prompt = installPrompt
        if (!prompt) return false
        installPrompt = null // a prompt can be used once
        pwaChanged()
        try {
            await prompt.prompt()
            return (await prompt.userChoice).outcome === "accepted"
        } catch (e) {
            console.warn("install failed", e)
            return false
        }
    },
    hasUpdate: () => !!waitingWorker || outdated,
    /** Activates the waiting version; the page reloads when it takes over. */
    applyUpdate() {
        if (outdated) { location.reload(); return true }
        const worker = (registration && registration.waiting) || waitingWorker
        if (!worker) return false
        applying = true
        worker.postMessage({ type: "SKIP_WAITING" })
        return true
    },
    isInstallable: () => !!installPrompt,
    /** A complete offline copy of this page's build is active (storage backend selection). */
    offlineBundle: () => offlineBuild !== null,
    buildHash: () => bootBuild,
    displayMode,
    isStandalone,
    lockOrientation,
    unlockOrientation,
    enableWakeLock,
})

addEventListener("beforeinstallprompt", (e) => {
    e.preventDefault()
    installPrompt = e
    pwaChanged()
})
addEventListener("appinstalled", () => { installPrompt = null; pwaChanged() })
$("pwa-install")?.addEventListener("click", () => { window.__efePwa.install(); canvas.focus({ preventScroll: true }) })
$("pwa-reload")?.addEventListener("click", () => window.__efePwa.applyUpdate())

function watchForUpdates(reg) {
    const offer = (worker) => { waitingWorker = worker; pwaChanged() }
    const track = (worker) => {
        if (!worker) return
        const check = () => {
            // sw.js installed over the fallback: that one has nothing a page depends on, take over now.
            if (worker.state === "installed" && isFallback(reg.active)) worker.postMessage({ type: "SKIP_WAITING" })
            // "installed" with a controller: an update. Without one it is the first install.
            else if (worker.state === "installed" && navigator.serviceWorker.controller) offer(worker)
            else if (worker === waitingWorker) offer(null) // activated or replaced
        }
        worker.addEventListener("statechange", check)
        check()
    }
    if (reg.waiting && (navigator.serviceWorker.controller || isFallback(reg.active))) track(reg.waiting)
    track(reg.installing)
    reg.addEventListener("updatefound", () => track(reg.installing))
}

/** Returns true when the page is reloading and startup must stop. */
async function setupServiceWorker() {
    if (self.crossOriginIsolated) session.remove("efe-coi-reloaded")
    if (!CONFIG.serviceWorker) return false
    if (!("serviceWorker" in navigator) || !self.isSecureContext) {
        console.warn("sw: service workers need a secure context (https or localhost)")
        return false
    }
    // Reload once when the version this tab asked for takes over. When another tab applied it, this
    // one keeps running (the worker keeps serving it the old build) and offers the reload. The
    // first install, also over the fallback, only gives the page its first build.
    let controller = navigator.serviceWorker.controller, reloading = false
    navigator.serviceWorker.addEventListener("controllerchange", () => {
        const update = !!controller && !isFallback(controller)
        controller = navigator.serviceWorker.controller
        if (applying) {
            if (!reloading) { reloading = true; location.reload() }
        } else if (update) {
            outdated = true
            waitingWorker = null
            pwaChanged()
        } else if (bootBuild) {
            handshake()
        }
    })
    if (isFallback(controller)) configureFallback(controller)
    const reported = installFailure()
    let warned = false
    const underFallback = (reason) => {
        if (warned || !isFallback(navigator.serviceWorker.controller)) return
        warned = true
        console.warn(`sw: sw.js failed to install (${reason}); ${FALLBACK} isolates the page, without offline support`)
    }
    reported.then(underFallback)

    const ready = navigator.serviceWorker.register("./sw.js", { updateViaCache: "none" }).then((reg) => {
        registration = reg
        watchForUpdates(reg)
        return reg
    })
    if (self.crossOriginIsolated) {
        ready.catch((e) => {
            underFallback(e.message)
            console.warn("sw registration failed", e)
        })
        return false // do not delay the start
    }
    // Not isolated: the server sends no COOP/COEP. Once the worker is active, reload so that the
    // page itself is served through it; guard against loops.
    setStatus("Preparing...")
    let reason = null
    try {
        const reg = await ready
        if (!isFallback(reg.active)) {
            await waitForActive(reg)
            if (!session.get("efe-coi-reloaded") && session.set("efe-coi-reloaded", "1")) {
                location.reload()
                return true
            }
            return false
        }
    } catch (e) {
        console.warn("sw failed", e)
        // The worker knows why its install failed; the message may trail the state change.
        reason = await Promise.race([reported, new Promise((r) => setTimeout(r, 1000, e.message))])
    }
    if (!CONFIG.coiFallback) return false
    const { reloading: restart, error } = await useFallback()
    if (error) isolationFailure = `sw.js: ${reason ?? "did not take over"}\n${FALLBACK}: ${error}`
    return !!restart
}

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

// ---- Pause when hidden ----
// Browsers already stop requestAnimationFrame in hidden tabs, and the engine clamps the time gap
// (MAX_DELTA = 0.25 s) and releases keys on blur. Stop/Start additionally freezes game time and
// systems cleanly (and any game logic reading Message events) instead of a clamped catch-up frame.
function setupPauseWhenHidden() {
    if (!CONFIG.pauseWhenHidden) return
    let sentStop = false // only resume a pause that we caused
    document.addEventListener("visibilitychange", () => {
        try {
            if (document.hidden) { send_message("Stop"); sentStop = true }
            else if (sentStop) { send_message("Start"); sentStop = false }
        } catch (e) { console.warn("pause hook failed", e) }
    })
}

// ---- Startup content ----
/** Downloads the startup content and publishes window.__efeBoot (contract in boot.js). */
async function loadContent() {
    const manifest = await loadManifest()
    bootBuild = manifest ? manifest.build_hash : null
    const files = await preload(manifest, {
        budget: CONFIG.bootBudget,
        onProgress: (done, total) => {
            const bar = $("bar")
            bar.classList.remove("indeterminate")
            bar.firstElementChild.style.width = (100 * done / total).toFixed(1) + "%"
            setStatus(`Loading content ${done} / ${total}`)
        },
    })
    window.__efeBoot = bootContext(manifest, files, await handshake())
}

// ---- Platform stores ----
/** Boots the platform's stores for a game that uses efeengine-storage (or sets data-platform="on");
 *  other games start without it. */
async function bootPlatform() {
    if (typeof game.efeStorageLoad !== "function" && document.body.dataset.platform !== "on") return
    if (typeof game.efePlatformBoot !== "function") throw new Error("this build has no platform library")
    // The crate name is the id that efeengine_storage::plugin!() uses.
    const gameId = game.efeGameId?.() ?? document.body.dataset.gameId ?? "{{CRATE}}"
    setStatus("Loading saved data...")
    window.__efePlatform = await game.efePlatformBoot({
        gameId,
        wasmJsPath: ENGINE_CONFIG.wasmJsPath,
        preloaded: window.__efeBoot.take(),
        build: bootBuild,
        env: ENGINE_CONFIG.env ?? {},
    })
    await game.efeStorageLoad?.(gameId)
}

// ---- Main ----
function waitForStartClick() {
    return new Promise((resolve) => {
        $("loading").hidden = true
        const panel = $("start")
        panel.hidden = false
        const go = () => { panel.hidden = true; canvas.focus({ preventScroll: true }); resolve() }
        panel.addEventListener("click", go, { once: true })
        $("play").focus()
    })
}

async function run() {
    canvas.addEventListener("contextmenu", (e) => e.preventDefault())
    // Touch scrolling / pinch on the canvas is blocked by `touch-action: none` in index.html.
    setupFullscreen()
    setupWakeLock() // before the click-to-start panel, so that click counts

    if (await setupServiceWorker()) return
    if (!checkEnvironment()) return

    try {
        setStatus("Downloading...")
        const response = await fetchWasm()
        setStatus("Compiling...")
        await init({ module_or_path: response })
    } catch (err) {
        const isolated = self.crossOriginIsolated
        showError("Could not load the game", describe(err),
            isolated
                ? "The game files failed to download or compile. Check your connection and reload."
                : "The game files failed to download or compile. If this mentions shared memory or " +
                  "SharedArrayBuffer, the server must send COOP/COEP headers (see README) or the service " +
                  "worker must be able to run. Otherwise check your connection and reload.")
        return
    }
    if (failed) return

    try {
        await loadContent()
        await bootPlatform()
    } catch (err) {
        showError("Could not load the game content", describe(err), "Check your connection and reload.")
        return
    }

    if (CONFIG.clickToStart) await waitForStartClick()
    $("loading").hidden = true
    setupPauseWhenHidden()
    try {
        setStatus("Starting...")
        __engine_start(ENGINE_CONFIG)
        setupMods(game, notice)
        canvas.focus({ preventScroll: true })
    } catch (err) {
        showError("The game failed to start", describe(err))
    }
}

run()
