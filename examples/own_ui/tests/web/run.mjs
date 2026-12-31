// Browser smoke test for own_ui's DOM mode: Chromium on WebGPU and WebGL2, Firefox on WebGL2.
//
//   cd examples/own_ui/tests/web && npm install && node run.mjs [webgpu|webgl|firefox ...]
//
// Firefox has no headless WebGL: without a display, run it as `scripts/with_xvfb.sh node run.mjs firefox`.
// OWN_UI_NO_BUILD=1 reuses the last build; OWN_UI_SHOTS=DIR is where screenshots go.
import { execFileSync } from "node:child_process"
import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { createServer } from "node:http"
import { dirname, extname, join, normalize } from "node:path"
import { fileURLToPath } from "node:url"
import * as playwright from "playwright-core"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const dist = join(root, "dist/own_ui")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const shots = process.env.OWN_UI_SHOTS ?? join(target, "own_ui-web-test")

if (!process.env.OWN_UI_NO_BUILD) {
    execFileSync("cargo", ["xtask", "build", "own_ui", "web", "--release"], { cwd: root, stdio: "inherit" })
}
mkdirSync(shots, { recursive: true })

const TARGETS = {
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

const TYPES = {
    ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".json": "application/json",
    ".webmanifest": "application/manifest+json", ".png": "image/png", ".ico": "image/x-icon",
}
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
    res.writeHead(200, {
        "Content-Type": TYPES[extname(path)] ?? "application/octet-stream", "Cache-Control": "no-store",
        "Cross-Origin-Opener-Policy": "same-origin", "Cross-Origin-Embedder-Policy": "require-corp",
    }).end(patched(path, body))
})
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
const url = `http://localhost:${server.address().port}/?mode=dom`

async function readCounts(page) {
    return page.evaluate(() => {
        const root = document.getElementById("own-ui")
        return {
            hasLayerAttr: root?.hasAttribute("data-efui-layer") ?? false,
            ui: Number(root?.getAttribute("data-ui-clicks") ?? "-1"),
            game: Number(root?.getAttribute("data-game-clicks") ?? "-1"),
            space: Number(root?.getAttribute("data-game-space") ?? "-1"),
        }
    })
}

async function sample(page, points) {
    const png = (await page.screenshot()).toString("base64")
    const colours = await page.evaluate(async ({ png, points }) => {
        const image = await createImageBitmap(await (await fetch("data:image/png;base64," + png)).blob())
        const context = new OffscreenCanvas(image.width, image.height).getContext("2d")
        context.drawImage(image, 0, 0)
        return points.map(([x, y]) => Array.from(context.getImageData(x, y, 1, 1).data.slice(0, 3)))
    }, { png, points })
    return { png: Buffer.from(png, "base64"), colours }
}

async function waitFor(page, fn, label) {
    for (let i = 0; i < 60; i++) {
        const value = await readCounts(page)
        if (fn(value)) return value
        await page.waitForTimeout(100)
    }
    throw new Error(`timed out waiting for ${label}: ${JSON.stringify(await readCounts(page))}`)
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

        await page.waitForSelector("#own-ui-button", { timeout: 10000 })
        await page.waitForTimeout(500)

        const initial = await readCounts(page)
        if (!initial.hasLayerAttr) throw new Error("#own-ui is missing data-efui-layer")
        if (initial.ui !== 0 || initial.game !== 0 || initial.space !== 0) {
            throw new Error(`unexpected initial counts: ${JSON.stringify(initial)}`)
        }

        // Pixel inside the DOM button corner (avoiding text) vs empty canvas beside it.
        const shot = await sample(page, [[24, 24], [480, 120]])
        writeFileSync(join(shots, `${name}.png`), shot.png)
        const [btn, bg] = shot.colours
        if (!(btn[2] > bg[2] + 80)) {
            throw new Error(`DOM button pixel not blue over canvas: btn=${btn.join(",")}, bg=${bg.join(",")}`)
        }

        // Click the DOM button: UI counter increments, canvas click counter stays 0.
        await page.click("#own-ui-button")
        const afterUi = await waitFor(page, (c) => c.ui === 1, "ui click == 1")
        if (afterUi.game !== 0) throw new Error(`DOM button click leaked to game: ${JSON.stringify(afterUi)}`)

        // Space while the DOM button has focus must trigger the button, not the game's Space counter.
        await page.keyboard.press("Space")
        const afterSpaceInUi = await waitFor(page, (c) => c.ui === 2, "ui click == 2 from Space")
        if (afterSpaceInUi.space !== 0) {
            throw new Error(`Space inside data-efui-layer leaked to game: ${JSON.stringify(afterSpaceInUi)}`)
        }

        // Click beside the button: passes through pointer-events:none to the canvas.
        await page.mouse.click(480, 120)
        const afterCanvas = await waitFor(page, (c) => c.game === 1, "game click == 1")
        if (afterCanvas.ui !== 2) throw new Error(`canvas click hit DOM UI: ${JSON.stringify(afterCanvas)}`)

        // Space with focus back on the canvas reaches the game.
        await page.keyboard.press("Space")
        const afterSpaceInGame = await waitFor(page, (c) => c.space === 1, "game space == 1")
        if (afterSpaceInGame.ui !== 2) throw new Error(`canvas Space hit DOM UI: ${JSON.stringify(afterSpaceInGame)}`)

        console.log(`\n${name}: ${kind} ${browser.version()}, ${backend}`)
        console.log(`  btn=${btn.join(" ")} bg=${bg.join(" ")} counts=${JSON.stringify(afterSpaceInGame)}`)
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
