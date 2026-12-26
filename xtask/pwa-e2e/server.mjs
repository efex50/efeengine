// A static host without COOP/COEP headers that can go away (offline) and come back.
import { createServer } from "node:http"
import { readFile } from "node:fs/promises"
import { extname, join, normalize, sep } from "node:path"

const TYPES = {
    ".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8", ".wasm": "application/wasm",
    ".json": "application/json", ".webmanifest": "application/manifest+json", ".png": "image/png", ".ico": "image/x-icon",
}

/** The headers `templates/web/_headers` gives every file of a build. */
export async function shippedHeaders(root) {
    const block = (await readFile(join(root, "_headers"), "utf8")).split(/^(?=\/)/m).find((b) => b.startsWith("/*\n"))
    return Object.fromEntries([...block.matchAll(/^ {2}([\w-]+): (.*)$/gm)].map((m) => [m[1], m[2]]))
}

/**
 * "corrupt" flips a byte; "truncate" announces the whole file and drops the connection halfway.
 * `extra`: headers added to every response (none by default, like a plain static host).
 */
export async function serve(root, extra = {}) {
    const log = []
    const faults = new Map()
    const server = createServer(async (req, res) => {
        let path = decodeURIComponent(new URL(req.url, "http://x").pathname)
        if (path.endsWith("/")) path += "index.html"
        const file = join(root, normalize(path))
        const rel = path.slice(1)
        try {
            if (!file.startsWith(root + sep)) throw new Error("outside")
            const body = await readFile(file)
            log.push(rel)
            const headers = {
                "Content-Type": TYPES[extname(file)] || "application/octet-stream", "Cache-Control": "no-cache", ...extra,
            }
            const fault = faults.get(rel)
            if (fault === "corrupt") body[body.length >> 1] ^= 1
            if (fault === "truncate") {
                res.writeHead(200, { ...headers, "Content-Length": body.length })
                res.write(body.subarray(0, body.length >> 1), () => res.destroy())
                return
            }
            res.writeHead(200, headers)
            res.end(body)
        } catch {
            res.writeHead(404).end()
        }
    })
    let port = 0
    const up = () => new Promise((ok) => server.listen(port, "127.0.0.1", () => { port = server.address().port; ok() }))
    await up()
    return {
        url: `http://localhost:${port}/`,
        log,
        faults,
        up,
        down: () => new Promise((ok) => { server.close(ok); server.closeAllConnections() }),
    }
}
