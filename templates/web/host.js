// The host page API: a small versioned postMessage protocol between the game in a frame and the
// page that embeds it (docs/WEB_EMBEDDING.md). Off unless the game names the host origins.
//
//   host -> game   {efe: 1, type: "hello"}                 answered with "ready" or "state"
//                  {efe: 1, type: "pause" | "resume", nonce}
//                  {efe: 1, type: "mute", nonce, muted: boolean}
//   game -> host   {efe: 1, type: "ready", nonce}          the game is loaded
//                  {efe: 1, type: "state", nonce, state: "loading" | "ready" | "running", paused, muted}
//                  {efe: 1, type: "error", nonce, message}

const VERSION = 1

/** The entries of `list` that are exact web origins ("https://portal.example"). */
export function validOrigins(list) {
    return list.filter((origin) => {
        try {
            return origin !== "null" && new URL(origin).origin === origin
        } catch {
            return false
        }
    })
}

/** The type of an accepted message from the host, or null. `nonce` is the session's. */
export function accept(data, nonce) {
    if (typeof data !== "object" || data === null || data.efe !== VERSION) return null
    if (data.type === "hello") return "hello"
    if (data.nonce !== nonce) return null
    if (data.type === "pause" || data.type === "resume") return data.type
    if (data.type === "mute" && typeof data.muted === "boolean") return "mute"
    return null
}

/** Routes every connection to a speaker through a gain node, so that the host can mute. */
function audioGate() {
    const node = globalThis.AudioNode?.prototype
    const gains = new Map() // context -> gain node
    let muted = false
    if (node) {
        const connect = node.connect
        node.connect = function (to, ...rest) {
            if (!(globalThis.AudioDestinationNode && to instanceof globalThis.AudioDestinationNode)) {
                return connect.call(this, to, ...rest)
            }
            let gain = gains.get(to.context)
            if (!gain) {
                gain = to.context.createGain()
                gain.gain.value = muted ? 0 : 1
                connect.call(gain, to)
                gains.set(to.context, gain)
            }
            connect.call(this, gain)
            return to
        }
    }
    return (on) => {
        muted = on
        for (const gain of gains.values()) gain.gain.value = on ? 0 : 1
    }
}

/**
 * `origins`: who may control the game. `onPause(bool)` pauses or resumes it. Returns
 * `{ state(name), paused(bool), error(message) }`, which do nothing when the API is off.
 */
export function createHostApi({ origins, onPause }) {
    const allowed = validOrigins(origins)
    if (window.self === window.top || !allowed.length) {
        return { enabled: false, state() {}, paused() {}, error() {} }
    }
    const setMuted = audioGate()
    const nonce = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("")
    let targets = allowed // until one of them speaks
    let state = "loading", paused = false, muted = false, ready = false
    const send = (type, extra) => {
        // A target that is not the parent's origin is dropped by the browser.
        for (const origin of targets) window.parent.postMessage({ efe: VERSION, type, nonce, ...extra }, origin)
    }
    const report = () => send("state", { state, paused, muted })
    addEventListener("message", (e) => {
        if (e.source !== window.parent || !allowed.includes(e.origin)) return
        const type = accept(e.data, nonce)
        if (!type) return
        targets = [e.origin]
        if (type === "hello") {
            if (ready) send("ready")
            report()
        } else if (type === "mute") {
            muted = e.data.muted
            setMuted(muted)
            report()
        } else {
            onPause(type === "pause")
        }
    })
    return {
        enabled: true,
        state(name) {
            state = name
            if (!ready && name !== "loading") {
                ready = true
                send("ready")
            }
            report()
        },
        paused(on) {
            if (paused === on) return
            paused = on
            report()
        },
        error(message) { send("error", { message }) },
    }
}
