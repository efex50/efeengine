// Cross-platform 2D features check (flat2d): compares native software offscreen captures against
// Chromium (WebGPU, WebGL2) and Firefox (WebGL2) at device scale factors 1 (640x480) and 2
// (1280x960) for sprite layers, NineSlice2D, sprite shader quads between layers, runtime shader
// textures (ShaderRegistry::set_texture), 2D CPU particles (fixed seed & step count), WorldText
// (ROADMAP 4A.16), and world-UI 9-slice fills.
//
//   cd examples/colour_check/tests/web && npm install && node flat2d.mjs [webgpu|webgl|firefox ...]
//
// Firefox has no headless WebGL: run it as `scripts/with_xvfb.sh node flat2d.mjs firefox`.
// COLOUR_NO_BUILD=1 reuses dist/colour_check; COLOUR_SHOTS=DIR saves screenshots;
// COLOUR_REFERENCE=DIR reuses native captures (native-WxH[-sSCALE][-mutant]/end.png).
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
const shots = process.env.COLOUR_SHOTS ?? join(target, "colour_check-flat2d-test")
mkdirSync(shots, { recursive: true })

if (!process.env.COLOUR_NO_BUILD) {
    execFileSync("cargo", ["xtask", "build", "colour_check", "web", "--release"], { cwd: root, stdio: "inherit" })
}

// Shared tolerance matching tests/xplat.rs, tests/web/xplat.mjs, and tests/flat2d.rs.
const TOLERANCE = {
    channelLimit: 4,
    maxNonEdgeShare: 0.0002,
    maxRawShare: 0.01,
    maxMeanDiff: 1.0,
}

// Text placement limits (ROADMAP 4A.16) matching tests/flat2d.rs.
const CAMERA_ZOOM = 1.25
const TEXT_ROIS = [
    ["main", [-52.0, -58.0, 52.0, -24.0]],
    ["wrap", [-52.0, -112.0, 52.0, -64.0]],
]
const TEXT_LIMITS = {
    inkThreshold: 120,
    minInkPixels: 20,
    maxEdgeShift: 1,
    maxCentroidShift: 1.5,
}

// Measured in Chromium (SwiftShader): up to 9/255 at antialiased glyph edges, probably its precision
// in linear sampling; Firefox matches the native image. Only the text boxes get this limit.
const GLYPHS = {
    channelLimit: 12,
    rois: [...TEXT_ROIS.map(([, roi]) => roi), [-16.0, 9.0, 16.0, 23.0]],
}

const MUTANTS = [
    "layers",
    "nineslice",
    "shader",
    "shadertex",
    "particles",
    "text2d",
    "textshift",
    "worldui9",
]

const DPR_STEPS = [
    { scale: 1, width: 640, height: 480 },
    { scale: 2, width: 640, height: 480 },
]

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

function patched(path, body) {
    const patch = (from, to) => {
        const s = body.toString()
        if (!s.includes(from)) throw new Error(`${path}: no ${from}`)
        return s.replace(from, to)
    }
    if (path === "/main.js") return patch("const ENGINE_CONFIG = {", `const ENGINE_CONFIG = {\n    graphicsBackend: "${graphicsBackend}",`)
    if (path === "/index.html") {
        return patch("<body", '<body data-click-to-start="off" data-sw="off" data-fullscreen-button="off" data-pause-hidden="on"')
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

/** Native offscreen software capture for `width`x`height`, `scale`, and optional `mutant`. */
const references = new Map()
function reference(width, height, scale = 1, mutant = "") {
    const scaleTag = scale !== 1 ? `-s${scale}` : ""
    const key = `${width}x${height}${scaleTag}${mutant ? `-${mutant}` : ""}`
    if (!references.has(key)) {
        const dir = process.env.COLOUR_REFERENCE
            ? join(process.env.COLOUR_REFERENCE, `native-${key}`)
            : join(shots, `native-${key}`)
        const pngPath = join(dir, "end.png")
        if (!existsSync(pngPath)) {
            if (process.env.COLOUR_REFERENCE) {
                throw new Error(`missing pre-generated reference: ${pngPath}`)
            }
            const env = {
                ...process.env,
                COLOUR_CHECK_SCENE: "flat2d",
                COLOUR_CHECK_MUTANT: mutant,
                COLOUR_CHECK_SCALE: String(scale),
            }
            execFileSync(
                "cargo",
                ["xtask", "capture", "colour_check", "--software", "--size", `${width}x${height}`, "--seconds", "0.2", "-o", dir],
                { cwd: root, stdio: ["ignore", "ignore", "inherit"], env },
            )
        }
        references.set(key, readFileSync(pngPath))
    }
    return references.get(key)
}

function assert(cond, msg) {
    if (!cond) throw new Error(msg)
}

function parseStatus(line) {
    const m = line.match(
        /\[flat2d\] status frame=(\d+) interleave=(\w+) textured=(\w+) drawn_quads=(\d+) draw_calls=(\d+) failed=(\d+) particles=(\d+) text_labels=(\d+) text_quads=(\d+) scale=([0-9.]+) err=(.+)$/,
    )
    if (!m) return null
    return {
        frame: Number(m[1]),
        interleave: m[2],
        textured: m[3],
        drawnQuads: Number(m[4]),
        drawCalls: Number(m[5]),
        failed: Number(m[6]),
        particles: Number(m[7]),
        textLabels: Number(m[8]),
        textQuads: Number(m[9]),
        scale: Number(m[10]),
        err: m[11],
    }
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
    throw new Error(`timed out waiting for ${regex}; tail:\n${log.slice(-20).join("\n")}`)
}

async function waitForReady(log, where, timeoutMs = 60_000) {
    const deadline = Date.now() + timeoutMs
    let seen = 0
    let lastStatus = null
    while (Date.now() < deadline) {
        while (seen < log.length) {
            const line = log[seen++]
            const st = parseStatus(line)
            if (!st) continue
            lastStatus = line
            if (st.err !== "none" || st.failed > 0) {
                throw new Error(`${where}: sprite shader failure: ${line}`)
            }
            for (const [label, status] of [["interleave", st.interleave], ["textured", st.textured]]) {
                if (status !== "Pending" && status !== "Ready") {
                    throw new Error(`${where}: shader ${label} entered non-ready status ${status}: ${line}`)
                }
            }
            if (
                st.interleave === "Ready" &&
                st.textured === "Ready" &&
                st.drawnQuads >= 2 &&
                st.particles > 0 &&
                st.textLabels >= 3 &&
                st.textQuads > 0
            ) {
                return st
            }
        }
        await new Promise((r) => setTimeout(r, 50))
    }
    throw new Error(`${where}: timed out waiting for flat2d Ready status; last=${lastStatus ?? "none"}; tail:\n${log.slice(-20).join("\n")}`)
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

async function comparePngs(page, actual, expected, tol = TOLERANCE, rois = TEXT_ROIS, textLimits = TEXT_LIMITS, zoom = CAMERA_ZOOM, glyphs = GLYPHS) {
    return page.evaluate(async ({ actualB64, expectedB64, tol, rois, textLimits, zoom, glyphs }) => {
        const load = async (b64) => {
            const bmp = await createImageBitmap(await (await fetch("data:image/png;base64," + b64)).blob())
            const ctx = new OffscreenCanvas(bmp.width, bmp.height).getContext("2d", { willReadFrequently: true })
            ctx.drawImage(bmp, 0, 0)
            return ctx.getImageData(0, 0, bmp.width, bmp.height)
        }
        const a = await load(actualB64)
        const b = await load(expectedB64)
        if (a.width !== b.width || a.height !== b.height) {
            return { sizeMismatch: `${a.width}x${a.height} vs ${b.width}x${b.height}`, passes: false, text: {} }
        }
        const w = a.width, h = a.height
        const diffAt = (i, j) => Math.max(
            Math.abs(a.data[i] - b.data[j]),
            Math.abs(a.data[i + 1] - b.data[j + 1]),
            Math.abs(a.data[i + 2] - b.data[j + 2]),
        )
        const limitAt = (x, y) => {
            const wx = (x + 0.5 - w * 0.5) / zoom, wy = (h * 0.5 - y - 0.5) / zoom
            return glyphs.rois.some((r) => wx >= r[0] && wx <= r[2] && wy >= r[1] && wy <= r[3]) ? glyphs.channelLimit : tol.channelLimit
        }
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
                const limit = limitAt(x, y)
                if (d <= limit) continue
                rawCount++
                let near = false
                for (let dy = -1; dy <= 1 && !near; dy++) {
                    for (let dx = -1; dx <= 1 && !near; dx++) {
                        const u = x + dx, v = y + dy
                        if (u >= 0 && v >= 0 && u < w && v < h && diffAt(i, (v * w + u) * 4) <= limit) {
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
        const measureInk = (img, roi) => {
            const hw = w * 0.5, hh = h * 0.5
            const x0 = Math.max(0, Math.floor(hw + roi[0] * zoom))
            const x1 = Math.min(w, Math.ceil(hw + roi[2] * zoom))
            const y0 = Math.max(0, Math.floor(hh - roi[3] * zoom))
            const y1 = Math.min(h, Math.ceil(hh - roi[1] * zoom))
            let count = 0, minX = Infinity, minY = Infinity, maxX = -1, maxY = -1
            let wsum = 0, sx = 0, sy = 0
            for (let y = y0; y < y1; y++) {
                for (let x = x0; x < x1; x++) {
                    const i = (y * w + x) * 4
                    const lum = Math.max(img.data[i], img.data[i + 1], img.data[i + 2])
                    if (lum >= textLimits.inkThreshold) {
                        count++
                        if (x < minX) minX = x
                        if (y < minY) minY = y
                        if (x > maxX) maxX = x
                        if (y > maxY) maxY = y
                        const wt = Math.max(0, lum - 60)
                        wsum += wt
                        sx += x * wt
                        sy += y * wt
                    }
                }
            }
            if (count === 0 || wsum <= 0) return null
            return { count, minX, minY, maxX, maxY, cx: sx / wsum, cy: sy / wsum }
        }
        const text = {}
        for (const [label, roi] of rois) {
            const ai = measureInk(a, roi)
            const bi = measureInk(b, roi)
            if (!ai || !bi) {
                text[label] = { actual: ai, expected: bi, passes: false }
                continue
            }
            const edge = {
                dxMin: Math.abs(ai.minX - bi.minX),
                dyMin: Math.abs(ai.minY - bi.minY),
                dxMax: Math.abs(ai.maxX - bi.maxX),
                dyMax: Math.abs(ai.maxY - bi.maxY),
            }
            const cdx = Math.abs(ai.cx - bi.cx)
            const cdy = Math.abs(ai.cy - bi.cy)
            const passes =
                ai.count >= textLimits.minInkPixels &&
                bi.count >= textLimits.minInkPixels &&
                edge.dxMin <= textLimits.maxEdgeShift &&
                edge.dyMin <= textLimits.maxEdgeShift &&
                edge.dxMax <= textLimits.maxEdgeShift &&
                edge.dyMax <= textLimits.maxEdgeShift &&
                cdx <= textLimits.maxCentroidShift &&
                cdy <= textLimits.maxCentroidShift
            text[label] = { actual: ai, expected: bi, edge, cdx, cdy, passes }
        }
        const pixels = w * h
        const mean = sum / pixels / 3
        const rawShare = rawCount / pixels
        const nonEdgeShare = nonEdgeCount / pixels
        const passes = mean <= tol.maxMeanDiff && rawShare <= tol.maxRawShare && nonEdgeShare <= tol.maxNonEdgeShare
        return { width: w, height: h, mean, maxDiff, rawCount, rawShare, nonEdgeCount, nonEdgeShare, nonEdgeMax, worst, passes, text }
    }, { actualB64: actual.toString("base64"), expectedB64: expected.toString("base64"), tol, rois, textLimits, zoom, glyphs })
}

function formatDiff(d) {
    if (d.sizeMismatch) return d.sizeMismatch
    return `mean=${d.mean.toFixed(4)} max=${d.maxDiff} raw=${d.rawCount} (${(d.rawShare * 100).toFixed(4)}%) non_edge=${d.nonEdgeCount} (${(d.nonEdgeShare * 100).toFixed(4)}%) non_edge_max=${d.nonEdgeMax} worst=${JSON.stringify(d.worst)}`
}

function formatTextDiff(t) {
    if (!t.actual || !t.expected) {
        return `ink actual=${t.actual?.count ?? 0} expected=${t.expected?.count ?? 0}`
    }
    return `ink=${t.actual.count}/${t.expected.count} edge=(${t.edge.dxMin},${t.edge.dyMin},${t.edge.dxMax},${t.edge.dyMax}) centroid=(${t.cdx.toFixed(2)},${t.cdy.toFixed(2)})`
}

function checkNoErrors(log, where) {
    const bad = log.filter((l) =>
        l.startsWith("pageerror:") ||
        l.startsWith("error:") ||
        (/^warning:/.test(l) && /wgpu|validation|WebGL warning|WebGL: |INVALID_|panicked/i.test(l)),
    )
    assert(bad.length === 0, `${where}: unexpected console/page errors:\n${bad.join("\n")}`)
}

async function openPage(browser, spec, { query, width = 640, height = 480, scale = 1 } = {}) {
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

async function canvasMetrics(page) {
    return page.evaluate(() => {
        const c = document.getElementById("canvas")
        return { dpr: window.devicePixelRatio || 1, cw: c.clientWidth, ch: c.clientHeight, w: c.width, h: c.height }
    })
}

async function runTarget(browser, spec, name) {
    for (const { scale, width, height } of DPR_STEPS) {
        const label = `${name} dpr=${scale}`
        const s = await openPage(browser, spec, { query: "scene=flat2d&telemetry=1", width, height, scale })
        try {
            const st = await waitForReady(s.log, label, 60_000)
            await waitFrames(s.page, 4)
            const cm = await canvasMetrics(s.page)
            assert(Math.abs(cm.dpr - scale) < 1e-3, `${label}: window.devicePixelRatio was ${cm.dpr}`)
            const ew = Math.round(cm.cw * cm.dpr), eh = Math.round(cm.ch * cm.dpr)
            assert(cm.w === ew && cm.h === eh, `${label}: canvas buffer ${cm.w}x${cm.h} != ${ew}x${eh}`)
            console.log(`  ${label} ready: frame=${st.frame} drawn_quads=${st.drawnQuads} draw_calls=${st.drawCalls} particles=${st.particles} text=${st.textLabels}/${st.textQuads} scale=${st.scale.toFixed(2)}`)

            const actualPng = await s.page.screenshot({ scale: "device" })
            writeFileSync(join(shots, `flat2d-${name}-dpr${scale}-${ew}x${eh}.png`), actualPng)
            const expectedPng = reference(ew, eh, scale)
            const d = await comparePngs(s.page, actualPng, expectedPng)
            console.log(`  ${label} (${ew}x${eh}): ${formatDiff(d)}`)
            assert(d.passes, `${label} (${ew}x${eh}) exceeded tolerance (${JSON.stringify(TOLERANCE)}): ${formatDiff(d)}`)

            for (const [roiName] of TEXT_ROIS) {
                const td = d.text[roiName]
                console.log(`  ${label} text-${roiName}: ${formatTextDiff(td)}`)
                assert(td?.passes, `${label} text-${roiName} exceeded placement limits (${JSON.stringify(TEXT_LIMITS)}): ${formatTextDiff(td)}`)
            }

            if (scale === 1) {
                for (const mutant of MUTANTS) {
                    const md = await comparePngs(s.page, actualPng, reference(ew, eh, 1, mutant))
                    console.log(`  ${name} mutant-${mutant} (must FAIL): ${formatDiff(md)}`)
                    assert(!md.passes, `${name}: mutant '${mutant}' unexpectedly passed tolerance`)
                    if (mutant === "text2d" || mutant === "textshift") {
                        const tmd = md.text.main
                        console.log(`  ${name} mutant-${mutant} text-main (must FAIL): ${formatTextDiff(tmd)}`)
                        assert(!tmd?.passes, `${name}: mutant '${mutant}' unexpectedly passed main text ROI`)
                    }
                }
            }

            checkNoErrors(s.log, label)
        } catch (e) {
            console.log(s.log.slice(-25).map((l) => `    ${l}`).join("\n"))
            throw e
        } finally {
            await s.close()
        }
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
    console.log(`\n${name}: ${spec.browser} ${browser.version()} (tolerance: ${JSON.stringify(TOLERANCE)}, text: ${JSON.stringify(TEXT_LIMITS)})`)
    try {
        await runTarget(browser, spec, name)
        console.log("  ok")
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
