// model_viewer in browsers: Chromium on WebGPU and WebGL2, Firefox on WebGL2, each with the
// threaded (mt) and the single-threaded (st) package. Proves which backend, package and isolation
// state ran, compares the frozen scene with the native capture and fixed samples, and drives
// shadows, the sky, the animated figure and their buttons, resize, device pixel ratio, tab hiding, the panel, orbit and a late and a large model.
//
//   cd examples/model_viewer/tests/web && npm install && node run.mjs [webgpu|webgl|firefox ...]
//
// Firefox has no headless WebGL: run it as `scripts/with_xvfb.sh node run.mjs firefox`.
// VIEWER_NO_BUILD=1 reuses the last web build; VIEWER_SHOTS=DIR is where the screenshots go;
// VIEWER_VARIANTS=mt|st and VIEWER_ONLY=scenario,... narrow the run.
// VIEWER_REFERENCE=DIR holds native captures (native-WxH/end.png) made elsewhere, as in CI.
import { execFileSync } from "node:child_process"
import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import * as playwright from "playwright-core"
import { serve } from "./server.mjs"
import { withTexture } from "./assets.mjs"
import { SCENARIOS } from "./scenarios.mjs"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const dist = join(root, "dist/model_viewer")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const shots = process.env.VIEWER_SHOTS ?? join(target, "model_viewer-web-test")
mkdirSync(shots, { recursive: true })

if (!process.env.VIEWER_NO_BUILD) {
    execFileSync("cargo", ["xtask", "build", "model_viewer", "web", "--release"], { cwd: root, stdio: "inherit" })
}

/** The native capture of the frozen scene at `width` x `height` with `switches`, made once per run. */
const references = new Map()
function reference(width, height, switches = {}) {
    const size = `${width}x${height}` + Object.entries(switches).map(([name, value]) => `-${name}-${value}`).join("")
    if (!references.has(size)) {
        let out = process.env.VIEWER_REFERENCE && join(process.env.VIEWER_REFERENCE, `native-${size}`)
        if (!out) {
            out = join(shots, `native-${size}`)
            execFileSync("cargo", ["xtask", "capture", "model_viewer", "--software", "--size", `${width}x${height}`, "--seconds", "1", "-o", out],
                { cwd: root, stdio: ["ignore", "ignore", "inherit"], env: { ...process.env, MODEL_VIEWER_FREEZE: "1.5", MODEL_VIEWER_UI: "none",
                    ...Object.fromEntries(Object.entries(switches).map(([name, value]) => [`MODEL_VIEWER_${name.toUpperCase()}`, value])) } })
        }
        references.set(size, readFileSync(join(out, "end.png")))
    }
    return references.get(size)
}

const gem = readFileSync(join(root, "examples/model_viewer/assets/gem.glb"))
const site = await serve(dist)
for (const size of [1024, 2048]) site.state.extra.set(`assets/big${size}.glb`, withTexture(gem, size))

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

/**
 * Firefox says this once of any linear comparison sampler on a depth texture, which WebGL2 allows
 * and the shadows use: a driver may filter it as nearest, which makes shadow edges harder. The
 * `shadows` scenario checks where the shadow is all the same.
 */
const DEPTH_FILTER = /Depth texture comparison requests \(e\.g\. `LINEAR`\) Filtering/

const wantedTargets = process.argv.slice(2)
const variants = process.env.VIEWER_VARIANTS?.split(",") ?? ["mt", "st"]
const only = process.env.VIEWER_ONLY?.split(",")
const failures = []
const summary = []

for (const name of wantedTargets.length ? wantedTargets : Object.keys(TARGETS)) {
    const spec = TARGETS[name]
    const browser = await playwright[spec.browser].launch(spec.launch)
    for (const variant of variants) {
        for (const [scenario, run] of Object.entries(SCENARIOS)) {
            if (only && !only.includes(scenario)) continue
            const label = `${name}-${variant}-${scenario}`
            site.state.graphicsBackend = spec.graphicsBackend
            site.state.isolated = variant === "mt"
            site.state.glbDelay = 0
            site.state.glbGate = null
            const contexts = []
            const extra = []
            const logs = []

            /** A page of the viewer that is up: the right backend, package and isolation, model drawn. */
            async function open({ query = "", width = 640, height = 480, scale = 1, touch = false, ready = true } = {}) {
                // Playwright's Firefox loses deviceScaleFactor when COOP moves an isolated page to
                // another browsing context group: a browser of its own with the preference does not.
                let engine = browser
                if (spec.browser === "firefox" && scale !== 1) {
                    const prefs = { ...spec.launch.firefoxUserPrefs, "layout.css.devPixelsPerPx": `${scale}` }
                    engine = await playwright.firefox.launch({ ...spec.launch, firefoxUserPrefs: prefs })
                    extra.push(engine)
                }
                const context = await engine.newContext({ viewport: { width, height }, hasTouch: touch, deviceScaleFactor: scale })
                contexts.push(context)
                const page = await context.newPage()
                const log = []
                logs.push(log)
                page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`))
                page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`))
                page.on("crash", () => log.push("pageerror: the page crashed"))
                await page.goto(site.url + (query ? `?${query}` : ""))
                const until = async (pattern, ms = 120_000) => {
                    const end = Date.now() + ms
                    for (;;) {
                        const line = log.find((l) => pattern.test(l))
                        if (line) return line
                        if (log.some((l) => l.startsWith("pageerror"))) throw new Error("page error")
                        if (Date.now() > end) throw new Error(`no ${pattern} in the console`)
                        await page.waitForTimeout(50)
                    }
                }
                const backend = (await until(/graphics backend: \w+/)).match(/graphics backend: (\w+)/)[1]
                if (backend !== spec.expect) throw new Error(`wanted the ${spec.expect} backend, got ${backend}`)
                const host = await page.evaluate(() => ({ ...window.__efeVariant, isolated: self.crossOriginIsolated }))
                if (host.variant !== variant || host.isolated !== (variant === "mt") || host.shared !== (variant === "mt"))
                    throw new Error(`wanted the ${variant} package, got ${JSON.stringify(host)}`)
                if (ready) {
                    await until(/Fetched: ready/)
                    await until(/Drawn 13, culled 0/)
                    await page.waitForTimeout(500)
                }
                return { page, log, until, backend, host }
            }

            const shot = async (page, file, options) => {
                const png = await page.screenshot(options)
                writeFileSync(join(shots, `${label}-${file}.png`), png)
                return png
            }
            const note = (text) => { console.log(`  ${text}`); summary.push(`${label}: ${text}`) }

            console.log(`\n${label}: ${spec.browser} ${browser.version()}`)
            try {
                await run({ open, shot, note, reference, state: site.state, target: name, variant, shots, label })
                const bad = logs.flat().filter((l) => !DEPTH_FILTER.test(l)).filter((l) => l.startsWith("pageerror") || l.startsWith("error:") ||
                    (/^warning:/.test(l) && /wgpu|validation|WebGL warning|WebGL: |INVALID_|panicked/i.test(l)))
                if (bad.length) throw new Error(`console errors:\n${bad.slice(0, 8).join("\n")}`)
                const warnings = [...new Set(logs.flat().filter((l) => l.startsWith("warning:")))]
                for (const w of warnings.slice(0, 4)) console.log(`  (console) ${w.slice(0, 160)}`)
                console.log("  ok")
            } catch (e) {
                failures.push(`${label}: ${e.message}`)
                console.log(`  FAIL ${e.message}`)
                console.log(logs.flat().slice(-12).map((l) => `    ${l.slice(0, 200)}`).join("\n"))
            } finally {
                for (const context of contexts) await context.close()
                for (const engine of extra) await engine.close()
            }
        }
    }
    await browser.close()
}

site.close()
writeFileSync(join(shots, "summary.txt"), [...summary, ...failures.map((f) => `FAIL ${f}`)].join("\n") + "\n")
console.log(failures.length ? `\n${failures.length} failed:\n${failures.join("\n")}` : "\nall passed")
process.exit(failures.length ? 1 : 0)
