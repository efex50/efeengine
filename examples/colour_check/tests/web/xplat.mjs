// Cross-platform 2D check (ROADMAP 4A.18): Chromium (WebGPU, WebGL2) and Firefox (WebGL2) against
// native offscreen software captures, plus resize (including zero size and back), device scale
// factor 1 / 1.5 / 2, mutant rejection, and background-tab delta-time clamping.
//
//   cd examples/colour_check/tests/web && npm install && node xplat.mjs [webgpu|webgl|firefox ...]
//
// Firefox has no headless WebGL: run it as `scripts/with_xvfb.sh node xplat.mjs firefox`.
// COLOUR_NO_BUILD=1 reuses dist/colour_check; COLOUR_SHOTS=DIR saves screenshots;
// COLOUR_REFERENCE=DIR reuses native captures (native-WxH[-mutant]/end.png) made elsewhere.
import { execFileSync } from "node:child_process"
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { createServer } from "node:http"
import { dirname, extname, join, normalize } from "node:path"
import { fileURLToPath } from "node:url"
import * as playwright from "playwright-core"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const dist = join(root, "dist/colour_check")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const shots = process.env.COLOUR_SHOTS ?? join(target, "colour_check-xplat-test")
mkdirSync(shots, { recursive: true })

if (!process.env.COLOUR_NO_BUILD) {
    execFileSync("cargo", ["xtask", "build", "colour_check", "web", "--release"], { cwd: root, stdio: "inherit" })
}

// Tolerance matching examples/colour_check/tests/xplat.rs.
const TOLERANCE = {
    channelLimit: 4,
    maxNonEdgeShare: 0.0002,
    maxRawShare: 0.01,
    maxMeanDiff: 1.0,
}

const FIXED_TIME = "1.25"
const RESIZE_STEPS = [[480, 480], [800, 400], [400, 600], [513, 377]]
const DPR_STEPS = [1, 1.5, 2]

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

const TYPES = {
    ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".json": "application/json",
    ".webmanifest": "application/manifest+json", ".png": "image/png", ".ico": "image/x-icon",
}
let graphicsBackend = "auto"
let pauseHidden = "on"

function patched(path, body) {
    const patch = (from, to) => {
        const s = body.toString()
        if (!s.includes(from)) throw new Error(`${path}: no ${from}`)
        return s.replace(from, to)
    }
    if (path === "/main.js") return patch("const ENGINE_CONFIG = {", `const ENGINE_CONFIG = {\n    graphicsBackend: "${graphicsBackend}",`)
    if (path === "/index.html") {
        return patch("<body", `<body data-click-to-start="off" data-sw="off" data-fullscreen-button="off" data-pause-hidden="${pauseHidden}"`)
    }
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
    }).end(patched(path, body))
})
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
const url = `http://localhost:${server.address().port}/`

/** Native offscreen software capture for `width`x`height` (and optional mutant), cached per run. */
const references = new Map()
function reference(width, height, mutant = "") {
    const key = `${width}x${height}${mutant ? `-${mutant}` : ""}`
    if (!references.has(key)) {
        const dir = process.env.COLOUR_REFERENCE
            ? join(process.env.COLOUR_REFERENCE, `native-${key}`)
            : join(shots, `native-${key}`)
        const pngPath = join(dir, "end.png")
        if (!process.env.COLOUR_REFERENCE && !existsSync(pngPath)) {
            const env = {
                ...process.env,
                COLOUR_CHECK_SCENE: "xplat",
                COLOUR_CHECK_TIME: FIXED_TIME,
                COLOUR_CHECK_MUTANT: mutant,
            }
            execFileSync("cargo", ["xtask", "capture", "colour_check", "--software", "--size", `${width}x${height}`, "--seconds", "0.2", "-o", dir],
                { cwd: root, stdio: ["ignore", "ignore", "inherit"], env })
        }
        references.set(key, readFileSync(pngPath))
    }
    return references.get(key)
}

function assert(cond, msg) {
    if (!cond) throw new Error(msg)
}

async function waitForLog(log, regex, timeoutMs = 60_000, fromIndex = 0) {
    const deadline = Date.now() + timeoutMs
    while (Date.now() < deadline) {
        for (let i = fromIndex; i < log.length; i++) {
            const m = log[i].match(regex)
            if (m) return { index: i, match: m, line: log[i] }
        }
        await new Promise((r) => setTimeout(r, 50))
    }
    throw new Error(`timed out waiting for ${regex}; tail:\n${log.slice(-15).join("\n")}`)
}

async function waitFrames(page, count = 4) {
    await page.evaluate((n) => new Promise((resolve) => {
        let left = n
        const tick = () => {
            if (--left <= 0) resolve()
            else requestAnimationFrame(tick)
        }
        requestAnimationFrame(tick)
    }), count)
}

async function comparePngs(page, actual, expected, tol = TOLERANCE) {
    return page.evaluate(async ({ actualB64, expectedB64, tol }) => {
        const load = async (b64) => {
            const bmp = await createImageBitmap(await (await fetch("data:image/png;base64," + b64)).blob())
            const ctx = new OffscreenCanvas(bmp.width, bmp.height).getContext("2d", { willReadFrequently: true })
            ctx.drawImage(bmp, 0, 0)
            return ctx.getImageData(0, 0, bmp.width, bmp.height)
        }
        const a = await load(actualB64)
        const b = await load(expectedB64)
        if (a.width !== b.width || a.height !== b.height) {
            return { sizeMismatch: `${a.width}x${a.height} vs ${b.width}x${b.height}`, passes: false }
        }
        const w = a.width, h = a.height
        const diffAt = (i, j) => Math.max(
            Math.abs(a.data[i] - b.data[j]),
            Math.abs(a.data[i + 1] - b.data[j + 1]),
            Math.abs(a.data[i + 2] - b.data[j + 2]),
        )
        let sum = 0, maxDiff = 0, rawCount = 0, nonEdgeCount = 0, nonEdgeMax = 0, worst = null
        for (let y = 0; y < h; y++) {
            for (let x = 0; x < w; x++) {
                const i = (y * w + x) * 4
                sum += Math.abs(a.data[i] - b.data[i]) + Math.abs(a.data[i + 1] - b.data[i + 1]) + Math.abs(a.data[i + 2] - b.data[i + 2])
                const d = diffAt(i, i)
                if (d > maxDiff) {
                    maxDiff = d
                    worst = { x, y, got: [a.data[i], a.data[i + 1], a.data[i + 2]], want: [b.data[i], b.data[i + 1], b.data[i + 2]] }
                }
                if (d <= tol.channelLimit) continue
                rawCount++
                let near = false
                for (let dy = -1; dy <= 1 && !near; dy++) {
                    for (let dx = -1; dx <= 1 && !near; dx++) {
                        const u = x + dx, v = y + dy
                        if (u >= 0 && v >= 0 && u < w && v < h && diffAt(i, (v * w + u) * 4) <= tol.channelLimit) {
                            near = true
                        }
                    }
                }
                if (!near) {
                    nonEdgeCount++
                    if (d > nonEdgeMax) nonEdgeMax = d
                }
            }
        }
        const pixels = w * h
        const mean = sum / pixels / 3
        const rawShare = rawCount / pixels
        const nonEdgeShare = nonEdgeCount / pixels
        const passes = mean <= tol.maxMeanDiff && rawShare <= tol.maxRawShare && nonEdgeShare <= tol.maxNonEdgeShare
        return { width: w, height: h, mean, maxDiff, rawCount, rawShare, nonEdgeCount, nonEdgeShare, nonEdgeMax, worst, passes }
    }, { actualB64: actual.toString("base64"), expectedB64: expected.toString("base64"), tol })
}

function formatDiff(d) {
    if (d.sizeMismatch) return d.sizeMismatch
    return `mean=${d.mean.toFixed(4)} max=${d.maxDiff} raw=${d.rawCount} (${(d.rawShare * 100).toFixed(4)}%) non_edge=${d.nonEdgeCount} (${(d.nonEdgeShare * 100).toFixed(4)}%) non_edge_max=${d.nonEdgeMax} worst=${JSON.stringify(d.worst)}`
}

async function expectMatchesNative(page, actual, expected, label) {
    const d = await comparePngs(page, actual, expected)
    console.log(`  ${label}: ${formatDiff(d)}`)
    assert(d.passes, `${label} exceeded tolerance (${JSON.stringify(TOLERANCE)}): ${formatDiff(d)}`)
    return d
}

function checkNoErrors(log, where) {
    const bad = log.filter((l) =>
        l.startsWith("pageerror:") ||
        l.startsWith("error:") ||
        (/^warning:/.test(l) && /wgpu|validation|WebGL warning|WebGL: |INVALID_|panicked/i.test(l))
    )
    assert(bad.length === 0, `${where}: unexpected console/page errors:\n${bad.join("\n")}`)
}

async function openPage(browser, spec, { query, width = 640, height = 480, scale = 1, installRafStall = false } = {}) {
    let engine = browser
    let ownsEngine = false
    // Playwright Firefox loses deviceScaleFactor across COOP process swaps; launch with pref instead.
    if (spec.browser === "firefox" && scale !== 1) {
        const prefs = { ...spec.launch.firefoxUserPrefs, "layout.css.devPixelsPerPx": `${scale}` }
        engine = await playwright.firefox.launch({ ...spec.launch, firefoxUserPrefs: prefs })
        ownsEngine = true
    }
    const context = await engine.newContext({ viewport: { width, height }, deviceScaleFactor: scale })
    const page = await context.newPage()
    if (installRafStall) {
        await page.addInitScript(() => {
            const realRaf = window.requestAnimationFrame.bind(window)
            let pending = []
            window.__efeStallRaf = false
            window.__efeReleaseRaf = () => {
                window.__efeStallRaf = false
                const list = pending
                pending = []
                for (const cb of list) realRaf(cb)
            }
            window.requestAnimationFrame = (cb) => {
                if (window.__efeStallRaf) {
                    pending.push(cb)
                    return pending.length
                }
                return realRaf(cb)
            }
        })
    }
    const log = []
    page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`))
    page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`))
    page.on("crash", () => log.push("pageerror: page crashed"))
    await page.goto(`${url}?${query}`)
    const backendHit = await waitForLog(log, /graphics backend: (\w+)/, 60_000)
    const backend = backendHit.match[1]
    assert(backend === spec.expect, `wanted ${spec.expect}, got ${backend}`)
    return { page, log, backend, close: async () => { await context.close(); if (ownsEngine) await engine.close() } }
}

function parseTelemetry(line) {
    const m = line.match(/\[xplat\] frame=(\d+) delta=([0-9.]+) elapsed=([0-9.]+) prev=([0-9.]+) fixed_steps=(\d+) max_delta=([0-9.]+) max_steps=(\d+) same_frame=(true|false)/)
    if (!m) return null
    return {
        frame: Number(m[1]),
        delta: Number(m[2]),
        elapsed: Number(m[3]),
        prevElapsed: Number(m[4]), // of the frame before, logged or not
        fixedSteps: Number(m[5]),
        maxDelta: Number(m[6]),
        maxSteps: Number(m[7]),
        sameFrame: m[8] === "true",
    }
}

const setHidden = (page, hidden) => page.evaluate((hidden) => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden })
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => hidden ? "hidden" : "visible" })
    document.dispatchEvent(new Event("visibilitychange"))
}, hidden)

async function canvasMetrics(page) {
    return page.evaluate(() => {
        const c = document.getElementById("canvas")
        return { dpr: window.devicePixelRatio || 1, cw: c.clientWidth, ch: c.clientHeight, w: c.width, h: c.height }
    })
}

async function runSceneAndResize(browser, spec, name) {
    pauseHidden = "on"
    const s = await openPage(browser, spec, { query: `scene=xplat&time=${FIXED_TIME}&telemetry=1`, width: 640, height: 480, scale: 1 })
    try {
        await waitFrames(s.page, 6)
        const basePng = await s.page.screenshot({ scale: "device" })
        writeFileSync(join(shots, `${name}-640x480.png`), basePng)
        const nativeBase = reference(640, 480)
        await expectMatchesNative(s.page, basePng, nativeBase, `${name} 640x480`)

        // Mutant checks prove the tolerance catches a 2 px sprite shift and a wrong tint colour.
        const shiftDiff = await comparePngs(s.page, basePng, reference(640, 480, "shift"))
        console.log(`  ${name} mutant-shift (must FAIL): ${formatDiff(shiftDiff)}`)
        assert(!shiftDiff.passes, `${name}: 2 px shift mutant unexpectedly passed`)
        const colourDiff = await comparePngs(s.page, basePng, reference(640, 480, "colour"))
        console.log(`  ${name} mutant-colour (must FAIL): ${formatDiff(colourDiff)}`)
        assert(!colourDiff.passes, `${name}: colour mutant unexpectedly passed`)

        // Resize sequence at DPR = 1.
        for (const [rw, rh] of RESIZE_STEPS) {
            const from = s.log.length
            await s.page.setViewportSize({ width: rw, height: rh })
            await waitForLog(s.log, new RegExp(`\\[xplat\\] resize window=0 size=${rw}x${rh}`), 10_000, from)
            await waitFrames(s.page, 4)
            const cm = await canvasMetrics(s.page)
            assert(cm.w === Math.round(cm.cw * cm.dpr) && cm.h === Math.round(cm.ch * cm.dpr),
                `${name}: buffer mismatch at ${rw}x${rh}: ${JSON.stringify(cm)}`)
            assert(cm.w === rw && cm.h === rh, `${name}: canvas is ${cm.w}x${cm.h}, expected ${rw}x${rh}`)
            const png = await s.page.screenshot({ scale: "device" })
            writeFileSync(join(shots, `${name}-${rw}x${rh}.png`), png)
            await expectMatchesNative(s.page, png, reference(rw, rh), `${name} resize ${rw}x${rh}`)
        }

        // Collapse canvas to zero size, stay for several frames, then restore 640x480.
        const fromBack = s.log.length
        await s.page.setViewportSize({ width: 640, height: 480 })
        await waitForLog(s.log, /\[xplat\] resize window=0 size=640x480/, 10_000, fromBack)
        await waitFrames(s.page, 3)
        const fromZero = s.log.length
        await s.page.evaluate(() => {
            const c = document.getElementById("canvas")
            c.style.width = "0px"
            c.style.height = "0px"
        })
        await waitForLog(s.log, /\[xplat\] resize window=0 size=0x0/, 10_000, fromZero)
        await waitFrames(s.page, 6)
        const fromRestore = s.log.length
        await s.page.evaluate(() => {
            const c = document.getElementById("canvas")
            c.style.width = ""
            c.style.height = ""
        })
        await waitForLog(s.log, /\[xplat\] resize window=0 size=640x480/, 10_000, fromRestore)
        await waitFrames(s.page, 4)
        const cmRestored = await canvasMetrics(s.page)
        assert(cmRestored.w === 640 && cmRestored.h === 480, `${name}: restored canvas ${cmRestored.w}x${cmRestored.h}`)
        const restoredPng = await s.page.screenshot({ scale: "device" })
        writeFileSync(join(shots, `${name}-restored-640x480.png`), restoredPng)
        await expectMatchesNative(s.page, restoredPng, nativeBase, `${name} restored after 0x0`)

        checkNoErrors(s.log, `${name} scene+resize`)
    } finally {
        await s.close()
    }
}

async function runDprChecks(browser, spec, name) {
    pauseHidden = "on"
    for (const scale of DPR_STEPS) {
        const s = await openPage(browser, spec, { query: `scene=xplat&time=${FIXED_TIME}&telemetry=1`, width: 640, height: 480, scale })
        try {
            await waitFrames(s.page, 5)
            const cm = await canvasMetrics(s.page)
            assert(Math.abs(cm.dpr - scale) < 1e-3, `${name} dpr=${scale}: window.devicePixelRatio was ${cm.dpr}`)
            const ew = Math.round(cm.cw * cm.dpr), eh = Math.round(cm.ch * cm.dpr)
            assert(cm.w === ew && cm.h === eh, `${name} dpr=${scale}: buffer ${cm.w}x${cm.h} != ${ew}x${eh}`)
            const png = await s.page.screenshot({ scale: "device" })
            writeFileSync(join(shots, `${name}-dpr${scale}-${ew}x${eh}.png`), png)
            await expectMatchesNative(s.page, png, reference(ew, eh), `${name} dpr=${scale} (${ew}x${eh})`)

            // Resize while zoomed (DPR 1.5 / 2).
            const fromResize = s.log.length
            await s.page.setViewportSize({ width: 480, height: 360 })
            const rw = Math.round(480 * cm.dpr), rh = Math.round(360 * cm.dpr)
            await waitForLog(s.log, new RegExp(`\\[xplat\\] resize window=0 size=${rw}x${rh}`), 10_000, fromResize)
            await waitFrames(s.page, 4)
            const cm2 = await canvasMetrics(s.page)
            assert(cm2.w === rw && cm2.h === rh, `${name} dpr=${scale} resized: buffer ${cm2.w}x${cm2.h} != ${rw}x${rh}`)
            const png2 = await s.page.screenshot({ scale: "device" })
            await expectMatchesNative(s.page, png2, reference(rw, rh), `${name} dpr=${scale} resize (${rw}x${rh})`)

            checkNoErrors(s.log, `${name} dpr=${scale}`)
        } finally {
            await s.close()
        }
    }
}

async function runBackgroundTabChecks(browser, spec, name) {
    // 3A: default pauseWhenHidden=on, rAF keeps running while Playwright simulates hidden tab.
    pauseHidden = "on"
    let s = await openPage(browser, spec, { query: "scene=xplat&time=live&telemetry=1", width: 640, height: 480 })
    try {
        await waitForLog(s.log, /\[xplat\] frame=[2-9]/, 10_000)
        await setHidden(s.page, true)
        await s.page.waitForTimeout(3000)
        const fromResume = s.log.length
        await setHidden(s.page, false)
        const hit = await waitForLog(s.log, /\[xplat\] frame=\d+ delta=/, 10_000, fromResume)
        const t = parseTelemetry(hit.line)
        console.log(`  ${name} tab-resume (pause=on, live rAF): ${hit.line}`)
        assert(t && t.delta <= 0.05 && t.fixedSteps <= 1, `${name}: unexpected jump on live resume: ${hit.line}`)
        checkNoErrors(s.log, `${name} tab-resume-live`)
    } finally {
        await s.close()
    }

    // 3B: default pauseWhenHidden=on with stalled rAF (Stop + Start arrive on the first frame back).
    pauseHidden = "on"
    s = await openPage(browser, spec, { query: "scene=xplat&time=live&telemetry=1", width: 640, height: 480, installRafStall: true })
    try {
        await waitForLog(s.log, /\[xplat\] frame=[2-9]/, 10_000)
        await s.page.evaluate(() => { window.__efeStallRaf = true })
        await s.page.waitForTimeout(100)
        await setHidden(s.page, true)
        await s.page.waitForTimeout(3000)
        const fromResume = s.log.length
        await setHidden(s.page, false)
        await s.page.evaluate(() => { window.__efeReleaseRaf() })
        const hit = await waitForLog(s.log, /\[xplat\] frame=\d+ delta=/, 10_000, fromResume)
        const t = parseTelemetry(hit.line)
        console.log(`  ${name} tab-resume (pause=on, stalled rAF): ${hit.line}`)
        assert(t && t.delta === 0 && t.fixedSteps === 0, `${name}: stalled Stop+Start resume jumped: ${hit.line}`)
        assert(t.elapsed === t.prevElapsed, `${name}: elapsed jumped ${t.prevElapsed} -> ${t.elapsed}`)
        checkNoErrors(s.log, `${name} tab-resume-stalled`)
    } finally {
        await s.close()
    }

    // 3C: pauseWhenHidden=off with stalled rAF verifies MAX_DELTA / MAX_FIXED_STEPS clamp.
    pauseHidden = "off"
    s = await openPage(browser, spec, { query: "scene=xplat&time=live&telemetry=1", width: 640, height: 480, installRafStall: true })
    try {
        await waitForLog(s.log, /\[xplat\] frame=[2-9]/, 10_000)
        await s.page.evaluate(() => { window.__efeStallRaf = true })
        await s.page.waitForTimeout(100)
        await setHidden(s.page, true)
        await s.page.waitForTimeout(3000)
        const fromResume = s.log.length
        await setHidden(s.page, false)
        await s.page.evaluate(() => { window.__efeReleaseRaf() })
        const hit = await waitForLog(s.log, /\[xplat\] frame=\d+ delta=/, 10_000, fromResume)
        const t = parseTelemetry(hit.line)
        console.log(`  ${name} tab-resume (pause=off, stalled rAF): ${hit.line}`)
        assert(t && t.delta <= 0.2501 && t.fixedSteps <= 8, `${name}: unclamped delta/steps on pause=off: ${hit.line}`)
        assert(t.elapsed <= t.prevElapsed + 0.2502, `${name}: elapsed jumped too far: ${t.prevElapsed} -> ${t.elapsed}`)
        checkNoErrors(s.log, `${name} tab-resume-unpaused`)
    } finally {
        await s.close()
    }
}

let failures = 0
const wanted = process.argv.slice(2)
for (const name of wanted.length ? wanted : Object.keys(TARGETS)) {
    const spec = TARGETS[name]
    if (!spec) {
        console.log(`FAIL unknown target ${name}`)
        failures++
        continue
    }
    graphicsBackend = spec.graphicsBackend
    const browser = await playwright[spec.browser].launch(spec.launch)
    console.log(`\n${name}: ${spec.browser} ${browser.version()} (tolerance: ${JSON.stringify(TOLERANCE)})`)
    try {
        await runSceneAndResize(browser, spec, name)
        await runDprChecks(browser, spec, name)
        await runBackgroundTabChecks(browser, spec, name)
        console.log(`  ok`)
    } catch (e) {
        failures++
        console.log(`  FAIL ${name}: ${e.message}`)
    } finally {
        await browser.close()
    }
}
server.close()
console.log(failures ? `\n${failures} failed` : "\nall passed")
process.exit(failures ? 1 : 0)
