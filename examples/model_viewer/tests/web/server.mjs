// The site of dist/model_viewer, as each scenario wants it: graphics backend, with or without the
// cross-origin isolation headers (which decide between the mt and st package), a late .glb, and
// extra assets that are not in the build. `glbGate` is a promise that holds a .glb back.
import { createHash } from "node:crypto"
import { readFileSync } from "node:fs"
import { createServer } from "node:http"
import { extname, join, normalize } from "node:path"

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".json": "application/json",
    ".webmanifest": "application/manifest+json", ".png": "image/png", ".ico": "image/x-icon", ".glb": "model/gltf-binary" }

export async function serve(dist) {
    /** What the next requests get. */
    const state = { graphicsBackend: "auto", isolated: true, glbDelay: 0, glbGate: null, extra: new Map(), requests: [] }
    const patched = (path, body) => {
        const patch = (from, to) => {
            const s = body.toString()
            if (!s.includes(from)) throw new Error(`${path}: no ${from}`)
            return s.replace(from, to)
        }
        if (path === "/main.js")
            return patch("const ENGINE_CONFIG = {", `const ENGINE_CONFIG = {\n    graphicsBackend: "${state.graphicsBackend}",`)
        if (path === "/index.html")
            return patch("<body", '<body data-click-to-start="off" data-sw="off" data-fullscreen-button="off"')
        if (path === "/asset-manifest.json") {
            const manifest = JSON.parse(body)
            for (const [name, bytes] of state.extra) manifest.files[name] = createHash("sha256").update(bytes).digest("hex")
            return JSON.stringify(manifest)
        }
        return body
    }
    const server = createServer((req, res) => {
        let path = normalize(decodeURIComponent(new URL(req.url, "http://x").pathname))
        if (path.endsWith("/")) path += "index.html"
        state.requests.push(path)
        let body = state.extra.get(path.slice(1))
        try {
            body ??= readFileSync(join(dist, path))
        } catch {
            res.writeHead(404).end()
            return
        }
        const headers = { "Content-Type": TYPES[extname(path)] ?? "application/octet-stream", "Cache-Control": "no-store" }
        if (state.isolated) {
            headers["Cross-Origin-Opener-Policy"] = "same-origin"
            headers["Cross-Origin-Embedder-Policy"] = "require-corp"
        }
        const send = () => res.writeHead(200, headers).end(patched(path, body))
        if (path.endsWith(".glb") && state.glbGate) state.glbGate.then(send)
        else if (path.endsWith(".glb") && state.glbDelay) setTimeout(send, state.glbDelay)
        else send()
    })
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
    return { state, url: `http://localhost:${server.address().port}/`, close: () => { server.closeAllConnections(); server.close() } }
}
