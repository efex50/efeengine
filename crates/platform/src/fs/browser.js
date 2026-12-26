// Browser side of the platform filesystem. Runs on the I/O worker or on the main thread.
// wasm-bindgen copies this file to pkg/snippets/, next to the module that imports it.

const TEMP = ".efe-tmp-"
const suffix = () => Math.random().toString(36).slice(2)
const named = (name, message) => Object.assign(new Error(message), { name })

// ---- fetch (network or Cache Storage) ----
export function efeUrl(base, key) {
    const url = new URL(key.split("/").map(encodeURIComponent).join("/"), base)
    if (!url.href.startsWith(new URL(base).href)) throw named("SecurityError", `${key} leaves ${base}`)
    return url.href
}

export function efePageBase(base) {
    // Workers started from a blob have no usable location; this is only called on the main thread.
    const url = new URL(base || "./", location.href)
    if (!url.pathname.endsWith("/")) url.pathname += "/"
    return url.href
}

async function request(url, cacheName) {
    if (cacheName) {
        const hit = await (await caches.open(cacheName)).match(url)
        if (hit) return hit
    }
    // Revalidate: a stale HTTP cache entry would fail the integrity check after an update.
    const res = await fetch(url, { credentials: "same-origin", cache: "no-cache" })
    if (res.status === 404) throw named("NotFoundError", `${url}: not found`)
    if (!res.ok) throw named("NetworkError", `${url}: HTTP ${res.status}`)
    return res
}

export async function efeFetch(url, cacheName) {
    return new Uint8Array(await (await request(url, cacheName)).arrayBuffer())
}

/** [build hash, [[path, sha256], ...]], or null when there is no manifest. */
export async function efeManifest(url, cacheName) {
    let res
    try {
        res = await request(url, cacheName)
    } catch (e) {
        if (e.name === "NotFoundError") return null
        throw e
    }
    let manifest
    try {
        manifest = await res.json()
    } catch (e) {
        throw named("DataError", `${url}: ${e.message}`)
    }
    return [String(manifest.build_hash ?? ""), Object.entries(manifest.files ?? {})]
}

/** Lowercase hex, or "" where crypto.subtle is missing (insecure context). */
export async function efeSha256(bytes) {
    if (!globalThis.crypto?.subtle) return ""
    const digest = await crypto.subtle.digest("SHA-256", bytes)
    return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("")
}

export async function efeStreamOpen(url, cacheName) {
    return (await request(url, cacheName)).body.getReader()
}
export async function efeStreamRead(reader) {
    const { done, value } = await reader.read()
    return done ? null : value
}
export function efeStreamCancel(reader) {
    reader.cancel().catch(() => {})
}

// ---- OPFS: one directory per namespace, keys as nested files ----
async function opfsDirectory(root, names, create) {
    let dir = root
    for (const name of names) dir = await dir.getDirectoryHandle(name, { create })
    return dir
}

const missing = (e) => e.name === "NotFoundError"

async function writeFile(dir, name, bytes) {
    const tempName = TEMP + suffix()
    const temp = await dir.getFileHandle(tempName, { create: true })
    // With move() the temporary file replaces the old one in one step. createWritable is itself
    // atomic on close, so without move() it can write the target directly.
    const target = temp.move ? temp : await dir.getFileHandle(name, { create: true })
    try {
        if (target.createWritable) {
            const out = await target.createWritable()
            try {
                await out.write(bytes)
                await out.close()
            } catch (e) {
                await out.abort().catch(() => {})
                throw e
            }
        } else {
            if (!temp.move) throw named("NotSupportedError", "no atomic OPFS write")
            const out = await target.createSyncAccessHandle()
            try {
                if (out.write(bytes, { at: 0 }) !== bytes.byteLength) throw named("QuotaExceededError", "short write")
                out.flush()
            } finally {
                out.close()
            }
        }
        if (temp.move) await temp.move(dir, name)
    } finally {
        // Gone already after a successful move (which also renames the handle).
        await dir.removeEntry(tempName).catch(() => {})
    }
}

async function opfsStore(namespace) {
    if (!navigator.storage?.getDirectory) throw named("NotSupportedError", "no OPFS")
    const names = namespace.split("/")
    const origin = await navigator.storage.getDirectory()
    const base = await opfsDirectory(origin, names, true)
    const split = (key) => {
        const parts = key.split("/")
        return [parts.slice(0, -1), parts.at(-1)]
    }
    return {
        async read(key) {
            const [dirs, name] = split(key)
            try {
                const file = await (await (await opfsDirectory(base, dirs, false)).getFileHandle(name)).getFile()
                return new Uint8Array(await file.arrayBuffer())
            } catch (e) {
                if (missing(e)) return null
                throw e
            }
        },
        async write(key, bytes) {
            const [dirs, name] = split(key)
            const dir = await opfsDirectory(base, dirs, true)
            // Throws TypeMismatchError when the key is a directory.
            await dir.getFileHandle(name).catch((e) => { if (!missing(e)) throw e })
            await writeFile(dir, name, bytes)
        },
        async remove(key) {
            const [dirs, name] = split(key)
            const chain = [base]
            try {
                for (const d of dirs) chain.push(await chain.at(-1).getDirectoryHandle(d))
                const last = chain.at(-1)
                await last.getFileHandle(name)
                await last.removeEntry(name)
            } catch (e) {
                if (missing(e) || e.name === "TypeMismatchError") return
                throw e
            }
            // Drop emptied directories; removeEntry refuses the others.
            for (let i = dirs.length - 1; i >= 0; i--) {
                try { await chain[i].removeEntry(dirs[i]) } catch { break }
            }
        },
        async list() {
            const out = []
            const walk = async (dir, prefix) => {
                for await (const [name, handle] of dir.entries()) {
                    if (name.startsWith(".efe-")) continue
                    if (handle.kind === "directory") await walk(handle, `${prefix}${name}/`)
                    else out.push([prefix + name, (await handle.getFile()).size])
                }
            }
            await walk(base, "")
            return out
        },
    }
}

// ---- IndexedDB: one database per namespace ----
const done = (tx) => new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve()
    tx.onabort = () => reject(tx.error ?? named("AbortError", "transaction aborted"))
})
const result = (req) => new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => reject(req.error)
})

async function idbStore(namespace) {
    if (!globalThis.indexedDB) throw named("NotSupportedError", "no IndexedDB")
    const open = indexedDB.open("efe:" + namespace, 1)
    open.onupgradeneeded = () => open.result.createObjectStore("files")
    const db = await result(open)
    // Let a newer build upgrade the database.
    db.onversionchange = () => db.close()
    const files = (mode) => db.transaction("files", mode, { durability: "strict" })
    return {
        async read(key) {
            const tx = files("readonly")
            const value = await result(tx.objectStore("files").get(key))
            return value === undefined ? null : new Uint8Array(value)
        },
        async write(key, bytes) {
            const tx = files("readwrite")
            const completed = done(tx)
            const store = tx.objectStore("files")
            // As on a filesystem: a key is not both a file and a directory.
            const parts = key.split("/")
            const checks = parts.slice(1).map((_, i) => store.getKey(parts.slice(0, i + 1).join("/")))
            checks.push(store.getKey(IDBKeyRange.bound(key + "/", key + "/\uffff")))
            let collision = false, pending = checks.length
            for (const check of checks) {
                check.onsuccess = () => {
                    if (check.result !== undefined) collision = true
                    if (--pending === 0 && !collision) store.put(bytes, key)
                }
            }
            await completed
            if (collision) throw named("TypeMismatchError", `${key} collides with a directory or file`)
        },
        async remove(key) {
            const tx = files("readwrite")
            const completed = done(tx)
            tx.objectStore("files").delete(key)
            await completed
        },
        list() {
            const out = []
            const tx = files("readonly")
            const cursor = tx.objectStore("files").openCursor()
            cursor.onsuccess = () => {
                const c = cursor.result
                if (!c) return
                out.push([c.key, c.value.byteLength])
                c.continue()
            }
            return done(tx).then(() => out)
        },
    }
}

// ---- storage interface used from Rust ----
export function efeStoreOpen(kind, namespace) {
    return kind === "opfs" ? opfsStore(namespace) : idbStore(namespace)
}
export const efeStoreRead = (store, key) => store.read(key)
export const efeStoreWrite = (store, key, bytes) => store.write(key, bytes)
export const efeStoreRemove = (store, key) => store.remove(key)
export const efeStoreList = (store) => store.list()

/** A real write, read and delete; APIs that merely exist do not count. */
export async function efeStoreProbe(kind, namespace) {
    const store = await efeStoreOpen(kind, namespace)
    const key = ".efe-probe-" + suffix()
    try {
        await store.write(key, new Uint8Array([1, 2, 3]))
        const back = await store.read(key)
        if (!back || back.join() !== "1,2,3") throw named("DataError", `${kind} returned other data`)
    } finally {
        await store.remove(key).catch(() => {})
    }
}

export async function efeEstimate() {
    const e = await navigator.storage?.estimate?.() ?? {}
    return [e.usage ?? 0, e.quota ?? -1]
}
export async function efePersist() {
    return !!(await navigator.storage?.persist?.())
}
export async function efePersisted() {
    try { return !!(await navigator.storage?.persisted?.()) } catch { return false }
}

// ---- main thread only ----
export function efeRemembered(key) {
    try { return localStorage.getItem(key) } catch { return null }
}
export function efeRemember(key, value) {
    try { localStorage.setItem(key, value) } catch (e) { console.warn("storage choice not remembered:", e.message) }
}

/** [cache name, build hash] when the controlling service worker says the build is complete for a
 *  page running the wasm package `variant`. */
export function efePwaHandshake(timeoutMs, variant) {
    let controller
    try {
        // Some sandboxed frames throw on either of these instead of not having them.
        controller = globalThis.caches && globalThis.navigator?.serviceWorker?.controller
    } catch {
        return Promise.resolve(null)
    }
    if (!controller) return Promise.resolve(null)
    return new Promise((resolve) => {
        const channel = new MessageChannel()
        const finish = (value) => { clearTimeout(timer); channel.port1.close(); resolve(value) }
        const timer = setTimeout(() => finish(null), timeoutMs)
        channel.port1.onmessage = ({ data }) => {
            const ok = data?.complete === true && typeof data.cache === "string" && typeof data.build === "string"
            finish(ok ? [data.cache, data.build] : null)
        }
        controller.postMessage({ type: "efe-hello", variant }, [channel.port2])
    })
}
