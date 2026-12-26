// Which of the build's two wasm packages this page runs, and loading it. "mt" uses threads and
// shared memory and needs a cross-origin isolated page; "st" runs anywhere. asset-manifest.json
// lists the files of each in `variants`; only one of them is ever requested (docs/WEB_EMBEDDING.md).

/** A module with a shared memory and an atomic load: valid only where wasm threads exist. */
const ATOMICS_MODULE = new Uint8Array([
    0, 97, 115, 109, 1, 0, 0, 0, 1, 4, 1, 96, 0, 0, 3, 2, 1, 0, 5, 4, 1, 3, 1, 1,
    10, 11, 1, 9, 0, 65, 0, 254, 16, 2, 0, 26, 11,
])

export function supportsWasmThreads() {
    try {
        new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true })
        return WebAssembly.validate(ATOMICS_MODULE)
    } catch {
        return false
    }
}

/** `?efe_threads=off`: run "st" (diagnostics). */
export const threadsOff = (search) => new URLSearchParams(search).get("efe_threads") === "off"

/**
 * The variants to try, in order. `manifest` may be null or name no variants: both are then tried.
 * An empty list: the build has only "mt" and this page cannot run it.
 */
export function candidates(manifest, { threaded, forcedOff = false, requireIsolation = true }) {
    const built = manifest?.variants ? Object.keys(manifest.variants) : ["mt", "st"]
    const mt = built.includes("mt") && ((threaded && !forcedOff) || (!built.includes("st") && !requireIsolation))
    return [...(mt ? ["mt"] : []), ...(built.includes("st") ? ["st"] : [])]
}

/** Whether this page can run "mt" now. */
export const canRunThreads = () => self.crossOriginIsolated === true && typeof SharedArrayBuffer === "function" &&
    typeof Worker === "function" && supportsWasmThreads()

/** Instantiating failed for what the browser cannot do, not for what the files are. */
export const capabilityFailure = (err) => err instanceof RangeError || err instanceof WebAssembly.LinkError ||
    err?.name === "DataCloneError" || /shared ?memory|SharedArrayBuffer|atomics/i.test(String(err?.message))

/**
 * Imports and instantiates the first variant of `list` that works; resolves `{ variant, game, url, shared }`
 * (`shared`: whether the module's memory is a shared one).
 * The next one is tried only for a capability failure, when `known` is false (no list of what was
 * built), or when `cached()` says the worker holds the next one and not this one (offline).
 */
export async function loadVariant(list, crate, { fetchWasm, known = true, cached = async () => [] }) {
    for (let i = 0; ; i++) {
        const variant = list[i]
        const url = `./pkg/${variant}/${crate}.js`
        try {
            const game = await import(url)
            const wasm = await game.default({ module_or_path: await fetchWasm(`./pkg/${variant}/${crate}_bg.wasm`) })
            const buffer = wasm?.memory?.buffer
            const shared = typeof SharedArrayBuffer === "function" && buffer instanceof SharedArrayBuffer
            return { variant, game, url, shared }
        } catch (err) {
            const next = list[i + 1]
            if (!next) throw err
            if (known && !capabilityFailure(err)) {
                const held = await cached()
                if (held.includes(variant) || !held.includes(next)) throw err
            }
            console.warn(`${variant} build failed, using ${next}:`, err)
        }
    }
}
