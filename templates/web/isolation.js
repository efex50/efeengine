// Cross-origin isolation beyond the normal path (sw.js adds the headers): why a page is not isolated,
// and the fallback for a sw.js that cannot install because a file of the build is missing, rewritten
// or too big for the quota. The fallback (coi-serviceworker.min.js, third party) only adds headers:
// no cache, no offline. A working sw.js is never replaced by it, and sw.js takes over after it installs.

export const FALLBACK = "coi-serviceworker.min.js"

export const isFallback = (worker) => !!worker && worker.scriptURL === new URL(FALLBACK, location.href).href

export const session = {
    get: (k) => { try { return sessionStorage.getItem(k) } catch { return null } },
    set: (k, v) => { try { sessionStorage.setItem(k, v); return true } catch { return false } },
    remove: (k) => { try { sessionStorage.removeItem(k) } catch { /* storage blocked */ } },
}

/** A frame whose embedding page is not known to be isolated: no worker here can change that. */
export function embeddedWithoutIsolation() {
    if (window.self === window.top) return false
    try { return window.top.crossOriginIsolated !== true } catch { return true } // cross-origin parent
}

/**
 * Why the page is not cross-origin isolated: "insecure", "no-worker" (switched off or unsupported),
 * "embedded" (in a page that is not isolated) or "sw-failed" (no worker could add the headers).
 */
export function isolationProblem(workerEnabled) {
    if (!self.isSecureContext) return "insecure"
    if (!workerEnabled || !("serviceWorker" in navigator)) return "no-worker"
    if (embeddedWithoutIsolation()) return "embedded"
    return "sw-failed"
}

/** Resolves when the registration has an active worker; rejects if its install fails. */
export function waitForActive(reg) {
    return new Promise((resolve, reject) => {
        if (reg.active) return resolve()
        const worker = reg.installing || reg.waiting
        if (!worker) return reject(new Error("no service worker is installing"))
        const check = () => {
            if (worker.state === "activated") resolve()
            else if (worker.state === "redundant") reject(new Error("service worker install failed"))
        }
        worker.addEventListener("statechange", check)
        check()
    })
}

/** What the page half of the fallback script would send its worker. */
export function configureFallback(worker) {
    const credentialless = window.chrome !== undefined || window.netscape !== undefined
    worker.postMessage({ type: "coepCredentialless", value: credentialless })
}

/** Resolves with the message of sw.js's failed install (its `efe-install-failed`). */
export function installFailure() {
    return new Promise((resolve) => {
        navigator.serviceWorker.addEventListener("message", (e) => {
            if (e.data?.type === "efe-install-failed") resolve(e.data.reason)
        })
        navigator.serviceWorker.startMessages()
    })
}

/**
 * For a page that is not isolated and whose sw.js did not install: registers the fallback and
 * reloads, at most once per session. Resolves `{ reloading }`, or `{ error }` when the fallback
 * cannot help; `{}` when it does not apply (embedded, or the scope has a worker of its own).
 */
export async function useFallback() {
    if (embeddedWithoutIsolation()) return {}
    try {
        let reg = await navigator.serviceWorker.getRegistration("./")
        if (reg?.scope !== new URL("./", location.href).href) reg = undefined // a parent directory's
        if (reg?.active && !isFallback(reg.active)) return {}
        if (!reg?.active) {
            reg = await navigator.serviceWorker.register("./" + FALLBACK, { updateViaCache: "none" })
            await waitForActive(reg)
        }
        configureFallback(reg.active)
        if (session.get("efe-coi-fallback-reloaded") || !session.set("efe-coi-fallback-reloaded", "1")) {
            return { error: "the page is still not isolated after a reload" }
        }
        location.reload()
        return { reloading: true }
    } catch (e) {
        return { error: e.message || String(e) }
    }
}
