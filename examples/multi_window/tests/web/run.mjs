// Browser checks for secondary windows on the web (`examples/multi_window`):
//   - In-page canvas windows (`web_element`, `web_canvas`, `Body`): pixels, DPR sizing, resize,
//     input routing with the right WindowId, focus, UI layer element, close/reopen, several windows.
//   - Popup windows (`WebTarget::Popup`): COOP/COEP opener + OffscreenCanvas transfer check,
//     WebGL2 "Not Supported" error, WebGPU popup pixels/click/resize/close/reopen/blocked/no-gesture/
//     opener reload.
//
//   cd examples/multi_window/tests/web && npm install && node run.mjs [webgpu|webgl|firefox ...]
//
// Firefox has no headless WebGL: run it as `scripts/with_xvfb.sh node run.mjs firefox`.
// MULTI_WINDOW_NO_BUILD=1 reuses dist/multi_window; MULTI_WINDOW_SHOTS=DIR saves screenshots.
import { execFileSync } from "node:child_process"
import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { createServer } from "node:http"
import { dirname, extname, join, normalize } from "node:path"
import { fileURLToPath } from "node:url"
import * as playwright from "playwright-core"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const dist = join(root, "dist/multi_window")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const shots = process.env.MULTI_WINDOW_SHOTS ?? join(target, "multi_window-web-test")

if (!process.env.MULTI_WINDOW_NO_BUILD) {
    execFileSync("cargo", ["xtask", "build", "multi_window", "web", "--release"], { cwd: root, stdio: "inherit" })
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
        "Content-Type": TYPES[extname(path)] ?? "application/octet-stream",
        "Cache-Control": "no-store",
        "Cross-Origin-Opener-Policy": "same-origin",
        "Cross-Origin-Embedder-Policy": "require-corp",
        "Cross-Origin-Resource-Policy": "cross-origin",
        "Document-Isolation-Policy": "isolate-and-require-corp",
    }).end(patched(path, body))
})
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
const url = `http://localhost:${server.address().port}/`

function assert(cond, msg) {
    if (!cond) throw new Error(msg)
}

async function waitForLog(log, regex, timeoutMs = 15000, fromIndex = 0) {
    const deadline = Date.now() + timeoutMs
    while (Date.now() < deadline) {
        for (let i = fromIndex; i < log.length; i++) {
            const m = log[i].match(regex)
            if (m) return { index: i, match: m, line: log[i] }
        }
        await new Promise((r) => setTimeout(r, 100))
    }
    throw new Error(`timed out waiting for log ${regex}; tail:\n${log.slice(-15).join("\n")}`)
}

/** Sample RGB pixels inside a CSS rect from a page screenshot (works for transferred canvases too). */
async function sampleRect(page, rect) {
    const pngBuf = await page.screenshot()
    const png = pngBuf.toString("base64")
    const stats = await page.evaluate(async ({ png, rect }) => {
        const image = await createImageBitmap(await (await fetch("data:image/png;base64," + png)).blob())
        const scaleX = image.width / window.innerWidth
        const scaleY = image.height / window.innerHeight
        const x = Math.max(0, Math.round(rect.x * scaleX))
        const y = Math.max(0, Math.round(rect.y * scaleY))
        const w = Math.max(1, Math.min(image.width - x, Math.round(rect.width * scaleX)))
        const h = Math.max(1, Math.min(image.height - y, Math.round(rect.height * scaleY)))
        const ctx = new OffscreenCanvas(image.width, image.height).getContext("2d")
        ctx.drawImage(image, 0, 0)
        const data = ctx.getImageData(x, y, w, h).data
        const unique = new Set()
        let nonBlack = 0
        let sumR = 0, sumG = 0, sumB = 0
        const count = w * h
        for (let i = 0; i < data.length; i += 4) {
            const r = data[i], g = data[i + 1], b = data[i + 2]
            if (r > 8 || g > 8 || b > 8) nonBlack++
            sumR += r; sumG += g; sumB += b
            if (unique.size < 16) unique.add(`${r >> 3},${g >> 3},${b >> 3}`)
        }
        return { nonBlack, count, uniqueColors: unique.size, avg: [sumR / count, sumG / count, sumB / count] }
    }, { png, rect })
    return { png: pngBuf, ...stats }
}

async function waitNonUniform(page, selector, timeoutMs = 15000) {
    const deadline = Date.now() + timeoutMs
    let last
    while (Date.now() < deadline) {
        const box = await page.locator(selector).boundingBox()
        if (box && box.width > 0 && box.height > 0) {
            last = await sampleRect(page, box)
            if (last.nonBlack > last.count * 0.2 && last.uniqueColors >= 2) return last
        }
        await page.waitForTimeout(400)
    }
    throw new Error(`${selector} did not draw a non-blank multi-colour frame: ${JSON.stringify(last && { nonBlack: last.nonBlack, count: last.count, uniqueColors: last.uniqueColors, avg: last.avg })}`)
}

async function testInPageWindows(page, log, name) {
    const dpr = await page.evaluate(() => window.devicePixelRatio || 1)

    // Both main and initial Map (`web_element`) canvases draw distinct multi-colour frames.
    const mainStats = await waitNonUniform(page, "#canvas")
    const mapStats = await waitNonUniform(page, "#map-box canvas")
    writeFileSync(join(shots, `${name}-inpage.png`), mapStats.png)
    console.log(`  in-page main avg=${mainStats.avg.map((v) => v.toFixed(1)).join(",")} colors=${mainStats.uniqueColors}`)
    console.log(`  in-page map  avg=${mapStats.avg.map((v) => v.toFixed(1)).join(",")} colors=${mapStats.uniqueColors}`)

    // DPR backing buffer matches CSS size * devicePixelRatio.
    const mapSize = await page.evaluate(() => {
        const c = document.querySelector("#map-box canvas")
        return { cw: c.clientWidth, ch: c.clientHeight, w: c.width, h: c.height }
    })
    assert(mapSize.w === Math.round(mapSize.cw * dpr) && mapSize.h === Math.round(mapSize.ch * dpr),
        `map canvas buffer mismatch: ${JSON.stringify(mapSize)} dpr=${dpr}`)

    // UI layer element exists next to the map canvas.
    const hasUiLayer = await page.evaluate(() => !!document.querySelector("#map-box [data-efui-window]"))
    assert(hasUiLayer, "missing UI layer div[data-efui-window] inside #map-box")

    // Click inside the map canvas -> reaches window 1 and moves focus to window 1.
    const fromClick = log.length
    const mapBox = await page.locator("#map-box canvas").boundingBox()
    // (away from the HUD label in the top left corner, which takes clicks itself)
    await page.mouse.click(mapBox.x + 200, mapBox.y + 150)
    await waitForLog(log, /\[multi_window\] click window=1 /, 5000, fromClick)
    await waitForLog(log, /\[multi_window\] focus window=1 focused=true/, 5000, fromClick)

    // Resize #map-box -> canvas buffer updates and emits Resized for window 1.
    const fromResize = log.length
    await page.evaluate(() => {
        const box = document.getElementById("map-box")
        box.style.width = "260px"
        box.style.height = "180px"
    })
    const ew = Math.round(260 * dpr), eh = Math.round(180 * dpr)
    await waitForLog(log, new RegExp(`\\[multi_window\\] resized window=1 size=${ew}x${eh}`), 5000, fromResize)
    await waitNonUniform(page, "#map-box canvas")

    // Click main canvas to switch focus back to window 0.
    const fromMainClick = log.length
    const mainBox = await page.locator("#canvas").boundingBox()
    await page.mouse.click(mainBox.x + 300, mainBox.y + 240)
    await waitForLog(log, /\[multi_window\] click window=0 /, 5000, fromMainClick)

    // Extra windows: Body (`B`) and web_canvas (`E`) open simultaneously with distinct rendering.
    const fromBody = log.length
    await page.keyboard.press("KeyB")
    const bodyCreated = await waitForLog(log, /\[multi_window\] window created id=(\d+)/, 5000, fromBody)
    const bodyId = bodyCreated.match[1]
    const fromCanvas = log.length
    await page.keyboard.press("KeyE")
    const canvasCreated = await waitForLog(log, /\[multi_window\] window created id=(\d+)/, 5000, fromCanvas)
    const canvasId = canvasCreated.match[1]
    assert(bodyId !== canvasId, "Body and Canvas windows must have distinct ids")
    const extraStats = await waitNonUniform(page, "#extra-canvas")
    console.log(`  extra canvas window=${canvasId} avg=${extraStats.avg.map((v) => v.toFixed(1)).join(",")}`)
    const extraHasLayer = await page.evaluate(() => !!document.querySelector("#extra-wrap [data-efui-window]"))
    assert(extraHasLayer, "missing UI layer div[data-efui-window] inside #extra-wrap")

    // Click extra canvas -> right WindowId.
    const fromExtraClick = log.length
    const extraBox = await page.locator("#extra-canvas").boundingBox()
    await page.mouse.click(extraBox.x + 40, extraBox.y + 40)
    await waitForLog(log, new RegExp(`\\[multi_window\\] click window=${canvasId} `), 5000, fromExtraClick)

    // Close extra windows and verify cleanup.
    await page.keyboard.press("KeyB")
    await waitForLog(log, /\[multi_window\] body window closed/, 5000, fromBody)
    await page.keyboard.press("KeyE")
    await waitForLog(log, /\[multi_window\] canvas window closed/, 5000, fromCanvas)
    const extraLayerLeft = await page.evaluate(() => !!document.querySelector("#extra-wrap [data-efui-window]"))
    assert(!extraLayerLeft, "UI layer div[data-efui-window] leaked after closing web_canvas window")

    // Close map (`C`), verify wrapper removed, reopen (`M`), and rapidly close while drawing.
    const fromClose = log.length
    await page.keyboard.press("KeyC")
    await waitForLog(log, /\[multi_window\] map window closed/, 5000, fromClose)
    const mapCanvasGone = await page.evaluate(() => !document.querySelector("#map-box canvas"))
    assert(mapCanvasGone, "map canvas wrapper was not removed on close")
    for (let i = 0; i < 3; i++) {
        const fromLoop = log.length
        await page.keyboard.press("KeyM")
        await waitForLog(log, /\[multi_window\] window created id=\d+/, 5000, fromLoop)
        await page.waitForTimeout(80)
        await page.keyboard.press("KeyC")
        await waitForLog(log, /\[multi_window\] map window closed/, 5000, fromLoop)
    }
}

async function testPopupWebglRejected(page, log) {
    const from = log.length
    await page.keyboard.press("KeyP")
    await waitForLog(log, /Not Supported: popup windows need WebGPU/, 5000, from)
    await waitForLog(log, /\[multi_window\] map window closed/, 5000, from)
    console.log("  popup on WebGL2 cleanly rejected with Not Supported")
}

async function testPopupWebgpu(browser, context, page, log, name) {
    // §2.4 check: verify COOP/COEP cross-origin isolation and window.opener + OffscreenCanvas transfer.
    const isolated = await page.evaluate(() => window.crossOriginIsolated)
    assert(isolated === true, `expected crossOriginIsolated === true, got ${isolated}`)
    const probe = await page.evaluate(async () => {
        return await new Promise((resolve) => {
            const w = window.open("about:blank", "efe-coop-probe", "popup=yes,width=100,height=100")
            if (!w) return resolve({ ok: false, reason: "popup blocked" })
            const hasOpener = w.opener === window
            w.close()
            resolve({ ok: hasOpener, reason: hasOpener ? "ok" : "window.opener was null" })
        })
    })
    console.log(`  §2.4 COOP/COEP probe: crossOriginIsolated=${isolated}, opener=${probe.ok} (${probe.reason})`)
    assert(probe.ok, `§2.4 opener check failed: ${probe.reason}`)

    // Open popup via user gesture (`P`).
    const fromOpen = log.length
    const popupPromise = context.waitForEvent("page", { timeout: 10000 })
    await page.keyboard.press("KeyP")
    const popup = await popupPromise
    await popup.waitForLoadState("domcontentloaded")
    const created = await waitForLog(log, /\[multi_window\] window created id=(\d+)/, 10000, fromOpen)
    const popupId = created.match[1]

    // Verify popup canvas rendered non-blank pixels (via browser screenshot, not toDataURL).
    const popupStats = await waitNonUniform(popup, "#canvas", 15000)
    writeFileSync(join(shots, `${name}-popup.png`), popupStats.png)
    console.log(`  popup window=${popupId} avg=${popupStats.avg.map((v) => v.toFixed(1)).join(",")} colors=${popupStats.uniqueColors}`)

    // Main canvas keeps drawing while popup is open.
    await waitNonUniform(page, "#canvas", 5000)

    // A new popup has the focus: the engine is told, although no focus event fires after its load.
    await waitForLog(log, new RegExp(`\\[multi_window\\] focus window=${popupId} focused=true`), 5000, fromOpen)

    // Click inside popup -> reaches engine with popup's WindowId.
    const fromClick = log.length
    const box = await popup.locator("#canvas").boundingBox()
    await popup.mouse.click(box.x + box.width / 2, box.y + box.height / 2)
    await waitForLog(log, new RegExp(`\\[multi_window\\] click window=${popupId} `), 5000, fromClick)

    // Resize popup -> engine sees Resized for popupId.
    const fromResize = log.length
    await popup.setViewportSize({ width: 400, height: 300 })
    await waitForLog(log, new RegExp(`\\[multi_window\\] resized window=${popupId} `), 5000, fromResize)
    await waitNonUniform(popup, "#canvas", 10000)

    // Closing popup by user emits Closed.
    const fromClose = log.length
    await popup.close()
    await waitForLog(log, /\[multi_window\] map window closed/, 8000, fromClose)

    // Reopen popup after close (unique window name) and verify reloading opener closes popup.
    await page.bringToFront()
    const mainBox = await page.locator("#canvas").boundingBox()
    await page.mouse.click(mainBox.x + 300, mainBox.y + 240)
    // One press is enough: the key that opened the first popup must not count as still held.
    const popup2Promise = context.waitForEvent("page", { timeout: 10000 })
    await page.keyboard.press("KeyP")
    const popup2 = await popup2Promise
    await popup2.waitForLoadState("domcontentloaded")
    const closePromise = popup2.waitForEvent("close", { timeout: 8000 })
    await page.reload()
    await closePromise
    console.log("  popup reopened and closed cleanly on opener reload")

    // Blocked popup error test in a fresh page.
    const blockedPage = await browser.newPage({ viewport: { width: 960, height: 480 } })
    const blockedLog = []
    blockedPage.on("console", (m) => blockedLog.push(`${m.type()}: ${m.text()}`))
    await blockedPage.addInitScript(() => { window.open = () => null })
    await blockedPage.goto(url)
    await waitForLog(blockedLog, /graphics backend: BrowserWebGpu/, 60000)
    const bFrom = blockedLog.length
    await blockedPage.keyboard.press("KeyC")
    await waitForLog(blockedLog, /\[multi_window\] map window closed/, 5000, bFrom)
    await blockedPage.keyboard.press("KeyP")
    await waitForLog(blockedLog, /popup blocked/, 5000, bFrom)
    await blockedPage.close()
    console.log("  blocked popup reported cleanly")

    // Missing user activation timeout test in a fresh page.
    const noActPage = await browser.newPage({ viewport: { width: 960, height: 480 } })
    const noActLog = []
    noActPage.on("console", (m) => noActLog.push(`${m.type()}: ${m.text()}`))
    await noActPage.addInitScript(() => {
        Object.defineProperty(Navigator.prototype, "userActivation", {
            get: () => ({ isActive: false, hasBeenActive: false }),
            configurable: true,
        })
    })
    await noActPage.goto(url)
    await waitForLog(noActLog, /graphics backend: BrowserWebGpu/, 60000)
    const nFrom = noActLog.length
    await noActPage.keyboard.press("KeyC")
    await waitForLog(noActLog, /\[multi_window\] map window closed/, 5000, nFrom)
    await noActPage.keyboard.press("KeyP")
    await waitForLog(noActLog, /timed out waiting for user activation/, 8000, nFrom)
    await noActPage.close()
    console.log("  missing user activation timed out cleanly")
}

async function check(name) {
    const { browser: kind, launch, expect, graphicsBackend: wanted } = TARGETS[name]
    graphicsBackend = wanted
    const browser = await playwright[kind].launch(launch)
    const log = []
    try {
        const context = await browser.newContext({ viewport: { width: 960, height: 480 } })
        const page = await context.newPage()
        page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`))
        page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`))
        await page.goto(url)
        const backendHit = await waitForLog(log, /graphics backend: (\w+)/, 60000)
        const backend = backendHit.match[1]
        if (backend !== expect) throw new Error(`wanted ${expect}, got ${backend}`)
        console.log(`\n${name}: ${kind} ${browser.version()}, ${backend}`)

        await testInPageWindows(page, log, name)
        if (expect === "Gl") {
            await testPopupWebglRejected(page, log)
        } else {
            await testPopupWebgpu(browser, context, page, log, name)
        }
        const fatal = log.filter((l) => l.startsWith("pageerror:") || l.includes("panicked at"))
        assert(fatal.length === 0, `unexpected fatal errors:\n${fatal.join("\n")}`)
    } catch (e) {
        console.log(log.slice(-20).map((l) => `    ${l}`).join("\n"))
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
