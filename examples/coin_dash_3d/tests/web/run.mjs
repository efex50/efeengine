// coin_dash_3d in Chromium (WebGL2), with the threaded (mt) and the single-threaded (st) package:
// the menu, Play by click, the keyboard, the touch stick on a phone, autoplay, no console errors.
//
//   cd examples/coin_dash_3d/tests/web && npm install && node run.mjs
//
// It prints the time until the menu is up and the frame times (median and 95th percentile).
// COIN_NO_BUILD=1 reuses the last web build; COIN_SHOTS=DIR is where the screenshots go;
// COIN_GPU=1 renders on the machine's GPU instead of SwiftShader.
import { execFileSync } from "node:child_process"
import { mkdirSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { chromium } from "playwright-core"
import { serve } from "../../../model_viewer/tests/web/server.mjs"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const shots = process.env.COIN_SHOTS ?? join(process.env.CARGO_TARGET_DIR ?? join(root, "target"), "coin_dash_3d-web-test")
mkdirSync(shots, { recursive: true })
if (!process.env.COIN_NO_BUILD) {
    execFileSync("cargo", ["xtask", "build", "coin_dash_3d", "web", "--release"], { cwd: root, stdio: "inherit" })
}

const site = await serve(join(root, "dist/coin_dash_3d"))
site.state.graphicsBackend = "webgl"
const renderer = process.env.COIN_GPU ? ["--use-angle=gl-egl", "--enable-gpu"] : ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"]
const browser = await chromium.launch({ args: [...renderer, "--ignore-gpu-blocklist"] })
const failures = []

const check = (ok, what) => { if (!ok) throw new Error(what) }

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

/** A page of the game in `context` with the log it wrote, up and in the wanted package. */
async function open(context, query, variant) {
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
            check(Date.now() < end, `no ${pattern} in the console:\n${log.slice(-10).join("\n")}`)
            await page.waitForTimeout(50)
        }
    }
    await until(/graphics backend: \w+/)
    const got = await page.evaluate(() => window.__efeVariant?.variant)
    check(got === variant, `wanted the ${variant} package, got ${got}`)
    /** The player's position as last traced. */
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
    /** Milliseconds from navigation until now. */
    const since = () => Date.now() - started
    return { page, log, until, at, since }
}

const SCENARIOS = {
    async desktop(context, shot, variant) {
        const { page, log, until, at, since } = await open(context, "trace=1", variant)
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
        console.log(`  desktop 960x600: ${await frameTimes(page)}`)
        await page.keyboard.press("Escape")
        await page.getByRole("button", { name: "Resume" }).waitFor()
        await shot(page, "paused")
        return log
    },
    async phone(context, shot, variant) {
        const { page, log, until, at } = await open(context, "trace=1", variant)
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
        console.log(`  phone 390x844 at 2x: ${await frameTimes(page)}`)
        await page.getByRole("button", { name: "Pause" }).tap()
        await page.getByRole("button", { name: "Resume" }).waitFor()
        return log
    },
    async autoplay(context, shot, variant) {
        const { page, log, until } = await open(context, "autoplay=1&mute=1", variant)
        await until(/score 3/)
        await shot(page, "score")
        await until(/round 2/, 240_000)
        await page.waitForTimeout(300)
        await shot(page, "round2")
        return log
    },
}

const PHONE = { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 }
for (const variant of ["mt", "st"]) {
    for (const [name, run] of Object.entries(SCENARIOS)) {
        const label = `${variant}-${name}`
        site.state.isolated = variant === "mt"
        const context = await browser.newContext(name === "phone" ? PHONE : { viewport: { width: 960, height: 600 } })
        try {
            const shot = (page, file) => page.screenshot({ path: join(shots, `${label}-${file}.png`) })
            const log = await run(context, shot, variant)
            const bad = log.filter((l) => l.startsWith("pageerror") || l.startsWith("error:") ||
                (/^warning:/.test(l) && /wgpu|validation|WebGL warning|WebGL: |INVALID_|panicked|coin_dash/i.test(l)))
                .filter((l) => !/Depth texture comparison requests/.test(l))
            check(!bad.length, `console errors:\n${bad.slice(0, 8).join("\n")}`)
            const warnings = [...new Set(log.filter((l) => l.startsWith("warning:")))]
            for (const w of warnings.slice(0, 4)) console.log(`  (console) ${w.slice(0, 160)}`)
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
site.close()
console.log(failures.length ? `\n${failures.length} failed` : `\nall passed; screenshots in ${shots}`)
process.exit(failures.length ? 1 : 0)
