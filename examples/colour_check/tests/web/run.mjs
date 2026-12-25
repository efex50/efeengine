// The grey cells of colour_check as a browser displays them: Chromium on WebGPU and WebGL2,
// Firefox on WebGL2. Fails when the engine did not come up on the backend asked for.
//
//   cd examples/colour_check/tests/web && npm install && node run.mjs [webgpu|webgl|firefox ...]
//
// Firefox has no headless WebGL: without a display, run it as `scripts/with_xvfb.sh node run.mjs firefox`.
// COLOUR_NO_BUILD=1 reuses the last build; COLOUR_SHOTS=DIR is where the screenshots go.
import { execFileSync } from "node:child_process"
import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { createServer } from "node:http"
import { dirname, extname, join, normalize } from "node:path"
import { fileURLToPath } from "node:url"
import * as playwright from "playwright-core"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const dist = join(root, "dist/colour_check")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const shots = process.env.COLOUR_SHOTS ?? join(target, "colour_check-web-test")

if (!process.env.COLOUR_NO_BUILD) {
    execFileSync("cargo", ["xtask", "build", "colour_check", "web", "--release"], { cwd: root, stdio: "inherit" })
}
mkdirSync(shots, { recursive: true })

const TARGETS = {
    // SwiftShader WebGPU that presents headless; with fewer flags the canvas stays black.
    webgpu: {
        browser: "chromium", graphicsBackend: "webgpu", expect: "BrowserWebGpu",
        launch: { args: ["--enable-unsafe-webgpu", "--enable-features=Vulkan", "--use-vulkan=swiftshader", "--use-angle=swiftshader"] },
    },
    webgl: {
        browser: "chromium", graphicsBackend: "webgl", expect: "Gl",
        launch: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"] },
    },
    firefox: {
        browser: "firefox", graphicsBackend: "webgl", expect: "Gl",
        launch: { headless: false, firefoxUserPrefs: { "webgl.force-enabled": true } },
    },
}

// Cell (column, row) of the 4x3 grid and the expected grey, as in tests/pixels.rs.
const EXPECTED = [
    ["sprite tint 0.18", 0, 0, 118],
    ["sprite mid-grey texture", 1, 0, 128],
    ["sprite 50% white over black", 2, 0, 188],
    ["clear 0.18", 3, 0, 118],
    ["draw2d 0.5", 0, 1, 128],
    ["draw2d 50% white over black", 1, 1, 188],
    ["ui background 0.5", 0, 2, 128],
    ["ui background 50% white over black", 1, 2, 188],
]

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".json": "application/json",
    ".webmanifest": "application/manifest+json", ".png": "image/png", ".ico": "image/x-icon" }
let graphicsBackend = "auto"
function patched(path, body) {
    const patch = (from, to) => {
        const s = body.toString()
        if (!s.includes(from)) throw new Error(`${path}: no ${from}`)
        return s.replace(from, to)
    }
    if (path === "/main.js") return patch("const ENGINE_CONFIG = {", `const ENGINE_CONFIG = {\n    graphicsBackend: "${graphicsBackend}",`)
    if (path === "/index.html") return patch("<body", '<body data-click-to-start="off" data-sw="off" data-fullscreen-button="off"')
    return body
}
const server = createServer((req, res) => {
    let path = normalize(decodeURIComponent(new URL(req.url, "http://x").pathname))
    if (path.endsWith("/")) path += "index.html"
    let body
    try {
        body = readFileSync(join(dist, path))
    } catch {
        res.writeHead(404).end()
        return
    }
    res.writeHead(200, { "Content-Type": TYPES[extname(path)] ?? "application/octet-stream", "Cache-Control": "no-store",
        "Cross-Origin-Opener-Policy": "same-origin", "Cross-Origin-Embedder-Policy": "require-corp" }).end(patched(path, body))
})
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
const url = `http://localhost:${server.address().port}/`

/** The displayed colour of every expected cell, decoded by the page from its own screenshot. */
async function sample(page) {
    const png = (await page.screenshot()).toString("base64")
    const colours = await page.evaluate(async ({ png, cells }) => {
        const image = await createImageBitmap(await (await fetch("data:image/png;base64," + png)).blob())
        const context = new OffscreenCanvas(image.width, image.height).getContext("2d")
        context.drawImage(image, 0, 0)
        // 30 px into the 40 px cell: the UI's text sits at its top left.
        return cells.map(([, column, row]) => Array.from(context.getImageData(
            image.width / 2 - 80 + column * 40 + 30, image.height / 2 - 60 + row * 40 + 30, 1, 1).data.slice(0, 3)))
    }, { png, cells: EXPECTED })
    return { png: Buffer.from(png, "base64"), colours }
}

async function check(name) {
    const { browser: kind, launch, expect, graphicsBackend: wanted } = TARGETS[name]
    graphicsBackend = wanted
    const browser = await playwright[kind].launch(launch)
    const log = []
    try {
        const page = await browser.newPage({ viewport: { width: 640, height: 480 } })
        page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`))
        page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`))
        await page.goto(url)
        let backend
        for (let i = 0; i < 600 && !backend; i++) {
            await page.waitForTimeout(100)
            backend = log.map((l) => l.match(/graphics backend: (\w+)/)?.[1]).find(Boolean)
        }
        if (backend !== expect) throw new Error(`wanted the ${expect} backend, got ${backend ?? "none"}`)
        // Wait until every cell is right; report the last look when that never happens.
        let seen, wrong
        for (let i = 0; i < 20; i++) {
            await page.waitForTimeout(500)
            seen = await sample(page)
            wrong = EXPECTED.filter(([, , , v], n) => seen.colours[n].some((c) => Math.abs(c - v) > 2))
            if (!wrong.length) break
        }
        writeFileSync(join(shots, `${name}.png`), seen.png)
        console.log(`\n${name}: ${kind} ${browser.version()}, ${backend}`)
        EXPECTED.forEach(([what, , , v], n) => console.log(`  ${what}: want ${v}, got ${seen.colours[n].join(" ")}`))
        if (wrong.length) throw new Error(`${wrong.length} of ${EXPECTED.length} cells are wrong`)
    } catch (e) {
        console.log(log.slice(-15).map((l) => `    ${l}`).join("\n"))
        throw e
    } finally {
        await browser.close()
    }
}

let failures = 0
const wanted = process.argv.slice(2)
for (const name of wanted.length ? wanted : Object.keys(TARGETS)) {
    try {
        await check(name)
        console.log("  ok")
    } catch (e) {
        failures++
        console.log(`  FAIL ${name}: ${e.message}`)
    }
}
server.close()
console.log(failures ? `\n${failures} failed` : "\nall passed")
process.exit(failures ? 1 : 0)
