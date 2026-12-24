// The one service worker of an efeengine web build (own implementation, no third-party code):
//   * offline cache of every file listed in asset-manifest.json, updated by content hash,
//   * each page keeps the build it was loaded from until it is reloaded, also after a newer worker
//     took over (two tabs during an update),
//   * COOP / COEP / CORP headers on every same-origin response (network and cache), so the page is
//     cross-origin isolated (SharedArrayBuffer, wasm threads) offline and on hosts without headers.
// The web build (xtask / scripts/web.py) writes asset-manifest.json and stamps BUILD_HASH. See
// docs/PWA_PLAN.md.
const BUILD_HASH = "__EFE_BUILD_HASH__"

const SCOPE = self.registration.scope // ends with "/"
// Cache Storage and clients.matchAll are per origin: other games on it must not share names.
const SCOPE_KEY = encodeURIComponent(new URL(SCOPE).pathname)
const PREFIX = `efe-app:${SCOPE_KEY}:`
const LEGACY_PREFIX = "efe-app-"                  // earlier worker: no scope in the name, see OWNER_URL
const CACHE = PREFIX + BUILD_HASH
const META = `efe-meta:${SCOPE_KEY}`              // which cache each page and worker reads from

const urlFor = (path) => new URL(path.split("/").map(encodeURIComponent).join("/"), SCOPE).href
const MANIFEST_URL = urlFor("asset-manifest.json") // stored last: marks a complete cache
const OWNER_URL = urlFor(".efe-owner")             // stored first: tells legacy caches of scopes apart
const clientKey = (id) => urlFor(".efe-client/" + id)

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

/** The caches of this app (this scope), including the current one, oldest first. */
async function ownCaches() {
    const out = []
    for (const name of await caches.keys()) {
        if (!name.startsWith(PREFIX) && !name.startsWith(LEGACY_PREFIX)) continue
        const cache = await caches.open(name)
        if (name.startsWith(PREFIX) || await cache.match(OWNER_URL)) out.push({ name, cache })
    }
    return out
}

/** `{ cache, owner }` of a client: the cache it reads from and the window that keeps it alive. */
async function clientRecord(id) {
    if (!id) return null
    const res = await (await caches.open(META)).match(clientKey(id))
    return res ? res.json() : null
}

async function setClientRecord(id, record) {
    if (id) await (await caches.open(META)).put(clientKey(id), new Response(JSON.stringify(record)))
}

const windows = () => self.clients.matchAll({ type: "window", includeUncontrolled: true })

/** Deletes the caches no open page reads from. */
async function cleanup() {
    // A newer worker's half or fully built cache has no reader yet.
    if (self.registration.installing || self.registration.waiting) return
    const live = new Set((await windows()).map((c) => c.id))
    const used = new Set([CACHE])
    const meta = await caches.open(META)
    for (const req of await meta.keys()) {
        const record = await (await meta.match(req))?.json()
        if (record && live.has(record.owner)) used.add(record.cache)
        else await meta.delete(req)
    }
    for (const { name } of await ownCaches()) {
        if (!used.has(name)) await caches.delete(name)
    }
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
        // The pages report it: main.js names the reason when it has to use the fallback worker.
        for (const client of await windows()) {
            if (client.url.startsWith(SCOPE)) client.postMessage({ type: "efe-install-failed", reason: String(err.message || err) })
        }
        throw err
    }
})()))

self.addEventListener("activate", (e) => e.waitUntil((async () => {
    // Pages an earlier worker served without recording them keep the newest earlier build.
    const earlier = (await ownCaches()).filter(({ name }) => name !== CACHE).pop()
    for (const client of await windows()) {
        if (!await clientRecord(client.id)) {
            await setClientRecord(client.id, { cache: earlier ? earlier.name : CACHE, owner: client.id })
        }
    }
    await cleanup()
    await self.clients.claim()
})()))

/** The build hash of `name` if every file of its manifest is in the cache, else null. */
async function completeBuild(name) {
    if (!await caches.has(name)) return null
    const cache = await caches.open(name)
    const res = await cache.match(MANIFEST_URL)
    if (!res) return null
    const manifest = await res.json()
    const have = new Set((await cache.keys()).map((r) => r.url))
    return Object.keys(manifest.files).every((path) => have.has(urlFor(path))) ? manifest.build_hash : null
}

// Messages from main.js:
//   { type: "SKIP_WAITING" }  activate this waiting worker now
//   { type: "efe-hello" }     reply on ports[0] with { build, complete, cache } of the page's own
//                             cache (main.js and crates/platform/src/fs/pwa.rs)
self.addEventListener("message", (e) => {
    const type = e.data && e.data.type
    if (type === "SKIP_WAITING") self.skipWaiting()
    if (type !== "efe-hello" || !e.source) return
    e.waitUntil((async () => {
        let record = await clientRecord(e.source.id)
        if (!record) {
            record = { cache: CACHE, owner: e.source.id }
            await setClientRecord(e.source.id, record)
        }
        const build = await completeBuild(record.cache)
        e.ports[0]?.postMessage({ build, complete: build !== null, cache: record.cache })
        await cleanup()
    })())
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

/** The cache a request is served from: the current build for a new page, otherwise the build of
 *  the requesting page or worker. Records the client the request creates. */
async function cacheFor(event) {
    if (event.request.mode === "navigate") {
        const id = event.resultingClientId
        await setClientRecord(id, { cache: CACHE, owner: id })
        return CACHE
    }
    const record = await clientRecord(event.clientId) || { cache: CACHE, owner: event.clientId }
    // A worker script: the worker reads from the same build and lives as long as its page.
    if (event.resultingClientId) await setClientRecord(event.resultingClientId, record)
    return await caches.has(record.cache) ? record.cache : CACHE
}

async function respond(event, url) {
    const req = event.request
    const cache = await caches.open(await cacheFor(event))
    let path = scopePath(url)
    if (path === "") path = "index.html"
    const key = path === null ? null : urlFor(path)

    // The worker script itself: network first.
    if (path === "sw.js") {
        try {
            return isolate(await fetch(req, { cache: "no-store" }))
        } catch (err) {
            const hit = await cache.match(key)
            if (hit) return isolate(hit)
            throw err
        }
    }

    // Files of the build, its asset-manifest.json included: cache first (one consistent set).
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
    e.respondWith(respond(e, url).catch((err) => {
        console.error("sw: fetch failed", req.url, err)
        return Response.error()
    }))
})
