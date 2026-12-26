// coin_dash_3d in Chromium (WebGL2 and WebGPU), with the threaded (mt) and the single-threaded (st)
// package: the menu, Play by click, the keyboard, the touch stick on a phone, autoplay, the black
// hole shader mod (Ready, dark centre + warm ring, ?shader_grant=0 denial, ?mods=0 baseline, and
// frame-time comparison), and no page or wgpu validation errors.
//
//   cd examples/coin_dash_3d/tests/web && npm install && node run.mjs
//
// COIN_NO_BUILD=1 reuses the last web build; COIN_SHOTS=DIR is where the screenshots go;
// COIN_GPU=1 renders WebGL2 on the machine's GPU instead of SwiftShader;
// COIN_BACKENDS=webgl,webgpu, COIN_VARIANTS=mt,st and COIN_ONLY=scenario,... narrow the run.
import { execFileSync } from "node:child_process"
import { existsSync, mkdirSync, readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { chromium } from "playwright-core"
import { serve } from "../../../model_viewer/tests/web/server.mjs"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const dist = join(root, "dist/coin_dash_3d")
const shots = process.env.COIN_SHOTS ?? join(process.env.CARGO_TARGET_DIR ?? join(root, "target"), "coin_dash_3d-web-test")
mkdirSync(shots, { recursive: true })
if (!process.env.COIN_NO_BUILD) {
    execFileSync("cargo", ["xtask", "build", "coin_dash_3d", "web", "--release"], { cwd: root, stdio: "inherit" })
}

const check = (ok, what) => { if (!ok) throw new Error(what) }

// Verify the bundled mod is present in dist/ and covered by the offline cache manifest/boot preload.
const modPath = "mods/black_hole-1.0.0.efmod"
check(existsSync(join(dist, modPath)), `missing ${modPath} in web build`)
const manifest = JSON.parse(readFileSync(join(dist, "asset-manifest.json"), "utf8"))
check(Boolean(manifest.files?.[modPath]), `${modPath} missing from asset-manifest.json`)
const bootJs = readFileSync(join(dist, "boot.js"), "utf8")
check(/mods\\\/.*\\\.efmod/.test(bootJs), "boot.js does not preload mods/*.efmod into the offline cache")
console.log(`web bundle ok: ${modPath} (${manifest.sizes?.[modPath] ?? "?"} B) in asset-manifest.json and boot preload`)

const BACKENDS = {
    webgl: {
        graphicsBackend: "webgl",
        expect: "Gl",
        args: process.env.COIN_GPU
            ? ["--use-angle=gl-egl", "--enable-gpu", "--ignore-gpu-blocklist"]
            : ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"],
    },
    // Same headless SwiftShader Vulkan flags proven by examples/model_viewer/tests/web/run.mjs.
    webgpu: {
        graphicsBackend: "webgpu",
        expect: "BrowserWebGpu",
        args: ["--enable-unsafe-webgpu", "--enable-features=Vulkan", "--use-vulkan=swiftshader", "--use-angle=swiftshader", "--ignore-gpu-blocklist"],
    },
}

const wantedBackends = process.env.COIN_BACKENDS?.split(",") ?? ["webgl", "webgpu"]
const wantedVariants = process.env.COIN_VARIANTS?.split(",") ?? ["mt", "st"]
const only = process.env.COIN_ONLY?.split(",")
const site = await serve(dist)
const failures = []

/** Median and 95th percentile of the time between frames, over three seconds. */
const frameTimes = (page) => page.evaluate(() => new Promise((resolve) => {
    const gaps = []
    let first, last
    const frame = (now) => {
        if (last !== undefined) gaps.push(now - last)
        first ??= now
        last = now
        if (now - first < 3000) return requestAnimationFrame(frame)
        gaps.sort((a, b) => a - b)
        const at = (q) => gaps[Math.floor(q * (gaps.length - 1))].toFixed(1)
        resolve(`frame ${at(0.5)} ms median, ${at(0.95)} ms p95`)
    }
    requestAnimationFrame(frame)
}))

/** Analyse PNG screenshot bytes inside the page via ImageBitmap + Canvas (no Node image deps). */
async function analyseHole(page, pngBytes) {
    return page.evaluate(async (bytes) => {
        const blob = new Blob([new Uint8Array(bytes)], { type: "image/png" })
        const bmp = await createImageBitmap(blob)
        const w = bmp.width, h = bmp.height
        const canvas = document.createElement("canvas")
        canvas.width = w
        canvas.height = h
        const ctx = canvas.getContext("2d", { willReadFrequently: true })
        ctx.drawImage(bmp, 0, 0)
        bmp.close()
        const data = ctx.getImageData(0, 0, w, h).data
        // Compute centroid with median (robust against stray dark shadows elsewhere in the scene),
        // then estimate the hole radius from dark pixels within 120 px of the centroid.
        const xs = [], ys = []
        let darkCount = 0
        for (let y = 0; y < h; y++) {
            for (let x = 0; x < w; x++) {
                const i = (y * w + x) * 4
                if (data[i] < 14 && data[i + 1] < 14 && data[i + 2] < 18) {
                    darkCount++
                    xs.push(x)
                    ys.push(y)
                }
            }
        }
        if (darkCount === 0) return { w, h, darkCount: 0, coreCount: 0, warmRing: 0, radius: 0, cx: 0, cy: 0 }
        xs.sort((a, b) => a - b)
        ys.sort((a, b) => a - b)
        const cx = xs[xs.length >> 1]
        const cy = ys[ys.length >> 1]
        let coreCount = 0, minX = w, maxX = -1, minY = h, maxY = -1
        for (let y = Math.max(0, cy - 120); y < Math.min(h, cy + 120); y++) {
            for (let x = Math.max(0, cx - 120); x < Math.min(w, cx + 120); x++) {
                const i = (y * w + x) * 4
                if (data[i] < 14 && data[i + 1] < 14 && data[i + 2] < 18) {
                    coreCount++
                    if (x < minX) minX = x
                    if (x > maxX) maxX = x
                    if (y < minY) minY = y
                    if (y > maxY) maxY = y
                }
            }
        }
        const radius = coreCount > 0 ? Math.max(maxX - minX, maxY - minY) * 0.5 : 0
        const rcx = coreCount > 0 ? (minX + maxX) * 0.5 : cx
        const rcy = coreCount > 0 ? (minY + maxY) * 0.5 : cy
        let warmRing = 0
        for (let y = Math.max(0, Math.floor(rcy - radius * 1.25)); y < Math.min(h, Math.ceil(rcy + radius * 1.25)); y++) {
            for (let x = Math.max(0, Math.floor(rcx - radius * 1.25)); x < Math.min(w, Math.ceil(rcx + radius * 1.25)); x++) {
                const dist = Math.hypot(x - rcx, y - rcy)
                if (dist >= radius * 0.92 && dist <= radius * 1.22) {
                    const i = (y * w + x) * 4
                    const r = data[i], g = data[i + 1], b = data[i + 2]
                    if (r > 220 && g > 150 && r > b + 20) warmRing++
                }
            }
        }
        return { w, h, darkCount, coreCount, warmRing, radius: Number(radius.toFixed(1)), cx: Number(rcx.toFixed(1)), cy: Number(rcy.toFixed(1)) }
    }, [...pngBytes])
}

/** A page of the game in `context` with the log it wrote, up and in the wanted package and backend. */
async function open(context, query, variant, expectBackend) {
    const page = await context.newPage()
    const log = []
    page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`))
    page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`))
    page.on("crash", () => log.push("pageerror: the page crashed"))
    const started = Date.now()
    await page.goto(`${site.url}?lang=en&${query}`)
    const until = async (pattern, ms = 120_000) => {
        const end = Date.now() + ms
        for (;;) {
            const line = log.find((l) => pattern.test(l))
            if (line) return line
            check(!log.some((l) => l.startsWith("pageerror")), log.find((l) => l.startsWith("pageerror")))
            check(Date.now() < end, `no ${pattern} in the console:\n${log.slice(-12).join("\n")}`)
            await page.waitForTimeout(50)
        }
    }
    const backendLine = await until(/graphics backend: \w+/)
    const actualBackend = backendLine.match(/graphics backend: (\w+)/)?.[1]
    check(actualBackend === expectBackend, `wanted backend ${expectBackend}, got ${backendLine}`)
    const got = await page.evaluate(() => window.__efeVariant?.variant)
    check(got === variant, `wanted the ${variant} package, got ${got}`)
    const at = async () => {
        const before = log.length
        const end = Date.now() + 30_000
        for (;;) {
            const line = log.slice(before).find((l) => / at -?[\d.]+ -?[\d.]+/.test(l))
            if (line) return line.match(/ at (-?[\d.]+) (-?[\d.]+)/).slice(1).map(Number)
            check(Date.now() < end, "no position in the console")
            await page.waitForTimeout(50)
        }
    }
    const since = () => Date.now() - started
    return { page, log, until, at, since, backendLine }
}

function checkLogs(log, { allowDenied = false } = {}) {
    const bad = log.filter((l) => l.startsWith("pageerror") || l.startsWith("error:") ||
        (/^warning:/.test(l) && /wgpu|validation|WebGL warning|WebGL: |INVALID_|panicked|coin_dash/i.test(l)))
        .filter((l) => !/Depth texture comparison requests/.test(l))
        .filter((l) => !(allowDenied && /shader\.fragment|shader_grant|denied/i.test(l)))
    check(!bad.length, `console errors:\n${bad.slice(0, 8).join("\n")}`)
    const warnings = [...new Set(log.filter((l) => l.startsWith("warning:")))]
    for (const w of warnings.slice(0, 4)) console.log(`  (console) ${w.slice(0, 160)}`)
}

const SCENARIOS = {
    async desktop(context, shot, variant, expectBackend) {
        const { page, log, until, at, since } = await open(context, "trace=1", variant, expectBackend)
        const play = page.getByRole("button", { name: "Play" })
        await play.waitFor()
        console.log(`  menu up after ${since()} ms`)
        await page.waitForTimeout(1000)
        await shot(page, "menu")
        await play.click()
        await until(/screen Playing/)
        const [x0] = await at()
        await page.keyboard.down("KeyD")
        await page.waitForTimeout(1500)
        await page.keyboard.up("KeyD")
        const [x1] = await at()
        check(x1 > x0 + 1, `D moved the player from ${x0} to ${x1}`)
        await shot(page, "moved")
        console.log(`  desktop 960x600 (mod on): ${await frameTimes(page)}`)
        await page.keyboard.press("Escape")
        await page.getByRole("button", { name: "Resume" }).waitFor()
        await shot(page, "paused")
        checkLogs(log)
    },
    async phone(context, shot, variant, expectBackend) {
        const { page, log, until, at } = await open(context, "trace=1", variant, expectBackend)
        await page.getByRole("button", { name: "Play" }).tap()
        await until(/screen Playing/)
        const [x0] = await at()
        const touch = await context.newCDPSession(page)
        const finger = (type, x, y) => touch.send("Input.dispatchTouchEvent", { type, touchPoints: type === "touchEnd" ? [] : [{ x, y }] })
        await finger("touchStart", 195, 640)
        await finger("touchMove", 110, 640)
        await page.waitForTimeout(1500)
        await shot(page, "stick")
        await finger("touchEnd")
        const [x1] = await at()
        check(x1 < x0 - 1, `the stick moved the player from ${x0} to ${x1}`)
        console.log(`  phone 390x844 at 2x (mod on): ${await frameTimes(page)}`)
        await page.getByRole("button", { name: "Pause" }).tap()
        await page.getByRole("button", { name: "Resume" }).waitFor()
        checkLogs(log)
    },
    async autoplay(context, shot, variant, expectBackend) {
        const { page, log, until } = await open(context, "autoplay=1&mute=1", variant, expectBackend)
        await until(/score 3/)
        await shot(page, "score")
        await until(/round 2/, 240_000)
        await page.waitForTimeout(300)
        await shot(page, "round2")
        checkLogs(log)
    },
    async blackHole(context, shot, variant, expectBackend) {
        // 1. Mod ON: wait for Ready, check dark centre + warm ring, measure frame time.
        const on = await open(context, "trace=1&mute=1", variant, expectBackend)
        await on.until(/black hole effect ready/)
        await on.page.getByRole("button", { name: "Play" }).click()
        await on.until(/screen Playing/)
        await on.page.waitForTimeout(600)
        const onPng = await shot(on.page, "mod-on")
        const onStats = await analyseHole(on.page, onPng)
        check(onStats.darkCount > 1500, `dark centre missing under ${expectBackend}: ${JSON.stringify(onStats)}`)
        check(onStats.warmRing > 150, `bright warm ring missing under ${expectBackend}: ${JSON.stringify(onStats)}`)
        const ftOn = await frameTimes(on.page)
        console.log(`  blackHole mod-on: ${JSON.stringify(onStats)}; ${ftOn}`)
        checkLogs(on.log)
        await on.page.close()

        // 2. Denied grant (?shader_grant=0): denial log once, game runs on, no hole.
        const denied = await open(context, "trace=1&mute=1&shader_grant=0", variant, expectBackend)
        await denied.until(/shader\.fragment permission denied/)
        await denied.page.getByRole("button", { name: "Play" }).click()
        await denied.until(/screen Playing/)
        const [x0] = await denied.at()
        await denied.page.keyboard.down("KeyD")
        await denied.page.waitForTimeout(1500)
        await denied.page.keyboard.up("KeyD")
        const [x1] = await denied.at()
        check(x1 > x0 + 1, `denied grant stopped the game: D moved player from ${x0} to ${x1}`)
        const deniedLines = denied.log.filter((l) => /\[black_hole\] shader\.fragment permission denied/.test(l))
        check(deniedLines.length === 1, `expected 1 mod denied line, got ${deniedLines.length}: ${deniedLines.join(" | ")}`)
        const deniedPng = await shot(denied.page, "denied")
        const deniedStats = await analyseHole(denied.page, deniedPng)
        check(deniedStats.darkCount < 200, `hole appeared with shader_grant=0: ${JSON.stringify(deniedStats)}`)
        console.log(`  blackHole denied: ${JSON.stringify(deniedStats)}; denied_lines=${deniedLines.length}`)
        checkLogs(denied.log, { allowDenied: true })
        await denied.page.close()

        // 3. Mods OFF (?mods=0): no hole, measure frame time without the mod.
        const off = await open(context, "trace=1&mute=1&mods=0", variant, expectBackend)
        await off.until(/mods disabled/)
        await off.page.getByRole("button", { name: "Play" }).click()
        await off.until(/screen Playing/)
        await off.page.waitForTimeout(600)
        const offPng = await shot(off.page, "mods-off")
        const offStats = await analyseHole(off.page, offPng)
        check(offStats.darkCount < 200, `hole appeared with mods=0: ${JSON.stringify(offStats)}`)
        const ftOff = await frameTimes(off.page)
        console.log(`  blackHole mods-off: ${JSON.stringify(offStats)}; ${ftOff}`)
        checkLogs(off.log)
        await off.page.close()
    },
}

const PHONE = { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 }
for (const backendName of wantedBackends) {
    const spec = BACKENDS[backendName]
    check(spec, `unknown backend ${backendName}`)
    site.state.graphicsBackend = spec.graphicsBackend
    let browser
    try {
        browser = await chromium.launch({ args: spec.args })
    } catch (e) {
        failures.push(`${backendName}: browser launch failed: ${e.message}`)
        console.log(`${backendName}: FAIL launch: ${e.message}`)
        continue
    }
    const scenarios = backendName === "webgl" ? Object.entries(SCENARIOS) : [["blackHole", SCENARIOS.blackHole]]
    for (const variant of wantedVariants) {
        for (const [name, run] of scenarios) {
            if (only && !only.includes(name)) continue
            const label = `${backendName}-${variant}-${name}`
            site.state.isolated = variant === "mt"
            const context = await browser.newContext(name === "phone" ? PHONE : { viewport: { width: 960, height: 600 } })
            try {
                const shot = (page, file) => page.screenshot({ path: join(shots, `${label}-${file}.png`) })
                await run(context, shot, variant, spec.expect)
                console.log(`${label}: ok`)
            } catch (e) {
                failures.push(`${label}: ${e.message}`)
                console.log(`${label}: FAIL ${e.message}`)
            } finally {
                await context.close()
            }
        }
    }
    await browser.close()
}
site.close()
console.log(failures.length ? `\n${failures.length} failed` : `\nall passed; screenshots in ${shots}`)
process.exit(failures.length ? 1 : 0)
