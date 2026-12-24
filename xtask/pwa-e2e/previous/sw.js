// The one service worker of an efeengine web build (own implementation, no third-party code):
//   * offline cache of every file listed in asset-manifest.json, updated by content hash,
//   * COOP / COEP / CORP headers on every same-origin response (network and cache), so the page is
//     cross-origin isolated (SharedArrayBuffer, wasm threads) offline and on hosts without headers.
// The web build (xtask / scripts/web.py) writes asset-manifest.json and stamps BUILD_HASH. See
// docs/PWA_PLAN.md.
const BUILD_HASH = "__EFE_BUILD_HASH__"
const PREFIX = "efe-app-"
const CACHE = PREFIX + BUILD_HASH

const SCOPE = self.registration.scope // ends with "/"
const urlFor = (path) => new URL(path.split("/").map(encodeURIComponent).join("/"), SCOPE).href
const MANIFEST_URL = urlFor("asset-manifest.json") // stored last: marks a complete cache
const OWNER_URL = urlFor(".efe-owner")             // stored first: Cache Storage is per origin,
                                                   // other games on it also use the efe-app- prefix

const ISOLATION = {
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cross-Origin-Embedder-Policy": "require-corp",
    "Cross-Origin-Resource-Policy": "same-origin",
}

/** A copy of `res` with the isolation headers (also drops the `redirected` flag). */
function isolate(res) {
    if (res.status === 0) return res // opaque / error responses cannot be rewrapped
    const headers = new Headers(res.headers)
    for (const [k, v] of Object.entries(ISOLATION)) headers.set(k, v)
    const body = [101, 204, 205, 304].includes(res.status) ? null : res.body
    return new Response(body, { status: res.status, statusText: res.statusText, headers })
}

async function sha256(buffer) {
    const digest = await crypto.subtle.digest("SHA-256", buffer)
    return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("")
}

/** The caches of this app (this scope), including the current one. */
async function ownCaches() {
    const out = []
    for (const name of await caches.keys()) {
        if (!name.startsWith(PREFIX)) continue
        const cache = await caches.open(name)
        if (await cache.match(OWNER_URL)) out.push({ name, cache })
    }
    return out
}

/** The files of the complete caches of earlier builds: `path\nhash` -> the cache holding it. */
async function previousEntries() {
    const have = new Map()
    for (const { cache } of await ownCaches()) {
        const res = await cache.match(MANIFEST_URL)
        if (!res) continue
        try {
            for (const [path, hash] of Object.entries((await res.json()).files)) have.set(path + "\n" + hash, cache)
        } catch (e) {
            console.warn("sw: unreadable manifest in an old cache", e)
        }
    }
    return have
}

async function precache() {
    const res = await fetch(MANIFEST_URL, { cache: "no-store" })
    if (!res.ok) throw new Error(`asset-manifest.json: ${res.status}`)
    const text = await res.text()
    const manifest = JSON.parse(text)
    // sw.js and the manifest must come from the same deployment.
    if (manifest.build_hash !== BUILD_HASH) throw new Error("asset-manifest.json is from another build")

    const previous = await previousEntries()
    const cache = await caches.open(CACHE)
    await cache.put(OWNER_URL, new Response(""))

    let reused = 0, fetched = 0
    const queue = Object.entries(manifest.files)
    const worker = async () => {
        for (let next = queue.shift(); next; next = queue.shift()) {
            const [path, hash] = next
            const url = urlFor(path)
            const old = previous.get(path + "\n" + hash)
            const kept = old && await old.match(url)
            if (kept) {
                await cache.put(url, kept)
                reused++
                continue
            }
            // "no-cache": revalidate with the server, never trust a stale HTTP cache entry.
            const net = await fetch(url, { cache: "no-cache" })
            if (!net.ok) throw new Error(`${path}: ${net.status}`)
            const body = await net.arrayBuffer()
            // A half-published deployment must not be installed.
            if (await sha256(body) !== hash) throw new Error(`${path}: content does not match the manifest`)
            const headers = new Headers(net.headers)
            await cache.put(url, isolate(new Response(body, { status: 200, headers })))
            fetched++
        }
    }
    await Promise.all(Array.from({ length: 4 }, worker))
    await cache.put(MANIFEST_URL, new Response(text, { headers: { "Content-Type": "application/json", ...ISOLATION } }))
    console.log(`sw: build ${BUILD_HASH.slice(0, 12)} cached (${fetched} downloaded, ${reused} reused)`)
}

// No skipWaiting() here: a running game keeps its version until the page asks (see `message`).
// The first install has nothing to wait for and activates at once.
self.addEventListener("install", (e) => e.waitUntil((async () => {
    const existed = await caches.has(CACHE)
    try {
        await precache()
    } catch (err) {
        // The old version keeps working. Never delete a cache an active worker may be using.
        if (!existed) await caches.delete(CACHE)
        console.error("sw: install failed", err)
        throw err
    }
})()))

self.addEventListener("activate", (e) => e.waitUntil((async () => {
    for (const { name } of await ownCaches()) {
        if (name !== CACHE) await caches.delete(name)
    }
    await self.clients.claim()
})()))

self.addEventListener("message", (e) => {
    if (e.data && e.data.type === "SKIP_WAITING") self.skipWaiting()
})

/** Path of a request relative to the scope, or null when it is outside it. */
function scopePath(url) {
    const base = new URL(SCOPE).pathname
    if (!url.pathname.startsWith(base)) return null
    try {
        return url.pathname.slice(base.length).split("/").map(decodeURIComponent).join("/")
    } catch {
        return null
    }
}

async function respond(req, url) {
    const cache = await caches.open(CACHE)
    let path = scopePath(url)
    if (path === "") path = "index.html"
    const key = path === null ? null : urlFor(path)

    // The manifest describes what is on the server: network first.
    if (path === "asset-manifest.json" || path === "sw.js") {
        try {
            return isolate(await fetch(req, { cache: "no-store" }))
        } catch (err) {
            const hit = await cache.match(key)
            if (hit) return isolate(hit)
            throw err
        }
    }

    // Files of this build: cache first (the build is one consistent set).
    const hit = key && await cache.match(key)
    if (hit) return isolate(hit)

    try {
        return isolate(await fetch(req))
    } catch (err) {
        // Offline navigation to some other URL of the app: serve the page.
        const page = req.mode === "navigate" && await cache.match(urlFor("index.html"))
        if (page) return isolate(page)
        throw err
    }
}

self.addEventListener("fetch", (e) => {
    const req = e.request
    const url = new URL(req.url)
    if (req.method !== "GET" || url.origin !== self.location.origin) return
    // Chrome bug: only-if-cached requests with a non-same-origin mode throw.
    if (req.cache === "only-if-cached" && req.mode !== "same-origin") return
    e.respondWith(respond(req, url).catch((err) => {
        console.error("sw: fetch failed", req.url, err)
        return Response.error()
    }))
})
