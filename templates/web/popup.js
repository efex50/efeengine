// Popup bridge page for `WindowDesc::web_popup()` (WebGPU only, OffscreenCanvas transport).
// Plain JS, no wasm: transfers `<canvas>` to the opener document and forwards input as plain data.
// See docs/WEB_POPUP_PLAN.md.

const CHANNEL = "efe-popup"
const ORIGIN = window.location.origin
const GAME_KEYS = new Set([
    "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Space", "Tab",
    "PageUp", "PageDown", "Home", "End", "Backspace",
])

const canvas = document.getElementById("canvas")
const hint = document.getElementById("hint")
let closing = false
let hintTimer = 0
let dprMedia = null
let wantFullscreen = false
let wantGrab = false

function showHint(text, timeoutMs = 4000) {
    hint.textContent = text
    hint.hidden = false
    clearTimeout(hintTimer)
    if (timeoutMs > 0) {
        hintTimer = setTimeout(() => { hint.hidden = true }, timeoutMs)
    }
}

function openerLive() {
    try {
        return !!window.opener && !window.opener.closed
    } catch {
        return false
    }
}

function post(msg, transfer) {
    if (!ORIGIN || ORIGIN === "null" || !openerLive()) return false
    const payload = { channel: CHANNEL, ...msg }
    try {
        if (transfer) window.opener.postMessage(payload, ORIGIN, transfer)
        else window.opener.postMessage(payload, ORIGIN)
        return true
    } catch (err) {
        console.warn("efe popup postMessage failed:", err)
        return false
    }
}

function notifyClosed() {
    if (closing) return
    closing = true
    post({ type: "closed" })
}

function cssSize() {
    const w = canvas.clientWidth || window.innerWidth || 0
    const h = canvas.clientHeight || window.innerHeight || 0
    return [w, h]
}

function sendSize() {
    post({ type: "resized", css: cssSize(), dpr: window.devicePixelRatio || 1 })
    armDprListener()
}

function armDprListener() {
    const dpr = window.devicePixelRatio || 1
    if (dprMedia) {
        dprMedia.removeEventListener("change", sendSize)
        dprMedia = null
    }
    if (typeof window.matchMedia === "function") {
        dprMedia = window.matchMedia(`(resolution: ${dpr}dppx)`)
        dprMedia.addEventListener("change", sendSize)
    }
}

function forwardPointer(phase, e) {
    const rect = canvas.getBoundingClientRect()
    post({
        type: "pointer",
        phase,
        pointerType: e.pointerType || "mouse",
        pointerId: e.pointerId || 0,
        x: e.clientX - rect.left,
        y: e.clientY - rect.top,
        dx: e.movementX || 0,
        dy: e.movementY || 0,
        buttons: e.buttons || 0,
        dpr: window.devicePixelRatio || 1,
        locked: document.pointerLockElement === canvas,
    })
}

function requestFs() {
    const el = document.documentElement
    const fn = el.requestFullscreen || el.webkitRequestFullscreen
    if (!fn) return
    Promise.resolve()
        .then(() => fn.call(el))
        .then(() => { hint.hidden = true })
        .catch(() => showHint("Click inside this window to enter fullscreen"))
}

function exitFs() {
    const fn = document.exitFullscreen || document.webkitExitFullscreen
    if (!fn || !document.fullscreenElement) return
    Promise.resolve().then(() => fn.call(document)).catch(() => {})
}

function handleOpenerMessage(ev) {
    if (!ORIGIN || ORIGIN === "null" || ev.origin !== ORIGIN || ev.source !== window.opener) return
    const msg = ev.data
    if (!msg || typeof msg !== "object" || msg.channel !== CHANNEL) return
    switch (msg.type) {
        case "title":
            if (typeof msg.title === "string") document.title = msg.title
            break
        case "cursor":
            if (typeof msg.value === "string") canvas.style.cursor = msg.value
            break
        case "fullscreen":
            wantFullscreen = !!msg.on
            if (wantFullscreen) requestFs()
            else exitFs()
            break
        case "grab":
            wantGrab = !!msg.on
            if (wantGrab && canvas.requestPointerLock) {
                Promise.resolve().then(() => canvas.requestPointerLock()).catch(() => {})
            } else if (!wantGrab && document.pointerLockElement && document.exitPointerLock) {
                document.exitPointerLock()
            }
            break
        case "close":
            closing = true
            window.close()
            break
    }
}

function start() {
    if (!openerLive() || !ORIGIN || ORIGIN === "null") {
        window.close()
        return
    }
    if (typeof canvas.transferControlToOffscreen !== "function") {
        const message = "OffscreenCanvas is not supported in this browser"
        showHint(message, 0)
        post({ type: "error", message })
        return
    }

    window.addEventListener("message", handleOpenerMessage)

    let offscreen
    try {
        offscreen = canvas.transferControlToOffscreen()
    } catch (err) {
        const message = String(err && err.message ? err.message : err)
        showHint(`Popup surface failed: ${message}`, 0)
        post({ type: "error", message })
        return
    }

    const ok = post({ type: "surface", canvas: offscreen, css: cssSize(), dpr: window.devicePixelRatio || 1 }, [offscreen])
    if (!ok) {
        const message = "Could not transfer OffscreenCanvas to opener window"
        showHint(message, 0)
        post({ type: "error", message })
        return
    }

    // Resize and DPR tracking.
    if (typeof ResizeObserver === "function") {
        new ResizeObserver(sendSize).observe(canvas)
    }
    window.addEventListener("resize", sendSize)
    armDprListener()

    // Pointer, wheel, keyboard, IME, focus, fullscreen and pointer lock.
    canvas.addEventListener("pointerdown", (e) => {
        canvas.focus({ preventScroll: true })
        if (wantFullscreen && !document.fullscreenElement) requestFs()
        if (wantGrab && document.pointerLockElement !== canvas && canvas.requestPointerLock) {
            Promise.resolve().then(() => canvas.requestPointerLock()).catch(() => {})
        }
        try { canvas.setPointerCapture(e.pointerId) } catch { /* synthetic or unsupported */ }
        forwardPointer("down", e)
    })
    for (const [kind, phase] of [
        ["pointermove", "move"],
        ["pointerup", "up"],
        ["pointercancel", "cancel"],
        ["pointerleave", "leave"],
    ]) {
        canvas.addEventListener(kind, (e) => forwardPointer(phase, e))
    }
    canvas.addEventListener("wheel", (e) => {
        e.preventDefault()
        post({ type: "wheel", dx: e.deltaX, dy: e.deltaY, mode: e.deltaMode, dpr: window.devicePixelRatio || 1 })
    }, { passive: false })
    canvas.addEventListener("contextmenu", (e) => e.preventDefault())

    for (const [kind, down] of [["keydown", true], ["keyup", false]]) {
        window.addEventListener(kind, (e) => {
            if (GAME_KEYS.has(e.code) && !e.ctrlKey && !e.altKey && !e.metaKey) {
                e.preventDefault()
            }
            post({
                type: "key",
                down,
                code: e.code,
                key: e.key,
                location: e.location,
                repeat: e.repeat,
                shift: e.shiftKey,
                ctrl: e.ctrlKey,
                alt: e.altKey,
                meta: e.metaKey,
                capsLock: e.getModifierState("CapsLock"),
                numLock: e.getModifierState("NumLock"),
                altGraph: e.getModifierState("AltGraph"),
                composing: e.isComposing,
            })
        })
    }
    window.addEventListener("compositionupdate", (e) => {
        post({ type: "composition", end: false, data: e.data || "" })
    })
    window.addEventListener("compositionend", (e) => {
        post({ type: "composition", end: true, data: e.data || "" })
    })
    window.addEventListener("focus", () => post({ type: "focus", focused: true }))
    // A new popup usually has the focus already, before this listener exists.
    if (document.hasFocus()) post({ type: "focus", focused: true })
    window.addEventListener("blur", () => post({ type: "focus", focused: false }))
    document.addEventListener("fullscreenchange", () => {
        const on = !!document.fullscreenElement
        if (on) hint.hidden = true
        post({ type: "fullscreen", on })
    })
    document.addEventListener("pointerlockchange", () => {
        post({ type: "pointerlock", locked: document.pointerLockElement === canvas })
    })

    // Lifecycle: notify opener on close, and close ourselves if the opener tab disappears or reloads.
    window.addEventListener("pagehide", notifyClosed)
    const timer = setInterval(() => {
        if (!openerLive()) {
            clearInterval(timer)
            closing = true
            window.close()
        }
    }, 500)
}

start()
