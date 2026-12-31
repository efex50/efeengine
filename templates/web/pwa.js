// The app side of the page: the service worker (registration, updates, the offline copy), install,
// display mode and wake lock. In a frame there is no install button, no update toast, no reload to
// gain isolation and no wake lock unless the game asks. `window.__efePwa` is the game's API
// (README.md, "PWA").

import { embedded } from "./embed.js"
import {
    FALLBACK, configureFallback, embeddedWithoutIsolation, installFailure, isFallback, session, useFallback,
    waitForActive,
} from "./isolation.js"

const $ = (id) => document.getElementById(id)

/** Throws in some sandboxed frames instead of being absent. */
function container() {
    try { return navigator.serviceWorker } catch { return undefined }
}

const bounded = (promise, ms, value) => Promise.race([promise, new Promise((r) => setTimeout(r, ms, value))])

/** Posts `message` with a reply port; resolves the reply, or null after `ms`. */
function ask(worker, message, ms) {
    return new Promise((resolve) => {
        const { port1, port2 } = new MessageChannel()
        const done = (value) => { clearTimeout(timer); port1.close(); resolve(value) }
        const timer = setTimeout(() => done(null), ms)
        port1.onmessage = (e) => done(e.data)
        worker.postMessage(message, [port2])
    })
}

export function createPwa({ config, canvas, setStatus }) {
    // ---- display mode, orientation, wake lock ----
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
    let wakeWanted = !embedded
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
    /** Turns the screen wake lock on (the default, except in a frame) or off. */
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

    // ---- install, update, offline copy ----
    // Events on window: "efepwachange" (canInstall() or hasUpdate() may have changed) and
    // "efe:pwa-state" (installability or display mode; detail = { installable, displayMode, standalone }).
    let installPrompt = null // the deferred beforeinstallprompt event
    let registration = null
    let waitingWorker = null // an installed update that waits for SKIP_WAITING
    let applying = false
    let outdated = false   // another tab applied an update; this page still runs the earlier build
    let bootBuild = null   // build_hash this page booted with
    let offlineBuild = null // build_hash the worker holds completely for this page
    let variant             // the wasm package this page runs
    let isolationFailure = null // set when both sw.js and the fallback failed

    const enabled = () => config.serviceWorker && !!container() && self.isSecureContext

    /** The reply of the controlling worker about the cache it serves this page from. */
    function hello(wanted = variant) {
        const controller = container()?.controller
        // The fallback holds no files and would not answer.
        if (!controller || isFallback(controller)) return Promise.resolve(null)
        return ask(controller, { type: "efe-hello", variant: wanted }, 3000)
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
        if (button) button.hidden = embedded || !installPrompt
        if (toast) toast.hidden = embedded || (!waitingWorker && !outdated)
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

    if (!embedded) {
        addEventListener("beforeinstallprompt", (e) => {
            e.preventDefault()
            installPrompt = e
            pwaChanged()
        })
    }
    addEventListener("appinstalled", () => { installPrompt = null; pwaChanged() })
    $("pwa-install")?.addEventListener("click", () => { window.__efePwa.install(); canvas.focus({ preventScroll: true }) })
    // A game may draw its own buttons in the top right corner. While one of them is under a page
    // button, the page button steps aside, so the game's button stays visible and clickable.
    const pageButtons = ["pwa-install", "fs"].map($).filter(Boolean), gameUi = $("ui")
    function makeRoomForGameUi() {
        for (const button of pageButtons) {
            const r = button.getBoundingClientRect()
            if (!gameUi || !r.width) continue
            const points = [[r.left, r.top], [r.right - 1, r.top], [r.left, r.bottom - 1], [r.right - 1, r.bottom - 1],
                [r.left + r.width / 2, r.top + r.height / 2]]
            const covered = points.some(([x, y]) => document.elementsFromPoint(x, y).some((el) => gameUi.contains(el) && el.matches("button, input, textarea, select")))
            button.style.visibility = covered ? "hidden" : ""
        }
    }
    if (pageButtons.length) setInterval(makeRoomForGameUi, 400)
    $("pwa-reload")?.addEventListener("click", () => window.__efePwa.applyUpdate())

    function watchForUpdates(reg) {
        const offer = (worker) => { waitingWorker = worker; pwaChanged() }
        const track = (worker) => {
            if (!worker) return
            const check = () => {
                // "installed" with a controller: an update. Without one it is the first install. Over the
                // fallback it is no update either, and SKIP_WAITING must not be sent: Chromium can then keep
                // the fallback busy for good and hang the next load. sw.js takes over when the tabs close.
                if (worker.state === "installed" && container().controller && !isFallback(reg.active)) offer(worker)
                else if (worker === waitingWorker) offer(null) // activated or replaced
            }
            worker.addEventListener("statechange", check)
            check()
        }
        if (reg.waiting && container().controller) track(reg.waiting)
        track(reg.installing)
        reg.addEventListener("updatefound", () => track(reg.installing))
    }

    /**
     * Activates an update an earlier visit downloaded, before the game starts: nothing is lost by the
     * reload then. Returns true when the page is reloading. Without this only the button or closing
     * every tab would end the old version; a reload does not.
     */
    async function applyAtLaunch(sw) {
        if (!sw.controller || isFallback(sw.controller)) return false
        const reg = await bounded(sw.getRegistration("./"), 3000, null).catch(() => null)
        if (!reg?.waiting || isFallback(reg.active)) return false
        setStatus("Updating...")
        applying = true // the reload is in the `controllerchange` listener
        const changed = new Promise((resolve) => sw.addEventListener("controllerchange", () => resolve(true), { once: true }))
        reg.waiting.postMessage({ type: "SKIP_WAITING" })
        if (await bounded(changed, 5000, false)) return true
        applying = false // too late now: a takeover during the game only offers the reload
        return false
    }

    /** The browser looks for a new sw.js on navigation only; a game can stay open for days. */
    function checkRegularly(reg) {
        const HOUR = 3600000
        let last = Date.now()
        const look = () => {
            if (document.hidden || waitingWorker || Date.now() - last < HOUR) return
            last = Date.now()
            reg.update().catch(() => {}) // offline
        }
        document.addEventListener("visibilitychange", look)
        setInterval(look, HOUR / 4)
    }

    /**
     * Registers the worker. `needsIsolation`: this build would run its threads on an isolated page
     * and this one is not; `optional`: it also runs without. Returns true when the page is
     * reloading and startup must stop.
     */
    async function setup({ needsIsolation, optional }) {
        if (self.crossOriginIsolated) session.remove("efe-coi-reloaded")
        if (!config.serviceWorker) return false
        const sw = container()
        if (!sw || !self.isSecureContext) {
            console.warn("sw: service workers need a secure context (https or localhost)")
            return false
        }
        // Reload once when the version this tab asked for takes over. When another tab applied it, this
        // one keeps running (the worker keeps serving it the old build) and offers the reload. The
        // first install only gives the page its first controller.
        let controlled = !!sw.controller, reloading = false
        sw.addEventListener("controllerchange", () => {
            const update = controlled
            controlled = true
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
        if (await applyAtLaunch(sw)) return true
        if (isFallback(sw.controller)) configureFallback(sw.controller)
        const reported = installFailure()
        let warned = false
        const underFallback = (reason) => {
            if (warned || !isFallback(sw.controller)) return
            warned = true
            console.warn(`sw: sw.js failed to install (${reason}); ${FALLBACK} isolates the page, without offline support`)
        }
        reported.then(underFallback)

        const ready = sw.register("./sw.js", { updateViaCache: "none" }).then((reg) => {
            if (!reg) throw new Error("service workers are blocked") // some tools answer with nothing
            registration = reg
            watchForUpdates(reg)
            checkRegularly(reg)
            return reg
        })
        // Nothing waits for the worker on an isolated page, and a frame is never reloaded for one:
        // no worker can isolate it without the embedding page, save Document-Isolation-Policy on
        // its next load.
        if (self.crossOriginIsolated || !needsIsolation || embeddedWithoutIsolation()) {
            ready.catch((e) => {
                underFallback(e.message)
                console.warn("sw registration failed", e)
            })
            return false
        }
        // Not isolated: the server sends no COOP/COEP. Once the worker is active, reload so that the
        // page itself is served through it; guard against loops.
        setStatus("Preparing...")
        // With a build that runs without threads, a worker that never shows up is not waited for.
        const patience = (promise) => (optional ? bounded(promise, 20000, null) : promise)
        let reason = null
        try {
            const reg = await patience(ready)
            if (!reg) return false
            if (!isFallback(reg.active)) {
                if (await patience(waitForActive(reg).then(() => true)) === null) return false
                // Downloaded by the worker before the reload, so that it is fetched once.
                await ask(reg.active, { type: "efe-variant", variant: "mt" }, 180000)
                if (!session.get("efe-coi-reloaded") && session.set("efe-coi-reloaded", "1")) {
                    location.reload()
                    return true
                }
                return false
            }
        } catch (e) {
            console.warn("sw failed", e)
            // The worker knows why its install failed; the message may trail the state change.
            reason = await bounded(reported, 1000, e.message)
        }
        if (!config.coiFallback) return false
        const { reloading: restart, error } = await useFallback()
        if (error) isolationFailure = `sw.js: ${reason ?? "did not take over"}\n${FALLBACK}: ${error}`
        return !!restart
    }

    return {
        setup,
        setupWakeLock,
        handshake,
        isolationFailure: () => isolationFailure,
        setBuild: (hash) => { bootBuild = hash },
        /** The variants the controlling worker holds completely (offline start). */
        cachedVariants: async (wanted) => (await hello(wanted))?.variants ?? [],
        /** Has the worker cache the package the page runs, so that it works offline. */
        async keepOffline(running) {
            variant = running
            if (!enabled()) return
            const reg = await container().ready
            for (const worker of [reg.active, reg.waiting]) {
                if (!worker || isFallback(worker)) continue
                const reply = await ask(worker, { type: "efe-variant", variant }, 600000)
                if (reply && !reply.ok) console.warn(`sw: no offline copy: ${reply.reason}`)
            }
            await handshake()
        },
    }
}
