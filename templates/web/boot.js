// Startup content: downloads the text and bytecode files of a build before the engine starts, so
// the engine can read them without waiting. Heavy assets (assets/) are left to the engine.
//
// Contract with the wasm side. main.js sets window.__efeBoot after the wasm module is initialised
// and before __engine_start:
//   version        1
//   build          build_hash of asset-manifest.json, or null when there is no manifest
//   offlineBundle  true when the service worker confirmed a complete offline copy of this build
//   manifest       { path: sha256 hex } of every file of the build, or null
//   take()         the preloaded files as Map<path, Uint8Array> (paths as in the manifest,
//                  e.g. "scenes/level_1.ron"). It returns them once and then null; the page keeps
//                  no reference, so the caller owns the memory. For a game that uses
//                  efeengine-storage, main.js takes them and hands them to the platform boot.

export const BOOT_CONCURRENCY = 6
export const BOOT_BUDGET = 64 * 1024 * 1024

const BOOT_FILES = [/^scenes\//, /^prefabs\//, /^scripts\/.*\.efvm$/, /^mods\/.*\.efmod$/]

/** The paths of the manifest that are loaded at boot, sorted. */
export const bootPaths = (files) => Object.keys(files).filter((p) => BOOT_FILES.some((re) => re.test(p))).sort()

/**
 * The one progress of the boot: the wasm package, then the startup content. `render({ loaded,
 * total, fraction })` gets bytes; `total` and `fraction` are null unless every size is known
 * (`manifest.sizes`, or the wasm's Content-Length when there is no startup content). `fraction`
 * never goes back, also when a second wasm package is tried.
 */
export function bootProgress(manifest, render) {
    const sizes = manifest?.sizes ?? {}
    const paths = manifest ? bootPaths(manifest.files) : []
    const contentSize = paths.every((p) => p in sizes) ? paths.reduce((sum, p) => sum + sizes[p], 0) : null
    let wasm = 0, wasmSize = null, content = 0, shown = 0
    const report = () => {
        const loaded = wasm + content
        let total = wasmSize !== null && contentSize !== null ? wasmSize + contentSize : null
        if (total !== null && (total === 0 || loaded > total)) total = null // not the files the sizes are of
        if (total !== null) shown = Math.max(shown, loaded / total)
        render({ loaded, total, fraction: total === null ? null : shown })
    }
    return {
        /** A wasm download begins; `contentLength` is 0 when the server's figure is unusable. */
        startWasm(path, contentLength = 0) {
            wasm = 0
            wasmSize = sizes[path] ?? (paths.length === 0 && contentLength > 0 ? contentLength : null)
            report()
        },
        wasm(bytes) { wasm += bytes; report() },
        content(bytes) { content += bytes; report() },
    }
}

/** asset-manifest.json next to the page, or null when the server has none. */
export async function loadManifest(fetchFn = fetch, base = "./") {
    const res = await fetchFn(base + "asset-manifest.json", { cache: "no-cache" })
    if (res.status === 404) return null
    if (!res.ok) throw new Error(`asset-manifest.json: ${res.status} ${res.statusText}`)
    return res.json()
}

async function sha256(bytes) {
    const digest = await crypto.subtle.digest("SHA-256", bytes)
    return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("")
}

/**
 * Downloads bootPaths(manifest.files) with at most `concurrency` requests at once.
 * Fails on a missing file, on content that does not match its hash (only checked in a secure
 * context) and when the files together exceed `budget` bytes. `onProgress(done, total)` counts files,
 * `onBytes(n)` reports each chunk as it arrives.
 */
export async function preload(manifest, { fetchFn = fetch, base = "./", concurrency = BOOT_CONCURRENCY,
    budget = BOOT_BUDGET, onProgress = () => {}, onBytes = () => {} } = {}) {
    const paths = manifest ? bootPaths(manifest.files) : []
    const files = new Map()
    const abort = new AbortController()
    let next = 0, done = 0, bytes = 0

    const read = async (path) => {
        const url = base + path.split("/").map(encodeURIComponent).join("/")
        const res = await fetchFn(url, { signal: abort.signal })
        if (!res.ok) throw new Error(`${path}: ${res.status} ${res.statusText}`)
        const reader = res.body.getReader()
        const chunks = []
        let size = 0
        for (;;) {
            const { done: end, value } = await reader.read()
            if (end) break
            size += value.byteLength
            bytes += value.byteLength
            if (bytes > budget) {
                throw new Error(`startup content exceeds the boot budget of ${(budget / 1048576).toFixed(0)} MB (at ${path})`)
            }
            chunks.push(value)
            onBytes(value.byteLength)
        }
        const data = new Uint8Array(size)
        let at = 0
        for (const c of chunks) {
            data.set(c, at)
            at += c.byteLength
        }
        if (globalThis.crypto?.subtle && await sha256(data) !== manifest.files[path]) {
            throw new Error(`${path}: content does not match the build (reload the page)`)
        }
        return data
    }

    const worker = async () => {
        while (next < paths.length && !abort.signal.aborted) {
            const path = paths[next++]
            files.set(path, await read(path))
            onProgress(++done, paths.length)
        }
    }
    try {
        await Promise.all(Array.from({ length: Math.min(concurrency, paths.length) }, worker))
    } catch (err) {
        abort.abort()
        throw err
    }
    return files
}

/** The object described at the top of this file. */
export function bootContext(manifest, files, offlineBundle) {
    let held = files
    return Object.freeze({
        version: 1,
        build: manifest ? manifest.build_hash : null,
        offlineBundle,
        manifest: manifest ? Object.freeze(manifest.files) : null,
        take() {
            const out = held
            held = null
            return out
        },
    })
}
