// Stub service worker: enough of the handshake in src/fs/pwa.rs to select the PWA backend.
// Registered as sw.js?incomplete it claims that its build is not complete.
const CACHE = "efe-platform-test"
const incomplete = self.location.search.includes("incomplete")
let build = null

self.addEventListener("install", (e) => e.waitUntil((async () => {
    const manifest = await (await fetch("asset-manifest.json", { cache: "no-store" })).json()
    const cache = await caches.open(CACHE)
    const paths = [...Object.keys(manifest.files), "asset-manifest.json"]
    await cache.addAll(paths.map((p) => p.split("/").map(encodeURIComponent).join("/")))
    await self.skipWaiting()
})()))

self.addEventListener("activate", (e) => e.waitUntil(self.clients.claim()))

self.addEventListener("message", (e) => {
    if (e.data?.type !== "efe-build-info") return
    e.waitUntil((async () => {
        const hit = await (await caches.open(CACHE)).match("asset-manifest.json")
        build ??= (await hit.json()).build_hash
        e.ports[0].postMessage({ type: "efe-build-info", protocol: 1, complete: !incomplete, cache: CACHE, build_hash: build })
    })())
})

self.addEventListener("fetch", (e) => {
    e.respondWith((async () => {
        const cache = await caches.open(CACHE)
        const request = e.request.mode === "navigate" ? "index.html" : e.request
        const hit = await cache.match(request, { ignoreSearch: true })
        return hit ?? fetch(e.request)
    })())
})
