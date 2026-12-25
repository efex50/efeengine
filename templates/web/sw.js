// The one service worker of an efeengine web build (own implementation, no third-party code):
//   * offline cache of every file listed in asset-manifest.json, updated by content hash,
//   * each page keeps the build it was loaded from until it is reloaded, also after a newer worker
//     took over (two tabs during an update),
//   * COOP / COEP / Document-Isolation-Policy headers on every same-origin response (network and
//     cache), so the page is cross-origin isolated (SharedArrayBuffer, wasm threads) offline, on
//     hosts without headers and, in browsers with Document-Isolation-Policy, inside a plain frame,
//   * a build may hold two wasm variants (asset-manifest.json `variants`: "mt" and "st"). Only the
//     files common to both and the variant a page runs are downloaded and cached.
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
const VARIANT_KEY = urlFor(".efe-variant")         // in META: the variant the last page asked for

const ISOLATION = {
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cross-Origin-Embedder-Policy": "require-corp",
    // The files are public: a portal may embed the game from another origin.
    "Cross-Origin-Resource-Policy": "cross-origin",
    // Isolates a frame whose embedding page is not isolated (Chromium).
    "Document-Isolation-Policy": "isolate-and-require-corp",
}

/** A copy of `res` with the isolation headers (also drops the `redirected` flag). */
function isolate(res) {
    if (res.status === 0) return res // opaque / error responses cannot be rewrapped
    const headers = new Headers(res.headers)
    for (const [k, v] of Object.entries(ISOLATION)) headers.set(k, v)
    // A policy of the host stays: who may frame the game is its decision.
    if (!headers.has("Content-Security-Policy")) headers.set("Content-Security-Policy", "frame-ancestors *")
    const body = [101, 204, 205, 304].includes(res.status) ? null : res.body
    return new Response(body, { status: res.status, statusText: res.statusText, headers })
}

async function sha256(buffer) {
    const digest = await crypto.subtle.digest("SHA-256", buffer)
    return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("")
}

/** `url` in the cache `name`, without bringing that cache into being: `caches.open` would make a
 *  cache that a concurrent cleanup just deleted again, empty and no longer known as ours. */
const lookup = (name, url) => caches.match(url, { cacheName: name })

/** The names of the caches of this app (this scope), including the current one, oldest first. */
async function ownCaches() {
    const out = []
    for (const name of await caches.keys()) {
        if (name.startsWith(PREFIX) || name.startsWith(LEGACY_PREFIX) && await lookup(name, OWNER_URL)) out.push(name)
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
        if (req.url === VARIANT_KEY) continue
        const record = await (await meta.match(req))?.json()
        if (record && live.has(record.owner)) used.add(record.cache)
        else await meta.delete(req)
    }
    for (const name of await ownCaches()) {
        if (!used.has(name)) await caches.delete(name)
    }
}

async function manifestOf(name) {
    const res = await lookup(name, MANIFEST_URL)
    return res ? res.json() : null
}

/** The paths a page running `variant` needs: the common ones and its own (all, without variants). */
function needed(manifest, variant) {
    const paths = Object.keys(manifest.files)
    if (!manifest.variants) return paths
    const own = new Set(manifest.variants[variant])
    const other = new Set(Object.values(manifest.variants).flat())
    return paths.filter((path) => own.has(path) || !other.has(path))
}

/** The files of the caches of earlier builds: hash -> [[cache name, path]], and what they tell. */
async function previousEntries() {
    const have = new Map()
    let threadedLegacy = false
    for (const name of await ownCaches()) {
        try {
            const manifest = await manifestOf(name)
            if (!manifest) continue
            // Builds from before the variants were all threaded.
            if (!manifest.variants && Object.keys(manifest.files).some((p) => /^pkg\/[^/]+_bg\.wasm$/.test(p))) {
                threadedLegacy = true
            }
            for (const [path, hash] of Object.entries(manifest.files)) {
                if (!have.has(hash)) have.set(hash, [])
                have.get(hash).push([name, path])
            }
        } catch (e) {
            console.warn("sw: unreadable manifest in an old cache", e)
        }
    }
    return { have, threadedLegacy }
}

/** The variants an update has to bring along: those of the open pages and of the last one. */
async function variantsInUse() {
    const meta = await caches.open(META)
    const live = new Set((await windows()).map((c) => c.id))
    const used = new Set()
    for (const req of await meta.keys()) {
        if (req.url === VARIANT_KEY) used.add(await (await meta.match(req)).text())
        else {
            const record = await (await meta.match(req))?.json()
            if (record?.variant && live.has(record.owner)) used.add(record.variant)
        }
    }
    return used
}

/** Puts `paths` of `manifest` into `cache`, verified, reusing what any cache already holds. */
async function store(cache, manifest, paths, previous) {
    const stats = { reused: 0, fetched: 0 }
    const queue = [...paths]
    const worker = async () => {
        for (let path = queue.shift(); path !== undefined; path = queue.shift()) {
            const hash = manifest.files[path]
            const url = urlFor(path)
            let kept
            for (const [old, oldPath] of previous.get(hash) ?? []) {
                kept = await lookup(old, urlFor(oldPath))
                // The type goes with the name, and an identical file can have had another one.
                if (kept && oldPath.split(".").pop() === path.split(".").pop()) break
                kept = undefined
            }
            if (kept) {
                await cache.put(url, kept)
                stats.reused++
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
            stats.fetched++
        }
    }
    await Promise.all(Array.from({ length: 4 }, worker))
    return stats
}

async function precache() {
    const res = await fetch(MANIFEST_URL, { cache: "no-store" })
    if (!res.ok) throw new Error(`asset-manifest.json: ${res.status}`)
    const text = await res.text()
    const manifest = JSON.parse(text)
    // sw.js and the manifest must come from the same deployment.
    if (manifest.build_hash !== BUILD_HASH) throw new Error("asset-manifest.json is from another build")

    const { have, threadedLegacy } = await previousEntries()
    const cache = await caches.open(CACHE)
    await cache.put(OWNER_URL, new Response(""))

    const used = await variantsInUse()
    if (!used.size && threadedLegacy) used.add("mt")
    const known = [...used].filter((v) => manifest.variants?.[v])
    // A first install knows no page yet: the common files now, a variant when the page asks.
    const paths = new Set([needed(manifest), ...known.map((v) => needed(manifest, v))].flat())
    const { reused, fetched } = await store(cache, manifest, paths, have)
    await cache.put(MANIFEST_URL, new Response(text, { headers: { "Content-Type": "application/json", ...ISOLATION } }))
    console.log(`sw: build ${BUILD_HASH.slice(0, 12)} cached (${fetched} downloaded, ${reused} reused)`)
}

// No skipWaiting() here: a running game keeps its version until the page asks (see `message`).
// The first install has nothing to wait for and activates at once.
self.addEventListener("install", (e) => e.waitUntil((async () => {
    try {
        await precache()
    } catch (err) {
        // The old version keeps working. Only a complete cache can have a reader (a new sw.js of
        // the same build), so an incomplete one goes, also one an interrupted install left.
        if (!await (await caches.open(CACHE)).match(MANIFEST_URL)) await caches.delete(CACHE)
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
    const earlier = (await ownCaches()).filter((name) => name !== CACHE).pop()
    for (const client of await windows()) {
        if (!await clientRecord(client.id)) {
            await setClientRecord(client.id, { cache: earlier ?? CACHE, owner: client.id })
        }
    }
    await cleanup()
    await self.clients.claim()
})()))

/**
 * The build hash of `name` if the cache holds every file a page of `variant` needs (any variant
 * when unknown: pages from before the variants), else null. `variants` lists the complete ones.
 */
async function completeBuild(name, variant) {
    const nothing = { build: null, variants: [] }
    if (!await caches.has(name)) return nothing
    const cache = await caches.open(name)
    const manifest = await manifestOf(name)
    if (!manifest) return nothing
    const have = new Set((await cache.keys()).map((r) => r.url))
    const full = (v) => needed(manifest, v).every((path) => have.has(urlFor(path)))
    if (!manifest.variants) return full() ? { build: manifest.build_hash, variants: [] } : nothing
    const variants = Object.keys(manifest.variants).filter(full)
    const complete = variant ? variants.includes(variant) : variants.length > 0
    return { build: complete ? manifest.build_hash : null, variants }
}

/** Downloads one variant into a cache that has its manifest. Concurrent calls share one run. */
const filling = new Map()
function fill(name, variant) {
    const key = `${name} ${variant}`
    if (!filling.has(key)) {
        filling.set(key, (async () => {
            if (!await caches.has(name)) throw new Error("the cache is gone")
            const cache = await caches.open(name)
            const manifest = await manifestOf(name)
            if (!manifest) throw new Error("the build is not installed")
            if (manifest.variants && !manifest.variants[variant]) throw new Error(`the build has no ${variant} variant`)
            const have = new Set((await cache.keys()).map((r) => r.url))
            const missing = needed(manifest, variant).filter((path) => !have.has(urlFor(path)))
            if (missing.length) await store(cache, manifest, missing, (await previousEntries()).have)
        })().finally(() => filling.delete(key)))
    }
    return filling.get(key)
}

/** The record of a page with the variant it names; `create` one for a page seen first. */
async function recordOf(id, variant, create) {
    if (variant) await (await caches.open(META)).put(VARIANT_KEY, new Response(variant))
    let record = await clientRecord(id)
    if (record ? variant && record.variant !== variant : create) {
        record = { ...(record || { cache: CACHE, owner: id }), ...(variant && { variant }) }
        await setClientRecord(id, record)
    }
    return record || { cache: CACHE, owner: id }
}

// Messages from the page:
//   { type: "SKIP_WAITING" }            activate this waiting worker now
//   { type: "efe-hello", variant }      reply on ports[0] with { build, complete, cache, variants }
//                                       of the page's own cache (main.js and
//                                       crates/platform/src/fs/pwa.rs)
//   { type: "efe-variant", variant }    cache that variant's files, then reply { ok, reason }
self.addEventListener("message", (e) => {
    const type = e.data && e.data.type
    if (type === "SKIP_WAITING") self.skipWaiting()
    if ((type !== "efe-hello" && type !== "efe-variant") || !e.source) return
    const variant = ["mt", "st"].includes(e.data.variant) ? e.data.variant : undefined
    e.waitUntil((async () => {
        // Only hello pins a page to a build: efe-variant also goes to a worker that is still waiting.
        const record = await recordOf(e.source.id, variant, type === "efe-hello")
        if (type === "efe-variant") {
            let reason = null
            try {
                await fill(CACHE, variant)
                // A page still on an earlier build: best effort, the server has moved on.
                if (record.cache !== CACHE) await fill(record.cache, variant).catch(() => {})
            } catch (err) {
                reason = String(err.message || err)
                console.warn(`sw: ${variant} not cached`, err)
            }
            e.ports[0]?.postMessage({ ok: !reason, reason })
        } else {
            const { build, variants } = await completeBuild(record.cache, variant ?? record.variant)
            e.ports[0]?.postMessage({ build, complete: build !== null, cache: record.cache, variants })
        }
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
